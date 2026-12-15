use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{
    Bsp, ReadStats,
    collision::{Hull, read_hulls},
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
    pub fn open(path: &Path, supplement: Option<&Path>) -> Result<Arc<Self>> {
        Self::load(path, supplement, None)
    }

    pub fn load(path: &Path, supplement: Option<&Path>, cache: Option<&Path>) -> Result<Arc<Self>> {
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

    pub fn with_hulls(path: &Path, hulls: Vec<Hull>) -> Result<Arc<Self>> {
        Self::compile(path, Bsp::open(path)?, hulls)
    }

    pub fn compile(path: &Path, mut bsp: Bsp, hulls: Vec<Hull>) -> Result<Arc<Self>> {
        let name = map_name(path)?;
        let supplement = fingerprint(&hulls);
        let extra_hulls = hulls.len();
        let level = bsp.level_with_props(hulls)?;
        let reads = bsp.stats();
        let identity = Identity {
            directory: bsp.header().directory_id(),
            gameplay: reads.gameplay_crc,
            supplement,
        };
        ensure!(
            !reads.read_assets(),
            "attempt to load visual data on server"
        );
        let map = Map::compile(level)?;
        Ok(Arc::new(Self {
            name,
            identity,
            map,
            reads,
            extra_hulls,
        }))
    }
}

fn fingerprint(hulls: &[Hull]) -> u32 {
    if hulls.is_empty() {
        return 0;
    }
    let mut hash = crc32fast::Hasher::new();
    for h in hulls {
        hash.update(&(h.planes.len() as u32).to_le_bytes());
        for v in h
            .bounds
            .min
            .to_array()
            .into_iter()
            .chain(h.bounds.max.to_array())
        {
            hash.update(&v.to_le_bytes());
        }
        for p in &h.planes {
            for v in p.normal.to_array().into_iter().chain([p.distance]) {
                hash.update(&v.to_le_bytes());
            }
        }
    }
    hash.finalize().max(1)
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

/// Add a local map library to the completion catalog. Read directory entry
/// names only, never the contents of other maps.
pub fn catalog(path: &Path) -> Result<Vec<String>> {
    let mut names = vec![];
    for entry in path.read_dir()? {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("bsp"))
            && entry.file_type()?.is_file()
            && let Ok(name) = map_name(&path)
        {
            ensure!(names.len() < 65536, "too many maps");
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

#[derive(Default, Debug, Clone)]
pub struct Rules {
    pub preset: Option<String>,
    pub rate: Option<TickRate>,
    pub auto: Option<bool>,
    pub ramp: Option<bool>,
    pub speed: Option<f32>,
    pub velocity: Option<f32>,
    pub air: Option<f32>,
}
impl Rules {
    pub fn set(&mut self, flag: &str, value: &str) -> Result<()> {
        let switch = || match value {
            "on" | "1" | "true" => Ok(true),
            "off" | "0" | "false" => Ok(false),
            _ => bail!("{flag} expects on or off"),
        };
        match flag {
            "--preset" => self.preset = Some(value.to_owned()),
            "--tick" => {
                self.rate = Some(TickRate::parse(value).context("expected 66.666, 100 or 128")?)
            }
            "--auto" => self.auto = Some(switch()?),
            "--ramp-fix" => self.ramp = Some(switch()?),
            "--speed" => self.speed = Some(value.parse()?),
            "--max-velocity" => self.velocity = Some(value.parse()?),
            "--air-accel" => self.air = Some(value.parse()?),
            _ => bail!("unknown option {flag}"),
        }
        Ok(())
    }
    pub fn mode(&self, name: &str) -> Result<Mode> {
        match self.preset.as_deref().unwrap_or("auto") {
            "auto" | "sdk" => Ok(Mode::for_map(name)),
            "surf" | "ksf" | "ksf_surf_66" => Ok(Mode::Surf),
            "bhop" | "sj" | "sourcejump_bhop_100" => Ok(Mode::Bhop),
            _ => bail!("expected auto, surf, bhop, ksf, sj or sdk"),
        }
    }

    pub fn resolve(&self, name: &str) -> Result<Physics> {
        let mut p = if self.preset.as_deref() == Some("sdk") {
            Physics::SDK
        } else {
            self.mode(name)?.physics()
        };
        p.rate = self.rate.unwrap_or(p.rate);
        p.autobhop = self.auto.unwrap_or(p.autobhop);
        p.ramp_fix = self.ramp.unwrap_or(p.ramp_fix);
        p.run_speed = self.speed.unwrap_or(p.run_speed);
        p.max_velocity = self.velocity.unwrap_or(p.max_velocity);
        p.air_accel = self.air.unwrap_or(p.air_accel);
        ensure!((1.0..=10000.).contains(&p.run_speed), "invalid run speed");
        ensure!(
            (1.0..=1e6).contains(&p.max_velocity),
            "invalid maximum velocity"
        );
        ensure!(
            (0.0..=100000.).contains(&p.air_accel),
            "invalid air acceleration"
        );
        Ok(p)
    }
}
