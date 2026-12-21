//! Map names are keys, never relative paths supplied by the network.
use super::map_name;
use anyhow::{Context, Result, ensure};
use carve_net::valid_stem;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Menu data only. Reading these summaries never opens a playable world,
/// creates a database or migrates an older profile.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LocalMapSummary {
    pub tier: Option<u8>,
    /// Unknown course, known linear course (zero), or stage count.
    pub stages: Option<u16>,
    pub bonuses: u16,
    pub pr_ns: Option<u64>,
}

pub fn local_map_summaries(path: &Path) -> Result<BTreeMap<String, LocalMapSummary>> {
    Ok(carve_db::local_library(path)?
        .into_iter()
        .map(|(name, data)| {
            (
                name,
                LocalMapSummary {
                    tier: data.tier,
                    stages: data.stages,
                    bonuses: data.bonuses,
                    pr_ns: data.pr_ns,
                },
            )
        })
        .collect())
}

#[derive(Debug, Clone)]
pub struct MapFile {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Default, Debug, Clone)]
pub struct Catalog {
    files: Vec<MapFile>,
}

impl Catalog {
    /// Read directory entries only. Retain the actual file spelling for
    /// case-sensitive filesystems and don't follow symlinks out of the library.
    pub fn scan(dir: &Path) -> Result<Self> {
        Self::read(dir, false)
    }
    pub fn scan_server(dir: &Path) -> Result<Self> {
        Self::read(dir, true)
    }
    fn read(dir: &Path, sim: bool) -> Result<Self> {
        let mut files = vec![];
        for entry in dir
            .read_dir()
            .with_context(|| format!("maps directory {}", dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|s| {
                s.eq_ignore_ascii_case("bsp") || (sim && s.eq_ignore_ascii_case("cvmap-sim"))
            }) && entry.file_type()?.is_file()
                && let Ok(name) = map_name(&path)
                && valid_stem(&name)
            {
                ensure!(files.len() < 65536, "too many maps");
                files.push(MapFile {
                    name,
                    path,
                    bytes: entry.metadata()?.len(),
                });
            }
        }
        let raw = |f: &MapFile| {
            f.path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("bsp"))
        };
        files.sort_unstable_by(|a, b| a.name.cmp(&b.name).then_with(|| raw(a).cmp(&raw(b))));
        if sim {
            files.dedup_by(|a, b| a.name == b.name && raw(a) != raw(b));
        }
        Ok(Self { files })
    }

    pub fn files(&self) -> &[MapFile] {
        &self.files
    }
    pub fn names(&self) -> Vec<String> {
        self.files.iter().map(|m| m.name.clone()).collect()
    }
    pub fn get(&self, request: &str) -> Result<&MapFile> {
        let key = request
            .rsplit_once('.')
            .filter(|(_, ext)| {
                ext.eq_ignore_ascii_case("bsp") || ext.eq_ignore_ascii_case("cvmap-sim")
            })
            .map_or(request, |(stem, _)| stem);
        ensure!(valid_stem(key), "expected a map name");
        if let Ok(i) = self.files.binary_search_by(|m| m.name.as_str().cmp(key)) {
            return Ok(&self.files[i]);
        }
        let mut found = self
            .files
            .iter()
            .filter(|m| m.name.eq_ignore_ascii_case(key));
        let map = found
            .next()
            .with_context(|| format!("Map {key} is missing from this library"))?;
        ensure!(found.next().is_none(), "Ambiguous map name {key}");
        Ok(map)
    }
}

/// Read the completion catalog without opening files.
pub fn catalog(path: &Path) -> Result<Vec<String>> {
    Ok(Catalog::scan(path)?.names())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_map_summaries_are_read_only_and_preserve_unknown_courses() -> Result<()> {
        use carve_db::{AdminPort, BoardReader, MapTier, Sqlite, ZoneKind};
        use std::fs;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-data");
        fs::create_dir_all(&root)?;
        let dir = root.join(format!("catalog-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("test.sqlite");
        assert!(local_map_summaries(&path).is_err());
        assert!(!path.exists());
        let mut db = Sqlite::open(&path)?;
        let id = db.map("Surf_Demo", 42)?;
        db.set_tier(
            id,
            MapTier {
                tier: Some(4),
                provenance: "fixture".into(),
            },
        )?;
        crate::common::add_course_on(&mut db, id)?;
        assert_eq!(local_map_summaries(&path)?["surf_demo"].stages, Some(0));
        let mut zones = db.zones(id)?;
        let stage = zones
            .iter_mut()
            .find(|z| z.kind == ZoneKind::Checkpoint)
            .context("checkpoint fixture")?;
        stage.kind = ZoneKind::Stage;
        stage.number = 2;
        db.replace_zones(id, &zones)?;
        db.map("unknown", 43)?;
        let live = local_map_summaries(&path)?;
        assert_eq!(
            live["surf_demo"],
            LocalMapSummary {
                tier: Some(4),
                stages: Some(2),
                bonuses: 0,
                pr_ns: None
            }
        );
        assert_eq!(live["unknown"], LocalMapSummary::default());
        drop(db);
        let before = fs::read(&path)?;
        assert_eq!(local_map_summaries(&path)?, live);
        assert_eq!(fs::read(&path)?, before);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn exact_filenames_win_and_untrusted_paths_never_pass() -> Result<()> {
        let files = ["Surf_Sprint", "bhop_first", "surf_sprint"]
            .map(|name| MapFile {
                name: name.into(),
                path: PathBuf::from(format!("maps/{name}.BSP")),
                bytes: 0,
            })
            .to_vec();
        let c = Catalog { files };
        assert_eq!(
            c.get("BHOP_FIRST.bsp")?.path,
            Path::new("maps/bhop_first.BSP")
        );
        assert_eq!(c.get("surf_sprint")?.name, "surf_sprint");
        for bad in [
            "SURF_SPRINT",
            "../surf_sprint",
            "maps/bhop_first",
            "C:\\bhop_first",
            "missing",
        ] {
            assert!(c.get(bad).is_err());
        }
        Ok(())
    }
}
