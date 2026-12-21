//! Drive the real world, writer, operator CLI and verifier on one synthetic course.
use super::*;
use anyhow::ensure;
use carve_db::{
    Blob, Hash, MapId, Principal, Provenance, Record, StorageService,
    archive::{MediaId, Request},
    authority::{Eligibility, Operation, Provision, manage},
    blob::hex,
};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const NAME: &str = "surf_repack";

impl Fixture {
    fn service(&self) -> Result<StorageService> {
        let catalog = [NAME.into()];
        match self {
            Self::Lite(path) => StorageService::sqlite(path, &catalog),
            #[cfg(feature = "postgres")]
            Self::Pg(dsn, _) => StorageService::postgres(dsn, self.blobs()?, &catalog),
        }
    }

    fn scalar(&self, query: &str) -> Result<i64> {
        Ok(match self {
            Self::Lite(path) => {
                rusqlite::Connection::open(path)?.query_row(query, [], |r| r.get(0))?
            }
            #[cfg(feature = "postgres")]
            Self::Pg(..) => {
                let Archive::Postgres(mut sql, ..) = self.archive()? else {
                    anyhow::bail!("wrong archive")
                };
                sql.query_one(query, &[])?.try_get(0)?
            }
        })
    }

    fn guards(&self) -> Result<()> {
        for statement in [
            "UPDATE sim_revision_objects SET created=created+1",
            "DELETE FROM sim_revision_objects",
            "UPDATE runs SET revision_sha256=NULL",
            "UPDATE runs SET provenance='legacy_imported'",
        ] {
            match self {
                Self::Lite(path) => assert!(
                    rusqlite::Connection::open(path)?
                        .execute(statement, [])
                        .is_err()
                ),
                #[cfg(feature = "postgres")]
                Self::Pg(..) => {
                    let Archive::Postgres(mut sql, ..) = self.archive()? else {
                        anyhow::bail!("wrong archive")
                    };
                    let err = sql
                        .execute(statement, &[])
                        .err()
                        .context("unexpected mutation")?;
                    ensure!(
                        err.as_db_error()
                            .is_some_and(|e| e.code().code() == "P0001"),
                        "{err:#}"
                    );
                }
            }
        }
        Ok(())
    }

    fn manage(&self, args: &[&str], ok: bool) -> Result<String> {
        self.operator(args, ok, None)
    }

    fn operator(&self, args: &[&str], ok: bool, settings: Option<&Path>) -> Result<String> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_carve-server"));
        let (path, connection) = match self {
            Self::Lite(path) => (path, format!("database = {path:?}\n")),
            #[cfg(feature = "postgres")]
            Self::Pg(dsn, path) => {
                cmd.env("CARVE_TEST_DB_URL", dsn);
                (
                    path,
                    format!("postgres_env = \"CARVE_TEST_DB_URL\"\nblob_dir = {path:?}\n"),
                )
            }
        };
        if let Some(dir) = settings {
            let config = dir.join("operator.toml");
            fs::write(
                &config,
                format!("{connection}[auth]\nsanction_hmac_key_file = 'test.key'\n"),
            )?;
            cmd.arg("--config").arg(config);
        } else {
            match self {
                Self::Lite(_) => {
                    cmd.args(["--no-config", "--db"]).arg(path);
                }
                #[cfg(feature = "postgres")]
                Self::Pg(..) => {
                    let config = path.with_extension("toml");
                    fs::write(&config, connection)?;
                    cmd.arg("--config").arg(config);
                }
            }
        }
        let output = cmd.arg("--manage").args(args).output()?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        ensure!(output.status.success() == ok, "{args:?} {text}");
        eprintln!("{} {text}", args[0]);
        Ok(text)
    }
}

fn reserve(source: &Fixture) -> Result<AccountId> {
    manage(
        source.source(),
        Operation::Account(Principal::new("root", "test", "17")?, Provision::Reserve),
    )?
    .context("player")
}

fn world(service: &StorageService, arena: Arc<Arena>) -> Result<Server> {
    let store = service.world_gameplay(
        &arena.name,
        arena.identity.directory,
        arena.map.collision.content.map_sha256,
    )?;
    let mut server = Server::new(arena, Physics::BHOP, store)?;
    server
        .host
        .network(carve_plugins::NetworkCompetition::Ranked)?;
    Ok(server)
}

fn replay(source: &Fixture, record: &Record, expected: &[u8]) -> Result<Vec<u8>> {
    let proof = source.archive()?.ranked(record.id)?;
    assert_eq!(proof.revision, expected);
    let map = Map::compile(cooked::decode(&proof.revision)?.0)?;
    let result = cin::verify(&map, &proof.data)?;
    assert_eq!(result.run, record.run);
    assert_eq!(result.splits, proof.splits);
    assert_eq!(result.signals.flags, [0; 3]);
    eprintln!(
        "record {} replay {} ns, delta 0 ns, {} splits, 0 alerts",
        record.id.0,
        record.run.elapsed_ns,
        result.splits.len()
    );
    Ok(proof.data)
}

fn cook(dir: &Path, directory: u32, compression: i32) -> Result<(Arc<Arena>, Vec<u8>)> {
    let dir = dir.join(format!("{directory}-level{compression}"));
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{NAME}.cvmap-sim"));
    let (mut level, _) = cooked::decode(&common::arena()?.map.revision(42, 0).encode()?)?;
    if directory == 3003 {
        let mut builder = carve_bsp::collision::CollisionBuilder::default();
        builder.cuboid(
            carve_sim::Bounds::new(
                carve_sim::Vec3::splat(-30000.),
                carve_sim::Vec3::new(28000., 30000., 0.),
            ),
            carve_bsp::collision::SOLID,
            0,
        )?;
        level.collision = builder.finish();
    }
    // CollisionBuilder has no BSP file. Use the synthetic level's decoded
    // section digest as its gameplay identity before packaging it.
    let bytes = cooked::cook(
        &level,
        cooked::Source::default(),
        cooked::Provenance::LocalCache,
    )?;
    level.collision.content.map_sha256 = cooked::canonical_sha256(&bytes)?;
    let packed = cooked::cook_with_level(
        &level,
        cooked::Source {
            directory,
            gameplay: 99,
            supplement: 0,
        },
        cooked::Provenance::LocalCache,
        compression,
    )?;
    let staged = dir.join("staged");
    fs::write(&staged, &packed)?;
    let (level, manifest) = cooked::open(&staged)?;
    fs::rename(staged, &path)?;
    let cached = Arena::from_cooked(Path::new("surf_repack.bsp"), &path, level, manifest)?;
    let origin = cached.map.revision(directory, 0);
    assert_eq!(origin.encode()?, packed);
    let arena = Arena::open(&path, None)?;
    assert_eq!(arena.map.revision(directory, 0).encode()?, packed);
    // Even an otherwise valid replacement cannot change the loaded pin.
    let other = cooked::cook_with_level(
        &cached.map,
        cooked::Source {
            directory,
            gameplay: 99,
            supplement: 0,
        },
        cooked::Provenance::LocalCache,
        if compression == 3 { 9 } else { 3 },
    )?;
    assert_ne!(other, packed);
    fs::write(&path, other)?;
    assert!(origin.encode().is_err());
    assert!(arena.map.revision(directory, 0).encode().is_err());
    fs::write(&path, &packed)?;
    Ok((arena, packed))
}

fn lineage(source: &Fixture, record: &Record, dir: &Path) -> Result<()> {
    let service = source.service()?;
    let board = record.run.board;
    let a = board.content.map_sha256;
    let mut repack = service.world_gameplay("SURF_REPACK", 2002, a)?;
    assert_eq!(repack.map("SURF_REPACK", 2002)?, MapId(1));
    assert_eq!(repack.top(board, 0, 10)?, std::slice::from_ref(record));
    assert_eq!(repack.zones(MapId(1))?.len(), 3);
    assert_eq!(source.scalar("SELECT count(*) FROM map_packages WHERE map_id=1 AND directory_revision IN (1001,2002) AND name='surf_repack'")?,2);
    let (repacked, _) = cook(dir, 2002, 9)?;
    assert_eq!(repacked.map.collision.content, board.content);
    let mut runner = world(&service, repacked)?;
    let slot = runner.join_as(record.run.player, "test", "Aster", false)?;
    let actual = runner.session(slot).context("runner")?.runner.board();
    assert_eq!(actual, board);
    assert_eq!(
        runner.host.storage().best(actual, None)?.as_ref(),
        Some(record)
    );
    let (other_arena, _) = cook(dir, 3003, 3)?;
    let b = other_arena.map.collision.content.map_sha256;
    assert_ne!(a, b);
    assert!(service.world_gameplay(NAME, 2002, b).is_err());
    let mut changed = service.world_gameplay(NAME, 3003, b)?;
    assert_eq!(changed.map(NAME, 3003)?, MapId(2));
    let mut other = board;
    other.map = MapId(2);
    other.content.map_sha256 = b;
    assert!(changed.top(other, 0, 10)?.is_empty());
    assert!(changed.zones(MapId(2))?.is_empty());
    let _new_world = world(&service, other_arena)?;
    drop(service.world_gameplay(NAME, 3003, b)?);
    assert_eq!(
        source.scalar("SELECT current_id FROM catalog WHERE lower(name)='surf_repack'")?,
        2
    );
    assert_eq!(
        source.scalar("SELECT count(*) FROM records WHERE map=2")?,
        0
    );
    eprintln!("surf_repack dirs 1001,2002,3003 IDs 1,1,2 records 1,1,0 zones 3,3,0");
    Ok(())
}

fn imported(source: &Fixture, record: &Record, dir: &Path) -> Result<()> {
    let mut run = record.run;
    run.elapsed_ns = 0;
    let import = |run| manage(source.source(), Operation::ImportLegacyRun(run));
    assert!(import(run).is_err());
    run.elapsed_ns = record.run.elapsed_ns - 1;
    import(run)?;
    let service = source.service()?;
    let db = service.world_gameplay(NAME, 2002, run.board.content.map_sha256)?;
    let best = db.best(run.board, None)?.context("imported record")?;
    assert_eq!(best.run, run);
    assert_eq!(best.provenance, Provenance::LegacyImported);
    assert_eq!(best.provenance.badge(), " [historical]");
    {
        let (arena, _) = cook(dir, 2002, 9)?;
        let mut game = world(&service, arena)?;
        let id = game.join_as(run.player, "test", "Aster", false)?;
        let session = game.session_mut(id).context("legacy WR viewer")?;
        let card = session.context();
        assert_eq!(card.wr_ns, Some(run.elapsed_ns));
        assert!(card.historical && card.holder.is_some());
        // A live broadcast moves the clock ahead of the rank projection.
        carve_plugins::WorldRecord::new(
            carve_db::Run {
                elapsed_ns: run.elapsed_ns - 1,
                ..run
            },
            &[],
        )
        .apply(&mut session.runner);
        let card = session.context();
        assert!(!card.historical && card.holder.is_none());
        assert_eq!(card.wr_ns, Some(run.elapsed_ns - 1));
    }
    assert_eq!(source.scalar("SELECT count(*) FROM runs WHERE provenance='legacy_imported'
        AND cin_sha256 IS NULL AND cgh_sha256 IS NULL AND cin_inline IS NULL AND revision_sha256 IS NULL")?,1);
    let error = "legacy imported record has no Carve proof";
    assert_eq!(
        source
            .archive()?
            .ranked(best.id)
            .err()
            .context("got a proof")?
            .to_string(),
        error
    );
    assert_eq!(
        db.replay(best.id).err().context("got a ghost")?.to_string(),
        error
    );
    let (tx, rx) = std::sync::mpsc::channel();
    db.request_media(Request {
        id: MediaId::Record(best.id),
        done: Box::new(move |result| {
            let _ = tx.send(result.err().map(|e| e.to_string()));
        }),
    })?;
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5))?
            .as_deref(),
        Some(error)
    );
    drop((db, service));
    manage(
        source.source(),
        Operation::Review(best.id, Eligibility::Invalidated),
    )?;
    let original = source
        .service()?
        .world_gameplay(NAME, 1001, run.board.content.map_sha256)?;
    assert_eq!(original.best(run.board, None)?.as_ref(), Some(record));
    eprintln!(
        "legacy import rejected invalid time, published historical PB, rejected proof and ghost, then restored verified PB on invalidation"
    );
    Ok(())
}

fn operator_sanctions(source: &Fixture, dir: &Path) -> Result<()> {
    let run = |verb, ok| source.operator(&[verb, "root", "test", "17"], ok, Some(dir));
    source.manage(&["ban", "root", "test", "17"], true)?;
    assert!(
        source
            .manage(&["erase", "root", "test", "17"], false)?
            .contains("sanction_hmac_key_file")
    );
    for length in [31, 33] {
        fs::write(dir.join("test.key"), vec![42; length])?;
        assert!(run("erase", false)?.contains("expected 32-byte sanction key"));
    }
    assert_eq!(
        source.scalar("SELECT count(*) FROM identities WHERE issuer='root' AND subject='17'")?,
        1
    );
    fs::write(dir.join("test.key"), [42; 32])?;
    run("erase", true)?;
    assert!(run("reserve", false)?.contains("Banned"));
    assert_eq!(source.scalar("SELECT count(*) FROM sanction_blocks")?, 1);
    run("unban", true)?;
    assert_eq!(source.scalar("SELECT count(*) FROM sanction_blocks")?, 0);
    run("reserve", true)?;
    Ok(())
}

fn bad_canonical(source: &Fixture, original: &[u8], dir: &Path) -> Result<()> {
    // A real packed object with a deliberately incorrect *database*
    // canonical digest cannot be fixed by reinstalling the same bytes.
    let (level, mut manifest) = cooked::decode(original)?;
    manifest.source.directory += 1;
    let data = cooked::cook(&level, manifest.source, cooked::Provenance::LocalCache)?;
    let blob = source.blobs()?.put(Kind::Simulation, &data)?;
    let donor = dir.join("canonical-donor");
    FileBlobStore::new(&donor)?.put(Kind::Simulation, &data)?;
    let stmt="INSERT INTO sim_revision_objects SELECT $1,packed_sha256,map_sha256,supplement_sha256,created
        FROM sim_revision_objects ORDER BY created,packed_sha256 LIMIT 1";
    match source {
        Fixture::Lite(path) => {
            rusqlite::Connection::open(path)?.execute(stmt, [blob.sha256])?;
        }
        #[cfg(feature = "postgres")]
        Fixture::Pg(..) => {
            let Archive::Postgres(mut sql, ..) = source.archive()? else {
                anyhow::bail!("wrong archive")
            };
            sql.execute(stmt, &[&blob.sha256.as_slice()])?;
        }
    }
    let failure = source.manage(
        &["check", "--repair-from", donor.to_str().context("donor")?],
        false,
    )?;
    assert!(failure.contains(&hex(blob.sha256)));
    assert_eq!(
        failure
            .matches("canonical simulation digest mismatch")
            .count(),
        2
    );
    Ok(())
}

fn storage(source: Fixture) -> Result<()> {
    let dir = Fixture::sqlite_path()?.with_extension("recovery");
    let (arena_a, a) = cook(&dir, 1001, 3)?;
    let (arena_b, b) = cook(&dir, 1001, 9)?;
    let canonical = cooked::canonical_sha256(&a)?;
    assert_eq!(canonical, cooked::canonical_sha256(&b)?);
    let packed_a = Hash::from(Sha256::digest(&a));
    let packed_b = Hash::from(Sha256::digest(&b));
    assert_ne!(packed_a, packed_b);
    eprintln!(
        "canonical {} packed L3 {} L9 {}",
        hex(canonical),
        hex(packed_a),
        hex(packed_b)
    );
    let sha = arena_a.map.collision.content.map_sha256;
    let service = source.service()?;
    let mut zones = service.world_gameplay(NAME, 1001, sha)?;
    let map = zones.map(NAME, 1001)?;
    assert_eq!(map, MapId(1));
    common::add_course_on(zones.as_mut(), map)?;
    drop(zones);
    let player = reserve(&source)?;
    let mut first = world(&service, arena_a)?;
    let slot = first.join_as(player, "test", "Aster", false)?;
    let record = finish(&mut first, slot, player, 400.)?;
    assert_eq!(record.provenance, Provenance::VerifiedCarve);
    assert_eq!(record.run.board.map, MapId(1));
    let data = replay(&source, &record, &a)?;
    let mut second = world(&service, arena_b)?;
    // Subscription is a FIFO barrier after the mount, without unmounting A.
    let again = service.world_gameplay(NAME, 1001, sha)?;
    assert_eq!(
        again.top(record.run.board, 0, 10)?,
        std::slice::from_ref(&record)
    );
    assert_eq!(
        source.scalar("SELECT count(*) FROM sim_revision_objects")?,
        2
    );
    assert_eq!(
        source.scalar("SELECT count(DISTINCT canonical_sha256) FROM sim_revision_objects")?,
        1
    );
    assert_eq!(source.scalar("SELECT count(*) FROM runs r JOIN sim_revisions s USING(map_sha256,supplement_sha256) WHERE r.revision_sha256<>s.revision_sha256")?,1);
    // Finish again from both concurrent worlds after B became current.
    // These are non-PBs, so there is no new media to fall back on.
    first.leave(slot);
    for game in [&mut first, &mut second] {
        let slot = game.join_as(player, "test", "Aster", false)?;
        assert_eq!(finish(game, slot, player, 160.)?, record);
        game.leave(slot);
    }
    assert_eq!(source.scalar("SELECT count(*) FROM runs WHERE provenance='verified_carve' AND revision_sha256 IS NOT NULL")?,3);
    assert_eq!(
        source.scalar(
            "SELECT count(*) FROM runs r JOIN sim_revisions s USING(map_sha256,supplement_sha256)
        WHERE r.revision_sha256<>s.revision_sha256"
        )?,
        2
    );
    eprintln!(
        "simultaneous L3/L9 worlds pinned attempts to their own exact mount, including non-PBs"
    );
    let orphan = {
        let blobs = source.blobs()?;
        blobs.path(blobs.put(Kind::Inputs, b"interrupted installation")?)
    };
    {
        let mut archive = source.archive()?;
        assert_eq!(archive.gc(false)?.0, 1);
        assert_eq!(
            archive
                .gc(true)
                .err()
                .context("live GC succeeded")?
                .to_string(),
            "realm is active; stop all servers before destructive gc"
        );
        assert!(orphan.is_file());
    }
    source.guards()?;
    let backup = dir.join("backup");
    source.manage(&["backup", backup.to_str().context("backup path")?], true)?;
    drop((again, first, second, service));
    let mut offline = source.archive()?;
    assert_eq!(offline.gc(true)?.0, 1);
    assert!(!orphan.exists());
    assert_eq!(offline.gc(false)?.0, 0);
    drop(offline);
    let path =
        |kind, sha256| -> Result<PathBuf> { Ok(source.blobs()?.path(Blob { kind, sha256 })) };
    let simulation = path(Kind::Simulation, packed_a)?;
    let cin = path(Kind::Inputs, Sha256::digest(&data).into())?;
    assert_eq!(fs::read(path(Kind::Simulation, packed_b)?)?, b);
    assert_eq!(fs::read(&simulation)?, a);
    assert_eq!(replay(&source, &record, &a)?, data);
    eprintln!("live destructive GC refused, offline sweep deleted only the orphan");
    for file in [&simulation, &cin] {
        let mut bytes = fs::read(file)?;
        bytes[7] ^= 1;
        fs::write(file, bytes)?;
    }
    let error = source.manage(&["check"], false)?;
    for file in [&simulation, &cin] {
        assert!(error.contains(file.file_name().context("blob")?.to_str().context("path")?));
    }
    let foreign = dir.join("invalid-donor");
    for file in [&simulation, &cin] {
        let shard = foreign.join(file.parent().and_then(Path::file_name).context("shard")?);
        fs::create_dir_all(&shard)?;
        fs::write(
            shard.join(file.file_name().context("blob")?),
            b"bad donor bytes",
        )?;
    }
    let failure = source.manage(
        &["check", "--repair-from", foreign.to_str().context("donor")?],
        false,
    )?;
    assert_eq!(failure.matches("donor rejected").count(), 2);
    assert_eq!(fs::read(&simulation)?.len(), a.len());
    assert_eq!(fs::read(&cin)?.len(), data.len());
    fs::remove_file(&cin)?;
    assert!(source.manage(&["check"], false)?.contains("missing blob"));
    let donor = backup.join("blobs");
    let repair = source.manage(
        &["check", "--repair-from", donor.to_str().context("donor")?],
        true,
    )?;
    assert!(repair.contains("2 repaired"));
    source.manage(&["check"], true)?;
    assert_eq!(replay(&source, &record, &a)?, data);
    restore(&source, &backup, &record, &a)?;
    lineage(&source, &record, &dir)?;
    imported(&source, &record, &dir)?;
    operator_sanctions(&source, &dir)?;
    source.manage(&["check"], true)?;
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn sqlite_storage_contracts() -> Result<()> {
    storage(Fixture::sqlite()?)
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_storage_contracts() -> Result<()> {
    storage(Fixture::pg()?)
}

fn restore(source: &Fixture, backup: &Path, record: &Record, a: &[u8]) -> Result<()> {
    let dir = backup.with_file_name("restored");
    fs::create_dir(&dir)?;
    let db = match source {
        Fixture::Lite(_) => "carve.sqlite",
        #[cfg(feature = "postgres")]
        Fixture::Pg(..) => "carve.dump",
    };
    let blobs = if db == "carve.sqlite" {
        dir.join("carve.sqlite.blobs")
    } else {
        dir.join("blobs")
    };
    let manifest = fs::read_to_string(backup.join("MANIFEST.sha256"))?;
    assert_eq!(manifest.lines().count(), 5);
    for line in manifest.lines() {
        let (sha, name) = line.split_once("  ").context("manifest format")?;
        let data = fs::read(backup.join(name))?;
        assert_eq!(sha, hex(Sha256::digest(&data).into()));
        let target = if name == db {
            dir.join(db)
        } else {
            ensure!(
                name.starts_with("blobs/") && !name.contains(".."),
                "bad blob name"
            );
            blobs.join(&name[6..])
        };
        fs::create_dir_all(target.parent().context("parent")?)?;
        fs::write(target, data)?;
    }
    let verify = |restored: Fixture| -> Result<()> {
        restored.manage(&["check"], true)?;
        replay(&restored, record, a)?;
        // A completely missing blob tree still yields the entire list.
        fs::rename(&blobs, dir.join("offsite"))?;
        let missing = restored.manage(&["check"], false)?;
        assert_eq!(missing.matches("missing blob").count(), 4);
        let repair = restored.manage(
            &[
                "check",
                "--repair-from",
                backup.join("blobs").to_str().context("donor")?,
            ],
            true,
        )?;
        assert!(repair.contains("4 repaired"));
        replay(&restored, record, a)?;
        bad_canonical(&restored, a, &dir)?;
        Ok(())
    };
    match source {
        Fixture::Lite(_) => verify(Fixture::Lite(dir.join(db)))?,
        #[cfg(feature = "postgres")]
        Fixture::Pg(_, root) => {
            let host = root
                .parent()
                .context("private test cluster")?
                .join("restore");
            let cluster = FreshCluster::start(host)?;
            let restore = Command::new("pg_restore")
                .args([
                    "--exit-on-error",
                    "--single-transaction",
                    "--no-owner",
                    "--no-privileges",
                    "--dbname=postgres",
                ])
                .arg(dir.join(db))
                .env("PGHOST", &cluster.0)
                .status()?;
            ensure!(restore.success(), "pg_restore failed");
            let dsn = format!(
                "host={} dbname=postgres user={}",
                cluster.0.display(),
                std::env::var("PGUSER")?
            );
            verify(Fixture::Pg(dsn, blobs.clone()))?;
            cluster.stop()?;
        }
    }
    eprintln!("verified manifest and restored {db} + blobs independently");
    Ok(())
}

#[cfg(feature = "postgres")]
struct FreshCluster(PathBuf);

#[cfg(feature = "postgres")]
impl FreshCluster {
    fn start(host: PathBuf) -> Result<Self> {
        fs::create_dir(&host)?;
        let cluster = Self(host);
        let data = cluster.0.join("data");
        let init = Command::new("initdb")
            .arg("-D")
            .arg(&data)
            .args([
                "--no-locale",
                "-E",
                "UTF8",
                "--auth-local=trust",
                "--auth-host=reject",
            ])
            .stdout(std::process::Stdio::null())
            .status()?;
        ensure!(init.success(), "initdb failed");
        ensure!(
            fs::read_to_string(data.join("PG_VERSION"))?.trim() == "18",
            "requires PG18"
        );
        let mut start = Command::new("pg_ctl");
        let state = start
            .arg("-D")
            .arg(&data)
            .arg("-l")
            .arg(cluster.0.join("server.log"))
            .arg("-o")
            .arg(format!("-h '' -k '{}'", cluster.0.display()))
            .args(["-w", "start"])
            .status()?;
        ensure!(state.success(), "restore cluster failed to start");
        eprintln!(
            "started fresh PostgreSQL 18 restore cluster at {}",
            cluster.0.display()
        );
        Ok(cluster)
    }

    fn stop(&self) -> Result<()> {
        let data = self.0.join("data");
        if data.join("postmaster.pid").is_file() {
            let state = Command::new("pg_ctl")
                .arg("-D")
                .arg(&data)
                .args(["-m", "fast", "-w", "stop"])
                .status()?;
            ensure!(state.success(), "restore cluster stop failed");
        }
        if self.0.is_dir() {
            fs::remove_dir_all(&self.0)?;
            eprintln!("cleaned fresh restore cluster");
        }
        Ok(())
    }
}

#[cfg(feature = "postgres")]
impl Drop for FreshCluster {
    fn drop(&mut self) {
        if let Err(err) = self.stop() {
            eprintln!("restore cleanup failed {err:#}")
        }
    }
}
