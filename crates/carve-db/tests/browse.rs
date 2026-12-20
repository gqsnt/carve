//! Identical read fixtures on disposable SQLite and PostgreSQL databases.
use anyhow::Result;
use carve_db::{browse::*, *};
use carve_sim::Style;

fn board(map: MapId) -> Board {
    Board {
        map,
        sim_version: SimVersion::BhopV1,
        content: ContentIdentity {
            map_sha256: [3; 32],
            supplement_sha256: [4; 32],
        },
        rules: [5; 32],
        track: 0,
        stage: 0,
        style: Style::Normal,
    }
}

fn fixture(b: Board, pg: bool, first: i64, last: i64) -> String {
    let digest = |n: u8| {
        let hex = format!("{n:02x}").repeat(32);
        if pg {
            format!("decode('{hex}','hex')")
        } else {
            format!("X'{hex}'")
        }
    };
    format!("WITH RECURSIVE seq(i) AS (SELECT {first} UNION ALL SELECT i+1 FROM seq WHERE i<{last})
        INSERT INTO players(id,display_name) SELECT i,'Player_'||i||'%' FROM seq;
        INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,sim_version,status,provenance)
        SELECT {},{},{},{},0,0,0,id,10000000,100+(id/3),1000000000+10000000*(id/3),0,0,0,'{}','active','legacy_imported'
        FROM players WHERE id BETWEEN {first} AND {last} ORDER BY id;
        INSERT INTO personal_bests SELECT id FROM runs WHERE player BETWEEN {first} AND {last};",
        b.map.0,digest(3),digest(4),digest(5),b.sim_version.name())
}

fn exercise(
    mut reader: Reader,
    b: Board,
    mut seed: impl FnMut(i64, i64) -> Result<()>,
) -> Result<()> {
    let me = AccountId(5001);
    let load = |db: &mut Reader| {
        db.records(b, me, Some("pLaYer_5001%"), 10, |s| {
            s.found.unwrap_or(1).saturating_sub(1) / 10 * 10
        })
    };
    assert_eq!(load(&mut reader)?, (Summary::default(), vec![]));
    assert!(reader.zones(b.map)?.is_empty());
    assert_eq!(reader.unplayed_layout(b.map)?, None);
    assert_eq!(reader.overview(b, me)?, Overview::default());
    seed(1, 2)?;
    assert_eq!(reader.unplayed_layout(b.map)?, None);
    let (tiny, tied) = load(&mut reader)?;
    assert_eq!(tiny.total, 2);
    assert_eq!(tiny.pr_rank, None);
    assert_eq!(tied.len(), 2);
    assert_eq!(tied[0].elapsed_ns, tied[1].elapsed_ns);
    assert!(tied[0].id < tied[1].id);
    seed(3, 5001)?;
    let (info, rows) = load(&mut reader)?;
    assert_eq!(info.total, 5001);
    assert_eq!(info.found, Some(5001));
    assert_eq!(info.pr_rank, info.found);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].player, "Player_5001%");
    assert_eq!(info.pr_ns, Some(rows[0].elapsed_ns));
    let overview = reader.overview(b, me)?;
    assert_eq!(overview.pr_ns, info.pr_ns);
    assert_eq!(overview.wr_ns, Some(1_000_000_000));
    let (info, rows) = reader.records(b, me, Some("%' OR 1=1 --"), 10, |_| 2499)?;
    assert_eq!(info.found, None);
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[0].player, "Player_2500%");
    for other in [
        Board {
            rules: [6; 32],
            ..b
        },
        Board {
            style: Style::Scroll,
            ..b
        },
        Board { stage: 1, ..b },
        Board { map: MapId(0), ..b },
    ] {
        assert_eq!(reader.overview(other, me)?, Overview::default());
        assert_eq!(
            reader.records(other, me, None, 10, |_| 0)?,
            (Summary::default(), vec![])
        );
    }
    Ok(())
}

#[test]
fn sqlite_cross_map_pages() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "browse-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("scores.sqlite");
    let mut store = Sqlite::open(&path)?;
    let b = board(store.map("bhop_inactive", 100)?);
    drop(store);
    let db = rusqlite::Connection::open(&path)?;
    exercise(Reader::sqlite(&path)?, b, |a, z| {
        Ok(db.execute_batch(&fixture(b, false, a, z))?)
    })?;
    drop(db);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "run inside tools/bench/pg-cluster.sh"]
fn postgres_cross_map_pages() -> Result<()> {
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    let host = std::path::PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    anyhow::ensure!(
        host.parent() == Some(&scratch)
            && host.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    host.display(),
                    std::env::var("PGUSER")?
                ),
        "private test cluster required"
    );
    let name = "bhop_inactive";
    let mut store = serve_postgres(
        &dsn,
        FileBlobStore::new(host.join("blobs"))?,
        name,
        100,
        &[name.into()],
    )?;
    let b = board(store.map(name, 100)?);
    drop(store);
    let mut db = postgres::Client::connect(&dsn, postgres::NoTls)?;
    db.batch_execute("SET search_path=carve,pg_catalog")?;
    exercise(Reader::postgres(&dsn)?, b, |a, z| {
        Ok(db.batch_execute(&fixture(b, true, a, z))?)
    })
}
