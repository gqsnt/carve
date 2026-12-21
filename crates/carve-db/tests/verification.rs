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
    world: Box<dyn Store>,
    service: StorageService,
    db: Sqlite,
    board: Board,
    dir: Directory,
    revision: carve_sim::game::Revision,
}
impl Fixture {
    fn new() -> Result<Self> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scratch/w24")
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
            models: vec![carve_bsp::Model {
                bounds: Bounds::new(Vec3::splat(-2000.), Vec3::splat(2000.)),
                entity: Some(0),
                origin: Vec3::ZERO,
                rotation: carve_bsp::Mat3::IDENTITY,
                head: 0,
                faces: 0..0,
            }],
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
            revision: map.revision(42, 0),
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
        Ok(ProofReport::default())
    });
    (verify, entered, release)
}
fn pass() -> Verifier {
    Arc::new(|_| Ok(ProofReport::default()))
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
fn saturation_persists_without_publishing_or_leaking_credit() -> Result<()> {
    exercise_pending(false, false)?;
    exercise_pending(false, true)
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn postgres_pending_backfill() -> Result<()> {
    exercise_pending(true, false)
}

fn scripted_recheck(r: &archive::Recording, course: ProofPin) -> Result<ProofReport> {
    ensure!(
        course == ProofPin::Course([7; 32])
            && !r.revision.is_empty()
            && blob::unpack_inputs(&r.data)? == b"LCL1 fixture"
            && r.splits.len() == 1,
        "incorrect retained proof"
    );
    ensure!(r.run.ticks != 70, "tampered course");
    Ok(ProofReport::default())
}
#[cfg(feature = "postgres")]
fn postgres_dsn() -> Result<String> {
    let host = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    ensure!(
        host.parent() == Some(scratch.as_path())
            && host
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|s| s.starts_with("pg-test-"))
            && host.join("data/postmaster.pid").is_file(),
        "disposable cluster required"
    );
    Ok(format!(
        "host={} dbname=postgres user={}",
        host.display(),
        std::env::var("PGUSER")?
    ))
}

fn queue(
    dir: &std::path::Path,
    pg: bool,
    limits: VerifierLimits,
    recheck: Option<Recheck>,
) -> Result<StorageService> {
    #[cfg(feature = "postgres")]
    if pg {
        return StorageService::postgres_configured(
            &postgres_dsn()?,
            FileBlobStore::new(dir.join("pgblobs"))?,
            &[],
            None,
            limits,
            recheck,
        );
    }
    assert!(!pg);
    StorageService::sqlite_configured(&dir.join("queue.db"), &[], None, limits, recheck)
}

impl Fixture {
    fn use_queue(
        &mut self,
        pg: bool,
        limits: VerifierLimits,
        recheck: Option<Recheck>,
    ) -> Result<()> {
        self.service = queue(&self.dir.0, pg, limits, recheck)?;
        self.world = self.service.world("trial", 42)?;
        self.board.map = self.world.map("trial", 42)?;
        for i in 1..=4 {
            self.world
                .account(AccountId(i), "test", &format!("Player{i}"))?;
        }
        self.world.mount(self.revision.clone())?;
        self.port = self.world.writer().context("port")?;
        Ok(())
    }
}

fn exercise_pending(pg: bool, restart: bool) -> Result<()> {
    let mut f = Fixture::new()?;
    let limits = VerifierLimits {
        max_ranked_ticks: 200,
        max_per_world: 3,
        ..Default::default()
    };
    f.use_queue(pg, limits, (!restart).then_some(scripted_recheck))?;
    let (a, entered, release) = paused();
    let first = f.send(f.row(1, 100, a))?;
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    let queued = f.send(f.row(1, 90, pass()))?;
    let (b, b_entered, b_release) = paused();
    let overflow = |player, ticks| -> Result<_> {
        let mut row = f.row(player, ticks, pass());
        row.splits = Arc::from([Split {
            kind: ZoneKind::Checkpoint,
            number: 1,
            tick: 20,
            elapsed_ns: 199_999_999,
            speed: None,
        }]);
        f.send(row)
    };
    let principal_full = overflow(1, 80)?;
    let other = f.send(f.row(2, 95, b))?;
    let world_full = overflow(4, 70)?;
    let tickets = [principal_full, world_full];
    let mut sibling = f.service.world("trial", 42)?;
    sibling.mount(f.revision.clone())?;
    let port = sibling.writer().context("sibling port")?;
    let (c, c_entered, c_release) = paused();
    let mut row = f.row(3, 110, c);
    row.run.board.stage = 1;
    port.dispatch(vec![row])?;
    for ticket in tickets {
        let answer = f.next()?;
        assert_eq!(answer.ticket, ticket);
        let pending = saved(answer)?;
        assert!(pending.pending_review && pending.saved.is_none() && !pending.world_record);
    }
    f.send(f.row(3, 201, pass()))?;
    assert!(f.next()?.result.unwrap_err().contains("tick limit"));
    let counters = f.service.counters();
    use std::sync::atomic::Ordering::Acquire;
    assert_eq!(counters.pending_backfill.load(Acquire), 2);
    f.world.poll()?;
    assert!(f.world.best(f.board, None)?.is_none());
    let ready = Instant::now();
    while counters.queued.load(Acquire) != 3 {
        ensure!(ready.elapsed() < LIMIT, "sibling was not admitted");
        std::thread::yield_now();
    }
    release.send(true)?;
    c_entered.recv_timeout(LIMIT)?;
    assert!(b_entered.try_recv().is_err());
    c_release.send(true)?;
    assert!(saved(port.next(true).context("missing sibling receipt")?)?.world_record);
    drop((port, sibling));
    assert_eq!(b_entered.recv_timeout(LIMIT)?, other);
    assert_eq!(f.next()?.ticket, first);
    assert!(f.port.next(false).is_none());
    b_release.send(true)?;
    for t in [other, queued] {
        let reply = f.next()?;
        assert_eq!(reply.ticket, t);
        assert!(saved(reply)?.world_record);
    }
    let counters = if restart {
        assert_eq!(f.port.charged(), 0);
        assert_eq!(counters.verified.load(Acquire), 4);
        assert_eq!(counters.rejected.load(Acquire), 1);
        drop((f.port, f.world, f.service));
        assert!(!counters.alive.load(Acquire));
        f.service = queue(&f.dir.0, pg, limits, Some(scripted_recheck))?;
        f.world = f.service.world("trial", 42)?;
        f.port = f.world.writer().context("missing reopened port")?;
        f.service.counters()
    } else {
        counters
    };
    let start = Instant::now();
    loop {
        f.world.poll()?;
        if counters.pending_backfill.load(Acquire) == 0
            && f.world
                .best(f.board, None)?
                .is_some_and(|r| r.run.ticks == 80)
        {
            break;
        }
        ensure!(start.elapsed() < LIMIT, "missing pending promotion");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(f.port.charged(), 0);
    assert_eq!(counters.verified.load(Acquire), if restart { 1 } else { 5 });
    assert_eq!(counters.rejected.load(Acquire), if restart { 1 } else { 2 });
    if !pg {
        let sql = rusqlite::Connection::open(f.dir.0.join("queue.db"))?;
        let (total,active,bad):(u32,u32,u32)=sql.query_row("SELECT COUNT(*),SUM(status='active'),SUM(status='invalidated') FROM runs WHERE revision_sha256 IS NOT NULL AND cin_sha256 IS NOT NULL AND cgh_sha256 IS NOT NULL",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        assert_eq!((total, active, bad), (6, 5, 1));
    }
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
fn a_verified_retry_keeps_the_cook_seen_at_submission() -> Result<()> {
    use carve_bsp::collision::cooked;
    let mut f = Fixture::new()?;
    let (verify, entered, release) = paused();
    let first = f.send(f.row(1, 100, verify))?;
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    let original = f.db.stored_revision(f.board.content)?;
    let (level, manifest) = cooked::decode(&original)?;
    let newer = cooked::cook_with_level(&level, manifest.source, manifest.provenance, 9)?;
    assert_ne!(original, newer);
    let path = f.dir.0.join("trial.cvmap-sim");
    std::fs::write(&path, &newer)?;
    let (level, manifest) = cooked::open(&path)?;
    let map = Map::compile(level)?.with_packed_source(Some(manifest.packed_at(&path)?));
    f.world.mount(map.revision(42, 0))?;
    drop(f.service.world("trial", 42)?); // Fence the remount, leaving replay paused.
    assert_eq!(f.db.stored_revision(f.board.content)?, newer);
    release.send(true)?;
    let id = saved(f.next()?)?.saved.context("record missing")?;
    assert_eq!(f.db.run_revision(id)?, original);
    assert_eq!(f.db.stored_revision(f.board.content)?, newer);
    Ok(())
}

#[test]
fn a_second_world_never_borrows_a_sibling_revision() -> Result<()> {
    let f = Fixture::new()?;
    let mut sibling = f.service.world("trial", 42)?;
    let writer = sibling.writer().context("missing writer")?;
    writer.dispatch(vec![f.row(2, 120, pass())])?;
    let result = writer.next(true).context("missing receipt")?.result;
    assert!(result.unwrap_err().contains("missing certified proof"));
    assert_eq!(f.count()?, 0);
    f.send(f.row(1, 105, pass()))?;
    assert!(saved(f.next()?)?.world_record);
    Ok(())
}

#[test]
fn panic_missing_ghost_and_optional_ghost_are_isolated() -> Result<()> {
    let f = Fixture::new()?;
    let panic = f.send(f.row(1, 100, Arc::new(|_| panic!("injected replay failure"))))?;
    let deferred = f.next()?;
    assert_eq!(deferred.ticket, panic);
    let outcome = saved(deferred)?;
    assert!(outcome.pending_review && !outcome.world_record && outcome.saved.is_none());
    assert_eq!(f.count()?, 1);
    assert_eq!(
        f.service
            .counters()
            .errors
            .load(std::sync::atomic::Ordering::Acquire),
        1
    );
    let mut missing = f.row(1, 100, pass());
    missing.replay = None;
    f.send(missing)?;
    assert!(
        f.next()?
            .result
            .unwrap_err()
            .contains("missing certified proof")
    );
    assert_eq!(f.count()?, 1);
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
            let result = f.db.moderate(Decision {
                actor: AccountId(2),
                reason: "late".into(),
                action: Action::Ban {
                    target: AccountId(1),
                    network: None,
                    until: None,
                },
            });
            assert!(result.unwrap_err().to_string().contains("erased"));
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

#[test]
fn shared_catalog_changes_once_per_publication_and_read_only_roles_agree() -> Result<()> {
    fn check(db: &dyn BoardReader, board: Board) -> Result<()> {
        assert_eq!(db.existing_map("trial", 42)?, Some(board.map));
        assert_eq!(db.catalog()?, ["trial"]);
        assert!(db.completed(board.map, AccountId(1), Style::Normal)?);
        assert!(!db.completed(board.map, AccountId(1), Style::Scroll)?);
        assert_eq!(db.standing(AccountId(1)), Some(1));
        assert_eq!(db.standing(AccountId(2)), None);
        Ok(())
    }
    let mut f = Fixture::new()?;
    let map = f.board.map;
    let initial = f.world.catalog_index()?;
    assert_eq!(initial[0].tier, None);
    assert_eq!(f.world.durability(), Durability::SqliteWal);
    f.send(f.row(1, 100, pass()))?;
    let id = saved(f.next()?)?.saved.context("record missing")?;
    f.world.poll()?;
    check(&f.db, f.board)?;
    check(&*f.world, f.board)?;
    assert!(Arc::ptr_eq(&initial, &f.world.catalog_index()?));
    f.world.set_tier(
        map,
        MapTier {
            tier: Some(4),
            provenance: "test".into(),
        },
    )?;
    let start = Instant::now();
    loop {
        f.world.poll()?;
        if f.world.tier(map)?.is_some_and(|t| t.tier == Some(4)) {
            break;
        }
        ensure!(start.elapsed() < LIMIT, "missing tier");
        std::thread::sleep(Duration::from_millis(1));
    }
    let pinned = f.world.best(f.board, None)?.context("missing WR")?;
    let updated = f.world.catalog_index()?;
    assert_eq!(initial[0].tier, None);
    assert_eq!(updated[0].tier, Some(4));
    assert_eq!(updated, f.db.catalog_index()?);
    assert!(Arc::ptr_eq(&updated, &f.world.catalog_index()?));
    for (state, published) in [
        (authority::Eligibility::PendingReview, false),
        (authority::Eligibility::Active, true),
        (authority::Eligibility::Invalidated, false),
        (authority::Eligibility::Restored, true),
    ] {
        f.world.review(id, AccountId(1), state, "review")?;
        let start = Instant::now();
        while f.world.completed(map, AccountId(1), Style::Normal)? != published {
            f.world.poll()?;
            ensure!(start.elapsed() < LIMIT, "missing review");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(f.db.completed(map, AccountId(1), Style::Normal)?, published);
        assert_eq!(f.world.standing(AccountId(1)), published.then_some(1));
        assert_eq!(f.world.retains_replay(&pinned)?, published);
        assert_eq!(f.db.retains_replay(&pinned)?, published);
        assert!(Arc::ptr_eq(&updated, &f.world.catalog_index()?));
    }
    Ok(())
}

#[test]
fn volatile_review_restores_the_original_pb_and_split_line() -> Result<()> {
    use authority::Eligibility::{Active, Invalidated, PendingReview, Restored};
    let f = Fixture::new()?;
    let mut db = serve(Box::new(Sqlite::memory()?), "trial", 42)?;
    assert_eq!(db.durability(), Durability::Volatile);
    let account = AccountId(1);
    let board = Board {
        map: db.map("trial", 42)?,
        ..f.board
    };
    db.account(account, "test", "offline")?;
    let split = Split {
        kind: ZoneKind::Checkpoint,
        number: 1,
        tick: 20,
        elapsed_ns: 199_999_999,
        speed: None,
    };
    let old = db
        .submit(
            Run {
                board,
                ..f.row(1, 100, pass()).run
            },
            &[split],
            None,
        )?
        .saved
        .context("first")?;
    let fast = db
        .submit(
            Run {
                board,
                ..f.row(1, 85, pass()).run
            },
            &[],
            None,
        )?
        .saved
        .context("second")?;
    assert!(db.review(fast, account, Restored, "wrong state").is_err());
    for (state, pb) in [
        (PendingReview, old),
        (Active, fast),
        (Invalidated, old),
        (Restored, fast),
    ] {
        db.review(fast, account, state, "exercise transition")?;
        assert_eq!(db.best(board, None)?.context("pb")?.id, pb);
        if pb == old {
            assert_eq!(db.splits(pb)?, [split]);
        }
        assert!(db.poll()?);
    }
    Ok(())
}

#[test]
fn rejected_row_does_not_discard_healthy_finishes_or_mask_storage_failures() -> Result<()> {
    let f = Fixture::new()?;
    let mut staged = Staged::default();
    let mut invalid = f.row(1, 120, pass());
    invalid.run.elapsed_ns = 0;
    let bad = f.port.admit(&mut staged, invalid)?;
    let good = f.port.admit(&mut staged, f.row(2, 110, pass()))?;
    assert!(f.port.flush(&mut staged, false)?);
    let rejected = f.next()?;
    assert_eq!(rejected.ticket, bad);
    assert!(matches!(rejected.result, Err(RecordFailure::Rejected(_))));
    let saved = f.next()?;
    assert_eq!(saved.ticket, good);
    assert!(saved.result?.world_record);
    assert_eq!(f.count()?, 1);
    // Identical error text from a failed SQL write must remain fatal.
    rusqlite::Connection::open(f.dir.0.join("play.db"))?.execute_batch(
        "CREATE TRIGGER broken BEFORE INSERT ON runs BEGIN SELECT RAISE(ABORT,'account banned or erased'); END;"
    )?;
    f.send(f.row(1, 140, pass()))?;
    assert!(matches!(f.next()?.result, Err(RecordFailure::Storage(_))));
    assert_eq!(f.count()?, 1);
    Ok(())
}

#[test]
fn sqlite_backfill_panic_and_failed_publication_defer_without_invalidating() -> Result<()> {
    exercise_deferred(false)
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn postgres_backfill_panic_and_failed_publication_defer_without_invalidating() -> Result<()> {
    exercise_deferred(true)
}

fn exercise_deferred(pg: bool) -> Result<()> {
    use std::sync::atomic::Ordering::Acquire;
    let mut f = Fixture::new()?;
    let limits = VerifierLimits {
        max_depth: 1,
        ..Default::default()
    };
    f.use_queue(pg, limits, Some(|_, _| panic!("injected recheck panic")))?;
    let (verify, entered, release) = paused();
    let first = f.send(f.row(1, 100, verify))?;
    assert_eq!(entered.recv_timeout(LIMIT)?, first);
    f.send(f.row(2, 80, pass()))?;
    assert!(saved(f.next()?)?.pending_review);
    release.send(true)?;
    assert!(saved(f.next()?)?.world_record);
    let check_backoff = |service: &StorageService, verified| -> Result<()> {
        let c = service.counters();
        let start = Instant::now();
        while c.errors.load(Acquire) == 0 {
            ensure!(start.elapsed() < LIMIT, "missing injected failure");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Many more than one 25 ms (PG) or 100 ms (SQLite) scan period.
        std::thread::sleep(Duration::from_millis(550));
        assert_eq!(c.errors.load(Acquire), 1);
        assert_eq!(c.pending_backfill.load(Acquire), 1);
        assert_eq!(c.rejected.load(Acquire), 0);
        assert_eq!(c.verified.load(Acquire), verified);
        Ok(())
    };
    check_backoff(&f.service, 1)?;
    drop((f.port, f.world, f.service));
    let check_pending = |install: bool| -> Result<()> {
        let query = "SELECT status FROM runs WHERE ticks=80";
        #[cfg(feature = "postgres")]
        if pg {
            let mut sql = postgres::Client::connect(&postgres_dsn()?, postgres::NoTls)?;
            sql.batch_execute("SET search_path=carve,pg_catalog")?;
            assert_eq!(
                sql.query_one(query, &[])?.try_get::<_, &str>(0)?,
                "pending_review"
            );
            sql.batch_execute(if install {
                "CREATE FUNCTION fail_publication() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RAISE EXCEPTION 'injected publication failure'; END $$;
                 CREATE TRIGGER fail_publication BEFORE UPDATE OF status ON runs
                 FOR EACH ROW EXECUTE FUNCTION fail_publication()"
            } else {
                "DROP TRIGGER fail_publication ON runs; DROP FUNCTION fail_publication()"
            })?;
            return Ok(());
        }
        let sql = rusqlite::Connection::open(f.dir.0.join("queue.db"))?;
        assert_eq!(
            sql.query_row(query, [], |r| r.get::<_, String>(0))?,
            "pending_review"
        );
        sql.execute_batch(if install {
            "CREATE TRIGGER fail_publication BEFORE UPDATE OF status ON runs
             BEGIN SELECT RAISE(ABORT,'injected publication failure'); END;"
        } else {
            "DROP TRIGGER fail_publication"
        })?;
        Ok(())
    };
    check_pending(true)?;
    let start = Instant::now();
    let service = queue(
        &f.dir.0,
        pg,
        limits,
        Some(|_, _| Ok(ProofReport::default())),
    )?;
    check_backoff(&service, 0)?;
    check_pending(false)?;
    let mut world = service.world("trial", 42)?;
    loop {
        world.poll()?;
        if world
            .best(f.board, None)?
            .is_some_and(|r| r.run.ticks == 80)
        {
            break;
        }
        ensure!(start.elapsed() < LIMIT, "pending WR not recovered");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(start.elapsed() >= Duration::from_secs(5));
    assert_eq!(service.counters().verified.load(Acquire), 1);
    assert_eq!(service.counters().rejected.load(Acquire), 0);
    println!(
        "recheck panic and failed publication kept PendingReview, retry promoted after {:?}",
        start.elapsed()
    );
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn postgres_reconnect_before_eight_priority_lookups() -> Result<()> {
    use postgres::{Client, NoTls};
    let mut f = Fixture::new()?;
    f.use_queue(true, VerifierLimits::default(), None)?;
    // Fence the account and mount writes before locking the next transaction.
    drop(f.service.world("trial", 42)?);
    let dsn = postgres_dsn()?;
    let mut sql = Client::connect(&dsn, NoTls)?;
    sql.batch_execute("BEGIN; SELECT epoch FROM carve.meta FOR UPDATE")?;
    let ticket = f.send(f.row(1, 100, pass()))?;
    let start = Instant::now();
    let pid: i32 = loop {
        sql.batch_execute("SELECT pg_stat_clear_snapshot()")?;
        if let Some(row) = sql.query_opt(
            "SELECT pid FROM pg_stat_activity WHERE application_name=$1 AND wait_event_type='Lock' AND query LIKE '%pg_current_xact_id%'",
            &[&format!("carve-storage-{}", std::process::id())],
        )? {
            break row.try_get(0)?;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(4),
            "commit did not block"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let logins = (0..8)
        .map(|i| {
            f.service
                .lookup(Principal::new("root", "test", &format!("new-{i}"))?)
        })
        .collect::<Result<Vec<_>>>()?;
    assert!(
        sql.query_one("SELECT pg_terminate_backend($1, 1000)", &[&pid])?
            .try_get::<_, bool>(0)?
    );
    sql.batch_execute("ROLLBACK")?;
    for login in logins {
        while login.poll()?.is_none() {
            ensure!(start.elapsed() < LIMIT, "login lost during recovery");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let reply = f.next()?;
    assert_eq!(reply.ticket, ticket);
    assert!(saved(reply)?.world_record);
    assert!(
        f.service
            .counters()
            .retries
            .load(std::sync::atomic::Ordering::Acquire)
            > 0
    );
    assert_eq!(
        sql.query_one("SELECT count(*) FROM carve.runs", &[])?
            .try_get::<_, i64>(0)?,
        1
    );
    println!(
        "dropped storage backend during commit, 8/8 queued admissions succeeded, 1 durable finish"
    );
    Ok(())
}

#[test]
fn sqlite_erased_pending_wr_releases_proof() -> Result<()> {
    erased_pending(false)
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn postgres_erased_pending_wr_releases_proof() -> Result<()> {
    erased_pending(true)
}

fn erased_pending(pg: bool) -> Result<()> {
    use std::sync::atomic::Ordering::Acquire;
    let mut f = Fixture::new()?;
    let limits = VerifierLimits::default();
    f.use_queue(
        pg,
        limits,
        Some(|_, _| bail!(UnsupportedProof("future profile"))),
    )?;
    f.send(f.row(1, 100, Arc::new(|_| panic!("live verifier failure"))))?;
    let pending = saved(f.next()?)?;
    assert!(pending.pending_review);
    assert!(pending.saved.is_none(), "pending WR escaped to the board");
    let counters = f.service.counters();
    let start = Instant::now();
    while counters.errors.load(Acquire) < 2 {
        ensure!(start.elapsed() < LIMIT, "incompatible proof never deferred");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(counters.rejected.load(Acquire), 0);
    assert_eq!(counters.verified.load(Acquire), 0);
    let path = f.dir.0.join("queue.db");
    let source = hub::Source::Sqlite(path.clone());
    #[cfg(feature = "postgres")]
    let source = if pg {
        hub::Source::Postgres(postgres_dsn()?)
    } else {
        source
    };
    let gc = || -> Result<usize> {
        #[cfg(feature = "postgres")]
        if pg {
            return Ok(archive::preview_postgres(&postgres_dsn()?, &f.dir.0.join("pgblobs"))?.0);
        }
        Ok(archive::preview_sqlite(&path)?.0)
    };
    // A new admission has no target. Reproduce the older v11 association
    // and make sure erasure preserves that digest for the next verifier.
    let old_marker = "UPDATE audit_detail SET target=1 WHERE target IS NULL AND event IN
        (SELECT id FROM audit_log WHERE actor=0 AND action='verify_wr')";
    match &source {
        hub::Source::Sqlite(path) => {
            assert_eq!(
                rusqlite::Connection::open(path)?.execute(old_marker, [])?,
                1
            );
        }
        #[cfg(feature = "postgres")]
        hub::Source::Postgres(dsn) => {
            let mut sql = postgres::Client::connect(dsn, postgres::NoTls)?;
            sql.batch_execute("SET search_path=carve,pg_catalog")?;
            assert_eq!(sql.execute(old_marker, &[])?, 1);
        }
    }
    authority::manage(
        source.clone(),
        authority::Operation::EraseLocal(AccountId(1)),
    )?;
    assert_eq!(gc()?, 0);
    let start = Instant::now();
    while !f.world.access().is_some_and(|a| a.erased(AccountId(1))) {
        f.world.poll()?;
        ensure!(start.elapsed() < LIMIT, "missing erased policy");
        std::thread::sleep(Duration::from_millis(5));
    }
    let sanction = Decision {
        actor: AccountId(2),
        reason: "late sanction".into(),
        action: Action::Ban {
            target: AccountId(1),
            network: None,
            until: None,
        },
    };
    assert!(
        f.world
            .moderate(sanction)
            .unwrap_err()
            .to_string()
            .contains("erased")
    );
    drop((f.port, f.world, f.service));
    let service = queue(
        &f.dir.0,
        pg,
        limits,
        Some(|_, course| {
            assert_eq!(course, ProofPin::Course([7; 32]));
            Ok(ProofReport::default())
        }),
    )?;
    let start = Instant::now();
    while service.counters().rejected.load(Acquire) != 1 {
        ensure!(start.elapsed() < LIMIT, "erased proof was stranded");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(service.counters().verified.load(Acquire), 0);
    let check =
        "SELECT status,(SELECT count(*) FROM bans WHERE account_id=1),id FROM runs WHERE player=1";
    drop(service);
    assert_eq!(gc()?, 2, "the WR pins both ghost and input files");
    let (mut store, id) = match &source {
        hub::Source::Sqlite(path) => {
            let sql = rusqlite::Connection::open(path)?;
            let (status, bans, id): (String, i64, i64) =
                sql.query_row(check, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            assert_eq!((status, bans), ("invalidated".into(), 0));
            (archive::Archive::sqlite(path)?, RecordId(id))
        }
        #[cfg(feature = "postgres")]
        hub::Source::Postgres(dsn) => {
            let mut sql = postgres::Client::connect(dsn, postgres::NoTls)?;
            sql.batch_execute("SET search_path=carve,pg_catalog")?;
            let row = sql.query_one(check, &[])?;
            assert_eq!(row.try_get::<_, &str>(0)?, "invalidated");
            assert_eq!(row.try_get::<_, i64>(1)?, 0);
            (
                archive::Archive::postgres(dsn, &f.dir.0.join("pgblobs"))?,
                RecordId(row.try_get(2)?),
            )
        }
    };
    assert_eq!(store.gc(true)?.0, 2);
    assert_eq!(gc()?, 0);
    store.check(None)?;
    let restore = authority::Operation::Review(id, authority::Eligibility::Restored);
    assert!(
        authority::manage(source, restore)
            .unwrap_err()
            .to_string()
            .contains("erased proof released")
    );
    Ok(())
}

#[test]
fn backfill_noop_after_staff_review_increments_neither_counter() -> Result<()> {
    use std::sync::atomic::Ordering::Acquire;
    let mut f = Fixture::new()?;
    let limits = VerifierLimits::default();
    f.use_queue(
        false,
        limits,
        Some(|_, _| bail!(UnsupportedProof("future profile"))),
    )?;
    f.send(f.row(1, 100, Arc::new(|_| panic!("live verifier failure"))))?;
    let pending = saved(f.next()?)?;
    assert!(pending.pending_review);
    let counters = f.service.counters();
    let start = Instant::now();
    while counters.errors.load(Acquire) < 2 {
        ensure!(start.elapsed() < LIMIT, "incompatible proof never deferred");
        std::thread::sleep(Duration::from_millis(5));
    }
    let path = f.dir.0.join("queue.db");
    let source = hub::Source::Sqlite(path.clone());
    let id = RecordId(rusqlite::Connection::open(&path)?.query_row(
        "SELECT id FROM runs LIMIT 1",
        [],
        |r| r.get(0),
    )?);
    // Decide the pending run via staff review while the backfill verifier is in flight.
    static ENTERED: std::sync::OnceLock<std::sync::Barrier> = std::sync::OnceLock::new();
    static RELEASE: std::sync::OnceLock<std::sync::Barrier> = std::sync::OnceLock::new();
    ENTERED.get_or_init(|| std::sync::Barrier::new(2));
    RELEASE.get_or_init(|| std::sync::Barrier::new(2));
    fn hold_backfill(_: &archive::Recording, _: ProofPin) -> Result<ProofReport> {
        ENTERED.get().unwrap().wait();
        RELEASE.get().unwrap().wait();
        Ok(ProofReport::default())
    }
    drop((f.port, f.world, f.service));
    let service = queue(&f.dir.0, false, limits, Some(hold_backfill))?;
    let counters = service.counters();
    ENTERED.get().unwrap().wait();
    authority::manage(
        source,
        authority::Operation::Review(id, authority::Eligibility::Active),
    )?;
    RELEASE.get().unwrap().wait();
    // Dropping StorageService closes the inbox, runs Worker::fence() until the
    // in-flight backfill finishes complete()/finish_verification(), and joins.
    drop(service);
    assert_eq!(counters.in_flight.load(Acquire), 0);
    #[cfg(feature = "test-support")]
    assert_eq!(counters.verifications.load(Acquire), 1);
    assert_eq!(counters.verified.load(Acquire), 0);
    assert_eq!(counters.rejected.load(Acquire), 0);
    assert_eq!(counters.errors.load(Acquire), 0);
    Ok(())
}

#[path = "verification/scopes.rs"]
mod scopes;
