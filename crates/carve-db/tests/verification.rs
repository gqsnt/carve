//! Exercise the real WAL, staging and priority queues. Scripted verifier
//! outcomes isolate SQL races from the independent LCL1 tests in plugins.
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, Level, SOLID},
};
use carve_db::*;
use carve_sim::{Bounds, Physics, Style, TickRate, Vec3, game::Map};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(8);

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    port: BatchPort,
    world: Box<dyn Storage>,
    service: StorageService,
    db: Sqlite,
    board: Board,
    dir: Directory,
}
impl Fixture {
    fn new() -> Result<Self> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "wr-{}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        std::fs::create_dir_all(&path)?;
        let dir = Directory(path);
        let path = dir.0.join("play.db");
        let mut db = Sqlite::open(&path)?;
        let id = db.map("trial", 42)?;
        for i in 1..=4 {
            db.account(AccountId(i), "test", &format!("Player{i}"))?;
        }
        let mut collision = CollisionBuilder::default();
        collision.cuboid(
            Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
            SOLID,
            0,
        )?;
        let map = Map::compile(Level {
            collision: collision.finish(),
            entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
            models: vec![],
        })?;
        let board = Board {
            sim_version: Physics::BHOP.sim_version(),
            map: id,
            track: 0,
            stage: 0,
            style: Style::Normal,
            content: map.collision.content,
            rules: [42; 32],
        };
        let service = StorageService::sqlite(&path, &[])?;
        let mut world = service.world("trial", 42)?;
        world.mount(map.revision(42, 0))?;
        let port = world.writer().context("missing writer")?;
        Ok(Self {
            port,
            world,
            service,
            db,
            board,
            dir,
        })
    }
    fn row(&self, player: i64, ticks: u32, verifier: Verifier) -> Submission {
        Submission {
            ticket: Default::default(),
            expected_course: [7; 32],
            run: Run {
                board: self.board,
                player: AccountId(player),
                rate: TickRate::Hundred,
                ticks,
                elapsed_ns: u64::from(ticks) * 10_000_000,
                jumps: 1,
                strafes: 1,
                sync: 9900,
                finish_speed: Some(12345),
            },
            splits: [].into(),
            inputs: Some(b"LCL1 fixture".to_vec()),
            replay: Some(b"CGH fixture".to_vec()),
            retention: Retention {
                require_cin: true,
                require_revision: true,
                require_cgh: true,
            },
            verifier: Some(verifier),
        }
    }
    fn count(&self) -> Result<i64> {
        Ok(
            rusqlite::Connection::open(self.dir.0.join("play.db"))?.query_row(
                "SELECT count(*) FROM runs",
                [],
                |row| row.get(0),
            )?,
        )
    }
    fn send(&self, row: Submission) -> Result<Ticket> {
        let mut staged = Staged::default();
        let ticket = self.port.admit(&mut staged, row)?;
        ensure!(self.port.flush(&mut staged, false)?, "storage full");
        Ok(ticket)
    }
    fn next(&self) -> Result<RecordReply> {
        let start = Instant::now();
        loop {
            if let Some(reply) = self.port.next(false) {
                return Ok(reply);
            }
            ensure!(start.elapsed() < LIMIT, "lost record receipt");
            std::thread::yield_now()
        }
    }
}

fn paused() -> (Verifier, Receiver<Ticket>, SyncSender<bool>) {
    let (tx, entered) = mpsc::sync_channel(1);
    let (release, rx) = mpsc::sync_channel(1);
    let rx = Mutex::new(rx);
    let verify: Verifier = Arc::new(move |row| {
        ensure!(
            std::thread::current().name() == Some("carve-verifier"),
            "wrong thread"
        );
        tx.send(row.ticket)?;
        ensure!(rx.lock().unwrap().recv_timeout(LIMIT)?, "tampered course");
        Ok(())
    });
    (verify, entered, release)
}
fn pass() -> Verifier {
    Arc::new(|_| Ok(()))
}
fn saved(reply: RecordReply) -> Result<Outcome> {
    reply.result.map_err(|e| anyhow::anyhow!("{e}"))
}

#[test]
fn slow_wr_allows_same_chunk_pb_login_and_out_of_order_tickets() -> Result<()> {
    let mut f = Fixture::new()?;
    let (verify, entered, release) = paused();
    let mut staged = Staged::default();
    let first = f.port.admit(&mut staged, f.row(1, 100, verify))?;
    let mut pb = f.row(2, 120, Arc::new(|_| bail!("PB replayed")));
    pb.run.board.stage = 1;
    let mut seed = pb.run;
    seed.player = AccountId(3);
    seed.ticks = 90;
    seed.elapsed_ns = 900_000_000;
    f.db.submit(seed, &[], None)?;
    let second = f.port.admit(&mut staged, pb)?;
    assert!(first < second && f.port.flush(&mut staged, false)?);
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    let start = Instant::now();
    let login = f.service.lookup(Principal::new("root", "test", "88")?)?;
    let answer = f.next()?;
    assert_eq!(answer.ticket, second);
    let pb = saved(answer)?;
    assert!(!pb.world_record && pb.saved.is_some());
    while login.poll()?.is_none() {
        ensure!(start.elapsed() < LIMIT, "login blocked by replay");
        std::thread::yield_now();
    }
    assert!(f.port.charged() >= 4096);
    assert_eq!(f.count()?, 2);
    std::thread::sleep(Duration::from_millis(100));
    release.send(true)?;
    let reply = f.next()?;
    assert_eq!(reply.ticket, first);
    assert!(saved(reply)?.world_record);
    assert_eq!(f.port.charged(), 0);
    assert_eq!(f.count()?, 3);
    Ok(())
}

#[test]
fn saturation_rejects_without_publishing_or_leaking_credit() -> Result<()> {
    let f = Fixture::new()?;
    let (verify, entered, release) = paused();
    let first = f.send(f.row(1, 100, verify))?;
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    let reject: Verifier = Arc::new(|_| bail!("invalid"));
    for _ in 0..32 {
        f.send(f.row(1, 100, reject.clone()))?;
    }
    let busy = f.send(f.row(1, 100, pass()))?;
    let answer = f.next()?;
    assert_eq!(answer.ticket, busy);
    assert_eq!(
        answer.result.unwrap_err().as_ref(),
        "WR verifier busy • time not published"
    );
    assert_eq!(f.count()?, 0);
    release.send(false)?;
    for _ in 0..33 {
        assert!(f.next()?.result.is_err());
    }
    assert_eq!(f.port.charged(), 0);
    assert_eq!(f.count()?, 0);
    Ok(())
}

#[test]
fn verified_late_win_becomes_pb_but_failed_proof_never_downgrades() -> Result<()> {
    for succeeds in [true, false] {
        let mut f = Fixture::new()?;
        let (verify, entered, release) = paused();
        let first = f.send(f.row(1, 100, verify))?;
        assert_eq!(entered.recv_timeout(LIMIT)?, first);
        let faster = f.row(2, 90, pass()).run;
        assert!(f.db.submit(faster, &[], None)?.world_record);
        release.send(succeeds)?;
        let answer = f.next()?;
        assert_eq!(answer.ticket, first);
        if succeeds {
            let outcome = saved(answer)?;
            assert!(!outcome.world_record && outcome.saved.is_some());
            assert_eq!(outcome.previous_world_ns, Some(faster.elapsed_ns));
            assert_eq!(f.count()?, 2);
        } else {
            assert!(answer.result.unwrap_err().contains("tampered course"));
            assert_eq!(f.count()?, 1);
        }
        assert_eq!(f.db.best(f.board, None)?.context("missing WR")?.run, faster);
        assert_eq!(f.port.charged(), 0);
    }
    Ok(())
}

#[test]
fn panic_missing_ghost_and_optional_ghost_are_isolated() -> Result<()> {
    let f = Fixture::new()?;
    let panic = f.send(f.row(1, 100, Arc::new(|_| panic!("injected replay failure"))))?;
    let error = f.next()?;
    assert_eq!(error.ticket, panic);
    assert!(error.result.unwrap_err().contains("verifier panicked"));
    let mut missing = f.row(1, 100, pass());
    missing.replay = None;
    f.send(missing)?;
    assert!(
        f.next()?
            .result
            .unwrap_err()
            .contains("missing certified proof")
    );
    assert_eq!(f.count()?, 0);
    let mut optional = f.row(1, 100, pass());
    optional.replay = None;
    optional.retention.require_cgh = false;
    f.send(optional)?;
    let ok = saved(f.next()?)?;
    assert!(ok.world_record);
    let (_, _, packed) = f.db.stored_inputs(ok.saved.context("saved")?)?;
    assert_eq!(blob::unpack_inputs(&packed)?, b"LCL1 fixture");
    assert_eq!(f.port.charged(), 0);
    Ok(())
}

#[test]
fn fresh_transaction_rechecks_ban_and_erasure() -> Result<()> {
    for erase in [false, true] {
        let mut f = Fixture::new()?;
        let (verify, entered, release) = paused();
        let first = f.send(f.row(1, 100, verify))?;
        assert_eq!(entered.recv_timeout(LIMIT)?, first);
        if erase {
            authority::manage(
                hub::Source::Sqlite(f.dir.0.join("play.db")),
                authority::Operation::EraseLocal(AccountId(1)),
            )?;
        } else {
            f.db.moderate(Decision {
                actor: AccountId(2),
                action: Action::Ban {
                    target: AccountId(1),
                    until: None,
                    network: None,
                },
                reason: "test".into(),
            })?;
        }
        release.send(true)?;
        assert!(f.next()?.result.unwrap_err().contains("banned or erased"));
        assert_eq!(f.count()?, 0);
        assert_eq!(f.port.charged(), 0);
    }
    Ok(())
}

#[test]
fn disconnect_world_close_and_queue_shutdown_wait_for_the_last_verdict() -> Result<()> {
    let f = Fixture::new()?;
    let (verify, entered, release) = paused();
    let first = f.send(f.row(1, 100, verify))?;
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    let mut other = f.service.world("trial", 42)?;
    let observer = other.writer().context("observer")?;
    drop((f.port, f.world));
    assert!(observer.charged() > 0);
    release.send(true)?;
    let start = Instant::now();
    while observer.charged() > 0 {
        ensure!(start.elapsed() < LIMIT, "credit leak");
        std::thread::yield_now();
    }
    assert!(f.db.best(f.board, None)?.is_some());
    drop((observer, other, f.service));

    let f = Fixture::new()?;
    let (verify, entered, release) = paused();
    let first = f.send(f.row(1, 100, verify))?;
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    let (done, wait) = mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        drop((f.port, f.world, f.service));
        let _ = done.send(());
    });
    assert!(wait.recv_timeout(Duration::from_millis(20)).is_err());
    release.send(true)?;
    wait.recv_timeout(LIMIT)?;
    worker.join().unwrap();
    assert!(f.db.best(f.board, None)?.is_some());
    Ok(())
}
