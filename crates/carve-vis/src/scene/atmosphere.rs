//! Static presentation only. Entity outputs never enter simulation or run
//! arbitrary commands. Cooked scenes reference the LUT by virtual path.
use carve_assets::{Assets, normalize};
use carve_bsp::{Entities, Entity, Output, Vec3};
use std::collections::{HashMap, HashSet};

pub(super) const MAX_BEAMS: usize = 256;
pub const LUT_EDGE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beam {
    pub start: Vec3,
    pub end: Vec3,
    pub color: Vec3,
    pub width: f32,
    pub alpha: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Correction {
    pub path: String,
    pub origin: Vec3,
    pub max_weight: f32,
    pub fade: f32,
    pub min_falloff: f32,
    pub max_falloff: f32,
}
impl Correction {
    fn read(e: Entity<'_>) -> Option<Self> {
        if e.class() != "color_correction" || e.disabled() {
            return None;
        }
        let path = normalize(e.string("filename")).filter(|p| p.ends_with(".raw"))?;
        let max_weight = e.number("maxweight", 1.).clamp(0., 1.);
        let max_falloff = e.number("maxfalloff", -1.).clamp(0., 1e7);
        (max_weight > 0.).then(|| Self {
            path,
            origin: e.origin(),
            max_weight,
            fade: e.number("fadeInDuration", 0.).clamp(0., 3600.),
            min_falloff: e.number("minfalloff", 0.).clamp(0., max_falloff),
            max_falloff,
        })
    }

    pub fn weight(&self, eye: Vec3, seconds: f32) -> f32 {
        let mut weight = self.max_weight;
        if self.fade > 0. {
            weight *= (seconds / self.fade).clamp(0., 1.);
        }
        if self.max_falloff > 0. {
            let d = self.origin.distance(eye);
            if d >= self.max_falloff {
                return 0.;
            }
            if d > self.min_falloff {
                weight *= (self.max_falloff - d) / (self.max_falloff - self.min_falloff);
            }
        }
        weight
    }

    /// The archive index gives the expanded size before any decompression.
    /// Red varies fastest, with blue indexing the depth slices.
    pub fn load(&self, assets: &mut Assets) -> Option<Vec<u8>> {
        const TEXELS: usize = LUT_EDGE * LUT_EDGE * LUT_EDGE;
        if assets.byte_len(&self.path)? != TEXELS * 3 {
            return None;
        }
        let raw = assets.get(&self.path).ok()??;
        if raw.len() != TEXELS * 3 {
            return None;
        }
        let mut rgba = Vec::with_capacity(TEXELS * 4);
        for &[r, g, b] in raw.as_chunks::<3>().0 {
            rgba.extend([r, g, b, 255]);
        }
        Some(rgba)
    }
}

pub struct Atmosphere {
    pub exposure: f32,
    pub beams: Vec<Beam>,
    pub correction: Option<Correction>,
    // Raw scenes can be uploaded after the caller has dropped the archive.
    // These derived bytes are never included in a visual cache.
    pub lut: Option<Vec<u8>>,
}

impl Atmosphere {
    pub(super) fn read(entities: &Entities, hdr: bool, assets: Option<&mut Assets>) -> Self {
        let correction = entities.iter().find_map(Correction::read);
        let lut = assets.and_then(|a| correction.as_ref()?.load(a));
        Self {
            exposure: exposure(entities, hdr),
            beams: beams(entities),
            correction,
            lut,
        }
    }
}

fn exposure(entities: &Entities, hdr: bool) -> f32 {
    if !hdr {
        return 2.;
    }
    let base = 1.6;
    let controllers: HashSet<_> = entities
        .iter()
        .filter(|e| e.class() == "env_tonemap_controller" && !e.disabled())
        .filter_map(|e| e.get("targetname"))
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if controllers.is_empty() {
        return base;
    }
    let (mut min, mut max, mut scale) = (None, None, 1_f32);
    for e in entities
        .iter()
        .filter(|e| e.class() == "logic_auto" && !e.disabled())
    {
        for (key, value) in e.pairs() {
            if !["OnMapSpawn", "OnNewGame", "OnMultiNewRound"]
                .iter()
                .any(|k| key.eq_ignore_ascii_case(k))
            {
                continue;
            }
            let Some(out) = Output::parse(value) else {
                continue;
            };
            if !controllers.contains(&out.target.to_ascii_lowercase()) {
                continue;
            }
            let Ok(v) = out.parameter.parse::<f32>() else {
                continue;
            };
            if !v.is_finite() || v < 0. {
                continue;
            }
            if out.input.eq_ignore_ascii_case("SetAutoExposureMin") {
                min = Some(v);
            } else if out.input.eq_ignore_ascii_case("SetAutoExposureMax") {
                max = Some(v);
            } else if out.input.eq_ignore_ascii_case("SetTonemapScale") {
                scale = v;
            }
        }
    }
    // With no luminance feedback, choose the authored range midpoint.
    // A single bound only constrains neutral exposure in its own direction.
    let auto = match (min, max) {
        (Some(a), Some(b)) if a <= b => 0.5 * a + 0.5 * b,
        (Some(a), None) => a.max(1.),
        (None, Some(b)) => b.min(1.),
        _ => 1.,
    };
    (base * (auto * scale)).clamp(0.8, 2.4)
}

fn beams(entities: &Entities) -> Vec<Beam> {
    let active = |e: &Entity<'_>| {
        matches!(e.class(), "env_laser" | "env_beam") && !e.disabled() && e.flags() & 1 != 0
    };
    if !entities.iter().any(|e| active(&e)) {
        return vec![];
    }
    // First valid named origin in map order, independent of hash seed.
    let mut targets = HashMap::new();
    for e in entities.iter() {
        if let Some(name) = e.get("targetname").filter(|s| !s.is_empty())
            && let Some(p) = e.vector("origin")
        {
            targets.entry(name.to_ascii_lowercase()).or_insert(p);
        }
    }
    entities
        .iter()
        .filter(active)
        .filter_map(|e| {
            let target = |key| {
                targets
                    .get(&e.string(key).trim().to_ascii_lowercase())
                    .copied()
            };
            let (start, end) = if e.class() == "env_laser" {
                (e.vector("origin")?, target("LaserTarget")?)
            } else {
                (target("LightningStart")?, target("LightningEnd")?)
            };
            let alpha = (e.number("renderamt", 255.) / 255.).clamp(0., 1.);
            let color = e.vector("rendercolor").unwrap_or(Vec3::splat(255.)) / 255.;
            let width = e.number("width", e.number("BoltWidth", 1.)).clamp(0., 256.);
            (alpha > 0. && width > 0. && start != end).then_some(Beam {
                start,
                end,
                color: color.clamp(Vec3::ZERO, Vec3::ONE),
                alpha,
                width,
            })
        })
        .take(MAX_BEAMS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};

    #[test]
    fn named_laser_and_beam_resolve_start_on_and_stop_at_budget() -> Result<()> {
        let mut bytes = br#"
          {"classname" "env_laser" "origin" "2 4 6" "LaserTarget" "ONE"
           "rendercolor" "0 255 0" "renderamt" "100" "width" "4" "spawnflags" "1"}
          {"classname" "env_beam" "LightningStart" "one" "LightningEnd" "two" "BoltWidth" "3" "spawnflags" "3"}
          {"classname" "env_beam" "LightningStart" "two" "LightningEnd" "one" "spawnflags" "0"}
          {"classname" "env_laser" "origin" "0 0 0" "LaserTarget" "gone" "spawnflags" "1"}
          {"classname" "env_laser" "origin" "0 0 0" "LaserTarget" "two" "spawnflags" "1" "StartDisabled" "1"}
          {"classname" "info_target" "targetname" "one" "origin" "1 0 0"}
          {"classname" "info_target" "targetname" "Two" "origin" "0 1 0"}
          {"classname" "info_target" "targetname" "one" "origin" "8 8 8"}
        "#.to_vec();
        let lights = beams(&Entities::parse(bytes.clone())?);
        assert_eq!(lights.len(), 2);
        assert_eq!(
            lights[0],
            Beam {
                start: Vec3::new(2., 4., 6.),
                end: Vec3::X,
                color: Vec3::Y,
                alpha: 100. / 255.,
                width: 4.
            }
        );
        assert_eq!(
            (lights[1].start, lights[1].end, lights[1].width),
            (Vec3::X, Vec3::Y, 3.)
        );
        for _ in 0..300 {
            bytes.extend(br#"{"classname" "env_beam" "LightningStart" "one" "LightningEnd" "two" "spawnflags" "1"}"#);
        }
        assert_eq!(beams(&Entities::parse(bytes)?).len(), MAX_BEAMS);
        Ok(())
    }

    #[test]
    fn hdr_baseline_and_startup_outputs_only_for_active_controllers() -> Result<()> {
        let entities = |scale| {
            Entities::parse(
                format!(
                    r#"
            {{"classname" "env_tonemap_controller" "targetname" "grade"}}
            {{"classname" "logic_auto"
              "OnMapSpawn" "Grade,SetAutoExposureMin,0.5,0,-1"
              "OnMapSpawn" "grade,SetAutoExposureMax,1.0,0,-1"
              "OnMultiNewRound" "grade,SetTonemapScale,{scale},0,-1"
              "OnMapSpawn" "other,SetTonemapScale,3,0,-1"
              "OnMapSpawn" "grade,SetTonemapScale,NaN,0,-1"
              "OnTrigger" "grade,SetTonemapScale,0,0,-1"}}
        "#
                )
                .into_bytes(),
            )
        };
        assert_eq!(exposure(&Entities::default(), true), 1.6);
        assert_eq!(exposure(&Entities::default(), false), 2.);
        assert_eq!(exposure(&entities(1.)?, false), 2.);
        assert_eq!(exposure(&entities(0.)?, false), 2.);
        assert_eq!(exposure(&entities(100.)?, false), 2.);
        assert_eq!(exposure(&entities(1.)?, true), 1.2);
        assert_eq!(exposure(&entities(0.)?, true), 0.8);
        assert_eq!(exposure(&entities(100.)?, true), 2.4);
        Ok(())
    }

    #[test]
    fn packed_rgb_cube_size_alpha_and_listener_falloff() -> Result<()> {
        use carve_assets::test_support::archive;
        let entities = Entities::parse(
            br#"
            { "classname" "color_correction" "filename" "disabled.raw" "StartDisabled" "1" }
            { "classname" "color_correction" "filename" "../outside.raw" }
            { "classname" "color_correction" "filename" "Materials\Cool.raw"
              "maxweight" "0.8" "fadeinduration" "2" "minfalloff" "5" "maxfalloff" "15" }
        "#
            .to_vec(),
        )?;
        let mut rgb = vec![0; 98304];
        rgb[..6].copy_from_slice(&[0, 1, 2, 3, 4, 5]);
        let (mut assets, file) =
            archive(&[("materials/cool.raw", &rgb), ("short.raw", &rgb[1..])])?;
        let a = Atmosphere::read(&entities, false, Some(&mut assets));
        let rgba = a.lut.context("expanded cube")?;
        assert_eq!(rgba.len(), 131072);
        assert_eq!(&rgba[..8], &[0, 1, 2, 255, 3, 4, 5, 255]);
        let mut c = a.correction.context("active correction")?;
        assert_eq!(c.path, "materials/cool.raw");
        assert_eq!(c.weight(Vec3::ZERO, 0.), 0.);
        assert_eq!(c.weight(Vec3::X * 5., 3.), 0.8);
        assert_eq!(c.weight(Vec3::X * 10., 1.), 0.2);
        assert_eq!(c.weight(Vec3::X * 15., 3.), 0.);
        c.path = "short.raw".into();
        assert!(c.load(&mut assets).is_none());
        assert_eq!(assets.stats.decoded_bytes, 98304);
        drop(assets);
        std::fs::remove_file(file)?;
        Ok(())
    }
}
