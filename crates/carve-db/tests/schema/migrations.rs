use super::*;
use carve_bsp::{
    Entities, Mat3, Model,
    collision::{CollisionBuilder, Level, SOLID, cooked},
};
use carve_db::{BlobStore, FileBlobStore, Kind, MapId, Sqlite, StorageService, blob::hex};
use carve_sim::{Bounds, Vec3};

// A real decoded object backs both the v9 attempts and the incident.
// Break the migration after DDL, roll back, then retry with missing and
// corrupt bytes before accepting the exact original object.
fn seed_pins(db: &mut Inspect, store: &FileBlobStore) -> Result<PathBuf> {
    db.seed(9)?;
    let bounds = Bounds::new(Vec3::splat(-32.), Vec3::splat(32.));
    let mut b = CollisionBuilder::default();
    b.cuboid(bounds, SOLID, 0)?;
    let mut collision = b.finish();
    collision.content.map_sha256 = [0xab; 32];
    collision.content.supplement_sha256 = [0xcf; 32];
    let level = Level {
        collision,
        entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
        models: vec![Model {
            bounds,
            entity: Some(0),
            origin: Vec3::ZERO,
            rotation: Mat3::IDENTITY,
            head: 0,
            faces: 0..0,
        }],
    };
    let data = cooked::cook(
        &level,
        cooked::Source::default(),
        cooked::Provenance::LocalCache,
    )?;
    let blob = store.put(Kind::Simulation, &data)?;
    let packed = hex(blob.sha256);
    let literal = match db {
        Inspect::Lite(_) => format!("x'{packed}'"),
        #[cfg(feature = "postgres")]
        Inspect::Pg(_) => format!("decode('{packed}','hex')"),
    };
    let (a, b) = (db.sha_literal("ab"), db.sha_literal("cf"));
    db.exec(&format!(
        "INSERT INTO sim_revisions VALUES({a},{b},{literal});
        INSERT INTO incident_pins(report,map_sha256,supplement_sha256,rules_sha256,sim_version)
        VALUES(1,{a},{b},{a},'css_bhop_v1');
        INSERT INTO maps(name,revision) VALUES('COURSE',10),('blank',11);
        INSERT INTO catalog(name,current_id) VALUES('course',2);
        INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,
          track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,sim_version)
        SELECT 2,map_sha256,{a},rules_sha256,track,stage,style,player,
          tick_ns,ticks,elapsed_ns,jumps,strafes,sync,sim_version FROM runs WHERE id=1"
    ))?;
    Ok(store.path(blob))
}

fn check_pins(db: &mut Inspect, service: StorageService) -> Result<()> {
    for (table, total) in [("runs", 3), ("incident_pins", 1), ("sim_revisions", 1)] {
        assert_eq!(db.scalar(&format!("SELECT count(*) FROM {table} t JOIN sim_revision_objects o
            ON t.revision_sha256=o.packed_sha256 AND t.map_sha256=o.map_sha256 AND t.supplement_sha256=o.supplement_sha256
            WHERE o.canonical_sha256<>o.packed_sha256"))?,total);
    }
    assert_eq!(db.scalar("SELECT count(*) FROM map_packages p JOIN maps m ON m.id=p.map_id AND m.map_sha256=p.map_sha256")?,1);
    assert_eq!(
        db.scalar("SELECT count(*) FROM runs WHERE provenance='verified_carve'")?,
        4
    );
    // Two v9 directory IDs share gameplay. Preserve the existing split
    // and direct new repacks to the active board. Its other supplement
    // had no v9 object, so it must never acquire a guessed pin.
    assert_eq!(
        db.scalar("SELECT map FROM runs WHERE revision_sha256 IS NULL")?,
        2
    );
    assert_eq!(
        db.scalar("SELECT map_id FROM map_packages WHERE map_sha256 IS NULL")?,
        3
    );
    assert_eq!(
        db.scalar("SELECT id FROM maps WHERE map_sha256 IS NOT NULL")?,
        2
    );
    for (name, dir, expected) in [
        ("course", 9, 1),
        ("course", 10, 2),
        ("Course", 20, 2),
        ("blank", 11, 3),
        ("blank", 22, 3),
    ] {
        let mut world = service.world_gameplay(name, dir, [0xab; 32])?;
        assert_eq!(world.map(name, dir)?, MapId(expected));
    }
    assert_eq!(
        db.scalar("SELECT count(*) FROM map_packages WHERE map_sha256 IS NOT NULL")?,
        5
    );
    assert_eq!(db.scalar("SELECT count(*) FROM maps")?, 3);
    assert_eq!(
        db.scalar("SELECT map FROM runs WHERE revision_sha256 IS NULL")?,
        2
    );
    println!(
        "v9 IDs 1/2 retained, new repack uses active ID 2, empty ID 3 resolved at mount, unmatched run unpinned"
    );
    let missing = db
        .exec(
            "INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,
        track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,sim_version)
        SELECT map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,
               tick_ns,ticks,elapsed_ns,jumps,strafes,sync,sim_version FROM runs LIMIT 1",
        )
        .err()
        .context("accepted unpinned verified run")?;
    assert!(format!("{missing:#}").contains("verified run requires revision"));
    for command in [
        "UPDATE incident_pins SET revision_sha256=revision_sha256",
        "DELETE FROM incident_pins",
    ] {
        assert!(db.exec(command).is_err());
    }
    Ok(())
}

fn damaged_object(path: &Path, mut attempt: impl FnMut() -> Result<()>) -> Result<()> {
    let bytes = fs::read(path)?;
    fs::remove_file(path)?;
    attempt()?;
    fs::write(path, b"damaged")?;
    attempt()?;
    fs::write(path, bytes)?;
    Ok(())
}

#[test]
fn sqlite_interrupted_migration_and_backfill() -> Result<()> {
    let path = fresh("rollback")?;
    let mut db = Inspect::Lite(Connection::open(&path)?);
    let packed = seed_pins(&mut db, &FileBlobStore::for_db(&path)?)?;
    let original = db.run_digest()?;
    db.exec("CREATE TRIGGER interrupt BEFORE UPDATE ON runs BEGIN SELECT RAISE(ROLLBACK,'injected migration failure'); END;")?;
    drop(db);
    let prior = Sha256::digest(fs::read(&path)?);
    assert_eq!(carve_db::archive::preview_sqlite(&path)?, (0, 0));
    assert!(!path.with_extension("sqlite.v9.bak").exists());
    assert_eq!(prior, Sha256::digest(fs::read(&path)?));
    let error = Sqlite::open(&path).err().context("unexpected upgrade")?;
    assert!(
        format!("{error:#}").contains("injected migration failure"),
        "{error:#}"
    );
    assert_eq!(prior, Sha256::digest(fs::read(&path)?));
    let mut db = Inspect::Lite(Connection::open(&path)?);
    let backup = path.with_extension("sqlite.v9.bak");
    let saved = Sha256::digest(fs::read(&backup)?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(backup.metadata()?.permissions().mode() & 0o077, 0);
    }
    assert_eq!(
        Inspect::Lite(Connection::open(&backup)?).run_digest()?,
        original
    );
    assert_eq!(db.scalar("PRAGMA user_version")?, 9);
    db.exec("DROP TRIGGER interrupt")?;
    damaged_object(&packed, || {
        let before = Sha256::digest(fs::read(&path)?);
        let err = Sqlite::open(&path).err().context("unbacked migration")?;
        assert!(format!("{err:#}").contains("migrate simulation"), "{err:#}");
        assert_eq!(db.scalar("PRAGMA user_version")?, 9);
        assert_eq!(
            db.scalar("SELECT count(*) FROM sqlite_schema WHERE name='sim_revision_objects'")?,
            0
        );
        assert_eq!(before, Sha256::digest(fs::read(&path)?));
        Ok(())
    })?;
    drop(Sqlite::open(&path)?);
    assert_eq!(saved, Sha256::digest(fs::read(&backup)?));
    assert_eq!(db.scalar("PRAGMA user_version")?, 11);
    assert_eq!(db.run_digest()?, original);
    check_pins(&mut db, StorageService::sqlite(&path, &[])?)?;
    db.exec("PRAGMA recursive_triggers=OFF")?;
    let created = db.scalar("SELECT created FROM sim_revision_objects")?;
    db.exec("INSERT OR REPLACE INTO sim_revision_objects
      SELECT packed_sha256,canonical_sha256,map_sha256,supplement_sha256,created+1 FROM sim_revision_objects")?;
    assert_eq!(
        db.scalar("SELECT created FROM sim_revision_objects")?,
        created
    );
    assert!(
        db.exec("INSERT OR REPLACE INTO incident_pins SELECT * FROM incident_pins")
            .is_err()
    );
    assert!(
        db.exec("INSERT OR REPLACE INTO runs SELECT * FROM runs")
            .is_err()
    );
    db.exec("DROP TRIGGER immutable_revision")?;
    let error = Sqlite::open(&path)
        .err()
        .context("missing guard accepted")?;
    assert!(
        error
            .to_string()
            .contains("missing immutable_revision trigger")
    );
    println!(
        "SQLite interrupted DDL and missing/corrupt simulation each retained byte-identical v9, synced original backup preserved, retry pinned 3 runs and 1 incident"
    );
    Ok(())
}

#[test]
fn sqlite_backup_includes_committed_wal() -> Result<()> {
    let path = fresh("wal")?;
    let mut db = Inspect::Lite(Connection::open(&path)?);
    db.exec("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0")?;
    db.seed(9)?;
    let digest = db.run_digest()?;
    assert!(path.with_extension("sqlite-wal").metadata()?.len() > 0);
    drop(Sqlite::open(&path)?);
    let mut backup = Inspect::Lite(Connection::open(path.with_extension("sqlite.v9.bak"))?);
    assert_eq!(backup.scalar("PRAGMA user_version")?, 9);
    assert_eq!(backup.run_digest()?, digest);
    assert_eq!(db.scalar("PRAGMA user_version")?, 11);
    Ok(())
}

#[cfg(feature = "postgres")]
pub(super) fn postgres(admin: &mut postgres::Client, dsn: &str, root: &Path) -> Result<()> {
    use carve_db::archive::Archive;
    let mut baseline = None;
    for version in [0, 5, 6, 7, 8, 9, 10] {
        let name = format!("upgrade_{version}_{}", std::process::id());
        admin.batch_execute(&format!("CREATE DATABASE {name}"))?;
        let uri = dsn.replace("dbname=postgres", &format!("dbname={name}"));
        let mut db = Inspect::Pg(Box::new(postgres::Client::connect(&uri, postgres::NoTls)?));
        let path = root.join(&name);
        let store = FileBlobStore::new(&path)?;
        if version == 5 {
            db.exec("CREATE SCHEMA carve; SET search_path=carve,pg_catalog")?;
            db.exec(include_str!("../../src/pg/v5.sql"))?;
            db.exec("INSERT INTO maps(name,revision) VALUES('course',9)")?;
        }
        if matches!(version, 6..=8 | 10) {
            db.seed(version)?;
        }
        if version == 10 {
            db.exec("CREATE TABLE revoked_keys(wrong integer)")?;
            assert!(Archive::postgres(&uri, &path).is_err());
            assert_eq!(db.scalar("SELECT schema_version::bigint FROM meta")?, 10);
            db.exec("DROP TABLE revoked_keys")?;
        }
        if version == 9 {
            let packed = seed_pins(&mut db, &store)?;
            let original = db.run_digest()?;
            db.exec("CREATE FUNCTION fail_upgrade() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN RAISE EXCEPTION 'injected migration failure'; END $$;
                CREATE TRIGGER interrupt BEFORE UPDATE ON runs FOR EACH ROW EXECUTE FUNCTION fail_upgrade()")?;
            let err = Archive::postgres(&uri, &path)
                .err()
                .context("unexpected upgrade")?;
            assert!(
                format!("{err:#}").contains("injected migration failure"),
                "{err:#}"
            );
            let rollback = |db: &mut Inspect| -> Result<()> {
                assert_eq!(db.scalar("SELECT schema_version::bigint FROM meta")?, 9);
                assert_eq!(db.scalar("SELECT count(*) FROM pg_class WHERE oid=to_regclass('carve.sim_revision_objects')")?,0);
                assert_eq!(db.run_digest()?, original);
                Ok(())
            };
            rollback(&mut db)?;
            db.exec("DROP TRIGGER interrupt ON runs; DROP FUNCTION fail_upgrade()")?;
            damaged_object(&packed, || {
                let err = Archive::postgres(&uri, &path)
                    .err()
                    .context("unbacked upgrade")?;
                assert!(format!("{err:#}").contains("migrate simulation"), "{err:#}");
                rollback(&mut db)
            })?;
        }
        let service = StorageService::postgres(&uri, store, &[])?;
        db.exec("SET search_path=carve,pg_catalog")?;
        assert_eq!(db.scalar("SELECT schema_version::bigint FROM meta")?, 11);
        if version == 9 {
            check_pins(&mut db, service)?;
            println!(
                "PostgreSQL interrupted DDL and missing/corrupt simulation rolled back to v9, retry pinned 3 runs and 1 incident"
            );
        } else {
            drop(service);
        }
        // A fixed psql restriction key removes pg_dump's single random
        // field. Compare all table, index, function, view and trigger DDL.
        let dump = std::process::Command::new("pg_dump")
            .args([
                "--schema-only",
                "--no-owner",
                "--no-acl",
                "--schema=carve",
                "--restrict-key=CarveSchemaFixture",
                &name,
            ])
            .output()?;
        anyhow::ensure!(
            dump.status.success(),
            "pg_dump: {}",
            String::from_utf8_lossy(&dump.stderr)
        );
        let shape = String::from_utf8(dump.stdout)?;
        assert!(shape.contains("CREATE TABLE carve.sim_revision_objects"));
        assert!(shape.contains("CREATE TABLE carve.revoked_keys"));
        assert!(
            shape.contains("CREATE INDEX audit_by_detail ON carve.audit_log USING btree (detail)")
        );
        assert!(shape.contains("CREATE TRIGGER revoked_key_change"));
        let digest = hex(Sha256::digest(shape.as_bytes()).into());
        println!("PostgreSQL v{version} → v11 full pg_dump DDL SHA-256 {digest}");
        let reference = baseline.get_or_insert_with(|| shape.clone());
        assert_eq!(shape.lines().count(), reference.lines().count());
        for (old, new) in reference.lines().zip(shape.lines()) {
            assert_eq!(old, new);
        }
        db.exec("ALTER TABLE sim_revision_objects DISABLE TRIGGER immutable_revision")?;
        let error = Archive::postgres(&uri, &path)
            .err()
            .context("disabled guard accepted")?;
        assert!(
            error
                .to_string()
                .contains("missing or disabled immutable_revision trigger")
        );
        db.exec("ALTER TABLE sim_revision_objects ENABLE TRIGGER immutable_revision")?;
        db.exec("ALTER TABLE revoked_keys DISABLE TRIGGER revoked_key_change")?;
        let err = Archive::postgres(&uri, &path)
            .err()
            .context("missing policy guard accepted")?;
        assert!(
            err.to_string()
                .contains("missing or disabled revoked_key_change trigger")
        );
        db.exec("ALTER TABLE revoked_keys ENABLE TRIGGER revoked_key_change")?;
        db.exec("UPDATE meta SET schema_version=12")?;
        let error = Archive::postgres(&uri, &path)
            .err()
            .context("opened future version")?;
        assert!(
            error
                .to_string()
                .contains("unsupported PostgreSQL schema v12")
        );
        assert_eq!(db.scalar("SELECT schema_version::bigint FROM meta")?, 12);
    }
    Ok(())
}

#[test]
fn sqlite_v10_failure_is_atomic_and_v11_requires_publication_guards() -> Result<()> {
    let path = fresh("v10-rollback")?;
    let mut db = Inspect::Lite(Connection::open(&path)?);
    db.seed(10)?;
    let digest = db.run_digest()?;
    db.exec("CREATE TABLE revoked_keys(wrong INTEGER)")?;
    assert!(Sqlite::open(&path).is_err());
    assert_eq!(db.scalar("PRAGMA user_version")?, 10);
    assert_eq!(db.run_digest()?, digest);
    db.exec("DROP TABLE revoked_keys")?;
    drop(Sqlite::open(&path)?);
    assert_eq!(db.scalar("PRAGMA user_version")?, 11);
    assert_eq!(db.run_digest()?, digest);
    db.exec("DROP TRIGGER policy_revoked_keys_DELETE")?;
    assert!(Sqlite::open(&path).is_err());
    Ok(())
}
