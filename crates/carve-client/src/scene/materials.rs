use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use carve_assets::{
    Assets,
    vmt::{Alpha, Material, Shader, texture_path},
    vtf::{Block, Vtf},
};
use carve_bsp::Vec3;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dimensions {
    pub block: Option<Block>,
    pub width: u32,
    pub height: u32,
    pub mips: u8,
}

pub struct Layer {
    pub vtf: Vtf,
}

pub struct Sheets {
    pub dimensions: Dimensions,
    pub layers: Vec<Layer>,
}

#[derive(Default, Debug, Clone, Copy)]
struct ImageRef {
    sheet: u16,
    layer: u16,
    clamp: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pass {
    Sky,
    Mask,
    Opaque,
    Blend,
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Batch {
    pub pass: Pass,
    pub primary: u16,
    pub secondary: u16,
}

/// Indexed by the vertex material id. Sampling layers are local to the
/// two arrays bound by this batch. The CPU and GPU agree on 16-byte rows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Paint {
    pub tint: [f32; 4],
    pub params: [u32; 4],
    pub u: [f32; 4],
    pub v: [f32; 4],
    pub u2: [f32; 4],
    pub v2: [f32; 4],
}

#[derive(Clone, Copy)]
pub struct Surface {
    pub paint: Paint,
    pub batch: Batch,
    pub skip: bool,
}

#[derive(Default, Debug)]
pub struct Stats {
    pub materials: usize,
    pub vmt: usize,
    pub repaired: usize,
    pub unknown: usize,
    pub textures: usize,
    pub missing: usize,
    pub errors: usize,
    pub fallbacks: usize,
    pub bytes: usize,
    pub retained: usize,
    pub notes: Vec<String>,
}

impl Stats {
    pub fn note(&mut self, n: String) {
        if self.notes.len() < 16 {
            self.notes.push(n);
        }
    }
}

pub struct Library {
    pub groups: Vec<Sheets>,
    pub entries: Vec<Surface>,
    pub stats: Stats,
    requests: HashMap<(String, u16), u16>,
    fallback: Vec<[f32; 4]>,
    names: HashMap<String, u32>,
    limit: u32,
}

impl Library {
    pub fn new(limit: u32) -> Self {
        Self {
            groups: vec![Sheets {
                dimensions: Dimensions {
                    width: 1,
                    height: 1,
                    mips: 1,
                    block: None,
                },
                layers: vec![],
            }],
            entries: Vec::new(),
            stats: Stats::default(),
            requests: HashMap::new(),
            fallback: Vec::new(),
            names: HashMap::new(),
            limit,
        }
    }

    // Before finish(), batch slots refer to requests, with zero
    // reserved for the untextured layer. Budget before inflation.
    fn request(&mut self, a: &Assets, key: String, frame: u16) -> u16 {
        let id = (key, frame);
        if let Some(&v) = self.requests.get(&id) {
            return v;
        }
        let Some(n) = a.byte_len(&id.0) else {
            self.stats.missing += 1;
            self.stats.note(format!("missing {}", id.0));
            self.requests.insert(id, 0);
            return 0;
        };
        if n > 384 * 1024 * 1024 - self.stats.bytes || self.requests.len() >= 4096 {
            self.stats.errors += 1;
            self.stats
                .note(format!("texture budget reached for {}", id.0));
            return 0;
        }
        let index = (self.requests.len() + 1) as u16;
        self.stats.bytes += n;
        self.requests.insert(id, index);
        index
    }

    pub(super) fn finish(
        &mut self,
        assets: Option<&mut Assets>,
        plan: &mut super::Plan,
    ) -> Result<()> {
        let mut images = vec![ImageRef::default(); self.requests.len() + 1];
        if let Some(assets) = assets {
            // The request order stays stable regardless of hash seeds or
            // worker completion times. This also fixes array layer order.
            let mut list = self
                .requests
                .drain()
                .filter(|(_, id)| *id != 0)
                .collect::<Vec<_>>();
            list.sort_unstable_by_key(|(_, id)| *id);
            let (requests, ids): (Vec<_>, Vec<_>) = list.into_iter().unzip();
            assets.surfaces(&requests, self.limit, |i, result| {
                match result.and_then(|v| self.add(v)) {
                    Ok(image) => images[usize::from(ids[i])] = image,
                    Err(e) => {
                        self.stats.errors += 1;
                        self.stats.note(format!("{} • {e:#}", requests[i].0));
                    }
                }
                Ok(())
            })?;
        }
        let bind = |batch: &mut Batch| {
            let a = images[usize::from(batch.primary)];
            let b = images[usize::from(batch.secondary)];
            batch.primary = a.sheet;
            batch.secondary = b.sheet;
            (a, b)
        };
        for (entry, fallback) in self.entries.iter_mut().zip(self.fallback.drain(..)) {
            let (a, b) = bind(&mut entry.batch);
            entry.paint.params[0] = u32::from(a.layer);
            entry.paint.params[1] = u32::from(b.layer);
            entry.paint.params[2] |=
                u32::from(a.sheet != 0) | (u32::from(b.sheet != 0) << 1) | a.clamp;
            if a.sheet == 0 && !entry.skip {
                entry.paint.tint = fallback;
                self.stats.fallbacks += 1;
            }
        }
        for piece in &mut plan.pieces {
            bind(&mut piece.batch);
        }
        Ok(())
    }

    fn add(&mut self, vtf: Vtf) -> Result<ImageRef> {
        let image = vtf.mip(0).context("invalid base mip")?;
        ensure!(
            image.width().max(image.height()) <= 4096,
            "texture has no usable mip"
        );
        let block = image.block().filter(|b| {
            matches!(b, Block::Bc1 | Block::Bc2 | Block::Bc3)
                && image.width().is_multiple_of(4)
                && image.height().is_multiple_of(4)
        });
        let dimensions = Dimensions {
            width: image.width(),
            height: image.height(),
            mips: vtf.levels(),
            block,
        };
        let sheet = self
            .groups
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, s)| s.dimensions == dimensions && s.layers.len() < 256)
            .map(|(i, _)| i)
            .unwrap_or_else(|| {
                self.groups.push(Sheets {
                    dimensions,
                    layers: vec![],
                });
                self.groups.len() - 1
            });
        let layers = &mut self.groups[sheet].layers;
        let reference = ImageRef {
            sheet: sheet as u16,
            layer: layers.len() as u16,
            clamp: vtf.flags() & 12,
        };
        self.stats.retained += vtf.byte_len();
        layers.push(Layer { vtf });
        self.stats.textures += 1;
        Ok(reference)
    }

    pub fn resolve(
        &mut self,
        assets: Option<&mut Assets>,
        name: &str,
        reflectivity: Vec3,
    ) -> Result<u32> {
        if let Some(id) = self.names.get(name) {
            return Ok(*id);
        }
        ensure!(self.entries.len() < 65536, "too many render materials");
        let mut mat = Material::default();
        let mut a = 0;
        let mut b = 0;
        self.stats.materials += 1;
        let textured = assets.is_some();
        if let Some(assets) = assets {
            match assets.material(name) {
                Ok(Some(m)) => {
                    self.stats.vmt += 1;
                    self.stats.repaired += usize::from(m.implicit_close || m.repaired);
                    mat = m;
                }
                Ok(None) => {
                    self.stats.unknown += 1;
                }
                Err(e) => {
                    self.stats.errors += 1;
                    self.stats.note(format!("{name} • {e:#}"));
                }
            }
            if !mat.no_draw {
                let base = mat
                    .base
                    .clone()
                    .or_else(|| texture_path(name).filter(|k| assets.contains(k)));
                if let Some(key) = base {
                    a = self.request(assets, key, mat.frame);
                }
                if let Some(key) = &mat.second {
                    b = self.request(assets, key.clone(), mat.frame);
                }
            }
        }
        let water = mat.shader == Shader::Water
            || (!textured && (name.starts_with("water/") || name.contains("/dev_water")));
        let glass = mat.shader == Shader::Glass
            || (!textured && (name.contains("glass/") || name.contains("/glass")));
        let mut alpha = mat.alpha;
        if water || glass {
            alpha = Alpha::Blend;
        }
        let pass = match alpha {
            Alpha::Opaque | Alpha::Cutout => Pass::Opaque,
            Alpha::Blend => Pass::Blend,
            Alpha::Add => Pass::Add,
        };
        let unlit = matches!(mat.shader, Shader::Unlit | Shader::Sky);
        let mut tint = mat.tint;
        if water {
            tint[3] *= 0.72;
        }
        let mut fallback = tint;
        if !mat.no_draw {
            let base = reflectivity.clamp(Vec3::splat(0.004), Vec3::splat(1.));
            // Use authored reflectivity to keep route markings distinct
            // even without installed art. Give black materials a soft floor.
            let c = if water {
                mat.fog_color
                    .map(Vec3::from_array)
                    .unwrap_or(Vec3::new(0.035, 0.27, 0.35))
            } else if glass {
                Vec3::new(0.38, 0.66, 0.79)
            } else if name == "tools/toolsblack" {
                Vec3::splat(0.006)
            } else {
                base * 0.86 + Vec3::new(0.038, 0.048, 0.064)
            };
            for i in 0..3 {
                fallback[i] *= c[i];
            }
        }
        if glass && !water {
            fallback[3] *= 0.34;
        }
        self.fallback.push(fallback);
        let flags = u32::from(alpha == Alpha::Cutout) << 4
            | u32::from(unlit) << 5
            | u32::from(water) << 6
            | u32::from(mat.self_illum) << 7
            | u32::from(mat.no_fog) << 8
            | u32::from(alpha == Alpha::Blend || alpha == Alpha::Add) << 9;
        let row = |[a, b, c]: [f32; 3]| [a, b, c, 0.];
        let paint = Paint {
            tint,
            params: [0, 0, flags, mat.cutoff.to_bits()],
            u: row(mat.transform.0[0]),
            v: row(mat.transform.0[1]),
            u2: row(mat.second_transform.0[0]),
            v2: row(mat.second_transform.0[1]),
        };
        let surface = Surface {
            batch: Batch {
                primary: a,
                secondary: b,
                pass,
            },
            paint,
            skip: mat.no_draw,
        };
        let id = self.entries.len() as u32;
        self.entries.push(surface);
        self.names.insert(name.to_owned(), id);
        Ok(id)
    }
}
