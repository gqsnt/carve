#![cfg(feature = "test-support")]
use anyhow::{Result, ensure};
use carve_db::*;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn sanctions(target: AccountId) -> Decision {
    Decision {
        actor: AccountId(21),
        action: Action::Ban {
            target,
            until: None,
            network: None,
        },
        reason: "policy replication".into(),
    }
}

#[test]
fn offline_drain_observes_prior_jobs_and_releases_worker_on_error() -> Result<()> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "fence-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("fence.db");
    let service = StorageService::sqlite(&path, &[])?;
    let mut world = service.world("sample", 1)?;
    let reader = rusqlite::Connection::open(&path)?;
    let name = || {
        reader.query_row("SELECT display_name FROM players WHERE id=17", [], |row| {
            row.get::<_, String>(0)
        })
    };
    world.account(AccountId(17), "suite", "First")?;
    let result = service.observe_drained(|| {
        assert_eq!(name()?, "First");
        world.account(AccountId(17), "suite", "Second")?;
        assert_eq!(name()?, "First");
        anyhow::bail!("observer left")
    });
    assert!(matches!(result, Err(e) if e.to_string() == "observer left"));
    service.observe_drained(|| {
        assert_eq!(name()?, "Second");
        Ok(())
    })?;
    drop((world, service, reader));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn sqlite_retry_after_failed_publication_without_another_write() -> Result<()> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "policy-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("policy.db");
    let primary = StorageService::sqlite(&path, &[])?;
    let mut worlds = (0..10)
        .map(|i| primary.world(&format!("map_{i}"), i))
        .collect::<Result<Vec<_>>>()?;
    let mut external = Sqlite::open(&path)?;
    let observed = primary.counters();
    let before = external.cursor()?;
    let victim = AccountId(86);
    observed
        .fail_next_policy_read
        .store(true, Ordering::Release);
    external.moderate(sanctions(victim))?;
    let goal = external.cursor()?;
    assert_eq!(goal, before + 1);
    let start = Instant::now();
    let mut errors = 0;
    while !worlds
        .iter()
        .all(|w| w.access().is_some_and(|a| a.banned(victim, None, 0)))
    {
        for w in &mut worlds {
            if let Err(e) = w.poll() {
                ensure!(e.to_string().contains("injected policy"), "{e:#}");
                errors += 1;
            }
        }
        ensure!(start.elapsed() < Duration::from_secs(2), "missing retry");
        std::thread::sleep(Duration::from_millis(2))
    }
    assert_eq!(errors, 10);
    assert_eq!(observed.injected.load(Ordering::Acquire), 1);
    assert_eq!(observed.policy_reads.load(Ordering::Acquire), 2);
    assert_eq!(observed.published.load(Ordering::Acquire), goal);
    assert_eq!(observed.full_loads.load(Ordering::Acquire), 10);
    assert_eq!(observed.score_queries.load(Ordering::Acquire), 10);
    assert_eq!(external.cursor()?, goal);
    println!(
        "sqlite transient failure=1 retries=1 subscriptions=10 no further commit epoch={goal}"
    );
    drop((worlds, primary, external));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn committed_receipt_and_policy_epoch_are_exactly_once() -> Result<()> {
    use carve_sim::{Style, TickRate};
    use postgres::{Client, NoTls, fallible_iterator::FallibleIterator};
    let root = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    ensure!(
        root.parent() == Some(scratch.as_path())
            && root.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    root.display(),
                    std::env::var("PGUSER")?
                ),
        "private test database only"
    );
    let probe = std::sync::Arc::<blob::Probe>::default();
    let mut blobs = FileBlobStore::new(root.join("blobs"))?;
    blobs.probe = Some(probe.clone());
    let mut db = serve_postgres(&dsn, blobs, "concurrency", 9, &["concurrency".into()])?;
    let map = db.map("concurrency", 9)?;
    let player = AccountId(17);
    db.account(player, "suite", "runner")?;
    let mut sql = Client::connect(&dsn, NoTls)?;
    let initial: i64 = sql
        .query_one("SELECT count(*) FROM carve.runs", &[])?
        .try_get(0)?;
    let writer = db.writer().ok_or_else(|| anyhow::anyhow!("no port"))?;
    let v = Submission {
        ticket: Ticket::default(),
        expected_course: [0; 32],
        retention: Retention::default(),
        verifier: None,
        run: Run {
            player,
            board: Board {
                sim_version: SimVersion::BhopV1,
                map,
                content: ContentIdentity::default(),
                rules: [9; 32],
                track: 0,
                stage: 0,
                style: Style::Normal,
            },
            rate: TickRate::Hundred,
            ticks: 100,
            elapsed_ns: 1_000_000_000,
            jumps: 1,
            strafes: 1,
            sync: 9900,
            finish_speed: Some(1024),
        },
        replay: Some(vec![8; 66]),
        inputs: Some(vec![6; 88]),
        splits: [].into(),
    };
    probe.lose_next_ack.store(true, Ordering::Release);
    let mut staged = Staged::default();
    writer.admit(&mut staged, v)?;
    assert!(writer.flush(&mut staged, false)?);
    let ack = writer
        .next(true)
        .unwrap()
        .result
        .map_err(|s| anyhow::anyhow!("{s}"))?;
    assert!(ack.world_record && ack.saved.is_some());
    assert_eq!(writer.charged(), 0);
    assert_eq!(probe.ambiguous_recovered.load(Ordering::Acquire), 1);
    assert_eq!(
        sql.query_one("SELECT count(*) FROM carve.runs WHERE map=$1", &[&map.0])?
            .try_get::<_, i64>(0)?,
        1
    );
    assert_eq!(
        sql.query_one("SELECT count(*) FROM carve.runs", &[])?
            .try_get::<_, i64>(0)?,
        initial + 1
    );
    sql.batch_execute("LISTEN carve_changed")?;
    let cursor = |c: &mut Client| -> Result<i64> {
        Ok(c.query_one("SELECT epoch FROM carve.meta", &[])?
            .try_get(0)?)
    };
    let start = cursor(&mut sql)?;
    db.moderate(Decision {
        actor: player,
        reason: "kick".into(),
        action: Action::Kick {
            target: AccountId(65),
        },
    })?;
    db.moderate(sanctions(AccountId(65)))?;
    let limit = Instant::now() + Duration::from_secs(2);
    while !db.access().unwrap().banned(AccountId(65), None, 0) {
        db.poll()?;
        ensure!(Instant::now() < limit, "ban not visible");
        std::thread::sleep(Duration::from_millis(1))
    }
    assert_eq!(cursor(&mut sql)?, start + 1);
    let mut notes = sql.notifications();
    let mut scan = notes.timeout_iter(Duration::from_millis(25));
    assert_eq!(scan.next()?.unwrap().payload(), (start + 1).to_string());
    assert!(scan.next()?.is_none());
    println!("PG lost commit ACK recovered=1 rows=1 epoch_delta=1 NOTIFY=1");
    Ok(())
}

#[test]
fn lookup_overtakes_queued_bulk_writes() -> Result<()> {
    use carve_sim::{Style, TickRate};
    use std::sync::mpsc;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch/w24")
        .join(format!(
            "priority-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&root)?;
    let service = StorageService::sqlite(&root.join("runs.sqlite"), &[])?;
    let mut world = service.world("queue", 1)?;
    let map = world.map("queue", 1)?;
    let port = world.writer().ok_or_else(|| anyhow::anyhow!("no port"))?;
    world.account(AccountId(1), "test", "runner")?;
    // A worker-side barrier makes the backlog deterministic. A second
    // barrier between batches proves lookup cannot have traversed the FIFO.
    let barrier = |db: &dyn Store| -> Result<_> {
        let (entered, wait) = mpsc::channel();
        let (release, rx) = mpsc::channel();
        db.request_media(archive::Request {
            id: archive::MediaId::Record(RecordId(0)),
            done: Box::new(move |_| {
                let _ = entered.send(());
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }),
        })?;
        Ok((wait, release))
    };
    let (blocked, resume) = barrier(&*world)?;
    blocked.recv_timeout(Duration::from_secs(3))?;
    let batch = || {
        port.dispatch(vec![Submission {
            ticket: Ticket::default(),
            expected_course: [0; 32],
            retention: Retention::default(),
            verifier: None,
            run: Run {
                player: AccountId(1),
                board: Board {
                    sim_version: SimVersion::BhopV1,
                    map,
                    content: ContentIdentity::default(),
                    rules: [9; 32],
                    track: 0,
                    stage: 0,
                    style: Style::Normal,
                },
                rate: TickRate::Hundred,
                ticks: 100,
                elapsed_ns: 1_000_000_000,
                jumps: 1,
                strafes: 1,
                sync: 9900,
                finish_speed: Some(1024),
            },
            replay: None,
            inputs: None,
            splits: [].into(),
        }])
    };
    batch()?;
    let (second, finish) = barrier(&*world)?;
    for _ in 0..128 {
        batch()?;
    }
    let lookup = service.lookup(Principal::new("root", "test", "17")?)?;
    resume.send(())?;
    second.recv_timeout(Duration::from_secs(3))?;
    assert!(lookup.poll()?.is_some());
    assert_eq!(service.counters().queue_depth.load(Ordering::Acquire), 128);
    finish.send(())?;
    for _ in 0..129 {
        assert!(port.next(true).is_some_and(|r| r.result.is_ok()));
    }
    drop((port, world, service));
    std::fs::remove_dir_all(root)?;
    Ok(())
}
