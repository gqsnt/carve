//! Destructive to one private, socket-only test cluster. The admission,
//! timer, FIFO, worker, projections and commit path are all production code.
use super::*;
use carve_db::{
    AccountId, Action, Decision, FileBlobStore, StorageService, Zone, ZoneKind, blob::Probe,
};
use std::process::Command;
use std::sync::atomic::Ordering::{Acquire, Release};

const NAMES: [&str; 10] = [
    "bhop_a", "bhop_b", "bhop_c", "bhop_d", "bhop_e", "bhop_f", "bhop_g", "bhop_h", "bhop_i",
    "bhop_j",
];
const PG: &str = "CARVE_QUALIFICATION_POSTGRES";
const SEED: &str = "
BEGIN;
CREATE TEMP TABLE roster AS SELECT i FROM SERIES;
INSERT INTO players SELECT i,'Pilot'||i FROM roster;
INSERT INTO identities SELECT 'qualification','suite',cast(i as text),i FROM roster;
INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,
                tick_ns,ticks,elapsed_ns,jumps,strafes,sync,finish_speed,sim_version)
SELECT m.id,ZERO32,ZERO32,ZERO32,0,0,0,i,10000000,1000+d,10000000000+10000000*d,10,40,9100,470,'css_bhop_v1'
FROM roster JOIN maps m ON m.revision=42+((i-1)%10)
CROSS JOIN (SELECT 0 AS d UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4
 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9) attempts;
INSERT INTO personal_bests SELECT id FROM runs WHERE ticks=1000;
DROP TABLE roster;
COMMIT;
ANALYZE;";
fn checked(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
struct Database {
    dir: Fixture,
    pg: Option<PathBuf>,
}
impl Database {
    fn new(postgres: bool) -> Result<Self> {
        let dir = Fixture::with_maps(&NAMES)?;
        let pg = if postgres {
            let root = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
            let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../scratch")
                .canonicalize()?;
            ensure!(
                root.parent() == Some(&scratch)
                    && root
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("pg-test-")
                    && root.join("data/postmaster.pid").is_file()
                    && root.join("data").canonicalize()? == root.join("data")
                    && std::env::var(PG)?
                        == format!(
                            "host={} dbname=qualification user={}",
                            root.display(),
                            std::env::var("PGUSER")?
                        ),
                "requires tools/bench/pg-cluster.sh"
            );
            checked(Command::new("createdb").arg("qualification"))?;
            Some(root)
        } else {
            None
        };
        let db = Self { dir, pg };
        let mut sql = Sqlite::open(db.file())?;
        let publisher = if postgres {
            Some(StorageService::postgres(
                &std::env::var(PG)?,
                FileBlobStore::new(db.dir.0.join("blobs")),
                &[],
            )?)
        } else {
            None
        };
        for (index, name) in NAMES.into_iter().enumerate() {
            let directory = index as u32 + 42;
            let map = sql.map(name, directory)?;
            let mut zones = sql.zones(map)?;
            zones.retain(|z| z.kind != ZoneKind::Checkpoint);
            // A six-split course and a full six stages plus the main.
            let stages = match index {
                0 => 5,
                1 => 6,
                _ => 1,
            };
            let finish = zones
                .iter_mut()
                .find(|z| z.kind == ZoneKind::Finish)
                .unwrap();
            let at = |n: u16| {
                Bounds::point(Vec3::new(f32::from(n) * 42. + 30., 0., 32.))
                    .expand(Vec3::new(1., 60., 50.))
            };
            finish.bounds = at(stages);
            let template = *finish;
            for number in 1..stages {
                zones.push(Zone {
                    kind: ZoneKind::Stage,
                    number,
                    bounds: at(number),
                    ..template
                });
            }
            if let Some(pg) = &publisher {
                let mut world = pg.world(name, directory)?;
                let target = world.map(name, directory)?;
                world.replace_zones(target, &zones)?;
                let start = Instant::now();
                loop {
                    world.poll()?;
                    if world.zones(target)?.len() == zones.len() {
                        break;
                    }
                    ensure!(start.elapsed() < seconds(5), "fixture zones");
                    thread::sleep(Duration::from_millis(1));
                }
            } else {
                sql.replace_zones(map, &zones)?;
            }
        }
        drop((publisher, sql));
        let start = Instant::now();
        if postgres {
            ensure!(
                db.query("SHOW server_version_num")?.starts_with("18"),
                "Postgres 18 required"
            );
            for key in ["synchronous_commit", "fsync", "full_page_writes"] {
                assert_eq!(db.query(&format!("SHOW {key}"))?, "on");
            }
            db.query(
                &SEED
                    .replace("SERIES", "generate_series(1,100000) as n(i)")
                    .replace("ZERO32", "decode(repeat('00',32),'hex')"),
            )?;
            // Fence the million historical inserts. Otherwise the first
            // arm alone inherits the bulk loader's pending checkpoint.
            // Keep the fence in the overall T1 duration and the raw trace.
            let fence = Instant::now();
            db.query("CHECKPOINT")?;
            println!("seed_fence backend=pg ns={}", ns(fence));
        } else {
            let db = rusqlite::Connection::open(db.file())?;
            assert_eq!(
                db.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?,
                "wal"
            );
            db.execute_batch(&SEED.replace("SERIES","(WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100000) SELECT i FROM n)").replace("ZERO32","zeroblob(32)"))?;
        }
        for (name, n) in [
            ("players", 100000),
            ("identities", 100000),
            ("runs", 1000000),
            ("personal_bests", 100000),
            ("maps", 10),
        ] {
            assert_eq!(
                db.count(&format!("SELECT count(*) FROM {name}"))?,
                n,
                "{name}"
            );
        }
        println!(
            "seed backend={} players=100000 attempts=1000000 PB=100000 maps=10 elapsed_ms={}",
            db.name(),
            start.elapsed().as_millis()
        );
        Ok(db)
    }
    fn name(&self) -> &'static str {
        if self.pg.is_some() { "pg" } else { "sqlite" }
    }
    fn file(&self) -> PathBuf {
        self.dir.0.join("hub.sqlite")
    }
    // New socket or file descriptor on EVERY observation.
    fn query(&self, sql: &str) -> Result<String> {
        if self.pg.is_some() {
            checked(Command::new("psql").args([
                "-XqAt",
                "-v",
                "ON_ERROR_STOP=1",
                "-d",
                "qualification",
                "-c",
                &format!("SET search_path=carve,pg_catalog;{sql}"),
            ]))
        } else {
            Ok(rusqlite::Connection::open_with_flags(
                self.file(),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?
            .query_row(sql, [], |row| row.get::<_, i64>(0))?
            .to_string())
        }
    }
    fn count(&self, sql: &str) -> Result<u64> {
        Ok(self.query(sql)?.parse()?)
    }
    fn epoch(&self) -> Result<u64> {
        self.count(if self.pg.is_some() {
            "SELECT epoch FROM meta"
        } else {
            "SELECT COALESCE(max(epoch),0) FROM publication"
        })
    }
    fn connections(&self) -> Result<u64> {
        if self.pg.is_none() {
            return Ok(0);
        }
        self.count("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND backend_type='client backend' AND pid<>pg_backend_pid()")
    }
    fn verify(&self, first: u64, n: u64, stages: u16) -> Result<()> {
        let last = first + n - 1;
        let sections = stages + 1;
        let observed=self.count(&format!(
            "SELECT count(*) FROM (SELECT player FROM runs WHERE id>1000000 AND player BETWEEN {first} AND {last}
             AND status='active' GROUP BY player HAVING count(*)={sections} AND count(distinct stage)={sections}
             AND min(stage)=0 AND max(stage)={stages}) v"))?;
        assert_eq!(
            observed, n,
            "incomplete or duplicate attempts at account {first}"
        );
        Ok(())
    }
}
struct Site {
    hub: Hub,
    probe: Arc<Probe>,
}
impl Site {
    fn new(db: &Database, index: usize) -> Result<Self> {
        let mut cfg = db.dir.config();
        cfg.mapcycle = NAMES.map(str::to_owned).into();
        cfg.hub.capacity = 512;
        cfg.hub.max_worlds = 10;
        cfg.hub.rally_enabled = false;
        cfg.hub.tail_reserve = 9;
        cfg.hub.key_file = db.dir.0.join(format!("site{index}.seed"));
        if db.pg.is_some() {
            cfg.postgres_env = Some(PG.into());
            cfg.blob_dir = Some(db.dir.0.join("blobs"));
        }
        let mut rotation = cfg.prepare(Some(NAMES[0]), None)?;
        let probe = Arc::<Probe>::default();
        rotation.probe = Some(probe.clone());
        let mut hub = Hub::bind(rotation)?;
        for name in &NAMES[1..] {
            let load = hub.reserve(
                hub.channels[0].target.clone(),
                (*name).into(),
                Purpose::Rotate(0),
                None,
            )?;
            hub.attach(
                hub.rotation.load_world(name, &load.target, None)?,
                load,
                Lifecycle::Overtime {
                    since: Instant::now(),
                },
                Instant::now(),
            )?;
        }
        let site = Self { hub, probe };
        site.barrier()?;
        assert_eq!(site.service().counters().full_loads.load(Acquire), 10);
        Ok(site)
    }
    fn service(&self) -> &StorageService {
        self.hub.rotation.storage.as_ref().unwrap()
    }
    fn barrier(&self) -> Result<()> {
        // Queue one open for an existing world. Reply follows all prior writes
        // and their publications. No artificial worker-side flush API.
        drop(self.service().world(NAMES[0], 42)?);
        Ok(())
    }
    fn map(&mut self, i: usize) -> &mut MapWorld {
        &mut self.hub.worlds[i].game.server
    }
    fn policy(&mut self, peer: &mut Self, target: AccountId) -> Result<u64> {
        let start = Instant::now();
        self.map(4).host.storage().moderate(Decision {
            actor: AccountId(17),
            reason: "cross-hub policy".into(),
            action: Action::Mute {
                target,
                until: None,
            },
        })?;
        loop {
            for realm in &mut peer.hub.worlds {
                realm.game.server.poll_storage()?
            }
            if peer.hub.worlds.iter_mut().all(|w| {
                w.game
                    .server
                    .host
                    .storage()
                    .access()
                    .is_some_and(|p| p.muted(target, 0))
            }) {
                return Ok(ns(start));
            }
            ensure!(start.elapsed() < seconds(15), "policy missing on peer");
            thread::sleep(Duration::from_millis(1));
        }
    }
}
fn ns(start: Instant) -> u64 {
    start.elapsed().as_nanos() as u64
}
fn p99(values: &[u64]) -> u64 {
    let mut v = values.to_vec();
    v.sort_unstable();
    v[(v.len() * 99).div_ceil(100) - 1]
}
fn join(world: &mut MapWorld, first: u64, n: u64) -> Result<()> {
    for i in 0..n {
        let player = first + i;
        let slot = world.join_as(
            AccountId(player as i64),
            "suite",
            &format!("Pilot{player}"),
            false,
        )?;
        assert_eq!(slot, i as usize);
    }
    Ok(())
}
fn tick(world: &mut MapWorld, n: usize, forward: f32) -> TickStats {
    let mut inputs = [None; 500];
    for (i, p) in inputs[..n].iter_mut().enumerate() {
        *p = Some(carve_net::TickInput {
            tick: world.clock + 1,
            input: carve_net::Input {
                view_epoch: world.session(i).unwrap().runner.view_epoch,
                cmd: UserCmd {
                    forward,
                    ..Default::default()
                },
            },
            line: None,
            missing: false,
        });
    }
    let stats = world.tick(&inputs[..n]);
    assert_eq!(
        (stats.players, stats.gaps, stats.overflows),
        (n as u32, 0, 0)
    );
    stats
}
fn quiet(db: &Database, a: &mut Site, b: &mut Site) -> Result<()> {
    let world = a.map(3);
    join(world, 50001, 2)?;
    for _ in 0..50 {
        assert_eq!(tick(world, 2, 0.).errors, 0)
    }
    a.barrier()?;
    b.barrier()?;
    let epoch = db.epoch()?;
    let actor = AccountId(50001);
    let target = AccountId(50002);
    for i in 0..1000 {
        let w = a.map(3);
        let report = w.session(1).unwrap().runner.evidence()?;
        let flag = w.session(0).unwrap().runner.evidence()?;
        let revision = w.arena.map.revision(45, 0);
        let store = w.host.storage();
        store.account(actor, "suite", "Pilot50001")?;
        store.mount(revision)?;
        for action in [
            Action::Report {
                target,
                chat_context: "visible context".into(),
                evidence: report,
            },
            Action::Flag {
                kind: "control",
                tick: i,
                evidence: flag,
            },
            Action::Kick { target },
        ] {
            store.moderate(Decision {
                actor,
                reason: "qualification".into(),
                action,
            })?;
        }
        if i % 100 == 99 {
            a.barrier()?;
            a.map(3).poll_storage()?;
        }
    }
    b.barrier()?;
    assert_eq!(db.epoch()?, epoch);
    assert_eq!(db.count("SELECT count(*) FROM reports")?, 1000);
    assert_eq!(db.count("SELECT count(*) FROM anticheat_flags")?, 1000);
    assert_eq!(db.count("SELECT count(*) FROM audit_log")?, 3000);
    for site in [a, b] {
        assert_eq!(site.service().counters().score_queries.load(Acquire), 10);
        assert_eq!(site.service().counters().full_loads.load(Acquire), 10);
    }
    println!(
        "silent backend={} epoch_delta=0 reloads=0 flags=1000 reports=1000 kicks=1000 unchanged_accounts=1000 remounts=1000",
        db.name()
    );
    Ok(())
}
fn drive(
    world: &mut MapWorld,
    n: usize,
    sections: u64,
    storage: &mut Vec<u64>,
    mut outage: Option<&mut u64>,
) -> Result<Instant> {
    let before = world.host.eligible_finishes();
    let expected = (n as u64) * sections;
    let mut earliest = None;
    for _ in 0..250 {
        let start = Instant::now();
        let stats = tick(world, n, 400.);
        storage.push(stats.storage_ns);
        if let Some(errors) = &mut outage {
            **errors += u64::from(stats.publication_errors);
            ensure!(
                stats.errors == stats.publication_errors,
                "submission error during outage"
            );
        } else {
            ensure!(stats.errors == 0, "{} storage/command errors", stats.errors);
        }
        let admitted = world.host.eligible_finishes() - before;
        if admitted > 0 {
            earliest.get_or_insert(start);
        }
        if admitted == expected {
            return Ok(earliest.unwrap());
        }
    }
    anyhow::bail!(
        "{} eligible of {expected}",
        world.host.eligible_finishes() - before
    )
}
fn release(w: &mut MapWorld, n: usize) {
    for i in 0..n {
        w.leave(i)
    }
}
fn burst(
    db: &Database,
    a: &mut Site,
    b: &mut Site,
    index: u64,
    arm: char,
    stages: u16,
) -> Result<()> {
    let n = 500;
    let world = (stages - 5) as usize;
    let first = 1 + index * 1000;
    join(a.map(world), first, n)?;
    a.barrier()?;
    for site in [&a, &b] {
        site.probe.locks.lock().unwrap().clear();
    }
    let delayed = b.probe.delayed.load(Acquire);
    b.probe.delay_ms.store(50, Release);
    let mut storage = vec![];
    let mut policy = vec![];
    let mut healthy = vec![];
    let start = drive(
        a.map(world),
        n as usize,
        1 + u64::from(stages),
        &mut storage,
        None,
    )?;
    // Writes from a second Hub overlap both a serialized leaderboard
    // transaction and the injected 50 ms media delay on its own worker.
    for j in 0..4 {
        let runner = first + 500 + j;
        join(b.map(2), runner, 1)?;
        let healthy_start = drive(b.map(2), 1, 1, &mut storage, None)?;
        b.map(2).flush_records()?;
        db.verify(runner, 1, 0)?;
        healthy.push(ns(healthy_start));
        release(b.map(2), 1);
        policy.push(b.policy(a, AccountId((60000 + index * 4 + j) as i64))?);
    }
    b.probe.delay_ms.store(0, Release);
    a.map(world).flush_records()?;
    db.verify(first, n, stages)?;
    let total_ns = ns(start);
    let count = b.probe.delayed.load(Acquire) - delayed;
    if db.pg.is_some() {
        ensure!(count >= 4, "no slow puts")
    }
    // Include applications of the committed view in tick-thread observations.
    for _ in 0..100 {
        let stats = tick(a.map(world), n as usize, 0.);
        storage.push(stats.storage_ns);
        ensure!(stats.errors == 0, "drain failure");
    }
    release(a.map(world), n as usize);
    let mut waits = vec![];
    let mut holds = vec![];
    let mut wal = vec![];
    for site in [&a, &b] {
        let locks = site.probe.locks.lock().unwrap();
        for &(wait, prepared, upper) in &*locks {
            waits.push(wait);
            holds.push(upper);
            wal.push(upper - prepared);
        }
    }
    let tx = waits.len();
    let (wait, hold) = if db.pg.is_some() {
        ensure!(tx >= 750, "missing lock sensor");
        (p99(&waits), p99(&holds))
    } else {
        (0, 0)
    };
    // Keep every sample in the receipt, including maxima and readback.
    println!(
        "distribution waits={waits:?} inclusion_upper={holds:?} commit_ack={wal:?} ticks={storage:?} policy={policy:?} healthy={healthy:?}"
    );
    println!(
        "sample backend={} index={index} arm={arm} stages={stages} admitted={} durable={} refused=0 delay_count={count} tx={tx} hold_ns={hold} wait_ns={wait} burst_ns={total_ns} healthy_ns={} policy_ns={} tick_ns={} peak_tick_ns={}",
        db.name(),
        n * (1 + u64::from(stages)),
        n * (1 + u64::from(stages)),
        p99(&healthy),
        p99(&policy),
        p99(&storage),
        storage.iter().max().unwrap()
    );
    Ok(())
}
fn outage(db: &Database, a: &mut Site, b: &mut Site) -> Result<()> {
    let root = db.pg.as_deref().unwrap();
    let data = root.join("data");
    let id = 80_001;
    join(a.map(0), id, 500)?;
    a.barrier()?;
    let before = a.probe.retries.load(Acquire);
    checked(
        Command::new("pg_ctl")
            .arg("-D")
            .arg(&data)
            .args(["-m", "fast", "-w", "stop"]),
    )?;
    let down = Instant::now();
    ensure!(
        !data.join("postmaster.pid").exists() && db.connections().is_err(),
        "server still reachable"
    );
    let mut storage = vec![];
    let mut errors = 0u64;
    let begin = drive(a.map(0), 500, 6, &mut storage, Some(&mut errors))?;
    // Keep the entire cohort present and the unrelated world active during
    // the outage. No receipt barrier or blocking DB call on this path.
    let mut ticks = 0;
    let mut release_at = Instant::now();
    while down.elapsed() < seconds(60) {
        for stats in [tick(a.map(0), 500, 0.), tick(a.map(3), 2, 0.)] {
            storage.push(stats.storage_ns);
            ensure!(
                stats.errors == stats.publication_errors,
                "runner error during outage"
            );
            errors += u64::from(stats.errors);
        }
        ticks += 1;
        release_at += Duration::from_millis(10);
        thread::sleep(release_at.saturating_duration_since(Instant::now()));
    }
    let down_ns = ns(down);
    let retries = a.probe.retries.load(Acquire) - before;
    ensure!(retries > 0 && db.connections().is_err(), "missing outage");
    checked(
        Command::new("pg_ctl")
            .arg("-D")
            .arg(&data)
            .arg("-l")
            .arg(root.join("server.log"))
            .args([
                "-o",
                &format!("-h '' -k '{}'", root.display()),
                "-w",
                "start",
            ]),
    )?;
    let up = Instant::now();
    for site in [&mut *a, &mut *b] {
        site.hub.control.population(1)?;
    }
    a.map(0).flush_records()?;
    db.verify(id, 500, 5)?;
    let recovered = ns(up);
    for site in [&mut *a, &mut *b] {
        for w in &mut site.hub.worlds {
            if let Err(e) = w.game.server.poll_storage() {
                eprintln!("outage notification {e:#}");
                errors += 1;
            }
        }
    }
    let policy = b.policy(a, AccountId(90999))?;
    let connections = db.connections()?;
    println!(
        "outage pg_down_ns={down_ns} retried={retries} admitted=3000 durable=3000 refusal=0 recovery_ns={recovered} elapsed_ns={} ticks={ticks} storage_errors={errors} connections={connections} policy_ns={policy} tick_ns={} peak_tick_ns={}",
        ns(begin),
        p99(&storage),
        storage.iter().max().unwrap()
    );
    Ok(())
}
#[test]
#[ignore = "tools/bench/pg-cluster.sh python3 tools/qualify/run.py durability"]
fn seeded_hub_persistence() -> Result<()> {
    for postgres in [false, true] {
        let db = Database::new(postgres)?;
        let mut a = Site::new(&db, 0)?;
        let first = db.connections()?;
        let mut b = Site::new(&db, 1)?;
        let total = db.connections()?;
        println!(
            "sites backend={} hubs=2 worlds=20 connections_one={first} connections_two={total}",
            db.name()
        );
        if postgres {
            assert!((1..=4).contains(&first) && (1..=4).contains(&(total - first)))
        }
        quiet(&db, &mut a, &mut b)?;
        for (i, arm) in "ABBAABBA".chars().enumerate() {
            if arm == 'A' {
                burst(&db, &mut a, &mut b, i as u64, arm, 5)?
            } else {
                burst(&db, &mut b, &mut a, i as u64, arm, 5)?
            }
        }
        burst(&db, &mut a, &mut b, 8, 'X', 6)?;
        if postgres {
            outage(&db, &mut a, &mut b)?
        }
    }
    Ok(())
}
