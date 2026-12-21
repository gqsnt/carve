mod common;
#[path = "archive/storage.rs"]
mod storage;
use anyhow::{Context, Result};
use carve_bsp::collision::cooked;
use carve_db::{
    AccountId, AdminPort, BlobStore, FileBlobStore, Kind, Sqlite, Store,
    archive::{Archive, IncidentId},
};
use carve_net::{Input, TickInput};
use carve_plugins::cin;
use carve_server::{Arena, Server};
use carve_sim::{Physics, UserCmd, game::Map};
use std::path::PathBuf;
use std::sync::Arc;

enum Fixture {
    Lite(PathBuf),
    #[cfg(feature = "postgres")]
    Pg(String, PathBuf),
}
impl Fixture {
    fn sqlite() -> Result<Self> {
        Ok(Self::Lite(Self::sqlite_path()?))
    }
    fn sqlite_path() -> Result<PathBuf> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
        std::fs::create_dir_all(&dir)?;
        Ok(dir.join(format!(
            "incident-{}-{seq}-{}.db",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        )))
    }
    #[cfg(feature = "postgres")]
    fn pg() -> Result<Self> {
        let host = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scratch")
            .canonicalize()?;
        let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
        anyhow::ensure!(
            host.parent() == Some(&root)
                && host.join("data/postmaster.pid").is_file()
                && dsn
                    == format!(
                        "host={} dbname=postgres user={}",
                        host.display(),
                        std::env::var("PGUSER")?
                    ),
            "private test cluster required"
        );
        let name = format!(
            "archive_{}_{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        );
        anyhow::ensure!(
            std::process::Command::new("createdb")
                .arg(&name)
                .status()?
                .success(),
            "fixture database creation failed"
        );
        Ok(Self::Pg(
            dsn.replace("dbname=postgres", &format!("dbname={name}")),
            host.join(name),
        ))
    }
    fn store(&self, revision: u32) -> Result<Box<dyn Store>> {
        Ok(match self {
            Self::Lite(path) => {
                let mut sql = Sqlite::open(path)?;
                sql.map("test", revision)?;
                Box::new(sql)
            }
            #[cfg(feature = "postgres")]
            Self::Pg(dsn, _) => {
                carve_db::serve_postgres(dsn, self.blobs()?, "test", revision, &[])?
            }
        })
    }
    fn blobs(&self) -> Result<FileBlobStore> {
        match self {
            Self::Lite(path) => FileBlobStore::for_db(path),
            #[cfg(feature = "postgres")]
            Self::Pg(_, path) => FileBlobStore::new(path),
        }
    }
    fn archive(&self) -> Result<Archive> {
        match self {
            Self::Lite(path) => Archive::sqlite(path),
            #[cfg(feature = "postgres")]
            Self::Pg(dsn, path) => Archive::postgres(dsn, path),
        }
    }
}

fn replaced() -> Result<Arc<Arena>> {
    let arena = common::arena()?;
    let (mut level, _) = cooked::decode(&arena.map.revision(42, 0).encode()?)?;
    level.collision.content.map_sha256 = [91; 32];
    level.collision.content.supplement_sha256 = [31; 32];
    Ok(Arc::new(Arena {
        name: arena.name.clone(),
        map: Map::compile(level)?,
        identity: carve_net::Identity {
            directory: 43,
            gameplay_sha256: [91; 32],
            supplement_sha256: [31; 32],
            ..arena.identity
        },
        reads: Default::default(),
        extra_hulls: 0,
    }))
}
fn playback(server: &mut Server, slot: usize, ticks: u32, cin: bool) -> Result<()> {
    let empty = vec![None; server.capacity()];
    for _ in 0..500 {
        assert_eq!(server.tick(&empty).errors, 0);
        if let Some(view) = server.session(slot).context("spectator")?.runner.playback() {
            assert_eq!(view.last, ticks);
            assert_eq!(view.cin, cin);
            server.command(slot, "!seek pause")?;
            server.command(slot, "!seek step")?;
            assert_eq!(
                server
                    .session(slot)
                    .context("spectator")?
                    .runner
                    .playback()
                    .context("playback")?
                    .tick,
                1
            );
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    anyhow::bail!("archive not delivered")
}
// The retired 1f1f8bf producer recorded this synthetic common::arena()
// session with three resets. Only this fixture writes historical rows.
fn historical_incident(source: &Fixture, arena: &Arena) -> Result<()> {
    let store = source.blobs()?;
    let raw = include_str!("fixtures/legacy-incident.hex").trim();
    let data = raw
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect::<Result<Vec<_>>>()?;
    let cin = store.put(Kind::Inputs, &data)?;
    assert_eq!(
        carve_db::blob::hex(cin.sha256),
        "0379607f73400d4d3c4eb8ad40a38a4e7f64c7a740d06e0316b3fdc75512dc05"
    );
    use carve_db::incident::{Event, Pin};
    let pin = Pin {
        content: arena.map.collision.content,
        rules: carve_db::blob::parse_hash(
            "7a7edbf4332b7d76466e7e2687faf90dbf28914fd1b78a2d8248cf90d67dc0f2",
        )?,
        version: carve_sim::SimVersion::BhopV2,
    };
    cin::inspect_incident(&arena.map, &data, pin)?;
    let target = AccountId::guest(93);
    let revision = arena.map.revision(42, 0);
    let mut archive = source.archive()?;
    let report = Event::Report {
        reporter: AccountId(1),
        target,
        reason: "check run",
        chat: "CTX1 source=authorized scope=recipient window=32 evicted=0 lane_dropped=0 byte_omitted=0 included=1\n1\t1\t1000\tsubject\tonly the reporter should see this\n",
    };
    assert!(matches!(
        archive.retain_incident(report, pin, &revision, &data)?,
        IncidentId::Report(1)
    ));
    assert!(matches!(
        archive.retain_incident(
            Event::Flag {
                target,
                kind: "example",
                tick: 3333
            },
            pin,
            &revision,
            &data
        )?,
        IncidentId::Flag(1)
    ));
    Ok(())
}

fn replay_incident(source: Fixture) -> Result<()> {
    {
        let mut course = source.store(42)?;
        common::add_course(course.as_mut())?;
    }
    let arena = common::arena()?;
    let mut server = Server::new(arena.clone(), Physics::BHOP, source.store(42)?)?;
    let runner = server.join_as(AccountId::guest(93), "guest", "subject", false)?;
    let principal = carve_db::Principal::new("root", "test", "55")?;
    let owner = carve_db::authority::manage(
        source.source(),
        carve_db::authority::Operation::Account(principal, carve_db::authority::Provision::Reserve),
    )?
    .context("reporter")?;
    let writer = server.join_as(owner, "test", "reporter", false)?;
    for tick in 1..=3333 {
        if tick == 644 {
            server.command(runner, "!r")?;
        }
        if tick == 1050 || tick == 1140 {
            server.command(runner, "!noclip")?;
        }
        let view_epoch = server.session(runner).context("runner")?.runner.view_epoch;
        let mut batch = vec![None; server.capacity()];
        batch[runner] = Some(TickInput {
            tick,
            input: Input {
                view_epoch,
                cmd: UserCmd {
                    yaw: (tick % 30) as f32,
                    ..Default::default()
                },
            },
            line: None,
            missing: false,
        });
        assert_eq!(server.tick(&batch).errors, 0);
    }
    server.command(runner, "say only the reporter should see this")?;
    for _ in 0..50 {
        server.broadcast(format_args!("notice"));
    }
    server.command(writer, "!report subject check run")?;
    let r = &server.session(runner).context("runner")?.runner;
    let board = r.board();
    historical_incident(&source, &arena)?;
    assert!(server.command(writer, "!spec report 1").is_err());
    let owner = server.session(writer).context("reporter")?.runner.id.0;
    server.set_owners(&[owner])?;
    server.command(writer, "!spec report 1")?;
    server.set_owners(&[])?;
    let empty = vec![None; server.capacity()];
    server.tick(&empty);
    assert!(
        !server
            .session(writer)
            .context("reporter")?
            .runner
            .watching()
    );
    server.set_owners(&[owner])?;
    server.command(writer, "!spec report 1")?;
    playback(&mut server, writer, 3000, false)?;
    server.set_owners(&[])?;
    server.tick(&empty);
    assert!(
        !server
            .session(writer)
            .context("reporter")?
            .runner
            .watching()
    );
    println!("report playback ready, permission checked at request, handoff and playback");
    assert_eq!(
        server
            .host
            .storage()
            .rank(board, AccountId::guest(93))?
            .total,
        0
    );
    drop(server);
    // Repack the *same* incident content before changing maps. Neither
    // event may follow the current pointer to this new representation.
    let original = arena.map.revision(42, 0).encode()?;
    let (level, manifest) = cooked::decode(&original)?;
    let recook =
        cooked::cook_with_level(&level, manifest.source, cooked::Provenance::LocalCache, 9)?;
    assert_ne!(recook, original);
    let dir = Fixture::sqlite_path()?.with_extension("recook");
    std::fs::create_dir(&dir)?;
    let file = dir.join("test.cvmap-sim");
    std::fs::write(&file, &recook)?;
    drop(Server::new(
        Arena::open(&file, None)?,
        Physics::BHOP,
        source.store(42)?,
    )?);
    std::fs::remove_dir_all(&dir)?;
    let next = replaced()?;
    assert_ne!(arena.map.collision.content, next.map.collision.content);
    drop(Server::new(next.clone(), Physics::BHOP, source.store(43)?)?);
    let store = source.blobs()?;
    let extra = store.put(Kind::Inputs, b"garbage")?;
    let mut archive = source.archive()?;
    assert!(
        archive
            .gc(true)
            .unwrap_err()
            .to_string()
            .contains("realm is active")
    );
    drop(store);
    assert_eq!(archive.gc(true)?, (1, 7));
    assert_eq!(archive.gc(true)?, (0, 0));
    // Three representations and one clip, shared by a report and a flag.
    assert_eq!(archive.check(None)?.files, 4);
    // No ranked proof references this revision. Both historical pins
    // must keep it independently playable through consecutive sweeps.
    assert!(source.blobs()?.get(extra)?.is_none());
    drop(archive);
    for id in [IncidentId::Report(1), IncidentId::Flag(1)] {
        let evidence = source.archive()?.incident(id)?;
        assert_eq!(evidence.revision, original);
        assert!(cin::inspect_incident(&next.map, &evidence.data, evidence.pin).is_err());
        let archived = Map::compile(cooked::decode(&evidence.revision)?.0)?;
        let replay = cin::inspect_incident(&archived, &evidence.data, evidence.pin)?;
        assert_eq!(replay.visible, 3000);
        assert!(replay.checkpoints > 10 && replay.resets >= 3);
        assert_eq!(replay.pin.content, arena.map.collision.content);
        let mut wrong = evidence.pin;
        wrong.rules[0] ^= 1;
        assert!(cin::inspect_incident(&archived, &evidence.data, wrong).is_err());
        assert!(cin::verify(&archived, &evidence.data).is_err());
        println!(
            "EVD1 unranked after GC visible={} resets={} checkpoints={} state={}",
            replay.visible,
            replay.resets,
            replay.checkpoints,
            carve_db::blob::hex(replay.last_state)
        );
    }
    if let Some(path) = match &source {
        Fixture::Lite(p) => Some(p),
        #[cfg(feature = "postgres")]
        Fixture::Pg(..) => None,
    } {
        let db = rusqlite::Connection::open(path)?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM reports", [], |r| r.get::<_, i64>(0))?,
            1
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM anticheat_flags", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM runs", [], |r| r.get::<_, i64>(0))?,
            0
        );
        let context: String = db.query_row(
            "SELECT body FROM audit_detail JOIN audit_log ON event=id WHERE action='report'",
            [],
            |r| r.get(0),
        )?;
        let context = context.split_once('\n').context("report context")?.1;
        assert!(
            context.starts_with("CTX1 ")
                && context.contains("only the reporter")
                && !context.contains("notice")
        );
    }
    Ok(())
}
#[test]
fn sqlite_incident_retention() -> Result<()> {
    replay_incident(Fixture::sqlite()?)
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_incident_retention() -> Result<()> {
    replay_incident(Fixture::pg()?)
}

impl Fixture {
    fn source(&self) -> carve_db::hub::Source {
        use carve_db::hub::Source;
        match self {
            Self::Lite(path) => Source::Sqlite(path.clone()),
            #[cfg(feature = "postgres")]
            Self::Pg(dsn, _) => Source::Postgres(dsn.clone()),
        }
    }
}

fn course_command(tick: u32, forward: f32) -> UserCmd {
    UserCmd {
        forward: if tick < 270 { 0. } else { forward },
        buttons: if tick == 283 {
            carve_sim::buttons::JUMP
        } else {
            0
        },
        ..Default::default()
    }
}

fn finish(
    server: &mut Server,
    slot: usize,
    player: AccountId,
    forward: f32,
) -> Result<carve_db::Record> {
    let mut batch = vec![None; server.capacity()];
    for tick in 1..=620 {
        let view_epoch = server.session(slot).context("runner")?.runner.view_epoch;
        batch[slot] = Some(TickInput {
            tick,
            input: Input {
                view_epoch,
                cmd: course_command(tick, forward),
            },
            line: None,
            missing: false,
        });
        assert_eq!(server.tick(&batch).errors, 0);
    }
    server.flush_records()?;
    let board = server.session(slot).context("runner")?.runner.board();
    let result = server
        .host
        .storage()
        .best(board, Some(player))?
        .context("ranked run")?;
    Ok(result)
}

#[test]
fn volatile_archive_pin_survives_a_new_pr_and_invalid_bookmark_falls_back_to_wr() -> Result<()> {
    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let mut server = Server::new(common::arena()?, Physics::BHOP, Box::new(db))?;
    let runner = server.join("Runner", false)?;
    let viewer = server.join("Viewer", false)?;
    let player = server.session(runner).context("runner")?.runner.id;
    let old = finish(&mut server, runner, player, 160.)?;
    server.command(viewer, &format!("!spec record {}", old.id.0))?;
    playback(&mut server, viewer, old.run.ticks, false)?;
    server.command(runner, "!r")?;
    let wr = finish(&mut server, runner, player, 400.)?;
    assert!(wr.run.elapsed_ns < old.run.elapsed_ns);
    let watch = &server.session(viewer).context("viewer")?.runner;
    assert_eq!(
        watch.ghosts()[1].as_ref().context("pinned")?.record.id,
        old.id
    );
    assert_eq!(watch.playback().context("paused")?.tick, 1);
    server.command(viewer, "!spec")?;
    server.host.admin().invalidate(old.id, player, "review")?;
    server.command(viewer, "!spec")?;
    let mut batch = vec![None; server.capacity()];
    for tick in 1..=500 {
        let watch = &server.session(viewer).context("viewer")?.runner;
        if let Some(view) = watch.playback() {
            assert_eq!(view.tick, 0);
            assert_eq!(watch.ghosts()[0].as_ref().context("WR")?.record.id, wr.id);
            return Ok(());
        }
        let view_epoch = watch.view_epoch;
        batch[viewer] = Some(TickInput {
            tick,
            input: Input {
                view_epoch,
                cmd: UserCmd::default(),
            },
            line: None,
            missing: false,
        });
        assert_eq!(server.tick(&batch).errors, 0);
        let watch = &server.session(viewer).context("viewer")?.runner;
        if let Some(view) = watch.playback() {
            assert_eq!(view.tick, 0);
            assert_eq!(watch.ghosts()[0].as_ref().context("WR")?.record.id, wr.id);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    anyhow::bail!("WR fallback not delivered")
}

fn compact(source: Fixture) -> Result<()> {
    use carve_db::{
        Blob, Principal, StorageService,
        authority::{Operation, Provision, manage},
    };
    use sha2::{Digest, Sha256};
    let mut course = source.store(42)?;
    common::add_course(course.as_mut())?;
    drop(course);
    let mut players = Vec::new();
    for i in 1..=11 {
        let subject = Principal::new("root", "test", &i.to_string())?;
        players.push(
            manage(
                source.source(),
                Operation::Account(subject, Provision::Reserve),
            )?
            .context("player")?,
        );
    }
    let service = match &source {
        Fixture::Lite(path) => StorageService::sqlite(path, &[])?,
        #[cfg(feature = "postgres")]
        Fixture::Pg(dsn, _) => StorageService::postgres(dsn, source.blobs()?, &[])?,
    };
    let arena = common::arena()?;
    let store = service.world("test", 42)?;
    let mut server = Server::new(arena.clone(), Physics::BHOP, store)?;
    let last = players.pop().context("last")?;
    let mut top = Vec::new();
    server
        .host
        .network(carve_plugins::NetworkCompetition::Ranked)?;
    for player in players {
        let slot = server.join_as(player, "test", "Aster", false)?;
        top.push(finish(&mut server, slot, player, 400.)?);
        server.leave(slot);
    }
    let slot = server.join_as(last, "test", "Aster", false)?;
    let result = finish(&mut server, slot, last, 160.)?;
    assert!(top.iter().all(|r| r.run.elapsed_ns < result.run.elapsed_ns));
    server.command(slot, &format!("!spec record {}", result.id.0))?;
    playback(&mut server, slot, result.run.ticks, true)?;
    drop((server, service));
    let mut archive = source.archive()?;
    archive.gc(true)?;
    let blobs = source.blobs()?;
    let path = |proof: &[u8]| {
        blobs.path(Blob {
            kind: Kind::Inputs,
            sha256: Sha256::digest(proof).into(),
        })
    };
    for record in top {
        assert!(path(&archive.ranked(record.id)?.data).is_file());
    }
    let proof = archive.ranked(result.id)?;
    assert_eq!(archive.check(None)?.inline, 1);
    assert!(proof.data.len() <= 4096 && !path(&proof.data).exists());
    assert_eq!(cin::verify(&arena.map, &proof.data)?.run, result.run);
    let update = "UPDATE runs SET cin_inline=NULL WHERE id=$1";
    match &source {
        Fixture::Lite(path) => assert!(
            rusqlite::Connection::open(path)?
                .execute(update, [result.id.0])
                .is_err()
        ),
        #[cfg(feature = "postgres")]
        Fixture::Pg(..) => {
            let Archive::Postgres(sql, ..) = &mut archive else {
                anyhow::bail!("wrong archive")
            };
            assert!(sql.execute(update, &[&result.id.0]).is_err());
        }
    }
    assert_eq!(archive.ranked(result.id)?.data, proof.data);
    Ok(())
}
#[test]
fn sqlite_compact() -> Result<()> {
    compact(Fixture::sqlite()?)
}

#[test]
fn direct_offline_host_retains_every_ranked_proof_through_fiftieth() -> Result<()> {
    // Lab tools can drive Host directly, without a World or its asynchronous writer.
    let path = Fixture::sqlite_path()?;
    let arena = common::arena()?;
    let mut store = Sqlite::open(&path)?;
    common::add_course(&mut store)?;
    let mut host =
        carve_plugins::Host::new(&arena.map, Physics::BHOP, Box::new(store), "test", 42, 0)?;
    let mut records = Vec::new();
    for rank in 1..=50 {
        let name = format!("Local {rank}");
        let (id, provider, forward) = if rank == 50 {
            (AccountId::LOCAL, "local", 160.)
        } else {
            (AccountId::fixture(&name), "fixture", 400.)
        };
        let mut runner = host.join_as(&arena.map, id, provider, &name, false)?;
        assert!(runner.competition().ranked());
        for tick in 1..=620 {
            host.step(&arena.map, &mut runner, course_command(tick, forward))?;
        }
        let (place, record) = host
            .boards()
            .rank(runner.board(), id)?
            .personal
            .context("stored result")?;
        assert_eq!(place, rank);
        records.push(record);
    }
    drop(host);
    Sqlite::open(&path)?.gc(true)?;
    let counts: (u32, u32, u32, u32) = rusqlite::Connection::open(&path)?.query_row(
        "SELECT count(*), count(cin_sha256), count(cin_inline), count(cgh_sha256) FROM runs",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(counts, (50, 50, 40, 50));
    for record in records {
        let proof = Sqlite::immutable_recording(&path, record.id)?;
        let verified = cin::verify(&arena.map, &proof.data)?;
        assert_eq!(verified.run, record.run);
        assert_eq!(verified.splits, proof.splits);
        assert_eq!(verified.signals.samples, u64::from(verified.applied));
    }
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_compact() -> Result<()> {
    compact(Fixture::pg()?)
}

fn proof_from(source: Fixture) -> Result<(Vec<u8>, carve_db::Run)> {
    use carve_db::{
        Principal,
        authority::{Operation, Provision, manage},
    };
    let reserve = |label| {
        manage(
            source.source(),
            Operation::Account(Principal::new("root", "test", label)?, Provision::Reserve),
        )?
        .context("reserve")
    };
    let player = reserve("42")?;
    {
        let mut course = source.store(42)?;
        common::add_course(course.as_mut())?;
    }
    let arena = common::arena()?;
    let mut server = Server::new(arena.clone(), Physics::BHOP, source.store(42)?)?;
    server
        .host
        .network(carve_plugins::NetworkCompetition::Ranked)?;
    let slot = server.join_as(player, "test", "Aster", false)?;
    let result = finish(&mut server, slot, player, 400.)?;
    server.command(slot, &format!("!spec record {}", result.id.0))?;
    playback(&mut server, slot, result.run.ticks, true)?;
    drop(server);
    let mut archive = source.archive()?;
    let record = archive.ranked(result.id)?;
    let bytes = record.data;
    assert_eq!(record.run, result.run);
    manage(
        source.source(),
        Operation::Review(result.id, carve_db::authority::Eligibility::PendingReview),
    )?;
    assert!(archive.ranked(result.id).is_err());
    manage(
        source.source(),
        Operation::Review(result.id, carve_db::authority::Eligibility::Active),
    )?;
    assert_eq!(archive.ranked(result.id)?.data, bytes);
    manage(
        source.source(),
        Operation::Account(record.subject, Provision::Erase),
    )?;
    assert!(archive.ranked(result.id).is_err());
    Ok((bytes, result.run))
}

// LCL1 contains real account and map IDs. Use matching fresh databases,
// then compare both stored CIN1 bytes and uncompressed proof bodies.
fn stored_lcl1(source: Fixture) -> Result<()> {
    use carve_db::blob::{pack_inputs, unpack_inputs};
    use sha2::{Digest, Sha256};
    let arena = common::arena()?;
    let (a, run) = proof_from(source)?;
    let (b, reference) = proof_from(Fixture::sqlite()?)?;
    assert_eq!(run, reference);
    assert_eq!(a, b);
    let raw = unpack_inputs(&a)?;
    assert_eq!(&raw[..4], b"LCL1");
    assert_eq!(raw, unpack_inputs(&b)?);
    let result = cin::verify(&arena.map, &a)?;
    assert_eq!(result.run, run);
    let map = 4 + 2 + 1 + run.board.sim_version.name().len() + 1 + Physics::WIDTH;
    assert_eq!(&raw[map..map + 32], &run.board.content.map_sha256);
    assert_eq!(&raw[map + 96..map + 128], &run.board.rules);
    for pos in [
        0,
        7,
        map,
        map + 32,
        map + 64,
        map + 96,
        raw.len() - 65,
        raw.len() - 1,
    ] {
        let mut damaged = raw.clone();
        damaged[pos] ^= 1;
        assert!(cin::verify(&arena.map, &pack_inputs(&damaged)?).is_err());
    }
    assert!(cin::verify(&replaced()?.map, &a).is_err());
    println!(
        "LCL1 stored sha256={:x} tampered=8/8 ns={}",
        Sha256::digest(&raw),
        run.elapsed_ns
    );
    Ok(())
}

#[test]
fn sqlite_stored_lcl1() -> Result<()> {
    stored_lcl1(Fixture::sqlite()?)
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_stored_lcl1() -> Result<()> {
    stored_lcl1(Fixture::pg()?)
}

#[test]
fn legacy_versions_remain_readable() -> Result<()> {
    use carve_db::blob::{pack_inputs, unpack_inputs};
    let server = common::server()?;
    let hex = include_str!("golden/css_bhop_v1.cin.hex").trim();
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    let map = &server.arena.map;
    let v2 = cin::verify(map, &bytes)?;
    let mut raw = unpack_inputs(&bytes)?;
    assert_eq!(&raw[..4], b"VFY2");
    let end = 7 + usize::from(raw[6]);
    raw.drain(6..end);
    raw[3] = b'1';
    let v1 = cin::verify(map, &pack_inputs(&raw)?)?;
    assert_eq!(v1.run, v2.run);
    assert_eq!(v1.splits, v2.splits);
    assert_eq!(v1.manifest.physics.revision, carve_sim::SimRevision::V1);
    assert_eq!(v1.manifest.finish_sha256, v2.manifest.finish_sha256);
    assert_eq!(v1.signals, v2.signals);
    assert_eq!((v1.applied, v1.checkpoints), (v2.applied, v2.checkpoints));
    assert_eq!(v1.run.elapsed_ns, 1_731_471_996);
    for invalid in [0u16, 2, 3, 0x101, u16::MAX] {
        raw[4..6].copy_from_slice(&invalid.to_le_bytes());
        assert!(cin::verify(map, &pack_inputs(&raw)?).is_err());
    }
    Ok(())
}

#[test]
fn frozen_render_tapes() -> Result<()> {
    // One stationary frame at 100 Hz, hand-coded independently from the
    // current recorder. The CGH4 moving-brush extension is tested in ghost.
    for tape in [
        &[
            67, 71, 72, 49, 128, 150, 152, 0, 1, 0, 0, 0, 128, 198, 219, 55, 35,
        ][..],
        &[
            67, 71, 72, 50, 128, 150, 152, 0, 1, 0, 0, 0, 128, 197, 96, 0, 200,
        ][..],
        &[
            67, 71, 72, 51, 128, 150, 152, 0, 1, 0, 0, 0, 251, 2, 3, 199, 143, 218,
        ][..],
        &[
            67, 71, 72, 52, 128, 150, 152, 0, 1, 0, 0, 0, 251, 2, 128, 210, 180, 243,
        ][..],
    ] {
        let mut ghost = carve_plugins::ghost::Ghost::open(tape.to_vec())?;
        assert_eq!(ghost.frames(), 1);
        assert_eq!(ghost.rate(), carve_sim::TickRate::Hundred);
        assert_eq!(
            ghost.frame(0),
            Some(carve_plugins::ghost::Frame {
                teleport: true,
                ..Default::default()
            })
        );
        assert!(ghost.frame(1).is_none());
    }
    println!("sealed CGH1 CGH2 CGH3 CGH4");
    Ok(())
}

#[test]
fn sheet_watches_the_selected_proof_but_drops_a_stale_load() -> Result<()> {
    use carve_db::{
        Principal,
        authority::{Operation, Provision, manage},
    };
    use carve_net::menu::Choice;
    use carve_plugins::Stance;
    let source = Fixture::sqlite()?;
    let player = manage(
        source.source(),
        Operation::Account(Principal::new("root", "test", "42")?, Provision::Reserve),
    )?
    .context("player")?;
    let mut store = source.store(42)?;
    common::add_course(store.as_mut())?;
    let mut server = Server::new(common::arena()?, Physics::BHOP, store)?;
    server
        .host
        .network(carve_plugins::NetworkCompetition::Ranked)?;
    let slot = server.join_as(player, "test", "Aster", false)?;
    let result = finish(&mut server, slot, player, 400.)?;
    let ask = |server: &mut Server, choice| -> Result<()> {
        server.command(slot, "!wr")?;
        let sheet = server
            .session(slot)
            .context("runner")?
            .sheet()
            .context("board")?;
        assert_eq!(sheet.rows[0].label.as_str(), "Aster");
        server.ask(slot, sheet.ask(choice))
    };
    let empty = vec![None; server.capacity()];
    // The result cannot be applied until the authority drains the archive.
    // Exercise the guard even if the worker has already finished.
    ask(&mut server, Choice::Watch(0))?;
    let attempt = server.session(slot).context("runner")?.runner.attempt();
    server.command(slot, "!p")?;
    server.command(slot, "!p")?;
    assert_eq!(server.tick(&empty).errors, 0);
    let runner = &server.session(slot).context("runner")?.runner;
    assert_ne!(runner.attempt(), attempt);
    assert_eq!(runner.stance(), Stance::Run);
    assert!(runner.playback().is_none());
    let parked = runner.player.position;
    ask(&mut server, Choice::Watch(0))?;
    playback(&mut server, slot, result.run.ticks, true)?;
    assert_eq!(
        server.session(slot).context("viewer")?.runner.stance(),
        Stance::Spectate
    );
    server.command(slot, "!spec off")?;
    let runner = &server.session(slot).context("runner")?.runner;
    assert_eq!(runner.stance(), Stance::Run);
    assert_eq!(runner.player.position, parked);
    Ok(())
}
