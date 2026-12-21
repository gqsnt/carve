//! Validate every input before opening a writable database. Keep only the
//! gameplay identity and compiled volumes in memory between maps.
use super::*;
use carve_db::{Hash, MapId, MapTier, Store};
use carve_sim::Mode;
use std::{
    ffi::OsString,
    path::{Component, PathBuf},
};

const USAGE: &str = "seed-pool (--postgres-env VAR | --sqlite DB) manifest.json maps-dir [--props-dir DIR] [--replace]";

#[derive(Deserialize)]
struct Manifest {
    surf: Vec<Entry>,
    bhop: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Json,
    Bsp,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    mode: String,
    tier: u8,
    zone_source: Kind,
    zone_file: Option<PathBuf>,
    validated: Option<bool>,
}

struct Seed {
    name: String,
    directory: u32,
    gameplay: Hash,
    tier: MapTier,
    zones: Option<Vec<Zone>>,
}

#[derive(Default)]
struct Summary {
    json: usize,
    bsp: usize,
    skipped: usize,
}

fn validated_zones(world: &World, mode: Mode, root: &Path, path: &Path) -> Result<Vec<Zone>> {
    ensure!(
        path.components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "expected a relative zone file"
    );
    let file = root.join(path).canonicalize()?;
    ensure!(
        file.starts_with(root) && file.is_file(),
        "zone file escapes manifest folder"
    );
    let (zones, unsupported) = boxes_json(&read(&file)?)?;
    ensure!(unsupported == 0, "unsupported rows={unsupported}");
    ensure!(!zones.is_empty(), "no supported zones");
    let courses = world.validate(mode, zones)?;
    for track in courses.tracks.iter().filter(|t| !t.zones.is_empty()) {
        ensure!(track.complete, "incomplete track {}", track.track);
        ensure!(
            track.stages == 0 || !track.zones.iter().any(|z| z.kind == ZoneKind::Checkpoint),
            "track {} mixes stages and checkpoints",
            track.track
        );
    }
    ensure!(
        courses.track(0).is_some_and(|t| t.complete),
        "missing complete main track"
    );
    Ok(courses.zones())
}

impl Entry {
    fn prepare(
        &self,
        mode: Mode,
        root: &Path,
        maps: &Path,
        props: Option<&Path>,
        counts: &mut Summary,
    ) -> Result<Seed> {
        ensure!(self.mode == mode.label(), "map mode does not match pool");
        ensure!((1..=5).contains(&self.tier), "expected tier 1..=5");
        let bsp = maps.join(format!("{}.bsp", self.name));
        let hulls = props.map(|dir| dir.join(format!("{}.cvp", self.name)));
        let world = World::read_with_props(&bsp, hulls.as_deref())?;
        let zones = match self.zone_source {
            Kind::Bsp => {
                counts.bsp += 1;
                None
            }
            Kind::Json if self.validated == Some(false) => {
                println!(
                    "{}: skipping zone import (validated=false), keeping map and tier",
                    self.name
                );
                counts.skipped += 1;
                None
            }
            Kind::Json => {
                let file = self.zone_file.as_deref().context("missing zone_file")?;
                let zones = validated_zones(&world, mode, root, file)?;
                counts.json += 1;
                Some(zones)
            }
        };
        Ok(Seed {
            name: self.name.clone(),
            directory: world.directory,
            gameplay: world.map.collision.content.map_sha256,
            tier: MapTier {
                tier: Some(self.tier),
                provenance: "seed-pool".into(),
            },
            zones,
        })
    }
}

impl Seed {
    fn apply(&self, db: &mut dyn Store, replace: bool) -> Result<MapId> {
        let id = db.map_gameplay(&self.name, self.directory, self.gameplay)?;
        if let Some(zones) = &self.zones {
            let prior = db.zones(id)?;
            if prior != *zones {
                ensure!(
                    replace || prior.is_empty(),
                    "conflicting saved zones, use --replace"
                );
                db.replace_zones(id, zones)?;
            }
        }
        // Identical imports must not advance the rules or catalog epochs.
        if db.tier(id)?.as_ref() != Some(&self.tier) {
            db.set_tier(id, self.tier.clone())?;
        }
        Ok(id)
    }

    fn verify(&self, db: &dyn Store, id: MapId) -> Result<()> {
        ensure!(
            db.tier(id)?.as_ref() == Some(&self.tier),
            "stored tier mismatch"
        );
        if let Some(zones) = &self.zones {
            ensure!(db.zones(id)? == *zones, "stored zone mismatch");
        }
        Ok(())
    }
}

enum Target {
    Sqlite(PathBuf),
    #[cfg(feature = "postgres")]
    Postgres(String),
}

impl Target {
    fn write(self, seeds: &[Seed], replace: bool) -> Result<()> {
        match self {
            Self::Sqlite(path) => {
                let mut db = Sqlite::open(path)?;
                for s in seeds {
                    s.apply(&mut db, replace)
                        .and_then(|id| s.verify(&db, id))
                        .with_context(|| format!("seeding {}", s.name))?;
                }
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(dsn) => {
                let service = carve_db::StorageService::postgres_catalog(&dsn)?;
                for s in seeds {
                    let open = || service.world_gameplay(&s.name, s.directory, s.gameplay);
                    let mut db = open()?;
                    let id = s
                        .apply(&mut *db, replace)
                        .with_context(|| format!("seeding {}", s.name))?;
                    // A second subscription is ordered after both queued writes
                    // and never sees the first subscriber's speculative zone edit.
                    let saved = open()?;
                    db.poll()?;
                    s.verify(&*saved, id)
                        .with_context(|| format!("verifying {}", s.name))?;
                }
            }
        }
        Ok(())
    }
}

pub fn seed_pool(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let backend = args.next().context(USAGE)?;
    let target = if backend == "--sqlite" {
        Target::Sqlite(args.next().context(USAGE)?.into())
    } else if backend == "--postgres-env" {
        #[cfg(not(feature = "postgres"))]
        bail!("seed-pool --postgres-env requires --features postgres");
        #[cfg(feature = "postgres")]
        {
            let var = args.next().context(USAGE)?;
            Target::Postgres(std::env::var(var).context("missing PostgreSQL environment variable")?)
        }
    } else {
        bail!(USAGE)
    };
    let file = PathBuf::from(args.next().context(USAGE)?).canonicalize()?;
    let root = file.parent().context("missing manifest folder")?;
    let maps = PathBuf::from(args.next().context(USAGE)?);
    let mut props = None;
    let mut replace = false;
    while let Some(arg) = args.next() {
        if arg == "--replace" && !replace {
            replace = true;
        } else if arg == "--props-dir" && props.is_none() {
            props = Some(PathBuf::from(args.next().context(USAGE)?));
        } else {
            bail!(USAGE)
        }
    }
    let manifest: Manifest = serde_json::from_str(&read(&file)?)?;
    let mut seeds = vec![];
    let mut seen = BTreeSet::new();
    let mut counts = Summary::default();
    for (mode, entries) in [(Mode::Surf, manifest.surf), (Mode::Bhop, manifest.bhop)] {
        for entry in entries {
            ensure!(carve_net::valid_stem(&entry.name), "invalid map stem");
            ensure!(
                seen.insert(entry.name.to_ascii_lowercase()),
                "duplicate map {}",
                entry.name
            );
            let seed = entry
                .prepare(mode, root, &maps, props.as_deref(), &mut counts)
                .with_context(|| format!("validating {}", entry.name))?;
            seeds.push(seed);
        }
    }
    target.write(&seeds, replace)?;
    let n = seeds.len();
    println!(
        "seeded maps={n} tiers={n} json_zones={} bsp_only={} skipped={}",
        counts.json, counts.bsp, counts.skipped
    );
    Ok(())
}
