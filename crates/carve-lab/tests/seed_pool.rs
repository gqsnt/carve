//! Exercise the operator executable and reopen the database independently.
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, collision::write_hulls};
use carve_db::{Sqlite, Store};
use std::{fs, path::PathBuf, process::Command, time::SystemTime};

const NAMES: [&str; 3] = ["surf_pool_test", "surf_embedded_test", "bhop_skipped_test"];
const MANIFEST: &str = r#"{
    "surf": [
        {"name":"surf_pool_test","mode":"surf","tier":2,"zone_source":"json","zone_file":"volumes.json"},
        {"name":"surf_embedded_test","mode":"surf","tier":1,"zone_source":"bsp"}
    ],
    "bhop": [
        {"name":"bhop_skipped_test","mode":"bhop","tier":5,"zone_source":"json","validated":false}
    ]
}"#;
const VOLUMES: &str = r#"[
    {"id":1,"point_a":[-64,-64,0],"point_b":[64,64,100],"track":0,"type":"start"},
    {"id":2,"point_a":[152,-64,0],"point_b":[220,64,100],"track":0,"type":"end"}
]"#;
const EXPECTED: &str = "seeded maps=3 tiers=3 json_zones=1 bsp_only=1 skipped=1";

struct Pool {
    dir: PathBuf,
    directory: u32,
}

impl Drop for Pool {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Pool {
    fn new() -> Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("carve-pool-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir)?;
        let bsp = carve_assets::test_support::floor();
        for name in NAMES {
            fs::write(dir.join(format!("{name}.bsp")), &bsp)?;
        }
        let map = Bsp::open(dir.join("surf_pool_test.bsp"))?;
        write_hulls(
            map.header(),
            &[],
            fs::File::create(dir.join("surf_pool_test.cvp"))?,
        )?;
        fs::write(dir.join("manifest.json"), MANIFEST)?;
        fs::write(dir.join("volumes.json"), VOLUMES)?;
        Ok(Self {
            dir,
            directory: map.header().directory_id(),
        })
    }

    fn run(&self, pg: bool, replace: bool, ok: bool, expected: &str) -> Result<()> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_carve-lab"));
        cmd.arg("seed-pool");
        if pg {
            cmd.args(["--postgres-env", "CARVE_TEST_POSTGRES"]);
        } else {
            cmd.arg("--sqlite").arg(self.dir.join("pool.sqlite"));
        }
        cmd.arg(self.dir.join("manifest.json"))
            .arg(&self.dir)
            .arg("--props-dir")
            .arg(&self.dir);
        if replace {
            cmd.arg("--replace");
        }
        let output = cmd.output()?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        ensure!(
            output.status.success() == ok && text.contains(expected),
            "unexpected seed response: {text}"
        );
        if ok {
            assert!(text.contains("bhop_skipped_test: skipping zone import (validated=false)"));
        }
        Ok(())
    }

    fn verify(&self, pg: bool, finish: f32) -> Result<i64> {
        let mut epoch = 0;
        for (i, name) in NAMES.into_iter().enumerate() {
            let store: Box<dyn Store> = if pg {
                #[cfg(feature = "postgres")]
                {
                    carve_db::StorageService::postgres_catalog(&std::env::var(
                        "CARVE_TEST_POSTGRES",
                    )?)?
                    .world(name, self.directory)?
                }
                #[cfg(not(feature = "postgres"))]
                anyhow::bail!("missing postgres feature")
            } else {
                Box::new(Sqlite::open(self.dir.join("pool.sqlite"))?)
            };
            let id = store
                .existing_map(name, self.directory)?
                .context("missing map")?;
            assert_eq!(
                store.tier(id)?.context("missing tier")?.tier,
                Some([2, 1, 5][i])
            );
            let zones = store.zones(id)?;
            if i == 0 {
                assert_eq!(zones.len(), 2);
                assert_eq!(zones[1].bounds.max.x, finish);
            } else {
                assert!(zones.is_empty());
            }
            epoch = store.cursor()?;
        }
        Ok(epoch)
    }

    fn exercise(&self, pg: bool) -> Result<()> {
        self.run(pg, false, true, EXPECTED)?;
        let before = self.verify(pg, 220.)?;
        self.run(pg, true, true, EXPECTED)?;
        assert_eq!(self.verify(pg, 220.)?, before);
        fs::write(self.dir.join("volumes.json"), VOLUMES.replace("220", "225"))?;
        self.run(pg, false, false, "conflicting saved zones")?;
        assert_eq!(self.verify(pg, 220.)?, before);
        self.run(pg, true, true, EXPECTED)?;
        assert!(self.verify(pg, 225.)? > before);
        Ok(())
    }
}

#[test]
fn seed_pool_sqlite_replacement_and_idempotence() -> Result<()> {
    Pool::new()?.exercise(false)
}

#[test]
fn seed_pool_rejects_bad_inputs_before_opening_a_writer() -> Result<()> {
    let p = Pool::new()?;
    for (manifest, why) in [
        (
            MANIFEST.replace("volumes.json", "../volumes.json"),
            "relative zone file",
        ),
        (
            MANIFEST.replace("surf_pool_test", "../../bad"),
            "invalid map stem",
        ),
        (MANIFEST.replace("\"tier\":5", "\"tier\":6"), "tier 1..=5"),
        (
            MANIFEST.replace("surf_embedded_test", "surf_pool_test"),
            "duplicate map",
        ),
    ] {
        fs::write(p.dir.join("manifest.json"), manifest)?;
        p.run(false, true, false, why)?;
    }
    fs::write(p.dir.join("manifest.json"), MANIFEST)?;
    let mixed = format!(
        r#"{},
        {{"id":3,"point_a":[80,-64,0],"point_b":[90,64,100],"track":0,"type":"stage","data":2}},
        {{"id":4,"point_a":[120,-64,0],"point_b":[130,64,100],"track":0,"type":"checkpoint","data":1}}]"#,
        VOLUMES.trim_end_matches(']')
    );
    for (volumes, why) in [
        (VOLUMES.replace("end", "unknown"), "unsupported rows=1"),
        (
            VOLUMES.replace(
                "\"track\":0,\"type\":\"end\"",
                "\"track\":1,\"type\":\"end\"",
            ),
            "incomplete track",
        ),
        (
            VOLUMES.replace("\"track\":0", "\"track\":1"),
            "missing complete main track",
        ),
        (mixed, "mixes stages and checkpoints"),
    ] {
        fs::write(p.dir.join("volumes.json"), volumes)?;
        p.run(false, true, false, why)?;
    }
    fs::write(p.dir.join("volumes.json"), VOLUMES)?;
    fs::write(p.dir.join("surf_pool_test.cvp"), b"bad")?;
    p.run(false, true, false, "invalid prop file size")?;
    assert!(!p.dir.join("pool.sqlite").exists());
    Ok(())
}

#[cfg(not(feature = "postgres"))]
#[test]
fn seed_pool_postgres_requires_feature() -> Result<()> {
    Pool::new()?.run(true, true, false, "requires --features postgres")
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "requires a disposable PostgreSQL 18 cluster"]
fn seed_pool_postgres_replacement_and_idempotence() -> Result<()> {
    use std::path::Path;
    let host = Path::new(&std::env::var("PGHOST")?).canonicalize()?;
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    ensure!(
        host.parent() == Some(&scratch)
            && host
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.starts_with("pg-test-"))
            && host.join("data/postmaster.pid").is_file()
            && std::env::var("CARVE_TEST_POSTGRES")?
                == format!(
                    "host={} dbname=postgres user={}",
                    host.display(),
                    std::env::var("PGUSER")?
                ),
        "requires a disposable cluster"
    );
    Pool::new()?.exercise(true)
}
