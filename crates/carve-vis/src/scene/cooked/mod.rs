//! CVMAPVIS v3. The canonical identity covers tagged uncompressed sections,
//! independent of zstd output or native struct layout. Only baked *lighting*
//! is pixel data. All material layers are virtual paths and frame numbers.
mod geometry;
mod library;
use super::*;
use anyhow::bail;
use carve_bsp::collision::{ContentIdentity, cooked::Source};
use sha2::{Digest, Sha256};
use std::path::Path;

const MAGIC: &[u8; 8] = b"CVMAPVIS";
pub const VERSION: u16 = 3;
const N: usize = 6;
const HEADER: usize = 48 + N * 8;
pub const MAX_FILE: usize = 256 << 20;
const UNPACKED: usize = 384 << 20;
const SECTION_LIMITS: [usize; N] = [4 << 20, 32 << 20, 64 << 20, 128 << 20, 112 << 20, 128 << 20];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    LocalCache,
    OriginalCc0(String),
    ClearedCommunity(String),
}
impl Provenance {
    pub fn rights(&self) -> Option<&str> {
        match self {
            Self::LocalCache => None,
            Self::OriginalCc0(s) | Self::ClearedCommunity(s) => Some(s),
        }
    }
    pub fn distributable(&self, claim: &str) -> bool {
        self.rights()
            .is_some_and(|s| s == claim && !s.trim().is_empty())
    }
    fn check(&self) -> Result<()> {
        if let Some(s) = self.rights() {
            ensure!(
                !s.trim().is_empty()
                    && s.len() <= carve_bsp::collision::cooked::MAX_RIGHTS
                    && !s.chars().any(char::is_control),
                "a rights statement is required"
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub source: Source,
    pub content: ContentIdentity,
    pub provenance: Provenance,
}
#[derive(Debug)]
pub struct Manifest {
    pub identity: Identity,
    pub sha256: [u8; 32],
    pub decoded: usize,
    pub stored: usize,
}

#[derive(Default)]
struct Writer(Vec<u8>);
impl Writer {
    fn byte(&mut self, v: u8) {
        self.0.push(v);
    }
    fn short(&mut self, v: u16) {
        self.0.extend(v.to_le_bytes());
    }
    fn word(&mut self, v: u32) {
        self.0.extend(v.to_le_bytes());
    }
    fn float(&mut self, v: f32) {
        self.word(v.to_bits())
    }
    fn floats<const K: usize>(&mut self, a: [f32; K]) {
        for n in a {
            self.float(n)
        }
    }
    fn vector(&mut self, v: Vec3) {
        self.floats(v.to_array())
    }
    fn string(&mut self, s: &str) -> Result<()> {
        self.short(u16::try_from(s.len())?);
        self.0.extend(s.as_bytes());
        Ok(())
    }
    fn batch(&mut self, b: Batch) {
        self.byte(b.pass as u8);
        self.short(b.primary);
        self.short(b.secondary);
    }
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .context("truncated visual section")?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const K: usize>(&mut self) -> Result<[u8; K]> {
        Ok(self.take(K)?.try_into()?)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn flag(&mut self) -> Result<bool> {
        let n = self.byte()?;
        ensure!(n <= 1, "invalid boolean");
        Ok(n != 0)
    }
    fn short(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn word(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn count(&mut self, max: usize) -> Result<usize> {
        let n = self.word()? as usize;
        ensure!(n <= max, "visual count exceeds {max}");
        Ok(n)
    }
    fn records(&mut self, max: usize, width: usize) -> Result<usize> {
        let n = self.count(max)?;
        ensure!(n <= self.0.len() / width, "truncated records");
        Ok(n)
    }
    fn float(&mut self) -> Result<f32> {
        let v = f32::from_bits(self.word()?);
        ensure!(v.is_finite(), "non-finite visual field");
        Ok(v)
    }
    fn floats<const K: usize>(&mut self) -> Result<[f32; K]> {
        let mut a = [0.; K];
        for v in &mut a {
            *v = self.float()?;
            ensure!(v.abs() <= 1e9, "extreme visual coordinate");
        }
        Ok(a)
    }
    fn vector(&mut self) -> Result<Vec3> {
        Ok(Vec3::from_array(self.floats()?))
    }
    fn string(&mut self) -> Result<String> {
        let n = usize::from(self.short()?);
        ensure!(n <= 1024, "oversized visual name");
        let s = std::str::from_utf8(self.take(n)?)?;
        ensure!(!s.chars().any(char::is_control), "invalid visual name");
        Ok(s.to_owned())
    }
    fn batch(&mut self, groups: usize) -> Result<Batch> {
        let pass = match self.byte()? {
            0 => Pass::Sky,
            1 => Pass::Mask,
            2 => Pass::Opaque,
            3 => Pass::Blend,
            4 => Pass::Add,
            _ => bail!("unknown render pass"),
        };
        let primary = self.short()?;
        let secondary = self.short()?;
        ensure!(
            usize::from(primary.max(secondary)) < groups,
            "bad sheet index"
        );
        Ok(Batch {
            pass,
            primary,
            secondary,
        })
    }
    fn finish(self) -> Result<()> {
        ensure!(self.0.is_empty(), "trailing bytes in visual data");
        Ok(())
    }
}

fn signature(version: u16) -> Sha256 {
    let mut h = Sha256::new();
    h.update(MAGIC);
    h.update(version.to_le_bytes());
    h
}
fn hash(h: &mut Sha256, i: usize, section: &[u8]) {
    h.update([i as u8]);
    h.update((section.len() as u32).to_le_bytes());
    h.update(section);
}
fn pack(sections: [Vec<u8>; N]) -> Result<Vec<u8>> {
    pack_version(sections, VERSION)
}
fn pack_version(sections: [Vec<u8>; N], version: u16) -> Result<Vec<u8>> {
    let mut digest = signature(version);
    let mut header = Writer::default();
    let mut data = vec![0; HEADER];
    let mut decoded = 0;
    for (i, s) in sections.into_iter().enumerate() {
        ensure!(s.len() <= SECTION_LIMITS[i], "visual section limit");
        decoded += s.len();
        ensure!(decoded <= UNPACKED, "visual decoded size");
        hash(&mut digest, i, &s);
        let chunk = zstd::bulk::compress(&s, 5)?;
        ensure!(
            data.len() + chunk.len() <= MAX_FILE,
            "visual compressed size"
        );
        header.word(s.len() as u32);
        header.word(chunk.len() as u32);
        data.extend(chunk);
    }
    data[..8].copy_from_slice(MAGIC);
    data[8..10].copy_from_slice(&version.to_le_bytes());
    data[10..12].copy_from_slice(&(N as u16).to_le_bytes());
    data[12..16].copy_from_slice(&(decoded as u32).to_le_bytes());
    data[16..48].copy_from_slice(&digest.finalize());
    data[48..HEADER].copy_from_slice(&header.0);
    Ok(data)
}
fn sections(scene: &Scene, id: &Identity) -> Result<[Vec<u8>; N]> {
    id.provenance.check()?;
    Ok([
        geometry::metadata(scene, id)?,
        library::write(&scene.library)?,
        scene.plan.visibility.cache_bytes(),
        geometry::vertices(&scene.vertices),
        geometry::plan(&scene.plan),
        scene.atlas.data.clone(),
    ])
}
pub fn encode(scene: &Scene, id: &Identity) -> Result<Vec<u8>> {
    pack(sections(scene, id)?)
}

pub fn open(path: &Path) -> Result<(Scene, Manifest)> {
    let file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    ensure!(
        (HEADER as u64..=MAX_FILE as u64).contains(&len),
        "visual cache length"
    );
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
    decode(&bytes)
}
pub fn decode(bytes: &[u8]) -> Result<(Scene, Manifest)> {
    ensure!(
        (HEADER..=MAX_FILE).contains(&bytes.len()),
        "visual file length"
    );
    let mut r = Reader(bytes);
    let magic = r.take(8)?;
    let version = r.short()?;
    // A standalone v2 pair may be the only copy of a published map.
    // Local pairs use a new source key and rebuild from the BSP.
    ensure!(
        magic == MAGIC && matches!(version, 2 | VERSION) && usize::from(r.short()?) == N,
        "bad CVMAPVIS header"
    );
    let decoded = r.count(UNPACKED)?;
    let sha256 = r.array::<32>()?;
    let mut sizes = [(0, 0); N];
    for (i, slot) in sizes.iter_mut().enumerate() {
        *slot = (r.count(SECTION_LIMITS[i])?, r.count(MAX_FILE)?);
    }
    ensure!(
        sizes.iter().map(|s| s.0).sum::<usize>() == decoded
            && sizes.iter().map(|s| s.1).sum::<usize>() == r.0.len(),
        "inconsistent CVMAPVIS directory"
    );
    let mut digest = signature(version);
    let mut decoder = zstd::bulk::Decompressor::new()?;
    decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(27))?;
    let mut expand = |i: usize| -> Result<Vec<u8>> {
        let (n, len) = sizes[i];
        let frame = r.take(len)?;
        ensure!(
            zstd::zstd_safe::find_frame_compressed_size(frame) == Ok(len),
            "invalid visual zstd frame"
        );
        let data = decoder.decompress(frame, n)?;
        ensure!(data.len() == n, "incorrect visual expansion");
        hash(&mut digest, i, &data);
        Ok(data)
    };
    let (meta, id) = geometry::read_metadata(&expand(0)?, version)?;
    let (library, images) = library::read(&expand(1)?)?;
    let visibility = Visibility::from_cache(&expand(2)?)?;
    let vertices = geometry::read_vertices(&expand(3)?, library.entries.len())?;
    let plan = geometry::read_plan(
        &expand(4)?,
        visibility,
        &vertices,
        &meta.placements,
        &library,
        version,
    )?;
    let pixels = expand(5)?;
    ensure!(
        pixels.len() == meta.width as usize * meta.height as usize * 4,
        "atlas length"
    );
    let vram = images
        + pixels.len() as u64
        + if meta.atmosphere.correction.is_some() {
            (LUT_EDGE.pow(3) * 4) as u64
        } else {
            32
        }
        + vertices.len() as u64 * 36
        + plan
            .pieces
            .iter()
            .map(|p| p.indices.len() as u64)
            .sum::<u64>()
            .max(plan.capacity() as u64)
            * 4
        + meta.placements.len() as u64 * 64
        + library.entries.len() as u64 * 96;
    ensure!(vram <= 768 << 20, "estimated VRAM exceeds 768 MiB");
    ensure!(
        <[u8; 32]>::from(digest.finalize()) == sha256,
        "visual cache digest mismatch"
    );
    let atlas = Atlas {
        width: meta.width,
        height: meta.height,
        charts: meta.charts,
        data: pixels,
        positions: vec![],
    };
    let scene = Scene {
        vertices,
        plan,
        library,
        atlas,
        sky: meta.sky,
        atmosphere: meta.atmosphere,
        moving: meta.moving,
        placements: meta.placements,
        counts: meta.counts,
    };
    Ok((
        scene,
        Manifest {
            identity: id,
            sha256,
            stored: bytes.len(),
            decoded,
        },
    ))
}

#[cfg(test)]
mod tests;
