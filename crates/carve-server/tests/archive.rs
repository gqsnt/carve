mod common;
use anyhow::{Context, Result};
use carve_bsp::collision::cooked;
use carve_db::{
    AccountId, BlobStore, FileBlobStore, Kind, Sqlite, Storage,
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
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
        std::fs::create_dir_all(&dir)?;
        Ok(Self::Lite(dir.join(format!(
            "incident-{}-{seq}-{}.db",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ))))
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
    fn store(&self, revision: u32) -> Result<Box<dyn Storage>> {
        Ok(match self {
            Self::Lite(path) => {
                let mut sql = Sqlite::open(path)?;
                sql.map("test", revision)?;
                Box::new(sql)
            }
            #[cfg(feature = "postgres")]
            Self::Pg(dsn, _) => carve_db::serve_postgres(dsn, self.blobs(), "test", revision, &[])?,
        })
    }
    fn blobs(&self) -> FileBlobStore {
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
    let decision = carve_db::Decision {
        actor: r.id,
        reason: String::new(),
        action: carve_db::Action::Flag {
            kind: "example",
            tick: 3333,
            evidence: r.evidence()?,
        },
    };
    server.host.storage().moderate(decision)?;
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
    let next = replaced()?;
    assert_ne!(arena.map.collision.content, next.map.collision.content);
    drop(Server::new(next.clone(), Physics::BHOP, source.store(43)?)?);
    let store = source.blobs();
    let extra = store.put(Kind::Inputs, b"garbage")?;
    let mut archive = source.archive()?;
    assert_eq!(archive.gc(true)?, (1, 7));
    assert!(store.get(extra)?.is_none());
    drop(archive);
    for id in [IncidentId::Report(1), IncidentId::Flag(1)] {
        let evidence = source.archive()?.incident(id)?;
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
        let context: String = db.query_row("SELECT chat_context FROM reports", [], |r| r.get(0))?;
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
                cmd: UserCmd {
                    forward: if tick < 270 { 0. } else { forward },
                    buttons: if tick == 283 {
                        carve_sim::buttons::JUMP
                    } else {
                        0
                    },
                    ..Default::default()
                },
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

fn compact(source: Fixture) -> Result<()> {
    use carve_db::{
        Blob, Principal, StorageService, WorldRecords,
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
        Fixture::Pg(dsn, _) => StorageService::postgres(dsn, source.blobs(), &[])?,
    };
    let arena = common::arena()?;
    let store = service.world_ranked("test", 42, WorldRecords::Auto)?;
    let mut server = Server::new(arena.clone(), Physics::BHOP, store)?;
    let last = players.pop().context("last")?;
    let mut top = Vec::new();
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
    let path = |proof: &[u8]| {
        source.blobs().path(Blob {
            kind: Kind::Inputs,
            sha256: Sha256::digest(proof).into(),
        })
    };
    for record in top {
        assert!(path(&archive.ranked(record.id)?.data).is_file());
    }
    let proof = archive.ranked(result.id)?;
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
            let Archive::Postgres(sql, _) = &mut archive else {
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
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_compact() -> Result<()> {
    compact(Fixture::pg()?)
}

fn proof_from(
    source: Fixture,
    key: &carve_net::auth::ServerKey,
    pad: bool,
) -> Result<(Vec<u8>, carve_db::Run)> {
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
    if pad {
        reserve("other")?;
        drop(source.store(99)?);
    }
    let player = reserve("42")?;
    {
        let mut course = source.store(42)?;
        common::add_course(course.as_mut())?;
    }
    let arena = common::arena()?;
    let mut server = Server::new(arena.clone(), Physics::BHOP, source.store(42)?)?;
    let slot = server.join_as(player, "test", "Aster", false)?;
    let result = finish(&mut server, slot, player, 400.)?;
    server.command(slot, &format!("!spec record {}", result.id.0))?;
    playback(&mut server, slot, result.run.ticks, true)?;
    drop(server);
    let mut archive = source.archive()?;
    let record = archive.ranked(result.id)?;
    let bytes = cin::export_proof(&record, key)?;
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
    assert_eq!(cin::export_proof(&archive.ranked(result.id)?, key)?, bytes);
    manage(
        source.source(),
        Operation::Account(record.subject, Provision::Erase),
    )?;
    assert!(archive.ranked(result.id).is_err());
    Ok((bytes, result.run))
}

// No database connection or service is available to this verifier.
fn portable(source: Fixture) -> Result<()> {
    use carve_db::blob::{pack_inputs, unpack_inputs};
    let arena = common::arena()?;
    let key = carve_net::auth::ServerKey::generate()?;
    let (a, run_a) = proof_from(source, &key, false)?;
    let (b, run_b) = proof_from(Fixture::sqlite()?, &key, true)?;
    assert_ne!(run_a.player, run_b.player);
    assert_ne!(run_a.board.map, run_b.board.map);
    assert_eq!(a, b);
    let trust = key.public();
    let proof = cin::verify_proof(&arena.map, &a, trust)?;
    assert_eq!(
        proof.subject,
        carve_db::Principal::new("root", "test", "42")?
    );
    let mut result = proof.verification.run;
    assert_eq!((result.player.0, result.board.map.0), (0, 0));
    result.player = run_a.player;
    result.board.map = run_a.board.map;
    assert_eq!(result, run_a);
    assert!(cin::verify(&arena.map, &a).is_err());
    assert!(cin::verify_proof(&arena.map, &a, [1; 32]).is_err());
    let raw = unpack_inputs(&a)?;
    let body = 4 + 32 + 5 + 5 + 3;
    assert_eq!(&raw[body - 2..body], b"42");
    let map = body + 2 + 1 + run_a.board.sim_version.name().len() + 1 + Physics::WIDTH;
    assert_eq!(&raw[map..map + 32], &run_a.board.content.map_sha256);
    assert_eq!(&raw[map + 96..map + 128], &run_a.board.rules);
    for pos in [
        body - 2,
        body + 3,
        map,
        map + 32,
        map + 64,
        map + 96,
        raw.len() - 65,
        raw.len() - 1,
    ] {
        let mut damaged = raw.clone();
        damaged[pos] ^= 1;
        assert!(cin::verify_proof(&arena.map, &pack_inputs(&damaged)?, trust).is_err());
    }
    assert!(cin::verify_proof(&replaced()?.map, &a, trust).is_err());
    println!(
        "VFY3 byte-identical across databases local_ids=absent tampered=8/8 ns={}",
        result.elapsed_ns
    );
    Ok(())
}

#[test]
fn sqlite_portable() -> Result<()> {
    portable(Fixture::sqlite()?)
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_portable() -> Result<()> {
    portable(Fixture::pg()?)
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
    assert_eq!(v1.run.elapsed_ns, 1_731_471_996);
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
fn sheet_races_and_watches_the_selected_proof_but_drops_a_stale_load() -> Result<()> {
    use carve_db::{
        Principal,
        authority::{Operation, Provision, manage},
    };
    use carve_net::menu::Choice;
    use carve_sim::game::Stance;
    let source = Fixture::sqlite()?;
    let player = manage(
        source.source(),
        Operation::Account(Principal::new("root", "test", "42")?, Provision::Reserve),
    )?
    .context("player")?;
    let mut store = source.store(42)?;
    common::add_course(store.as_mut())?;
    let mut server = Server::new(common::arena()?, Physics::BHOP, store)?;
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
    ask(&mut server, Choice::Race(0))?;
    for _ in 0..500 {
        assert_eq!(server.tick(&empty).errors, 0);
        if server.view(slot, 0).context("viewer")?.ghosts[0].is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(server.view(slot, 0).context("racing")?.ghosts[0].is_some());
    let runner = &server.session(slot).context("runner")?.runner;
    assert_eq!(runner.stance(), Stance::Run);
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
