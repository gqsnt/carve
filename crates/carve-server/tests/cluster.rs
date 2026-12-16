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
        FileBlobStore::new(root.join("shared")),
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
        let log = root.join(format!("{tag}.log"));
        let out = fs::File::create(&log)?;
        let child = Command::new(env!("CARGO_BIN_EXE_carve-server"))
            .arg("--config")
            .arg(root.join("server.toml"))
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
                .find_map(|s| s.strip_prefix("UDP ")?.split_once(" ready in "))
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
#[test]
#[ignore = "run inside tools/bench/pg-cluster.sh"]
fn two_servers_shared_finishes_ghost_and_listener_resync() -> Result<()> {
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
allow_guest=false
issuer="{}"
"#,
            issuer.public_key()
        ),
    )?;
    let mut a = Process::new(&root, "alpha")?;
    let mut b = Process::new(&root, "bravo")?;
    let open = |s: &Process, id: i64, name: &str| -> Result<Remote> {
        let ticket = issuer.mint(id, "test", name, "dev", "carve", auth::now() + 180)?;
        Remote::connect_as(
            s.addr,
            name,
            arena.identity,
            &arena.map,
            Some(&ticket),
            || true,
        )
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
        let menu = viewer.menu().context("missing synchronized board")?;
        assert_eq!(menu.rows.len(), 2);
        assert_eq!(menu.rows[0].label.as_str(), expected);
        viewer.select(carve_net::menu::Selection {
            generation: menu.generation,
            digit: 9,
        })?;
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
        loser.view().notice
    );
    ensure!(
        loser
            .view()
            .notice
            .is_some_and(|line| line.text.contains(expected)),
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
    // The operator of the other server can review a log-only signal.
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
    assert_eq!(
        query(
            "SELECT count(*) FROM carve.anticheat_flags WHERE account_id=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='72') AND kind='yaw_snap' AND octet_length(cin_sha256)=32"
        )?,
        "1"
    );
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
            "SELECT count(*) FROM carve.reports WHERE reporter=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='71') AND account_id=(SELECT account_id FROM carve.identities WHERE issuer='carve-dev' AND provider='test' AND subject='72')"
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
    assert!(matches!(open(&b,72,"Bob"),Err(e) if e.to_string().contains("banned")));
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
    assert!(matches!(open(&b,72,"Bob"),Err(e) if e.to_string().contains("banned")));
    x.disconnect();
    a.stop()?;
    b.stop()?;
    Ok(())
}
