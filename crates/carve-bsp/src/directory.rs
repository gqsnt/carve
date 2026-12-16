use crate::records::{Row, Rows};
use anyhow::{Context, Result, ensure};
use lzma_rust2::LzmaReader;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

pub mod lump {
    pub const ENTITIES: usize = 0;
    pub const PLANES: usize = 1;
    pub const TEXDATA: usize = 2;
    pub const VERTICES: usize = 3;
    pub const VISIBILITY: usize = 4;
    pub const NODES: usize = 5;
    pub const TEXINFO: usize = 6;
    pub const FACES: usize = 7;
    pub const LIGHTING: usize = 8;
    pub const LEAVES: usize = 10;
    pub const EDGES: usize = 12;
    pub const SURFEDGES: usize = 13;
    pub const MODELS: usize = 14;
    pub const LEAF_FACES: usize = 16;
    pub const LEAF_BRUSHES: usize = 17;
    pub const BRUSHES: usize = 18;
    pub const BRUSH_SIDES: usize = 19;
    pub const DISP_INFO: usize = 26;
    pub const DISP_VERTS: usize = 33;
    pub const GAME: usize = 35;
    pub const PAK: usize = 40;
    pub const TEX_STRINGS: usize = 43;
    pub const TEX_TABLE: usize = 44;
    pub const DISP_TRIS: usize = 48;
    pub const LIGHTING_HDR: usize = 53;
    pub const FACES_HDR: usize = 58;
}

use lump::*;

const HEADER_BYTES: usize = 8 + 64 * 16 + 4;
const MIB: usize = 1024 * 1024;
const ASSET_ONLY: &[usize] = &[
    TEXDATA,
    TEXINFO,
    LIGHTING,
    34,
    PAK,
    TEX_STRINGS,
    TEX_TABLE,
    LIGHTING_HDR,
    55,
    56,
    57,
];

#[derive(Clone, Copy, Debug, Default)]
pub struct Lump {
    pub offset: u32,
    pub size: u32,
    pub version: u32,
    pub uncompressed_size: u32,
}

impl Lump {
    pub fn range(self) -> Range<u64> {
        let start = u64::from(self.offset);
        start..start + u64::from(self.size)
    }
}

#[derive(Debug)]
pub struct Header {
    pub version: u32,
    pub revision: u32,
    pub file_len: u64,
    pub lumps: [Lump; 64],
}

impl Header {
    pub fn checked(&self, id: usize) -> Result<Lump> {
        let lump = *self.lumps.get(id).context("invalid lump id")?;
        if lump.size > 0 {
            ensure!(
                lump.offset as usize >= HEADER_BYTES && lump.range().end <= self.file_len,
                "lump {id} outside file ({:?}, {} bytes)",
                lump.range(),
                self.file_len
            );
        }
        Ok(lump)
    }

    /// Only a client archive reader may salvage complete members from a
    /// truncated *last* lump. All ordinary lump reads stay strict.
    pub fn pak_prefix(&self) -> Result<Range<u64>> {
        let lump = self.lumps[PAK];
        if lump.size == 0 {
            return Ok(0..0);
        }
        let mut range = lump.range();
        ensure!(
            range.start >= HEADER_BYTES as u64 && range.start < self.file_len,
            "invalid pakfile start"
        );
        if range.end > self.file_len {
            ensure!(
                self.lumps
                    .iter()
                    .enumerate()
                    .all(|(i, l)| i == PAK || l.size == 0 || l.range().end <= range.start),
                "overlapping truncated pakfile"
            );
            range.end = self.file_len;
        }
        Ok(range)
    }

    pub fn compressed(&self) -> bool {
        self.lumps.iter().any(|l| l.uncompressed_size > 0)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ReadStats {
    /// Actual requested file bytes, including the header. Excludes kernel readahead.
    pub bytes: u64,
    pub mask: u64,
    /// Digest of the decoded, ordered gameplay records used by the last level load.
    pub gameplay_crc: u32,
    pub cache_bytes: u64,
    pub cache_hits: u32,
    pub cache_writes: u32,
    pub cache_errors: u32,
}

impl ReadStats {
    pub fn contains(self, id: usize) -> bool {
        id < 64 && self.mask & (1u64 << id) != 0
    }

    pub fn read_assets(self) -> bool {
        ASSET_ONLY.iter().any(|&i| self.contains(i))
    }
}

pub struct Bsp<R = File> {
    gameplay: sha2::Sha256,
    reader: R,
    header: Header,
    stats: ReadStats,
    cache: Option<std::path::PathBuf>,
}

impl Bsp {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        Self::new(File::open(path).with_context(|| path.display().to_string())?)
    }
}

impl<R: Read + Seek> Bsp<R> {
    pub fn new(mut reader: R) -> Result<Self> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        reader.rewind()?;
        let mut bytes = [0; HEADER_BYTES];
        reader
            .read_exact(&mut bytes)
            .context("truncated BSP header")?;
        let h = Row(&bytes);
        ensure!(&bytes[..4] == b"VBSP", "invalid VBSP signature");
        let version = h.u32(4);
        ensure!(
            matches!(version, 19 | 20),
            "unsupported BSP version {version}"
        );
        let lumps = std::array::from_fn(|i| {
            let at = 8 + 16 * i;
            Lump {
                offset: h.u32(at),
                size: h.u32(at + 4),
                version: h.u32(at + 8),
                uncompressed_size: h.u32(at + 12),
            }
        });
        let header = Header {
            version,
            revision: h.u32(HEADER_BYTES - 4),
            file_len,
            lumps,
        };
        Ok(Self {
            reader,
            gameplay: Default::default(),
            header,
            cache: None,
            stats: ReadStats {
                bytes: HEADER_BYTES as u64,
                ..ReadStats::default()
            },
        })
    }

    pub fn cache_gameplay(&mut self, dir: impl AsRef<Path>) {
        self.cache = Some(dir.as_ref().to_owned());
    }

    pub fn header(&self) -> &Header {
        &self.header
    }
    pub fn stats(&self) -> ReadStats {
        self.stats
    }

    /// The client uses this for optional visual data. Access the pakfile via
    /// Header::checked and a bounded seek reader instead of materializing it.
    pub fn read_lump(&mut self, id: usize) -> Result<Vec<u8>> {
        self.read(id, false)
    }

    fn read(&mut self, id: usize, gameplay: bool) -> Result<Vec<u8>> {
        ensure!(id != PAK, "use a streaming reader for the pakfile");
        let max = match id {
            LIGHTING | LIGHTING_HDR => 256 * MIB,
            VISIBILITY | GAME => 64 * MIB,
            ENTITIES | DISP_VERTS => 16 * MIB,
            _ => 8 * MIB,
        };
        let l = self.header.checked(id)?;
        if l.size == 0 {
            ensure!(l.uncompressed_size == 0, "missing compressed lump {id}");
            return Ok(Vec::new());
        }
        ensure!(
            l.size as usize <= max && l.uncompressed_size as usize <= max,
            "oversized lump {id}"
        );
        self.reader.seek(SeekFrom::Start(u64::from(l.offset)))?;
        let mut raw = vec![0; l.size as usize];
        self.reader.read_exact(&mut raw)?;
        self.stats.bytes += u64::from(l.size);
        self.stats.mask |= 1u64 << id;
        if l.uncompressed_size != 0 {
            return if gameplay && let Some(cache) = &self.cache {
                crate::cache::expand(cache, &raw, l.uncompressed_size, &mut self.stats)
            } else {
                decompress(&raw, l.uncompressed_size)
            }
            .with_context(|| format!("LZMA lump {id}"));
        }
        Ok(raw)
    }

    pub(crate) fn gameplay_digest(&self) -> [u8; 32] {
        use sha2::Digest;
        self.gameplay.clone().finalize().into()
    }
    pub(crate) fn begin_level(&mut self) {
        use sha2::Digest;
        self.gameplay = sha2::Sha256::new();
        self.gameplay.update(b"carve/gameplay/v1");
        self.gameplay.update(self.header.version.to_le_bytes());
        self.stats.gameplay_crc = 0;
    }

    pub(crate) fn game_lump(&mut self, id: usize) -> Result<Vec<u8>> {
        ensure!(
            matches!(
                id,
                ENTITIES
                    | PLANES
                    | VERTICES
                    | NODES
                    | FACES
                    | LEAVES
                    | EDGES
                    | SURFEDGES
                    | MODELS
                    | LEAF_BRUSHES
                    | BRUSHES
                    | BRUSH_SIDES
                    | DISP_INFO
                    | DISP_VERTS
                    | DISP_TRIS
            ),
            "non-gameplay lump {id}"
        );
        let s = self.header.checked(id)?;
        if s.size > 0 {
            let a = s.range();
            for &asset in ASSET_ONLY {
                let t = self.header.lumps[asset];
                let b = t.range();
                ensure!(
                    t.size == 0 || a.start >= b.end || a.end <= b.start,
                    "gameplay lump {id} overlaps asset lump {asset}"
                );
            }
        }
        let data = self.read(id, true)?;
        // Include boundaries and identifiers. Directory offsets and lengths alone
        // cannot detect a same-length edit to e.g. a teleport destination.
        let mut h = crc32fast::Hasher::new_with_initial(self.stats.gameplay_crc);
        h.update(&[id as u8]);
        h.update(&(data.len() as u32).to_le_bytes());
        h.update(&data);
        self.stats.gameplay_crc = h.finalize();
        use sha2::Digest;
        self.gameplay.update([id as u8]);
        self.gameplay
            .update(self.header.lumps[id].version.to_le_bytes());
        self.gameplay.update((data.len() as u32).to_le_bytes());
        self.gameplay.update(&data);
        Ok(data)
    }

    pub(crate) fn records(&mut self, id: usize, stride: usize) -> Result<Rows> {
        Rows::new(self.game_lump(id)?, stride).with_context(|| format!("lump {id}"))
    }
}

pub(crate) fn decompress(raw: &[u8], expected: u32) -> Result<Vec<u8>> {
    ensure!(
        raw.len() >= 17 && &raw[..4] == b"LZMA",
        "bad compression header"
    );
    let r = Row(raw);
    ensure!(r.u32(4) == expected, "conflicting uncompressed lengths");
    let n = r.u32(8) as usize;
    ensure!(n <= raw.len() - 17, "compressed data exceeds lump");
    let dict = r.u32(13);
    ensure!(dict <= 64 * MIB as u32, "oversized dictionary");
    let mut decoder =
        LzmaReader::new_with_props(&raw[17..17 + n], u64::from(expected), raw[12], dict, None)?;
    let mut out = vec![0; expected as usize];
    decoder.read_exact(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn fixture() -> Vec<u8> {
        let mut b = vec![0; HEADER_BYTES + 8];
        b[..4].copy_from_slice(b"VBSP");
        b[4] = 20;
        b[8..12].copy_from_slice(&(HEADER_BYTES as u32).to_le_bytes());
        b[12] = 8;
        b
    }

    #[test]
    fn digest_detects_edits_with_unchanged_directory() -> Result<()> {
        let mut b = fixture();
        let fingerprint = |bytes: &[u8]| -> Result<(u32, u32)> {
            let mut reader = Bsp::new(Cursor::new(bytes))?;
            reader.begin_level();
            reader.game_lump(ENTITIES)?;
            Ok((reader.header().directory_id(), reader.stats().gameplay_crc))
        };
        let (header, crc) = fingerprint(&b)?;
        b[HEADER_BYTES + 2] += 1;
        let (other, changed) = fingerprint(&b)?;
        assert_eq!(header, other);
        assert_ne!(crc, changed);
        Ok(())
    }

    #[test]
    fn rejects_bad_headers_and_aliases() -> Result<()> {
        let mut b = fixture();
        for n in 0..HEADER_BYTES {
            assert!(Bsp::new(Cursor::new(&b[..n])).is_err());
        }
        let pak = 8 + 16 * PAK;
        b.copy_within(8..24, pak);
        let mut bsp = Bsp::new(Cursor::new(b))?;
        assert!(bsp.game_lump(ENTITIES).is_err());
        assert_eq!(bsp.stats().mask, 0);
        assert!(bsp.read_lump(64).is_err());
        Ok(())
    }

    #[test]
    fn rejects_bad_compression_and_partial_reads() -> Result<()> {
        let mut b = fixture();
        b[20] = 8;
        assert!(Bsp::new(Cursor::new(&b))?.game_lump(ENTITIES).is_err());
        b[12] = 9;
        assert!(Bsp::new(Cursor::new(&b))?.game_lump(ENTITIES).is_err());
        Ok(())
    }
}
