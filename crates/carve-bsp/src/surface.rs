//! Optional client data. These reads are never part of a collision load.
use crate::{Bsp, Face, Vec3, lump::*, records::Rows};
use anyhow::{Context, Result, ensure};
use glam::Vec4;
use std::io::{Read, Seek};

pub const LIGHT: u32 = 0x1;
pub const SKY_2D: u32 = 0x2;
pub const SKY: u32 = 0x4;
pub const WARP: u32 = 0x8;
pub const TRANS: u32 = 0x10;
pub const HIDDEN: u32 = 0x40 | 0x80 | 0x100 | 0x200;
pub const NO_LIGHT: u32 = 0x400;
pub const BUMP: u32 = 0x800;

pub struct Texture {
    pub name: Box<str>,
    pub reflectivity: Vec3,
    pub size: [u32; 2],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TexInfo {
    pub texture: usize,
    pub flags: u32,
    pub mapping: [Vec4; 2],
    pub lighting: [Vec4; 2],
}

impl TexInfo {
    pub fn uv(self, p: Vec3, texture: &Texture) -> [f32; 2] {
        let p = p.extend(1.);
        std::array::from_fn(|i| self.mapping[i].dot(p) / texture.size[i].max(1) as f32)
    }
    /// Luxel coordinates relative to the face's first sample. Roundoff on
    /// adjacent faces must never bleed through an atlas boundary.
    pub fn luxel(self, p: Vec3, face: &Face) -> [f32; 2] {
        let p = p.extend(1.);
        std::array::from_fn(|i| {
            (self.lighting[i].dot(p) - face.light_min[i] as f32)
                .clamp(0., face.light_size[i].max(0) as f32)
        })
    }
}

pub struct Surfaces {
    pub textures: Vec<Texture>,
    pub info: Vec<TexInfo>,
    normals: Vec<Vec3>,
}

impl Surfaces {
    pub fn get(&self, face: &Face) -> Option<(&TexInfo, &Texture)> {
        let axes = self.info.get(face.texinfo as usize)?;
        Some((axes, self.textures.get(axes.texture)?))
    }
    pub fn normal(&self, face: &Face) -> Option<Vec3> {
        let n = *self.normals.get(usize::from(face.plane))?;
        Some(if face.back { -n } else { n })
    }
}

pub struct Lighting {
    bytes: Vec<u8>,
    pub hdr: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Samples<'a> {
    pub width: usize,
    pub height: usize,
    pub rgb_exp: &'a [[u8; 4]],
}

impl Lighting {
    /// First style, base light sample. Extra bump and switchable styles
    /// follow this image and have their own source-specific interpretation.
    pub fn samples(&self, face: &Face) -> Option<Samples<'_>> {
        let [w, h] = face.light_size;
        if !(0..=1024).contains(&w) || !(0..=1024).contains(&h) {
            return None;
        }
        let (width, height) = (w as usize + 1, h as usize + 1);
        let start = usize::try_from(face.light_offset).ok()?;
        if !start.is_multiple_of(4) {
            return None;
        }
        let count = width * height * 4;
        let rgb_exp = self.bytes.get(start..)?.get(..count)?.as_chunks::<4>().0;
        Some(Samples {
            width,
            height,
            rgb_exp,
        })
    }
    pub fn bytes(&self) -> usize {
        self.bytes.len()
    }
}

pub fn linear([r, g, b, e]: [u8; 4]) -> Vec3 {
    // ColorRGBExp32 is c * 2^exponent / 255. Values over 16 would saturate
    // this renderer and can arise from corrupt files.
    let exp = i32::from(e as i8).clamp(-126, 16);
    let scale = f32::from_bits(((exp + 127) as u32) << 23) * (1. / 255.);
    (Vec3::new(f32::from(r), f32::from(g), f32::from(b)) * scale).min(Vec3::splat(16.))
}

impl<R: Read + Seek> Bsp<R> {
    pub fn surfaces(&mut self) -> Result<Surfaces> {
        let strings = self.read_lump(TEX_STRINGS)?;
        let names = Rows::new(self.read_lump(TEX_TABLE)?, 4)?;
        let raw = Rows::new(self.read_lump(TEXDATA)?, 32)?;
        ensure!(raw.len() <= 65_536, "too many textures");
        let mut textures = Vec::with_capacity(raw.len());
        let mut chars = 0;
        for r in raw.iter() {
            let index = names.get(r.u32(12) as usize)?.u32(0) as usize;
            let name = strings.get(index..).context("texture name outside table")?;
            let end = name
                .iter()
                .take(1025)
                .position(|&n| n == 0)
                .context("invalid texture name")?;
            chars += end;
            ensure!(chars <= 8 * 1024 * 1024, "texture names exceed budget");
            let name = String::from_utf8_lossy(&name[..end])
                .replace('\\', "/")
                .to_ascii_lowercase()
                .into_boxed_str();
            let reflectivity = r.vec3(0);
            let size = [r.u32(16), r.u32(20)];
            ensure!(
                reflectivity.is_finite() && size.iter().all(|n| *n <= 65536),
                "invalid material dimensions or reflectivity"
            );
            textures.push(Texture {
                name,
                reflectivity,
                size,
            });
        }
        let raw = Rows::new(self.read_lump(TEXINFO)?, 72)?;
        let mut info = Vec::with_capacity(raw.len());
        for r in raw.iter() {
            let v = |index| r.vec3(index).extend(r.float(index + 12));
            let axes = TexInfo {
                texture: r.u32(68) as usize,
                flags: r.u32(64),
                mapping: [v(0), v(16)],
                lighting: [v(32), v(48)],
            };
            ensure!(
                axes.mapping
                    .iter()
                    .chain(axes.lighting.iter())
                    .all(|v| v.is_finite() && v.abs().max_element() <= 1e9),
                "invalid surface mapping"
            );
            info.push(axes);
        }
        let normals = self
            .records(PLANES, 20)?
            .iter()
            .map(|r| r.vec3(0))
            .collect::<Vec<_>>();
        ensure!(
            normals
                .iter()
                .all(|n| n.is_finite() && n.abs().max_element() <= 2.),
            "invalid surface plane"
        );
        Ok(Surfaces {
            textures,
            info,
            normals,
        })
    }
    pub fn lighting(&mut self, prefer_hdr: bool) -> Result<Lighting> {
        let lumps = &self.header().lumps;
        let hdr = (prefer_hdr || lumps[LIGHTING].size == 0) && lumps[LIGHTING_HDR].size != 0;
        let bytes = self.read_lump(if hdr { LIGHTING_HDR } else { LIGHTING })?;
        ensure!(bytes.len().is_multiple_of(4), "incomplete light sample");
        Ok(Lighting { bytes, hdr })
    }
}
