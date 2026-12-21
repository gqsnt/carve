#![cfg(feature = "postgres")]
//! End-to-end test. Two real dedicated binaries, no embedded game services
//! or shared Rust state. Only use the private socket created by the harness.
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{
    Entities, Mat3, Model,
    collision::{
        CollisionBuilder, Level, SOLID,
        cooked::{self, Provenance, Source},
    },
};
use carve_db::{FileBlobStore, Zone, ZoneKind};
use carve_net::{
    Remote, Text,
    auth::{self, Issuer},
};
use carve_server::Arena;
use carve_sim::{Bounds, UserCmd, Vec3, game::Pose};
use std::{
    fs,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

fn test_arena(root: &Path) -> Result<Arc<Arena>> {
    let mut b = CollisionBuilder::default();
    let bounds = Bounds::new(Vec3::splat(-30000.), Vec3::new(30000., 30000., 0.));
    b.cuboid(bounds, SOLID, 0)?;
    let level = Level {
        collision: b.finish(),
        entities: Entities::parse(
            br#"{ "classname" "worldspawn" }
        { "classname" "info_player_terrorist" "origin" "0 0 1" }"#
                .to_vec(),
        )?,
        models: vec![Model {
            bounds,
            origin: Vec3::ZERO,
            rotation: Mat3::IDENTITY,
            head: -1,
            faces: 0..0,
            entity: Some(0),
        }],
    };
    let path = root.join("bhop_pair.cvmap-sim");
    fs::write(
        &path,
        cooked::cook(
            &level,
            Source {
                directory: 42,
                gameplay: 99,
                supplement: 0,
            },
            Provenance::LocalCache,
        )?,
    )?;
    let arena = Arena::open(&path, None)?;
    let mut db = carve_db::serve_postgres(
        &std::env::var("CARVE_TEST_POSTGRES")?,
        FileBlobStore::new(root.join("shared"))?,
        &arena.name,
        42,
        &[],
    )?;
    let id = db.map(&arena.name, 42)?;
    let zone = |x, kind| Zone {
        kind,
        number: u16::from(kind != ZoneKind::Start),
        branch: 0,
        track: 0,
        brush: 0,
        meta: Default::default(),
        spawn: (kind == ZoneKind::Start).then_some(Pose {
            position: Vec3::Z,
            ..Pose::default()
        }),
        bounds: Bounds::point(Vec3::new(x, 0., 32.)).expand(Vec3::new(1., 60., 50.)),
        speed_limit: 350.,
    };
    db.replace_zones(
        id,
        &[
            zone(0., ZoneKind::Start),
            zone(140., ZoneKind::Checkpoint),
            zone(380., ZoneKind::Finish),
        ],
    )?;
    drop(db);
    Ok(arena)
}
fn query(sql: &str) -> Result<String> {
    let out = Command::new("psql")
        .args(["-XAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
struct Process {
    child: Child,
    log: PathBuf,
    addr: SocketAddr,
}
impl Process {
    fn new(root: &Path, tag: &str) -> Result<Self> {
        Self::configured(root, tag, &root.join("server.toml"))
    }
    fn configured(root: &Path, tag: &str, config: &Path) -> Result<Self> {
        let log = root.join(format!("{tag}.log"));
        let out = fs::File::create(&log)?;
        let child = Command::new(env!("CARGO_BIN_EXE_carve-server"))
            .arg("--config")
            .arg(config)
            .args(["--console", "--seconds", "40"])
            .stdout(out.try_clone()?)
            .stderr(out)
            .stdin(Stdio::piped())
            .spawn()?;
        let mut this = Self {
            child,
            log,
            addr: "127.0.0.1:0".parse()?,
        };
        let now = Instant::now();
        loop {
            let text = fs::read_to_string(&this.log)?;
            if let Some(addr) = text
                .lines()
                .find_map(|s| s.strip_prefix("carve-hub UDP ")?.split_once(" ready in "))
            {
                this.addr = addr.0.parse()?;
                println!("{tag} pid {} socket {}", this.child.id(), this.addr);
                return Ok(this);
            }
            ensure!(
                this.child.try_wait()?.is_none() && now.elapsed() < Duration::from_secs(8),
                "server failed to start {text}"
            );
            sleep(Duration::from_millis(10));
        }
    }
    fn stop(&mut self) -> Result<()> {
        if let Some(mut stdin) = self.child.stdin.take() {
            writeln!(stdin, "quit")?;
        }
        let status = self.child.wait()?;
        let log = fs::read_to_string(&self.log)?;
        ensure!(
            status.success() && log.contains("plugin_errors: 0") && log.contains("send_errors: 0"),
            "unclean server stop {log}"
        );
        println!("{}", log.lines().last().unwrap_or_default());
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = writeln!(stdin, "quit");
        }
        let _ = self.child.wait();
    }
}

fn play(
    arena: &Arena,
    clients: &mut [&mut Remote],
    steps: usize,
    forward: f32,
    command: Option<&str>,
) -> Result<()> {
    let start = Instant::now();
    for tick in 1..=steps {
        for (i, c) in clients.iter_mut().enumerate() {
            c.poll(&arena.map)?;
            let line = if tick == 1 && i == 0 {
                command
                    .map(|s| Text::from(s).ok().context("command too long"))
                    .transpose()?
            } else {
                None
            };
            c.step(
                &arena.map,
                UserCmd {
                    forward,
                    ..UserCmd::default()
                },
                line,
            )?;
        }
        sleep(
            (start + Duration::from_millis(tick as u64 * 10))
                .saturating_duration_since(Instant::now()),
        );
    }
    for c in clients {
        c.poll(&arena.map)?;
    }
    Ok(())
}
fn private_cluster() -> Result<PathBuf> {
    let root = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    ensure!(
        root.parent() == Some(scratch.as_path())
            && root
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.starts_with("pg-test-"))
            && root.join("data/postmaster.pid").is_file(),
        "requires disposable cluster"
    );
    ensure!(
        std::env::var("CARVE_TEST_POSTGRES")?
            == format!(
                "host={} dbname=postgres user={}",
                root.display(),
                std::env::var("PGUSER")?
            ),
        "unexpected cluster configuration"
    );
    Ok(root)
}

#[test]
#[ignore = "run inside tools/bench/pg-cluster.sh"]
fn two_servers_shared_finishes_ghost_and_listener_resync() -> Result<()> {
    let root = private_cluster()?;
    let arena = test_arena(&root)?;
    let issuer = Issuer::generate()?;
    use carve_db::{
        Principal,
        authority::{Operation, Provision, manage},
        hub::Source,
    };
    let reserve = |subject: &str| -> Result<i64> {
        Ok(manage(
            Source::Postgres(std::env::var("CARVE_TEST_POSTGRES")?),
            Operation::Account(
                Principal::new("carve-dev", "test", subject)?,
                Provision::Reserve,
            ),
        )?
        .context("missing local account")?
        .0)
    };
    let anna = reserve("71")?;
    let bob = reserve("72")?;
    ensure!(
        anna != 71 && bob != 72 && anna != bob,
        "issuer numbers escaped into DB"
    );
    fs::write(
        root.join("server.toml"),
        format!(
            r#"
bind="127.0.0.1:0"
maps_dir="."
mode="bhop"
cache_enabled=false
owners=[{anna}]
postgres_env="CARVE_TEST_POSTGRES"
blob_dir="shared"
[auth]
sanction_hmac_key_file="sanction.key"
allow_guest=false
issuer="{}"
"#,
            issuer.public_key()
        ),
    )?;
    fs::write(root.join("sanction.key"), [42; 32])?;
    let mut a = Process::new(&root, "alpha")?;
    let mut b = Process::new(&root, "bravo")?;
    let trust = auth::HubTrust::Pinned(vec![
        auth::ServerKey::load(&root.join("carve-hub.seed"))?.public(),
    ]);
    let open = |s: &Process, id: i64, name: &str| -> Result<Remote> {
        let ticket = issuer.mint(id, "test", name, "dev", "carve", auth::now() + 180)?;
        Remote::connect_as(
            s.addr,
            name,
            arena.identity,
            &arena.map,
            Some(&ticket),
            &trust,
            || true,
        )
        .map_err(Into::into)
    };
    let mut x = open(&a, 71, "Anna")?;
    let mut y = open(&b, 72, "Bob")?;
    play(&arena, &mut [&mut x, &mut y], 25, 0., None)?;
    play(&arena, &mut [&mut x, &mut y], 200, 400., None)?;
    play(&arena, &mut [&mut x, &mut y], 25, 0., None)?;
    let summary = query(
        "SELECT count(*),count(DISTINCT player),count(DISTINCT elapsed_ns),count(cgh_sha256),count(cin_sha256) FROM carve.records WHERE map=(SELECT id FROM carve.maps WHERE name='bhop_pair')",
    )?;
    ensure!(
        summary == "2|2|1|2|2",
        "expected two tied, fully stored attempts, got {summary} {:?} {:?}",
        x.view().hud,
        y.view().hud
    );
    let winner = query(
        "SELECT player FROM carve.records WHERE map=(SELECT id FROM carve.maps WHERE name='bhop_pair') ORDER BY elapsed_ns,id LIMIT 1",
    )?;
    let elapsed = x.view().hud.wr_ns.context("missing WR")?;
    assert_eq!(y.view().hud.wr_ns, Some(elapsed));
    assert_eq!(x.view().hud.pr_ns, Some(elapsed));
    assert_eq!(y.view().hud.pr_ns, Some(elapsed));
    let expected = if winner == anna.to_string() {
        "Anna"
    } else {
        "Bob"
    };
    for viewer in [&mut x, &mut y] {
        play(&arena, &mut [viewer], 14, 0., Some("!top"))?;
        let menu = viewer.sheet().context("missing synchronized board")?;
        assert_eq!(menu.rows.len(), 2);
        assert_eq!(menu.rows[0].label.as_str(), expected);
        viewer.ask(menu.digit(9).context("close board")?)?;
    }
    let loser = if winner == anna.to_string() {
        &mut y
    } else {
        &mut x
    };
    play(&arena, &mut [loser], 16, 0., Some("!bot"))?;
    ensure!(
        loser.view().hud.watching.is_some_and(|w| w.world),
        "WR playback not active {:?}",
        loser.events().latest()
    );
    ensure!(
        loser
            .events()
            .latest()
            .is_some_and(|event| event.line.text.contains(expected)),
        "watching a local copy of the losing run"
    );
    let eye = loser.view().ghosts[0].context("missing WR ghost")?.position;
    play(&arena, &mut [loser], 24, 0., None)?;
    let distance = eye.distance(loser.view().ghosts[0].context("missing WR ghost")?.position);
    ensure!(distance > 15., "ghost did not advance");
    println!(
        "tie winner {winner}, {elapsed} ns, both .cin and .cgh stored, cross-peer ghost travel {distance:.3}"
    );
    play(&arena, &mut [loser], 15, 0., Some("!spec off"))?;
    // The detector never grants a ban or creates a new archival clip.
    play(&arena, &mut [&mut x, &mut y], 12, 0., None)?;
    y.step(
        &arena.map,
        UserCmd {
            yaw: 155.,
            ..Default::default()
        },
        None,
    )?;
    play(&arena, &mut [&mut x, &mut y], 15, 0., None)?;
    assert_eq!(query("SELECT count(*) FROM carve.anticheat_flags")?, "0");
    assert_eq!(
        query(
            "SELECT count(*) FROM carve.bans WHERE account_id=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='72')"
        )?,
        "0"
    );
    // A separate login on A provides a local subject for the moderator.
    let mut other = open(&a, 72, "Bob")?;
    play(&arena, &mut [&mut x, &mut other], 12, 0., None)?;
    play(
        &arena,
        &mut [&mut x, &mut other],
        15,
        0.,
        Some("!report Bob example report"),
    )?;
    assert_eq!(
        query(
            "SELECT count(*) FROM carve.audit_detail d JOIN carve.audit_log l ON d.event=l.id WHERE l.action='report' AND l.actor=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='71') AND d.target=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='72')"
        )?,
        "1"
    );
    play(
        &arena,
        &mut [&mut x],
        16,
        0.,
        Some("!ban Bob 2h test propagation"),
    )?;
    ensure!(y.poll(&arena.map).is_err(), "remote ban did not disconnect");
    assert!(
        matches!(open(&b,72,"Bob"),Err(e) if matches!(e.downcast_ref::<carve_net::NetError>(),Some(carve_net::NetError::Rejected{reason:carve_net::RejectReason::Banned,..})))
    );
    play(
        &arena,
        &mut [&mut x],
        16,
        0.,
        Some(&format!("!unban {bob} successful review")),
    )?;
    let mut y = open(&b, 72, "Bob")?;
    let mut other = open(&a, 72, "Bob")?;
    play(&arena, &mut [&mut other, &mut y], 12, 0., None)?;
    println!("live ban, pre-slot rejection and unban confirmed");
    // Only the second child's test listener in this private, ephemeral
    // cluster is disconnected. Its SQL worker and game socket stay live.
    let result = query(&format!(
        "SELECT pg_terminate_backend(pid,1000) FROM pg_stat_activity WHERE application_name='carve-listen-{}' AND datname=current_database()",
        b.child.id()
    ))?;
    ensure!(result == "t", "no test listener {result}");
    let start = Instant::now();
    while !fs::read_to_string(&b.log)?.contains("LISTEN disconnected") {
        ensure!(
            start.elapsed() < Duration::from_secs(2),
            "listener did not detect disconnect"
        );
        sleep(Duration::from_millis(10));
    }
    play(
        &arena,
        &mut [&mut x],
        16,
        0.,
        Some("!ban Bob perm during reconnect"),
    )?;
    ensure!(
        query(
            "SELECT count(*) FROM carve.bans WHERE account_id=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='72') AND revoked IS NULL"
        )? == "1",
        "moderation was not committed"
    );
    while start.elapsed() < Duration::from_millis(1500) {
        if y.poll(&arena.map).is_err() {
            break;
        }
        sleep(Duration::from_millis(10));
    }
    let log = fs::read_to_string(&b.log)?;
    let cursor = log
        .lines()
        .find_map(|s| s.strip_prefix("PostgreSQL LISTEN restored, resync cursor "))
        .context("listener not restored")?;
    let (old, new) = cursor.split_once(" -> ").context("cursor format")?;
    ensure!(
        old.parse::<i64>()? < new.parse::<i64>()?,
        "no missed commit in listener gap"
    );
    println!(
        "cursor {cursor} after disconnect, {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    if start.elapsed() >= Duration::from_millis(1500) {
        bail!("missed ban not enforced before periodic poll");
    }
    assert!(
        matches!(open(&b,72,"Bob"),Err(e) if matches!(e.downcast_ref::<carve_net::NetError>(),Some(carve_net::NetError::Rejected{reason:carve_net::RejectReason::Banned,..})))
    );
    x.disconnect();
    a.stop()?;
    b.stop()?;
    Ok(())
}

#[test]
#[ignore = "requires a new disposable PostgreSQL 18 cluster"]
fn two_hubs_publish_issuer_key_revocation_without_restart() -> Result<()> {
    use carve_net::{
        NetError, RejectReason,
        auth::{Credentials, HubTrust},
    };
    let root = private_cluster()?;
    let arena = test_arena(&root)?;
    let first = Issuer::generate()?;
    let second = Issuer::generate()?;
    fs::write(root.join("sanction.key"), [42; 32])?;
    let start = |tag: &str| -> Result<_> {
        let config = root.join(format!("{tag}.toml"));
        let key = auth::ServerKey::open_or_create(&root.join(format!("{tag}.seed")))?;
        fs::write(
            &config,
            format!(
                r#"
bind="127.0.0.1:0"
maps_dir="."
mode="bhop"
cache_enabled=false
postgres_env="CARVE_TEST_POSTGRES"
blob_dir="shared"
[hub]
key_file="{tag}.seed"
[auth]
allow_guest=false
sanction_hmac_key_file="sanction.key"
max_ttl_seconds=900
clock_skew_seconds=10
[[auth.keys]]
iss="carve-dev"
kid="kid1"
issuer="{}"
[[auth.keys]]
iss="carve-dev"
kid="kid2"
issuer="{}"
"#,
                first.public_key(),
                second.public_key()
            ),
        )?;
        Ok((
            Process::configured(&root, tag, &config)?,
            HubTrust::Pinned(vec![key.public()]),
        ))
    };
    let (mut a, trust_a) = start("alpha")?;
    let (mut b, trust_b) = start("bravo")?;
    assert_ne!(trust_a, trust_b);
    let listeners = format!(
        "SELECT count(DISTINCT application_name) FROM pg_stat_activity WHERE application_name IN ('carve-listen-{}','carve-listen-{}')",
        a.child.id(),
        b.child.id()
    );
    assert_eq!(query(&listeners)?, "2");
    let open = |s: &Process,
                trust: &HubTrust,
                name: &str,
                ticket: &auth::Ticket,
                resume: Option<&auth::Resume>|
     -> Result<Remote> {
        Ok(Remote::connect_resume(
            s.addr,
            name,
            arena.identity,
            &arena.map,
            Credentials {
                trust,
                ticket: Some(ticket),
                resume,
            },
            || true,
        )?)
    };
    let expires = auth::now() + 300;
    let old = first.mint(101, "test", "Pilot", "kid1", "carve", expires)?;
    let good = second.mint(102, "test", "Racer", "kid2", "carve", expires)?;
    let mut x = open(&a, &trust_a, "Pilot", &old, None)?;
    let mut y = open(&b, &trust_b, "Pilot", &old, None)?;
    let mut stable = open(&a, &trust_a, "Racer", &good, None)?;
    play(&arena, &mut [&mut x, &mut y, &mut stable], 10, 0., None)?;
    let prior = x.resume().context("missing grant")?.clone();
    assert!(prior.available());
    let snapshots = stable.stats().snapshots;
    let manage = |verb: &str| -> Result<()> {
        let result = Command::new(env!("CARGO_BIN_EXE_carve-server"))
            .arg("--config")
            .arg(root.join("bravo.toml"))
            .args(["--manage", verb, "carve-dev", "kid1"])
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        ensure!(
            String::from_utf8(result.stdout)?.contains("Operation committed"),
            "operation failed"
        );
        Ok(())
    };
    let epoch = || -> Result<u64> { Ok(query("SELECT epoch FROM carve.meta")?.parse()?) };
    let before = epoch()?;
    manage("revoke-key")?;
    let updated = epoch()?;
    assert!(updated > before);
    assert_eq!(
        query("SELECT epoch FROM carve.publication WHERE scope=0 AND subject=0")?,
        updated.to_string()
    );
    assert_eq!(
        query("SELECT issuer,kid,reason FROM carve.revoked_keys")?,
        "carve-dev|kid1|operator"
    );
    let limit = Instant::now() + Duration::from_secs(5);
    for player in [&mut x, &mut y] {
        loop {
            match player.poll(&arena.map) {
                Err(NetError::Rejected {
                    reason: RejectReason::AuthRevoked,
                    ..
                }) => break,
                Err(err) => return Err(err.into()),
                Ok(_) => {}
            }
            ensure!(Instant::now() < limit, "active session still playing");
            play(&arena, &mut [&mut stable], 1, 0., None)?;
        }
    }
    let revoked = |r: Result<Remote>| -> Result<()> {
        let err = r.err().context("revoked credential accepted")?;
        ensure!(
            matches!(
                err.downcast_ref::<NetError>(),
                Some(NetError::Rejected {
                    reason: RejectReason::AuthRevoked,
                    ..
                })
            ),
            "unexpected {err:#}"
        );
        Ok(())
    };
    revoked(open(&a, &trust_a, "Pilot", &old, Some(&prior)))?;
    revoked(open(&a, &trust_a, "Pilot", &old, None))?;
    revoked(open(&b, &trust_b, "Pilot", &old, None))?;
    let mut fresh = open(&b, &trust_b, "Racer", &good, None)?;
    play(&arena, &mut [&mut stable, &mut fresh], 12, 0., None)?;
    assert!(stable.stats().snapshots > snapshots);
    println!(
        "PG18 policy epoch {before} → {updated}. Both kid1 sessions closed with AuthRevoked. Resume and new joins denied. Existing and new kid2 sessions advanced."
    );
    manage("unrevoke-key")?;
    assert!(epoch()? > updated);
    assert_eq!(query("SELECT count(*) FROM carve.revoked_keys")?, "0");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut restored = loop {
        match open(&a, &trust_a, "Pilot", &old, None) {
            Ok(p) => break p,
            Err(e) if Instant::now() < deadline => {
                revoked(Err(e))?;
                play(&arena, &mut [&mut stable, &mut fresh], 15, 0., None)?;
            }
            Err(e) => return Err(e),
        }
    };
    play(
        &arena,
        &mut [&mut restored, &mut stable, &mut fresh],
        12,
        0.,
        None,
    )?;
    assert_eq!(query(&listeners)?, "2");
    assert!(a.child.try_wait()?.is_none() && b.child.try_wait()?.is_none());
    println!(
        "Both original Hub processes and listeners still live after unrevoke-key. New kid1 login accepted."
    );
    a.stop()?;
    b.stop()
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn sigterm_drains_blocked_finish_and_exports_metrics() -> Result<()> {
    sigterm_drain(false)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires disposable PostgreSQL 18 cluster"]
fn sigterm_after_account_rejection_exits_cleanly() -> Result<()> {
    sigterm_drain(true)
}

#[cfg(target_os = "linux")]
fn sigterm_drain(ban: bool) -> Result<()> {
    use std::io::{BufRead, BufReader};
    let root = private_cluster()?;
    let arena = test_arena(&root)?;
    let issuer = Issuer::generate()?;
    fs::write(root.join("sanction.key"), [42; 32])?;
    fs::write(
        root.join("server.toml"),
        format!(
            r#"
competition="ranked"
bind="127.0.0.1:0"
maps_dir="."
mode="bhop"
cache_enabled=false
postgres_env="CARVE_TEST_POSTGRES"
blob_dir="shared"
[auth]
sanction_hmac_key_file="sanction.key"
allow_guest=false
issuer="{}"
[hub]
metrics_file="hub.prom"
metrics_interval_seconds=1
[hub.ruleset]
mode="bhop"
tickrate=100
styles=["normal"]
"#,
            issuer.public_key()
        ),
    )?;
    let mut server = Process::new(&root, "sigterm")?;
    let trust = auth::HubTrust::Pinned(vec![
        auth::ServerKey::load(&root.join("carve-hub.seed"))?.public(),
    ]);
    let ticket = issuer.mint(71, "test", "Anna", "dev", "carve", auth::now() + 180)?;
    let mut runner = Remote::connect_as(
        server.addr,
        "Anna",
        arena.identity,
        &arena.map,
        Some(&ticket),
        &trust,
        || true,
    )?;
    play(&arena, &mut [&mut runner], 30, 0., None)?;
    let mut blocker = Command::new("psql")
        .args(["-XAtq", "-v", "ON_ERROR_STOP=1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = blocker.stdin.take().context("lock stdin")?;
    writeln!(input, "BEGIN; SELECT epoch FROM carve.meta FOR UPDATE;")?;
    let mut ready = String::new();
    BufReader::new(blocker.stdout.take().context("lock stdout")?).read_line(&mut ready)?;
    ensure!(!ready.is_empty(), "publication lock missing");
    let staged = (|| -> Result<()> {
        play(&arena, &mut [&mut runner], 200, 400., None)?;
        assert_eq!(query("SELECT count(*) FROM carve.runs")?, "0");
        let metrics = fs::read_to_string(root.join("hub.prom"))?;
        for key in [
            "storage_alive",
            "storage_queue_depth",
            "storage_bytes_charged",
            "storage_errors_total",
            "storage_retries_total",
            "storage_publications_total",
            "verifier_in_flight",
            "verifier_queued",
            "verifier_pending_backfill",
            "verifier_verified_total",
            "verifier_rejected_total",
            "verifier_commands_total",
            "verifier_deferred_total",
            "verifier_live_duration_ms",
            "verifier_backfill_duration_ms",
            "verifier_oldest_pending_secs",
            "verifier_candidates_total{scope=\"wr\"}",
            "verifier_candidates_total{scope=\"top_n\"}",
            "verifier_candidates_total{scope=\"pb\"}",
            "hub_utilization_permille",
            "hub_worlds_quarantined_total",
        ] {
            ensure!(metrics.contains(&format!("carve_{key} ")), "missing {key}");
        }
        ensure!(query("SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%pg_current_xact_id%'")?.parse::<u32>()?>0,"no staged commit");
        ensure!(
            Command::new("kill")
                .args(["-TERM", &server.child.id().to_string()])
                .status()?
                .success(),
            "kill failed"
        );
        sleep(Duration::from_millis(100));
        assert!(server.child.try_wait()?.is_none());
        Ok(())
    })();
    if ban {
        // The serialized eligibility check must see this ban after close_sessions.
        writeln!(
            input,
            "INSERT INTO carve.bans(account_id,reason) SELECT id,'late ban' FROM carve.players WHERE display_name='Anna'; COMMIT;"
        )?;
    } else {
        writeln!(input, "ROLLBACK;")?;
    }
    drop(input);
    ensure!(blocker.wait()?.success(), "lock release failed");
    staged?;
    server.child.stdin.take();
    server.stop()?;
    let log = fs::read_to_string(&server.log)?;
    assert!(log.contains("record_errors=0"));
    if ban {
        assert!(
            log.contains("disconnected runner") && log.contains("account banned or erased"),
            "{log}"
        );
        assert_eq!(query("SELECT count(*) FROM carve.runs")?, "0");
        println!(
            "SIGTERM with rejected finish after disconnect: exit 0, zero rows, zero storage errors"
        );
        return Ok(());
    }
    assert_eq!(
        query(
            "SELECT count(*),count(cin_sha256),count(cgh_sha256),count(revision_sha256) FROM carve.records"
        )?,
        "1|1|1|1"
    );
    println!(
        "SIGTERM during blocked commit: exit 0, one durable WR with input, ghost and revision"
    );
    Ok(())
}
