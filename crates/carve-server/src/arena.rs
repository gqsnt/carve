use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{
    Bsp, ReadStats,
    collision::{
        Hull,
        cooked::{self, fingerprint},
        read_hulls,
    },
};
use carve_net::Identity;
use carve_sim::{Mode, Physics, TickRate, game::Map};
use std::{fs::File, path::Path, sync::Arc};

/// The only map data retained by a dedicated server. A listen server can
/// accept matching collision hulls from the client at construction.
pub struct Arena {
    pub name: String,
    pub identity: Identity,
    pub map: Map,
    pub reads: ReadStats,
    pub extra_hulls: usize,
}

impl Arena {
    /// Called only after compilation and course selection, including saved
    /// zones. Community entity warnings are diagnostic, never admission gates.
    pub fn compatibility(&self, courses: &carve_plugins::courses::Courses) -> String {
        let s = &self.map.stats;
        let c = &self.map.collision.stats;
        let stages = courses
            .track(0)
            .map_or(0, |course| usize::from(course.stages));
        let bonuses = courses.tracks.iter().filter(|t| t.track != 0).count();
        let warning = s.missing_destinations
            | s.missing_landmarks
            | s.unsupported_triggers
            | s.unsupported_outputs
            | s.malformed_outputs
            | s.unresolved_outputs
            | s.missing_filters
            != 0;
        format!(
            "map_compat map={:?} collision=loaded brushes={} displacements={} props={} tracks={} stages={} bonuses={} \
             missing_destinations={} missing_landmarks={} missing_filters={} unsupported_triggers={} unsupported_outputs={} \
             malformed_outputs={} unresolved_outputs={} warning={warning}",
            self.name,
            c.solid_brushes,
            c.grids,
            c.prop_hulls,
            courses.tracks.len(),
            stages + usize::from(stages != 0),
            bonuses,
            s.missing_destinations,
            s.missing_landmarks,
            s.missing_filters,
            s.unsupported_triggers,
            s.unsupported_outputs,
            s.malformed_outputs,
            s.unresolved_outputs
        )
    }

    pub fn bytes(&self) -> u64 {
        (size_of::<Self>() + self.name.capacity() + self.map.heap_bytes()) as u64
    }

    pub fn open(path: &Path, supplement: Option<&Path>) -> Result<Arc<Self>> {
        Self::load(path, supplement, None)
    }

    pub fn load(path: &Path, supplement: Option<&Path>, cache: Option<&Path>) -> Result<Arc<Self>> {
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("cvmap-sim"))
        {
            let fallback = path.with_extension("bsp");
            let raw = fallback.is_file().then_some(fallback.as_path());
            return Self::load_cooked(path, raw, supplement, cache);
        }
        let mut file = Bsp::open(path)?;
        if let Some(dir) = cache {
            file.cache_gameplay(dir);
        }
        let hulls = if let Some(source) = supplement {
            read_hulls(file.header(), File::open(source)?)?
        } else {
            vec![]
        };
        Self::compile(path, file, hulls)
    }

    pub fn load_cooked(
        path: &Path,
        raw: Option<&Path>,
        supplement: Option<&Path>,
        cache: Option<&Path>,
    ) -> Result<Arc<Self>> {
        let result = (|| -> Result<_> {
            let (level, manifest) = cooked::open(path)?;
            let source = manifest.source;
            if let Some(raw) = raw {
                let header = Bsp::open(raw)?;
                ensure!(
                    source.directory == header.header().directory_id(),
                    "stale map directory"
                );
                if let Some(p) = supplement {
                    let hulls = read_hulls(header.header(), File::open(p)?)?;
                    ensure!(
                        source.supplement == fingerprint(&hulls),
                        "stale collision supplement"
                    );
                }
            }
            Self::from_cooked(path, path, level, manifest)
        })();
        match (result, raw) {
            (Err(e), Some(p)) if p.extension().is_some_and(|s| s.eq_ignore_ascii_case("bsp")) => {
                eprintln!(
                    "{} rejected ({e:#}). Loading {}",
                    path.display(),
                    p.display()
                );
                Self::load(p, supplement, cache)
            }
            (other, _) => other,
        }
    }

    pub fn with_hulls(path: &Path, hulls: Vec<Hull>) -> Result<Arc<Self>> {
        Self::compile(path, Bsp::open(path)?, hulls)
    }

    pub fn compile(path: &Path, mut bsp: Bsp, hulls: Vec<Hull>) -> Result<Arc<Self>> {
        let supplement = fingerprint(&hulls);
        let level = bsp.level_with_props(hulls)?;
        let reads = bsp.stats();
        let source = cooked::Source {
            directory: bsp.header().directory_id(),
            gameplay: reads.gameplay_crc,
            supplement,
        };
        Self::from_level(path, level, source, reads)
    }

    /// Accept an already decoded file. A private content cache may use a
    /// different filename from the map, or have renamed a staged download.
    pub fn from_cooked(
        map_path: &Path,
        file: &Path,
        level: carve_bsp::collision::Level,
        manifest: cooked::Manifest,
    ) -> Result<Arc<Self>> {
        Self::from_source(
            map_path,
            level,
            manifest.source,
            Some(manifest.packed_at(file)?),
            ReadStats {
                bytes: manifest.stored as u64,
                gameplay_crc: manifest.source.gameplay,
                ..Default::default()
            },
        )
    }

    /// A raw BSP or synthetic level has no packed file to preserve.
    pub fn from_level(
        path: &Path,
        level: carve_bsp::collision::Level,
        source: cooked::Source,
        reads: ReadStats,
    ) -> Result<Arc<Self>> {
        Self::from_source(path, level, source, None, reads)
    }
    fn from_source(
        path: &Path,
        level: carve_bsp::collision::Level,
        source: cooked::Source,
        packed: Option<cooked::Packed>,
        reads: ReadStats,
    ) -> Result<Arc<Self>> {
        ensure!(
            !reads.read_assets() && reads.gameplay_crc == source.gameplay,
            "invalid gameplay read set"
        );
        let name = map_name(path)?;
        let extra_hulls = level.collision.stats.prop_hulls;
        let identity = Identity {
            directory: source.directory,
            gameplay: source.gameplay,
            supplement: source.supplement,
            gameplay_sha256: level.collision.content.map_sha256,
            supplement_sha256: level.collision.content.supplement_sha256,
        };
        let map = Map::compile(level)?
            .with_gameplay_crc(identity.gameplay)
            .with_packed_source(packed);
        Ok(Arc::new(Self {
            name,
            identity,
            map,
            reads,
            extra_hulls,
        }))
    }
}

pub fn map_name(path: &Path) -> Result<String> {
    let s = path
        .file_stem()
        .and_then(|n| n.to_str())
        .context("map filename must be valid UTF-8")?;
    ensure!(
        !s.is_empty() && s.trim() == s && s.len() <= 256 && !s.chars().any(char::is_control),
        "invalid map filename"
    );
    Ok(s.to_owned())
}

/// Map stems only. The same overlay is used in the lobby, local practice
/// and every dedicated world load. Remote play always uses the signed offer.
#[derive(Default, Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct MapRules(std::collections::BTreeMap<String, Rules>);

impl MapRules {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(self.0.len() <= 4096, "too many map overrides");
        let mut unique = std::collections::HashSet::new();
        for (name, rules) in &self.0 {
            ensure!(
                carve_net::valid_stem(name) && unique.insert(name.to_ascii_lowercase()),
                "invalid or duplicate map override {name}"
            );
            rules.resolve(name)?;
        }
        Ok(())
    }

    pub fn resolve(&self, name: &str, base: &Rules) -> Result<Physics> {
        self.resolve_map(name, base, None)
    }
    pub fn resolve_map(&self, name: &str, base: &Rules, bsp: Option<f32>) -> Result<Physics> {
        let mut defaults = base.clone();
        defaults.max_velocity = base.max_velocity.or(bsp);
        let physics = defaults.resolve(name)?;
        let map = self.0.get(name).or_else(|| {
            self.0
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        });
        map.map_or(Ok(physics), |rules| rules.apply(physics))
    }
}

#[derive(Default, Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    #[serde(skip)]
    pub preset: Option<String>,
    #[serde(skip)]
    pub rate: Option<TickRate>,
    pub equalize_weapon_speed: Option<bool>,
    pub autobhop: Option<bool>,
    pub bunnyhop_cap: Option<f32>,
    pub jump_align: Option<bool>,
    pub ramp_fix: Option<bool>,
    pub contact_offset: Option<bool>,
    pub run_speed: Option<f32>,
    pub max_velocity: Option<f32>,
    pub air_accel: Option<f32>,
    pub accel: Option<f32>,
    pub stop_speed: Option<f32>,
    pub gravity: Option<f32>,
    pub friction: Option<f32>,
    pub jump_impulse: Option<f32>,
    pub step_size: Option<f32>,
    pub noclip_speed: Option<f32>,
    pub noclip_accel: Option<f32>,
}
impl Rules {
    pub fn set(&mut self, flag: &str, value: &str) -> Result<()> {
        let switch = || match value {
            "on" | "1" | "true" => Ok(true),
            "off" | "0" | "false" => Ok(false),
            _ => bail!("{flag} expects on or off"),
        };
        match flag {
            "--preset" | "--mode" => self.preset = Some(value.to_owned()),
            "--tick" => {
                self.rate = Some(TickRate::parse(value).context("expected 66.666, 100 or 128")?)
            }
            "--equalize-weapon-speed" => self.equalize_weapon_speed = Some(switch()?),
            "--auto" => self.autobhop = Some(switch()?),
            "--ramp-fix" => self.ramp_fix = Some(switch()?),
            "--contact-offset" => self.contact_offset = Some(switch()?),
            "--speed" => self.run_speed = Some(value.parse()?),
            "--max-velocity" => self.max_velocity = Some(value.parse()?),
            "--air-accel" => self.air_accel = Some(value.parse()?),
            "--jump-align" => self.jump_align = Some(switch()?),
            "--gravity" => self.gravity = Some(value.parse()?),
            "--accel" => self.accel = Some(value.parse()?),
            "--friction" => self.friction = Some(value.parse()?),
            "--stop-speed" => self.stop_speed = Some(value.parse()?),
            "--jump-impulse" => self.jump_impulse = Some(value.parse()?),
            "--step-size" => self.step_size = Some(value.parse()?),
            "--noclip-speed" => self.noclip_speed = Some(value.parse()?),
            "--noclip-accel" => self.noclip_accel = Some(value.parse()?),
            _ => bail!("unknown option {flag}"),
        }
        Ok(())
    }
    pub fn mode(&self, name: &str) -> Result<Mode> {
        match self.preset.as_deref().unwrap_or("auto") {
            "auto" | "sdk" => Ok(Mode::for_map(name)),
            "surf" | "surf_66" => Ok(Mode::Surf),
            "bhop" | "bhop_100" => Ok(Mode::Bhop),
            _ => bail!("expected auto, surf, surf_66, bhop, bhop_100 or sdk"),
        }
    }

    pub fn resolve(&self, name: &str) -> Result<Physics> {
        let p = if self.preset.as_deref() == Some("sdk") {
            Physics::SDK
        } else {
            self.mode(name)?.physics()
        };
        self.apply(p)
    }

    fn apply(&self, mut p: Physics) -> Result<Physics> {
        p.rate = self.rate.unwrap_or(p.rate);
        p.equalize_weapon_speed = self
            .equalize_weapon_speed
            .unwrap_or(p.equalize_weapon_speed);
        p.autobhop = self.autobhop.unwrap_or(p.autobhop);
        if let Some(cap) = self.bunnyhop_cap {
            ensure!((0.0..=100.0).contains(&cap), "invalid bunnyhop cap");
            p.bunnyhop_cap = (cap > 0.).then_some(cap);
        }
        p.ramp_fix = self.ramp_fix.unwrap_or(p.ramp_fix);
        p.contact_offset = self.contact_offset.unwrap_or(p.contact_offset);
        p.jump_align = self.jump_align.unwrap_or(p.jump_align);
        macro_rules! apply {
            ($($field:ident: $min:literal..=$max:literal),+ $(,)?) => {
                $(
                    if let Some(value) = self.$field {
                        ensure!(($min..=$max).contains(&value),
                            "{} must lie in {}..={}", stringify!($field), $min, $max);
                        p.$field = value;
                    }
                )+
            };
        }
        apply! {
            run_speed: 1.0..=10000.0,
            max_velocity: 1.0..=1e6,
            air_accel: 0.0..=100000.0,
            accel: 0.0..=100000.0,
            stop_speed: 0.0..=1e5,
            gravity: 0.0..=1e5,
            friction: 0.0..=1000.0,
            jump_impulse: 0.0..=1e5,
            step_size: 0.0..=1000.0,
            noclip_speed: 0.0..=1000.0,
            noclip_accel: 0.0..=1000.0,
        }
        Ok(p)
    }
}

impl AsRef<Map> for Arena {
    fn as_ref(&self) -> &Map {
        &self.map
    }
}

#[test]
fn bsp_velocity_defaults_are_shared_with_local_play() -> Result<()> {
    use carve_bsp::{
        Entities,
        collision::{CollisionBuilder, Level},
    };
    for event in ["OnMapSpawn", "OnNewGame", "OnMultiNewRound"] {
        for (command, expected) in [
            ("sv_maxvelocity 5000", Some(5000.)),
            ("sv_maxvelocity 0", None),
            ("sv_maxvelocity inf", None),
            ("sv_maxvelocity 5000; exec foo", None),
            ("sv_maxvelocity 5000 extra", None),
            ("sv_gravity 200", None),
            ("exec foo", None),
        ] {
            let source = format!(
                r#"{{ "classname" "worldspawn" }}
            {{ "classname" "logic_auto" "{event}" "cmd,Command,{command},0,-1" "OnMapSpawn" "other,Command,sv_maxvelocity 9999,0,-1" }}
            {{ "classname" "point_servercommand" "targetname" "cmd" }}"#
            );
            let map = carve_sim::game::Map::compile(Level {
                collision: CollisionBuilder::default().finish(),
                entities: Entities::parse(source.into_bytes())?,
                models: vec![],
            })?;
            assert_eq!(map.max_velocity, expected);
            let rules = Rules::default();
            let resolve =
                |maps: &MapRules, r: &Rules| maps.resolve_map("surf_trial", r, map.max_velocity);
            assert_eq!(
                resolve(&MapRules::default(), &rules)?.max_velocity,
                expected.unwrap_or(3500.)
            );
            let maps: MapRules = toml::from_str("[surf_trial]\nmax_velocity=8000")?;
            assert_eq!(resolve(&maps, &rules)?.max_velocity, 8000.);
            assert_eq!(
                resolve(
                    &MapRules::default(),
                    &Rules {
                        max_velocity: Some(7000.),
                        ..rules
                    }
                )?
                .max_velocity,
                7000.
            );
        }
    }
    Ok(())
}
