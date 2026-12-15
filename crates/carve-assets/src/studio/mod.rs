//! Static studio model geometry. Decode the resident bind pose, first model
//! in each body part, LOD zero, and each placement's skin. Offsets in MDL
//! and VTX tables are *relative to the individual record*, not the header.
mod mesh;
#[cfg(test)]
mod tests;

use crate::{Assets, normalize, vmt::material_path};
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bounds, Vec3};
use std::ops::Range;

const MAX_VERTICES: usize = 65536;
const MAX_MATERIALS: usize = 1024;
const MAX_MESHES: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: [f32; 2],
}

#[derive(Debug)]
pub struct Mesh {
    pub vertices: Range<usize>,
    pub indices: Vec<u16>,
    pub bounds: Bounds,
    pub material: usize,
}

#[derive(Debug)]
pub struct Studio {
    pub vertices: Vec<Vertex>,
    pub meshes: Vec<Mesh>,
    pub materials: Vec<String>,
    pub adjusted_uv: usize,
    skin_refs: usize,
    skins: Vec<u16>,
}

impl Studio {
    pub fn material(&self, mesh: &Mesh, skin: i32) -> Option<&str> {
        let id = if self.skins.is_empty() {
            mesh.material
        } else {
            let family = usize::try_from(skin)
                .ok()
                .filter(|&s| s < self.skins.len() / self.skin_refs)
                .unwrap_or(0);
            if mesh.material >= self.skin_refs {
                return None;
            }
            usize::from(*self.skins.get(family * self.skin_refs + mesh.material)?)
        };
        self.materials.get(id).map(String::as_str)
    }
}

/// A checked suffix rather than an aligned pointer into an input buffer.
#[derive(Clone, Copy)]
struct Record<'a>(&'a [u8]);

impl<'a> Record<'a> {
    fn skip(self, n: usize) -> Result<Self> {
        Ok(Self(self.0.get(n..).context("studio record offset")?))
    }
    fn slice(self, n: usize) -> Result<&'a [u8]> {
        self.0.get(..n).context("short studio record")
    }
    fn word(self, i: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.skip(i)?.slice(2)?.try_into()?))
    }
    fn index(self, i: usize) -> Result<usize> {
        Ok(u32::from_le_bytes(self.skip(i)?.slice(4)?.try_into()?) as usize)
    }
    fn f32(self, i: usize) -> Result<f32> {
        let n = f32::from_bits(self.index(i)? as u32);
        ensure!(n.abs() <= 1e7, "invalid studio coordinate {n} at +{i}");
        Ok(n)
    }
    fn vec3(self, i: usize) -> Result<Vec3> {
        Ok(Vec3::new(self.f32(i)?, self.f32(i + 4)?, self.f32(i + 8)?))
    }
    fn name(self, i: usize) -> Result<&'a str> {
        let s = self.skip(self.index(i)?)?.0;
        let end = s
            .iter()
            .take(512)
            .position(|&b| b == 0)
            .context("unterminated studio name")?;
        Ok(std::str::from_utf8(&s[..end])?
            .trim()
            .trim_start_matches(['\\', '/']))
    }
    fn table(self, i: usize, stride: usize, limit: usize) -> Result<Table<'a>> {
        let n = self.index(i)?;
        ensure!(n <= limit, "excessive studio count {n} at {i}");
        let records = self.skip(self.index(i + 4)?)?;
        records.slice(n * stride)?;
        Ok(Table { records, n, stride })
    }
}
#[derive(Clone, Copy)]
struct Table<'a> {
    records: Record<'a>,
    n: usize,
    stride: usize,
}
impl<'a> Table<'a> {
    fn at(self, i: usize) -> Result<Record<'a>> {
        ensure!(i < self.n, "index outside studio table");
        self.records.skip(i * self.stride)
    }
}

fn vertex(v: Record<'_>, adjusted: &mut usize) -> Result<Vertex> {
    let pos = v.vec3(16)?;
    let normal = v.vec3(28)?;
    // Some exports have finite UVs in the billions. They have no
    // fractional bits left. Keep the wrap phase at zero and the sign
    // for clamped textures, without passing extreme values to the GPU.
    let mut uv = [0.; 2];
    for (i, u) in uv.iter_mut().enumerate() {
        let n = f32::from_bits(v.index(40 + 4 * i)? as u32);
        ensure!(n.is_finite(), "non-finite UV");
        *u = n.clamp(-8388608., 8388608.);
        *adjusted += usize::from(*u != n);
    }
    Ok(Vertex {
        position: pos,
        normal: normal.normalize_or(Vec3::Z),
        uv,
    })
}
fn vertices(d: Record<'_>, checksum: usize, adjusted: &mut usize) -> Result<Vec<Vertex>> {
    ensure!(
        d.slice(4)? == b"IDSV" && d.index(4)? == 4 && d.index(8)? == checksum,
        "incompatible VVD"
    );
    let lods = d.index(12)?;
    let n = d.index(16)?;
    ensure!(
        (1..=8).contains(&lods) && (1..=MAX_VERTICES).contains(&n),
        "VVD size"
    );
    let data = d.skip(d.index(56)?)?;
    data.slice(48 * n)?;
    let fixups = d.table(48, 12, MAX_VERTICES)?;
    let mut out = Vec::with_capacity(n);
    let mut append = |start: usize, len: usize| -> Result<()> {
        ensure!(
            start <= n && len <= n - start && len <= n - out.len(),
            "VVD fixup range"
        );
        for i in start..start + len {
            out.push(
                vertex(data.skip(48 * i)?, adjusted).with_context(|| format!("VVD vertex {i}"))?,
            );
        }
        Ok(())
    };
    if fixups.n == 0 {
        append(0, n)?;
    } else {
        for i in 0..fixups.n {
            let fix = fixups.at(i)?;
            ensure!(fix.index(0)? < lods, "VVD fixup LOD");
            append(fix.index(4)?, fix.index(8)?)?;
        }
    }
    ensure!(out.len() == n, "incomplete VVD fixups");
    Ok(out)
}

fn materials(m: Record<'_>, assets: &Assets) -> Result<Vec<String>> {
    let tex = m.table(204, 64, MAX_MATERIALS)?;
    let dirs = m.table(212, 4, 64)?;
    ensure!(tex.n * dirs.n <= 8192, "studio material search limit");
    let mut names = Vec::with_capacity(tex.n);
    for i in 0..tex.n {
        let name = tex.at(i)?.name(0)?;
        let mut candidate = None;
        for j in 0..dirs.n {
            let dir = m.name(m.index(216)? + 4 * j)?;
            let raw = if dir.is_empty() {
                name.into()
            } else {
                format!("{dir}/{name}")
            };
            if let Some(key) = material_path(&raw) {
                if assets.contains(&key) {
                    candidate = Some(key);
                    break;
                }
                candidate.get_or_insert(key);
            }
        }
        let direct = material_path(name);
        if direct.as_ref().is_some_and(|k| assets.contains(k))
            && candidate.as_ref().is_none_or(|k| !assets.contains(k))
        {
            candidate = direct.clone();
        }
        let path = candidate
            .or(direct)
            .context("invalid model material name")?;
        names.push(path[10..path.len() - 4].to_owned());
    }
    Ok(names)
}

fn decode(m: Record<'_>, v: Record<'_>, x: Record<'_>, assets: &Assets) -> Result<Studio> {
    let version = m.index(4)?;
    ensure!(
        m.slice(4)? == b"IDST" && (44..=49).contains(&version),
        "unsupported MDL {version}"
    );
    let m = Record(m.slice(m.index(76)?)?);
    let checksum = m.index(8)?;
    ensure!(
        x.index(0)? == 7 && x.index(16)? == checksum && x.index(12)? == 3,
        "incompatible VTX"
    );
    let mut adjusted_uv = 0;
    let vertices = vertices(v, checksum, &mut adjusted_uv)?;
    let materials = materials(m, assets)?;
    let skin_refs = m.index(220)?;
    let families = m.index(224)?;
    ensure!(skin_refs <= MAX_MATERIALS && families <= 1024, "skin count");
    let mut skins = vec![];
    for pair in m
        .skip(m.index(228)?)?
        .slice(skin_refs * families * 2)?
        .as_chunks::<2>()
        .0
    {
        let n = u16::from_le_bytes(*pair);
        ensure!(usize::from(n) < materials.len(), "invalid skin material");
        skins.push(n);
    }
    let meshes = mesh::read(
        m,
        x,
        &vertices,
        if skins.is_empty() {
            materials.len()
        } else {
            skin_refs
        },
        version >= 49,
    )?;
    Ok(Studio {
        vertices,
        meshes,
        materials,
        adjusted_uv,
        skin_refs,
        skins,
    })
}

impl Assets {
    pub fn studio(&mut self, model: &str) -> Result<Option<Studio>> {
        let name = normalize(model).context("invalid model path")?;
        let root = name.strip_suffix(".mdl").context("not a model name")?;
        let Some(m) = self.load(&name, 8 * 1024 * 1024)? else {
            return Ok(None);
        };
        let Some(v) = self.load(&format!("{root}.vvd"), 8 * 1024 * 1024)? else {
            return Ok(None);
        };
        for extension in ["dx90.vtx", "dx80.vtx", "sw.vtx", "vtx"] {
            if let Some(x) = self.load(&format!("{root}.{extension}"), 16 * 1024 * 1024)? {
                return decode(Record(&m), Record(&v), Record(&x), self).map(Some);
            }
        }
        Ok(None)
    }
}

impl Assets {
    /// Visit models in the request order. Three scoped readers overlap
    /// LZMA model expansion with material lookup and texture loading.
    /// Each worker owns at most one result. Unpacked maps stay serial.
    pub fn studios(
        &mut self,
        names: &[&str],
        mut visit: impl FnMut(&mut Self, usize, Result<Option<Studio>>) -> Result<()>,
    ) -> Result<()> {
        use std::{sync::mpsc, thread};
        let workers = if names.len() >= 8 && self.compressed_models() {
            thread::available_parallelism()
                .map_or(0, usize::from)
                .saturating_sub(1)
                .min(3)
        } else {
            0
        };
        if workers < 2 {
            for (index, name) in names.iter().enumerate() {
                let mesh = self.studio(name);
                visit(self, index, mesh)?;
            }
            return Ok(());
        }
        thread::scope(|scope| {
            let mut inputs = Vec::with_capacity(workers);
            for slot in 0..workers {
                let mut reader = self.fork();
                let (send, recv) = mpsc::sync_channel(0);
                inputs.push(recv);
                thread::Builder::new()
                    .name(format!("model-{slot}"))
                    .spawn_scoped(scope, move || {
                        for index in (slot..names.len()).step_by(workers) {
                            let result = reader.studio(names[index]);
                            let counts = std::mem::take(&mut reader.stats);
                            if send.send((counts, result)).is_err() {
                                break;
                            }
                        }
                    })?;
            }
            for index in 0..names.len() {
                let (counts, model) = inputs[index % workers]
                    .recv()
                    .context("model worker stopped")?;
                self.account(counts);
                visit(self, index, model)?;
            }
            Ok(())
        })
    }
}
