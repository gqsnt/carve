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
    pub path: String,
    pub frame: u16,
    pub vtf: Option<Vtf>,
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
    transparent: bool,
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

impl Batch {
    /// A zero slot is unused by this material. Both dynamic sheets can be
    /// chosen by later pieces in the draw, until two actual reads conflict.
    pub(super) fn join(&mut self, other: Self) -> bool {
        if self.pass != other.pass {
            return false;
        }
        let conflict = |a, b| a != 0 && b != 0 && a != b;
        if conflict(self.primary, other.primary) || conflict(self.secondary, other.secondary) {
            return false;
        }
        self.primary = self.primary.max(other.primary);
        self.secondary = self.secondary.max(other.secondary);
        true
    }
}

/// Indexed by the vertex material id. Sampling layers are local to the
/// selected arrays. The upper half of the base layer identifies a fixed
/// translucent binding. The CPU and GPU agree on 16-byte rows.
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

/// Eight fixed views plus a spill sheet, detail and lightmap all fit
/// WebGPU's base limits. No nonuniform binding array feature is needed.
pub const BLEND_SHEETS: usize = 8;
pub(super) const NO_CULL: u32 = 1 << 11;
pub(super) const BENEATH: u32 = 1 << 18;

// Single-pass approximation for refractive glass. Never sample its
// distortion texture as diffuse color, even while streaming.
fn glass_tint(mat: &Material) -> [f32; 4] {
    let [r, g, b] = mat.refract_tint.unwrap_or([0.78, 0.86, 0.92]);
    let amount = mat.refract_amount.unwrap_or(0.1);
    let alpha = ((0.2 + 0.4 * amount) * mat.tint[3]).clamp(0.18, 0.32);
    [r, g, b, alpha]
}

// A representative 448-unit path through water, since the single-pass
// renderer has no refracted scene depth. Fog is in-scattered light.
fn water_tint(mat: &Material) -> [f32; 4] {
    let path = 448. / mat.fog_end.unwrap_or(768.);
    let opacity = (1. - (-path).exp()).clamp(0.06, 0.55);
    let fog = mat.fog_color.unwrap_or([0.035, 0.27, 0.35]);
    let refract = mat.refract_tint.unwrap_or([1.; 3]);
    let mut tint = mat.tint;
    for i in 0..3 {
        tint[i] *= fog[i] * refract[i].min(1.);
    }
    tint[3] *= opacity;
    tint
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Semantic {
    Ramp,
    Trim,
    Concrete,
    Metal,
    Wood,
    Glass,
    Water,
    Sky,
    Booster,
    Clip,
}
impl Semantic {
    pub const ALL: [Self; 10] = [
        Self::Ramp,
        Self::Trim,
        Self::Concrete,
        Self::Metal,
        Self::Wood,
        Self::Glass,
        Self::Water,
        Self::Sky,
        Self::Booster,
        Self::Clip,
    ];
    fn classify(key: &str, water: bool, glass: bool) -> Self {
        let name = key.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|k| name.contains(k));
        if name.starts_with("skybox/") {
            Self::Sky
        } else if water || has(&["water/", "dev_water"]) {
            Self::Water
        } else if glass || has(&["glass", "window"]) {
            Self::Glass
        } else if has(&["boost", "speedup", "accelerat", "launch", "push"]) {
            Self::Booster
        } else if has(&["clip", "invisible"]) {
            Self::Clip
        } else if has(&["ramp", "surf_", "surf/", "slope"]) {
            Self::Ramp
        } else if has(&["trim", "border", "edge", "stripe", "light", "glow", "neon"]) {
            Self::Trim
        } else if has(&["wood", "plank", "timber", "tree"]) {
            Self::Wood
        } else if has(&["metal", "iron", "steel", "chrome", "alum", "prop"]) {
            Self::Metal
        } else {
            Self::Concrete
        }
    }
}
pub struct MaterialRef {
    pub path: String,
    pub semantic: Semantic,
}

pub struct Library {
    pub blend_sheets: [u16; BLEND_SHEETS],
    pub groups: Vec<Sheets>,
    pub entries: Vec<Surface>,
    pub stats: Stats,
    requests: HashMap<(String, u16), u16>,
    pub fallback: Vec<[f32; 4]>,
    pub references: Vec<MaterialRef>,
    names: HashMap<String, u32>,
    entity_variants: HashMap<(u32, u8, [u8; 3], bool), u32>,
    pub limit: u32,
}

impl Library {
    pub fn new(limit: u32) -> Self {
        Self {
            blend_sheets: [0; BLEND_SHEETS],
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
            references: Vec::new(),
            names: HashMap::new(),
            entity_variants: HashMap::new(),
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
                match result.and_then(|v| self.add(v, requests[i].clone())) {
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
        for (entry, fallback) in self.entries.iter_mut().zip(self.fallback.iter().copied()) {
            let (a, b) = bind(&mut entry.batch);
            entry.paint.params[0] = u32::from(a.layer);
            entry.paint.params[1] = u32::from(b.layer);
            entry.paint.params[2] |=
                u32::from(a.sheet != 0) | (u32::from(b.sheet != 0) << 1) | a.clamp;
            if entry.batch.pass >= Pass::Blend
                && entry.paint.params[2] & (1 << 9) != 0
                && a.transparent
                && b.sheet == 0
                && entry.paint.params[2] & 64 == 0
            {
                entry.skip = true;
            }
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

    /// Compute the small set of common primary sheets after the stable
    /// scene sort. Keep each piece at its exact place in the alpha order.
    /// Slot zero still samples the normal per-draw texture, so an arbitrary
    /// number of rarer sheets needs no resizing or re-encoding.
    pub(super) fn group_blends(&mut self, plan: &mut super::Plan) {
        let mut counts = vec![0usize; self.groups.len()];
        for p in &plan.pieces {
            if p.batch.pass >= Pass::Blend {
                counts[usize::from(p.batch.primary)] += 1;
            }
        }
        let mut rank = (1..counts.len())
            .filter(|&i| counts[i] > 0)
            .collect::<Vec<_>>();
        rank.sort_unstable_by_key(|&i| (std::cmp::Reverse(counts[i]), i));
        let mut slots = vec![0u32; counts.len()];
        for (i, sheet) in rank.into_iter().take(BLEND_SHEETS).enumerate() {
            self.blend_sheets[i] = sheet as u16;
            slots[sheet] = i as u32 + 1;
        }
        for m in &mut self.entries {
            if m.batch.pass >= Pass::Blend {
                m.paint.params[0] |= slots[usize::from(m.batch.primary)] << 16;
                m.paint.params[2] |= u32::from(m.batch.pass == Pass::Add) << 10;
            }
        }
        for p in &mut plan.pieces {
            if p.batch.pass >= Pass::Blend {
                if slots[usize::from(p.batch.primary)] != 0 {
                    p.batch.primary = 0;
                }
                p.batch.pass = Pass::Blend;
            }
        }
    }

    fn add(&mut self, vtf: Vtf, (path, frame): (String, u16)) -> Result<ImageRef> {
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
            transparent: vtf.zero_alpha(),
        };
        self.stats.retained += vtf.byte_len();
        layers.push(Layer {
            path,
            frame,
            vtf: Some(vtf),
        });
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
                let base = mat.base.clone().or_else(|| {
                    if matches!(mat.shader, Shader::Glass | Shader::Water) {
                        return None;
                    }
                    texture_path(name).filter(|k| assets.contains(k))
                });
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
        let tint = if water {
            water_tint(&mat)
        } else if glass {
            glass_tint(&mat)
        } else {
            mat.tint
        };
        let mut fallback = tint;
        if !mat.no_draw {
            let base = reflectivity.clamp(Vec3::splat(0.004), Vec3::splat(1.));
            // Use authored reflectivity to keep route markings distinct
            // even without installed art. Give black materials a soft floor.
            let c = if water || glass {
                Vec3::ONE
            } else if name == "tools/toolsblack" {
                Vec3::splat(0.006)
            } else {
                base * 0.86 + Vec3::new(0.038, 0.048, 0.064)
            };
            for i in 0..3 {
                fallback[i] *= c[i];
            }
        }
        let semantic = Semantic::classify(name, water, glass);
        self.references.push(MaterialRef {
            path: name.to_owned(),
            semantic,
        });
        self.fallback.push(fallback);
        let flags = (semantic as u32) << 12
            | u32::from(alpha == Alpha::Cutout) << 4
            | u32::from(unlit) << 5
            | u32::from(water) << 6
            | u32::from(mat.self_illum) << 7
            | u32::from(mat.no_fog) << 8
            | u32::from(alpha == Alpha::Blend || alpha == Alpha::Add) << 9
            | if mat.double_sided { NO_CULL } else { 0 }
            | if water && !mat.above_water {
                BENEATH
            } else {
                0
            };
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

    pub fn resolve_entity_blend(
        &mut self,
        base: u32,
        alpha: u8,
        color: [u8; 3],
        additive: bool,
    ) -> Result<u32> {
        let key = (base, alpha, color, additive);
        if let Some(&id) = self.entity_variants.get(&key) {
            return Ok(id);
        }
        ensure!(self.entries.len() < 65536, "too many render materials");
        let scale = f32::from(alpha) / 255.;
        let mut surface = self.entries[base as usize];
        let mut fallback = self.fallback[base as usize];
        let reference = &self.references[base as usize];
        for i in 0..3 {
            let c = (f32::from(color[i]) / 255.).powf(2.2);
            surface.paint.tint[i] *= c;
            fallback[i] *= c;
        }
        surface.paint.tint[3] *= scale;
        fallback[3] *= scale;
        surface.batch.pass = if additive || surface.batch.pass == Pass::Add {
            Pass::Add
        } else if alpha < 255 {
            Pass::Blend
        } else {
            surface.batch.pass
        };
        let id = self.entries.len() as u32;
        self.references.push(MaterialRef {
            path: reference.path.clone(),
            semantic: reference.semantic,
        });
        self.fallback.push(fallback);
        self.entries.push(surface);
        self.entity_variants.insert(key, id);
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{
        Plan,
        plan::{Members, Piece},
    };
    use carve_bsp::Bsp;
    #[test]
    fn fallback_names_are_case_insensitive_and_keep_material_precedence() {
        use Semantic::*;
        let fixtures = [
            ("sUrF_rAMP/neon", Ramp),
            ("edge/light", Trim),
            ("plain", Concrete),
            ("pipe/STEEL", Metal),
            ("plank/metal", Wood),
            ("window/push", Glass),
            ("DEV_WATER/glass", Water),
            ("SKYBOX/water/blue", Sky),
            ("speedup/clip", Booster),
            ("Invisible/ramp", Clip),
        ];
        for ((key, expected), id) in fixtures.into_iter().zip(Semantic::ALL) {
            assert_eq!(expected, id);
            assert_eq!(Semantic::classify(key, false, false), expected, "{key}");
        }
        assert_eq!(Semantic::classify("metal", true, true), Water);
        assert_eq!(Semantic::classify("ramp", false, true), Glass);
        assert_eq!(Semantic::classify("skybox/blue", true, false), Sky);
    }

    #[test]
    fn refract_skips_same_named_normal_texture_and_transition_keeps_both_uvs() -> Result<()> {
        use carve_assets::test_support::{archive, rgba};
        let pixels = rgba(&[[200, 36, 255, 255]; 16], 4);
        let (mut assets, file) = archive(&[
            (
                "materials/check.vmt",
                br#"Refract { "$normalmap" "check" "$dudvmap" "check" }"#,
            ),
            ("materials/check.vtf", &pixels),
            (
                "materials/glaze.vmt",
                br#"Refract { "$refracttint" "[.4 .6 .8]" "$refractamount" ".3" "$alpha" ".8" }"#,
            ),
            ("materials/rock.vtf", &pixels),
            ("materials/grass.vtf", &pixels),
            (
                "materials/path.vmt",
                br#"WorldVertexTransition {
                "$basetexture" "rock" "$basetexture2" "grass"
                "$basetexturetransform" "center 0 0 scale 1 2"
                "$basetexturetransform2" "center 0 0 scale 3 4 translate .25 .5" }"#,
            ),
        ])?;
        let mut header = vec![0; 1036];
        header[..4].copy_from_slice(b"VBSP");
        header[4] = 20;
        let mut plan = Plan::new(Bsp::new(std::io::Cursor::new(header))?.visibility(0, 0)?);
        let mut library = Library::new(512);
        for name in ["check", "glaze", "path"] {
            library.resolve(Some(&mut assets), name, Vec3::ONE)?;
        }
        library.finish(Some(&mut assets), &mut plan)?;
        drop(assets);
        std::fs::remove_file(file)?;
        let glass = library.entries[0];
        assert_eq!(glass.batch.pass, Pass::Blend);
        assert_eq!(glass.batch.primary, 0);
        assert_eq!(glass.paint.params[2] & 1, 0);
        assert_eq!(&glass.paint.tint[..3], &[0.78, 0.86, 0.92]);
        assert!((0.18..=0.32).contains(&glass.paint.tint[3]));
        let tint = library.entries[1].paint.tint;
        assert_eq!(tint[..3], [0.4, 0.6, 0.8]);
        assert!((tint[3] - 0.256).abs() < 1e-6);
        assert_eq!(library.stats.textures, 2);
        let p = library.entries[2].paint;
        assert_eq!(p.params[2] & 3, 3);
        assert_ne!(p.params[0], p.params[1]);
        assert_eq!(p.u, [1., 0., 0., 0.]);
        assert_eq!(p.v, [0., 2., 0., 0.]);
        assert_eq!(p.u2, [3., 0., 0.25, 0.]);
        assert_eq!(p.v2, [0., 4., 0.5, 0.]);
        for (alpha, packed) in [(0., 0), (0.5, 64), (1., 127)] {
            assert_eq!(
                super::super::normal_bytes(Vec3::Z, alpha),
                [0, 0, 127, packed]
            );
        }
        Ok(())
    }

    #[test]
    fn water_path_tracks_clarity_and_tint() {
        let mut m = Material {
            fog_color: Some([0.2, 0.6, 1.]),
            refract_tint: Some([0.9; 3]),
            fog_end: Some(3500.),
            ..Default::default()
        };
        let clear = water_tint(&m);
        m.fog_end = Some(600.);
        let dark = water_tint(&m);
        assert!(clear[0] < clear[1] && clear[2] == 0.9);
        assert!((0.11..0.13).contains(&clear[3]) && (0.51..0.54).contains(&dark[3]));
    }
    #[test]
    fn only_sampled_dynamic_sheets_constrain_a_batch() {
        let batch = |primary, secondary| Batch {
            pass: Pass::Blend,
            primary,
            secondary,
        };
        let mut b = batch(0, 0);
        assert!(b.join(batch(0, 2)));
        assert!(b.join(batch(7, 0)));
        assert!(b.join(batch(0, 0)));
        assert_eq!(b, batch(7, 2));
        for other in [
            batch(7, 1),
            batch(6, 2),
            Batch {
                pass: Pass::Opaque,
                ..b
            },
        ] {
            assert!(!b.join(other));
            assert_eq!(b, batch(7, 2));
        }
    }

    #[test]
    fn alpha_order_is_stable_across_bank_overflow_and_additive_materials() -> Result<()> {
        let mut header = vec![0; 1036];
        header[..4].copy_from_slice(b"VBSP");
        header[4..8].copy_from_slice(&20i32.to_le_bytes());
        let mut bsp = Bsp::new(std::io::Cursor::new(header))?;
        let mut plan = Plan::new(bsp.visibility(0, 0)?);
        let mut library = Library::new(1024);
        for id in 1..=12_u16 {
            library.groups.push(Sheets {
                dimensions: library.groups[0].dimensions,
                layers: vec![],
            });
            let batch = Batch {
                pass: if id % 2 == 0 { Pass::Blend } else { Pass::Add },
                primary: id,
                secondary: 0,
            };
            let mut paint = Paint::zeroed();
            paint.params[0] = 42;
            library.entries.push(Surface {
                batch,
                paint,
                skip: false,
            });
            let start = plan.source.len() as u32;
            plan.source.extend([u32::from(id); 3]);
            plan.pieces.push(Piece {
                gate: 0,
                batch,
                center: Vec3::X * f32::from(id),
                radius: 0.1,
                indices: start..start + 3,
                members: Members::Free,
                instance: 0,
            });
        }
        library.group_blends(&mut plan);
        assert_eq!(library.blend_sheets, [1, 2, 3, 4, 5, 6, 7, 8]);
        for (i, p) in library.entries.iter().enumerate() {
            assert_eq!(p.paint.params[0] & 65535, 42);
            assert_eq!(
                p.paint.params[0] >> 16,
                if i < 8 { i as u32 + 1 } else { 0 }
            );
            assert_eq!(p.paint.params[2] & (1 << 10) != 0, i % 2 == 0);
        }
        plan.update(crate::scene::Camera {
            eye: Vec3::ZERO,
            pitch: 0.,
            yaw: 0.,
            fov: 90.,
            aspect: 1.6,
        });
        assert_eq!(plan.draws.len(), 4);
        assert_eq!(
            plan.indices,
            (1..=12).rev().flat_map(|i| [i; 3]).collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn entity_blend_preserves_cutout_and_applies_renderamt_and_rendercolor() -> Result<()> {
        let mut library = Library::new(1024);
        let base = library.resolve(None, "custom/blue_wall", Vec3::ONE)?;
        // Simulate an $alphatest cutout flag on the base material to ensure entity blending keeps it.
        library.entries[base as usize].paint.params[2] |= 1 << 4;
        assert_eq!(library.entries[base as usize].batch.pass, Pass::Opaque);
        assert_eq!(library.entries[base as usize].paint.params[2] & (1 << 9), 0);

        let trans = library.resolve_entity_blend(base, 100, [255; 3], false)?;
        assert_ne!(trans, base);
        assert_eq!(library.entries[trans as usize].batch.pass, Pass::Blend);
        assert!((library.entries[trans as usize].paint.tint[3] - 100. / 255.).abs() < 1e-5);
        assert_eq!(
            library.entries[trans as usize].paint.params[2] & (1 << 9),
            0
        );
        assert_ne!(
            library.entries[trans as usize].paint.params[2] & (1 << 4),
            0,
            "entity blend must preserve $alphatest cutout bit"
        );
        assert_eq!(
            library.resolve_entity_blend(base, 100, [255; 3], false)?,
            trans
        );

        let tinted = library.resolve_entity_blend(base, 255, [201, 168, 255], false)?;
        assert_eq!(library.entries[tinted as usize].batch.pass, Pass::Opaque);
        assert!(library.entries[tinted as usize].paint.tint[0] < 0.7);
        assert!(library.entries[tinted as usize].paint.tint[1] < 0.5);
        assert!((library.entries[tinted as usize].paint.tint[2] - 1.).abs() < 1e-5);

        let add = library.resolve_entity_blend(base, 180, [255; 3], true)?;
        assert_eq!(library.entries[add as usize].batch.pass, Pass::Add);
        assert!((library.entries[add as usize].paint.tint[3] - 180. / 255.).abs() < 1e-5);
        Ok(())
    }
}
