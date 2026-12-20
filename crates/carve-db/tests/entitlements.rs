use anyhow::{Context, Result, ensure};
use carve_db::{admin::Grants, *};
use std::time::{Duration, Instant};

fn wait(db: &mut dyn Store, expected: (bool, bool)) -> Result<Grants> {
    let now = Instant::now();
    loop {
        db.poll()?;
        let grants = db
            .access()
            .context("missing policy projection")?
            .grants(AccountId(7), 100);
        if (grants.owner, grants.vip) == expected {
            return Ok(grants);
        }
        ensure!(
            now.elapsed() < Duration::from_secs(5),
            "policy update timed out: {grants:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn exercise(mut db: Box<dyn Store>, mut change: impl FnMut(&str) -> Result<()>) -> Result<()> {
    change("INSERT INTO players VALUES(7,'Player')")?;
    assert_eq!(wait(&mut *db, (false, false))?, Grants::default());
    change("INSERT INTO account_entitlements VALUES(7,'vip',101,'test')")?;
    let vip = wait(&mut *db, (false, true))?;
    assert!(!vip.admin && !vip.moderate && !vip.edit);
    assert!(!db.access().unwrap().grants(AccountId(7), 101).vip);
    change("UPDATE account_entitlements SET expires_at=100 WHERE account_id=7")?;
    wait(&mut *db, (false, false))?;
    change("UPDATE account_entitlements SET expires_at=NULL WHERE account_id=7")?;
    wait(&mut *db, (false, true))?;
    change("DELETE FROM account_entitlements WHERE account_id=7")?;
    wait(&mut *db, (false, false))?;
    change("INSERT INTO roles VALUES(7,'owner',NULL)")?;
    assert_eq!(wait(&mut *db, (true, true))?, Grants::OWNER);
    change("UPDATE roles SET role='admin' WHERE account_id=7")?;
    assert!(wait(&mut *db, (false, false))?.admin);
    Ok(())
}

#[test]
fn sqlite_live_vip() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "vip-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("policy.sqlite");
    let store = StorageService::sqlite(&path, &["surf_test".into()])?;
    let world = store.world("surf_test", 1)?;
    let sql = rusqlite::Connection::open(path)?;
    exercise(world, |s| Ok(sql.execute_batch(s)?))?;
    drop((sql, store));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "run inside tools/bench/pg-cluster.sh"]
fn postgres_live_vip() -> Result<()> {
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    let host = std::path::PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    ensure!(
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
    let world = serve_postgres(
        &dsn,
        FileBlobStore::new(host.join("blobs"))?,
        "surf_test",
        1,
        &["surf_test".into()],
    )?;
    let mut sql = postgres::Client::connect(&dsn, postgres::NoTls)?;
    sql.batch_execute("SET search_path=carve,pg_catalog")?;
    exercise(world, |s| Ok(sql.batch_execute(s)?))
}
