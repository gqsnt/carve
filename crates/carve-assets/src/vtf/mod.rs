//! VTF 7.x. Keep the original mip payloads for BC-capable GPUs. Only a
//! selected image is expanded when an uncompressed upload is necessary.
mod expand;
use crate::bytes::Bytes;
use anyhow::{Context, Result, bail, ensure};

const LIMIT: usize = 64 * 1024 * 1024;
const MAX_LEVELS: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Block {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc5,
}

impl Block {
    pub fn bytes(self) -> usize {
        match self {
            Self::Bc1 | Self::Bc4 => 8,
            _ => 16,
        }
    }
}

fn block(format: u32) -> Option<Block> {
    match format {
        13 | 20 | 39 => Some(Block::Bc1),
        14 => Some(Block::Bc2),
        15 | 40 => Some(Block::Bc3),
        37 => Some(Block::Bc5),
        38 => Some(Block::Bc4),
        _ => None,
    }
}
fn stride(format: u32) -> Result<usize> {
    Ok(match format {
        0 | 1 | 11 | 12 | 16 | 23 | 26 | 27 => 4,
        2 | 3 | 9 | 10 => 3,
        4 | 6 | 17 | 18 | 19 | 21 | 22 => 2,
        5 | 8 => 1,
        24 | 25 => 8,
        28 => 12,
        29 => 16,
        _ => bail!("unsupported VTF format {format}"),
    })
}
fn size(format: u32, w: usize, h: usize) -> Result<usize> {
    if let Some(b) = block(format) {
        return Ok(w.div_ceil(4) * h.div_ceil(4) * b.bytes());
    }
    (w * h)
        .checked_mul(stride(format)?)
        .context("VTF mip size overflow")
}

#[derive(Clone, Copy, Default)]
struct Level {
    start: usize,
    length: usize,
    w: u32,
    h: u32,
    depth: u32,
}

pub struct Vtf {
    data: Vec<u8>,
    levels: [Level; MAX_LEVELS],
    count: u8,
    format: u32,
    flags: u32,
    frames: u16,
    faces: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct Image<'a> {
    width: u32,
    height: u32,
    format: u32,
    bytes: &'a [u8],
}

impl Vtf {
    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let size = data.len();
        Self::header(data, size)
    }

    // Only the header and its resource directory need be resident to
    // validate offsets and extents against a declared payload length.
    fn header(data: Vec<u8>, size_on_disk: usize) -> Result<Self> {
        ensure!((63..=LIMIT).contains(&size_on_disk), "VTF size invalid");
        let mut r = Bytes(&data);
        ensure!(
            r.take(4)? == b"VTF\0" && r.dword()? == 7,
            "unsupported VTF version"
        );
        let minor = r.dword()?;
        ensure!(minor <= 5, "unsupported VTF 7.{minor}");
        let header = r.dword()? as usize;
        ensure!((63..=size_on_disk).contains(&header), "VTF header size");
        let w = u32::from(r.word()?);
        let h = u32::from(r.word()?);
        let flags = r.dword()?;
        let frames = r.word()?;
        let first = r.word()?;
        let faces = if flags & 0x4000 == 0 {
            1
        } else if minor < 5 && first != u16::MAX {
            7
        } else {
            6
        };
        ensure!(
            (1..=16_384).contains(&w) && (1..=16_384).contains(&h) && frames > 0,
            "invalid VTF dimensions"
        );
        r.take(24)?;
        let format = r.dword()?;
        let count = r.take(1)?[0];
        let low_format = r.dword()?;
        let [lw, lh] = *r.take(2)?.first_chunk().context("VTF thumbnail")?;
        let depth = if minor >= 2 {
            u32::from(r.word()?).max(1)
        } else {
            1
        };
        ensure!(
            depth <= 2048 && (1..=1 + w.max(h).max(depth).ilog2()).contains(&u32::from(count)),
            "invalid VTF mip or depth count"
        );
        let mut cursor = if minor >= 3 {
            r.take(3)?;
            let n = r.dword()? as usize;
            ensure!(n <= 4096 && header >= 80 + n * 8, "bad VTF resource count");
            r.take(8)?;
            let mut image = None;
            for _ in 0..n {
                let tag = r.dword()?;
                let offset = r.dword()? as usize;
                if tag & 0xffffff == 0x30 {
                    ensure!(
                        tag >> 24 == 0 && image.is_none(),
                        "invalid VTF image resource"
                    );
                    image = Some(offset);
                }
            }
            image.context("VTF lacks image resource")?
        } else {
            ensure!(minor < 2 || header >= 65, "VTF depth missing");
            let low = if lw == 0 || lh == 0 {
                0
            } else {
                size(low_format, lw as usize, lh as usize)?
            };
            header.checked_add(low).context("VTF thumbnail overflow")?
        };
        ensure!(
            (header..size_on_disk).contains(&cursor),
            "invalid VTF image offset"
        );
        let mut levels = [Level::default(); MAX_LEVELS];
        for i in (0..count).rev() {
            let w = (w >> i).max(1);
            let h = (h >> i).max(1);
            let depth = (depth >> i).max(1);
            let length = size(format, w as usize, h as usize)?;
            levels[i as usize] = Level {
                start: cursor,
                length,
                w,
                h,
                depth,
            };
            cursor = length
                .checked_mul(depth as usize)
                .and_then(|v| v.checked_mul(faces as usize))
                .and_then(|v| v.checked_mul(frames as usize))
                .and_then(|v| v.checked_add(cursor))
                .context("VTF image size overflow")?;
            ensure!(cursor <= size_on_disk, "truncated VTF mip {i}");
        }
        Ok(Self {
            data,
            levels,
            count,
            format,
            flags,
            frames,
            faces,
        })
    }

    /// The smallest mips are first. Keep the required prefix and check
    /// the trailing bytes with a fixed scratch buffer before exposing it.
    pub(crate) fn read_surface(
        mut stream: impl std::io::Read,
        size: usize,
        crc: u32,
        frame: u16,
        limit: u32,
    ) -> Result<Self> {
        // 80 byte fixed header and at most 4096 eight-byte resources.
        let n = size.min(80 + 4096 * 8);
        let mut bytes = vec![0; n];
        stream.read_exact(&mut bytes)?;
        let mut v = Self::header(bytes, size)?;
        let first = v.at_most(limit);
        let level = v.levels[usize::from(first)];
        let frame = frame.min(v.frames() - 1);
        let end = level.start
            + level.length * (1 + usize::from(frame) * usize::from(v.faces) * level.depth as usize);
        let stop = n.max(end);
        ensure!(stop <= size, "invalid texture prefix");
        v.data.resize(stop, 0);
        stream.read_exact(&mut v.data[n..])?;
        let mut sum = crc32fast::Hasher::new();
        sum.update(&v.data);
        let mut remaining = size - stop;
        let mut scratch = [0u8; 65536];
        while remaining > 0 {
            let count = remaining.min(scratch.len());
            stream.read_exact(&mut scratch[..count])?;
            sum.update(&scratch[..count]);
            remaining -= count;
        }
        ensure!(sum.finalize() == crc, "VTF CRC32 mismatch");
        v.into_surface(first, frame)
    }
    pub fn width(&self) -> u32 {
        self.levels[0].w
    }
    pub fn height(&self) -> u32 {
        self.levels[0].h
    }
    pub fn format(&self) -> u32 {
        self.format
    }
    pub fn block(&self) -> Option<Block> {
        block(self.format)
    }
    pub fn flags(&self) -> u32 {
        self.flags
    }
    pub fn frames(&self) -> u16 {
        self.frames
    }
    pub fn faces(&self) -> u8 {
        self.faces
    }
    pub fn levels(&self) -> u8 {
        self.count
    }
    pub fn at_most(&self, limit: u32) -> u8 {
        (0..self.count)
            .find(|&i| (self.width().max(self.height()) >> i).max(1) <= limit)
            .unwrap_or(self.count - 1)
    }
    /// Keep a single 2D frame, omitting unused large mips, thumbnails
    /// and other frames/faces. Level zero becomes the selected mip.
    /// The input has already been checked in full, including archive CRC.
    pub fn into_surface(mut self, start: u8, frame: u16) -> Result<Self> {
        ensure!(
            start < self.count && frame < self.frames,
            "invalid 2D surface selection"
        );
        let mut retained = [Level::default(); MAX_LEVELS];
        let mut cursor = 0;
        // The file stores small images first. Moving forward in that order
        // puts writes behind unread bytes even with multiple frames and faces.
        for i in (start..self.count).rev() {
            let l = self.levels[usize::from(i)];
            let src = l.start
                + l.length * (usize::from(frame) * usize::from(self.faces) * l.depth as usize);
            self.data.copy_within(src..src + l.length, cursor);
            retained[usize::from(i - start)] = Level {
                start: cursor,
                depth: 1,
                ..l
            };
            cursor += l.length;
        }
        self.data.truncate(cursor);
        self.data.shrink_to_fit();
        self.levels = retained;
        self.count -= start;
        self.frames = 1;
        self.faces = 1;
        Ok(self)
    }
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
    /// Conservative proof for a selected 2D surface. A zero first BC3
    /// endpoint with every selector zero is independent of interpolation
    /// and rounding differences between native BC and CPU decode.
    pub fn zero_alpha(&self) -> bool {
        self.frames == 1
            && self.faces == 1
            && self.levels[0].depth == 1
            && (0..self.count).all(|m| {
                self.mip(m).is_some_and(|image| match image.block() {
                    Some(Block::Bc3) => image
                        .bytes
                        .as_chunks::<16>()
                        .0
                        .iter()
                        .all(|b| b[0] == 0 && b[2..8] == [0; 6]),
                    Some(Block::Bc2) => image
                        .bytes
                        .as_chunks::<16>()
                        .0
                        .iter()
                        .all(|b| b[..8] == [0; 8]),
                    _ => false,
                })
            })
    }
    pub fn mip(&self, i: u8) -> Option<Image<'_>> {
        self.image(i, 0, 0, 0)
    }
    pub fn image(&self, i: u8, frame: u16, face: u8, z: u32) -> Option<Image<'_>> {
        let l = self.levels.get(i as usize)?;
        if frame >= self.frames || face >= self.faces || z >= l.depth {
            return None;
        }
        let index =
            (frame as usize * self.faces as usize + face as usize) * l.depth as usize + z as usize;
        let pos = l.start + l.length * index;
        Some(Image {
            width: l.w,
            height: l.h,
            format: self.format,
            bytes: self.data.get(pos..pos + l.length)?,
        })
    }
}

impl<'a> Image<'a> {
    pub fn bytes(self) -> &'a [u8] {
        self.bytes
    }
    pub fn width(self) -> u32 {
        self.width
    }
    pub fn height(self) -> u32 {
        self.height
    }
    pub fn block(self) -> Option<Block> {
        block(self.format)
    }
    pub fn row_bytes(self) -> usize {
        self.bytes.len()
            / if self.block().is_some() {
                self.height.div_ceil(4) as usize
            } else {
                self.height as usize
            }
    }
    pub fn rgba8(self) -> Result<Vec<u8>> {
        expand::rgba(self)
    }
}

impl crate::Assets {
    /// Decode requested 2D layers only, preserving stable sheet order.
    pub fn surfaces(
        &mut self,
        requests: &[(String, u16)],
        limit: u32,
        mut visit: impl FnMut(usize, Result<Vtf>) -> Result<()>,
    ) -> Result<()> {
        ensure!(
            requests.len() <= 4096
                && requests
                    .iter()
                    .map(|(path, _)| self.byte_len(path).unwrap_or_default() as u64)
                    .sum::<u64>()
                    <= 384 * 1024 * 1024,
            "texture batch budget"
        );
        let workers = if self.compressed_textures() { 6 } else { 0 };
        let mut order: Vec<usize> = (0..requests.len()).collect();
        if workers > 0 {
            order.sort_by_cached_key(|&i| std::cmp::Reverse(self.expansion_cost(&requests[i].0)));
        }
        let mut layers = Vec::with_capacity(order.len());
        self.ordered(
            &order,
            workers,
            |reader, &i| {
                let (path, frame) = &requests[i];
                reader.surface(path, *frame, limit)
            },
            |_, i, image| {
                layers.push((order[i], image));
                Ok(())
            },
        )?;
        layers.sort_unstable_by_key(|r| r.0);
        for (i, image) in layers {
            visit(i, image)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(minor: u8, w: u16, h: u16, format: u8, levels: u8) -> Vec<u8> {
        let mut b = vec![0; if minor >= 3 { 88 } else { 80 }];
        b[..4].copy_from_slice(b"VTF\0");
        b[4] = 7;
        b[8] = minor;
        b[12] = b.len() as u8;
        b[16..18].copy_from_slice(&w.to_le_bytes());
        b[18..20].copy_from_slice(&h.to_le_bytes());
        b[24] = 1;
        b[52] = format;
        b[56] = levels;
        b[57] = 13;
        if minor >= 3 {
            b[68] = 1;
            b[80] = 0x30;
            b[84] = 88;
        }
        b
    }

    #[test]
    fn streamed_prefix_matches_full_read_and_checks_discarded_tail() -> Result<()> {
        let mut b = file(4, 512, 512, 0, 4);
        for i in (0..4).rev() {
            for j in 0..(4 * (512 >> i) * (512 >> i)) {
                b.push((71 * j + i) as u8);
            }
        }
        let size = b.len();
        let crc = crc32fast::hash(&b);
        for cap in [2048, 512, 256, 64, 32] {
            let full = Vtf::parse(b.clone())?;
            let start = full.at_most(cap);
            let part = Vtf::read_surface(&b[..], size, crc, 0, cap)?;
            assert_eq!(part.levels(), full.levels() - start);
            for i in 0..part.levels() {
                assert_eq!(
                    part.mip(i).unwrap().bytes(),
                    full.mip(i + start).unwrap().bytes()
                );
            }
        }
        assert!(Vtf::read_surface(&b[..size - 1], size, crc, 0, 32).is_err());
        b[size - 1] ^= 1;
        assert!(Vtf::read_surface(&b[..], size, crc, 0, 32).is_err());
        Ok(())
    }

    #[test]
    fn empty_blocks_must_cover_every_mip() -> Result<()> {
        for format in [14, 15] {
            let mut data = file(4, 4, 4, format, 3);
            let mut block = [0; 16];
            if format == 15 {
                block[1] = 255;
            }
            data.extend(block.repeat(3));
            assert!(Vtf::parse(data.clone())?.zero_alpha());
            for mip in 0..3 {
                let mut visible = data.clone();
                visible[88 + mip * 16 + 2] = 1;
                assert!(!Vtf::parse(visible)?.zero_alpha());
            }
        }
        Ok(())
    }

    #[test]
    fn small_block_mips_with_transparency() -> Result<()> {
        let mut b = file(4, 4, 4, 13, 3);
        b.extend([0, 0xf8, 0, 0, 0, 0, 0, 0]);
        b.extend([0xe0, 7, 0, 0, 0, 0, 0, 0]);
        b.extend([0, 0, 0xff, 0xff, 0b11_10_01_00, 0, 0, 0]);
        let v = Vtf::parse(b)?;
        assert_eq!(v.at_most(2), 1);
        assert_eq!(v.mip(2).unwrap().rgba8()?, [255, 0, 0, 255]);
        assert_eq!(v.mip(1).unwrap().rgba8()?, [0, 255, 0, 255].repeat(4));
        let p = v.mip(0).unwrap().rgba8()?;
        assert_eq!(
            &p[..16],
            &[
                0, 0, 0, 255, 255, 255, 255, 255, 127, 127, 127, 255, 0, 0, 0, 0
            ]
        );
        assert!(v.mip(3).is_none());
        Ok(())
    }

    #[test]
    fn dxt3_and_dxt5_half_blocks_and_thumbnail() -> Result<()> {
        let mut b = file(2, 5, 3, 15, 1);
        b[61] = 4;
        b[62] = 4;
        b.extend([0; 8]);
        b.extend([
            255,
            0,
            0b01_010_000,
            0,
            0,
            0,
            0,
            0,
            0x1f,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
        b.extend([12, 90, 0, 0, 0, 0, 0, 0, 0, 0xf8, 0, 0, 0, 0, 0, 0]);
        let v = Vtf::parse(b.clone())?;
        let p = v.mip(0).unwrap().rgba8()?;
        assert_eq!(p.len(), 5 * 3 * 4);
        assert_eq!(&p[..12], &[0, 0, 255, 255, 0, 0, 255, 218, 0, 0, 255, 0]);
        assert_eq!(&p[16..20], &[255, 0, 0, 12]);
        b[52] = 14;
        b[88] = 0x1f;
        let p = Vtf::parse(b)?.mip(0).unwrap().rgba8()?;
        assert_eq!(p[3], 255);
        assert_eq!(p[7], 17);
        Ok(())
    }

    #[test]
    fn trimmed_frame_retains_each_selected_mip_in_order() -> Result<()> {
        let mut data = file(5, 8, 4, 0, 4);
        data[21] = 0x40;
        data[24] = 2;
        for i in (0..4).rev() {
            for layer in 0..12 {
                data.extend(vec![
                    layer + i * 12;
                    ((8 >> i) as usize).max(1)
                        * ((4 >> i) as usize).max(1)
                        * 4
                ]);
            }
        }
        for start in 0..4 {
            let v = Vtf::parse(data.clone())?.into_surface(start, 1)?;
            assert_eq!(v.levels(), 4 - start);
            assert_eq!((v.frames(), v.faces()), (1, 1));
            let mut retained = 0;
            for i in start..4 {
                let img = v.mip(i - start).context("missing level")?;
                assert_eq!(img.width(), (8u32 >> i).max(1));
                assert!(img.bytes().iter().all(|&b| b == 6 + i * 12));
                retained += img.bytes().len();
            }
            assert_eq!(v.byte_len(), retained);
            assert!(v.mip(4 - start).is_none());
        }
        assert!(Vtf::parse(data.clone())?.into_surface(4, 0).is_err());
        assert!(Vtf::parse(data)?.into_surface(0, 2).is_err());
        Ok(())
    }

    #[test]
    fn frame_face_indexing_and_hostile_headers() -> Result<()> {
        let mut b = file(5, 1, 1, 12, 1);
        b[21] = 0x40;
        b[24] = 2;
        for i in 0..12 {
            b.extend([33, 22, i, 44]);
        }
        let v = Vtf::parse(b.clone())?;
        assert_eq!(v.faces(), 6);
        assert_eq!(v.image(0, 1, 4, 0).unwrap().rgba8()?, [10, 22, 33, 44]);
        assert!(v.image(0, 2, 0, 0).is_none());
        for i in 0..b.len() {
            assert!(Vtf::parse(b[..i].to_vec()).is_err());
        }
        for offset in [4, 8, 12, 17, 19, 25, 52, 56, 64, 68, 80, 83, 84] {
            let mut bad = b.clone();
            bad[offset] = 255;
            assert!(Vtf::parse(bad).is_err(), "byte {offset}");
        }
        Ok(())
    }
}
