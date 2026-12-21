mod common;
use anyhow::{Context, Result};
use carve_net::{Input, Line, Text, TickInput};
use carve_server::DEFAULT_CAPACITY;
use carve_server::{Local, Rules};
use carve_sim::{Body, TickRate, UserCmd, buttons, game::Phase};
use common::server;

fn command(t: u32) -> UserCmd {
    UserCmd {
        pitch: (t % 90) as f32 - 45.,
        yaw: (t % 360) as f32 - 180.,
        forward: 400.,
        side: if t % 60 < 30 { 400. } else { -400. },
        buttons: buttons::JUMP,
        ..UserCmd::default()
    }
}

#[test]
fn same_host_with_typed_channels_and_direct_input() -> Result<()> {
    let mut local = Local::new(server()?, "runner")?;
    let mut remote = server()?;
    let id = remote.join("runner", false)?;
    let mut serial = 0;
    for tick in 1..=600 {
        let text = match tick {
            2 | 101 => Some("!saveloc"),
            200 => Some("!prev"),
            202 => Some("!next"),
            244 | 307 => Some("!noclip"),
            361 => Some("!r"),
            400 => Some("!style scroll"),
            550 => Some("!mapsleft"),
            _ => None,
        }
        .map(|s| Text::from(s).unwrap());
        let cmd = command(tick);
        let mut batch = [None; DEFAULT_CAPACITY];
        let view_epoch = remote.view(id, 0).context("not connected")?.view_epoch;
        let line = text.map(|text| {
            serial += 1;
            Line { id: serial, text }
        });
        batch[id] = Some(TickInput {
            tick,
            input: Input { cmd, view_epoch },
            missing: false,
            line,
        });
        let stats = remote.tick(&batch);
        assert_eq!((stats.players, stats.gaps, stats.errors), (1, 0, 0));
        let frame = local.step(cmd, text)?;
        if tick == 201 {
            assert_eq!(frame.view.hud.phase, Phase::Practice);
        }
        if tick == 361 {
            assert_eq!(frame.view.player.yaw, 45.);
        }
        assert_eq!(frame.view, remote.view(id, 0).unwrap());
        assert_eq!(
            local.server.session(local.id()).unwrap().runner.io,
            remote.session(id).unwrap().runner.io
        );
    }
    let counts = allocation_counter::measure(|| {
        for tick in 601..=2000 {
            assert_eq!(local.step(command(tick), None).unwrap().view.tick, tick);
        }
    });
    assert_eq!(counts.count_total, 0);
    let restart = allocation_counter::measure(|| {
        for tick in 2001..=2010 {
            assert_eq!(
                local
                    .step(command(tick), Some(Text::from("!r").unwrap()))
                    .unwrap()
                    .view
                    .tick,
                tick
            );
        }
    });
    assert_eq!(restart.count_total, 0);
    Ok(())
}

#[test]
fn independently_routed_chat_practice_names_and_reuse() -> Result<()> {
    let mut s = server()?;
    let a = s.join("Ann", false)?;
    let b = s.join("bob", false)?;
    assert!(s.join("ANN", false).is_err());
    let first = s.peers().poses[a].unwrap();
    s.command(a, "say !saveloc")?;
    s.command(a, "say !tele")?;
    assert_eq!(s.view(a, 0).unwrap().hud.phase, Phase::Practice);
    assert_eq!(s.view(b, 0).unwrap().hud.phase, Phase::Idle);
    s.command(b, "say hello")?;
    for id in [a, b] {
        assert!(
            s.session(id)
                .unwrap()
                .runner
                .latest_notice()
                .text
                .contains("bob  ›  hello")
        );
    }
    assert!(s.command(a, "!zone start").is_err());
    s.leave(a);
    assert_eq!(s.online(), 1);
    let c = s.join("Ann", false)?;
    assert_eq!(a, c);
    assert_ne!(s.peers().poses[c].unwrap().cut, first.cut);
    assert_eq!(s.view(c, 0).unwrap().hud.saved, 0);
    Ok(())
}

#[test]
fn bounded_rules_and_presets() -> Result<()> {
    let mut rules = Rules::default();
    assert_eq!(rules.resolve("surf_me")?.rate, TickRate::Source);
    let surf = rules.resolve("surf_me")?;
    let bhop = rules.resolve("bhop_lego2")?;
    for p in [surf, bhop] {
        assert_eq!(p.body, Body::Css);
        assert_eq!((p.accel, p.stop_speed, p.run_speed), (5., 75., 260.));
        assert_eq!(p.jump_impulse, 301.99338);
    }
    assert!(bhop.autobhop && bhop.jump_align && !surf.autobhop && !surf.jump_align);
    assert_eq!(bhop.max_velocity, 999999.);
    assert_eq!(bhop.rate, TickRate::Hundred);
    for (name, profile) in [
        ("surf_66", surf),
        ("surf", surf),
        ("bhop_100", bhop),
        ("bhop", bhop),
    ] {
        rules.set("--preset", name)?;
        assert_eq!(rules.resolve("test")?, profile);
    }
    rules.set("--preset", "sdk")?;
    assert_eq!(rules.resolve("bhop_lego2")?.body, Body::Standard);
    assert_eq!(rules.resolve("surf_me")?, carve_sim::Physics::SDK);
    rules.set("--preset", "surf_66")?;
    assert!(!rules.resolve("test")?.autobhop);
    rules.set("--preset", "bhop_100")?;
    rules.set("--tick", "128")?;
    rules.set("--ramp-fix", "off")?;
    rules.set("--speed", "250")?;
    let p = rules.resolve("surf_me")?;
    assert_eq!(p.rate, TickRate::OneTwentyEight);
    assert_eq!(p.body, Body::Css);
    assert!(p.autobhop && p.jump_align && !p.ramp_fix);
    assert_eq!(p.run_speed, 250.);
    rules.set("--speed", "NaN")?;
    assert!(rules.resolve("test").is_err());
    assert!(rules.set("--tick", "64").is_err());
    Ok(())
}

#[test]
fn connected_runners_receive_finishes_and_active_board_splits() -> Result<()> {
    use carve_db::Sqlite;
    use carve_sim::Physics;
    let arena = common::arena()?;
    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let mut s = carve_server::Server::new(arena, Physics::BHOP, Box::new(db))?;
    s.set_capacity(2)?;
    let a = s.join("Ace", false)?;
    let b = s.join("Bee", false)?;
    assert!(s.join("Cee", false).is_err());
    let input = |tick| TickInput {
        tick,
        input: Input {
            view_epoch: 1,
            cmd: UserCmd {
                forward: 400.,
                ..Default::default()
            },
        },
        line: None,
        missing: false,
    };
    for t in 1..=200 {
        let mut batch = [None; DEFAULT_CAPACITY];
        batch[a] = Some(input(t));
        assert_eq!(s.tick(&batch).errors, 0);
    }
    let first = s.view(a, 0).context("first")?;
    let second = s.view(b, 0).context("other")?;
    assert_eq!(first.hud.phase, Phase::Finished);
    assert_eq!(second.hud.wr_ns, first.hud.pr_ns);
    let announcement = s.session(b).context("observer")?.runner.latest_notice();
    assert!(announcement.text.contains("Ace") && announcement.text.contains("New WR"));
    for t in 1..=90 {
        let mut batch = [None; DEFAULT_CAPACITY];
        batch[b] = Some(input(t));
        assert_eq!(s.tick(&batch).errors, 0);
    }
    let result = s
        .view(b, 0)
        .context("other")?
        .hud
        .comparison
        .context("in-progress split")?;
    assert_eq!(result.world.context("world")?.millis, 0);
    assert!(result.personal.is_none());
    Ok(())
}

#[test]
fn notice_history_is_bounded_and_serials_wrap() -> Result<()> {
    let mut local = Local::new(server()?, "audience")?;
    let slot = local.server.session_mut(local.id()).context("slot")?;
    slot.runner.seed_notice_serial(u32::MAX - 30);
    for i in 1..=50 {
        slot.runner.notice(format_args!("{i}"));
    }
    let mut last = None;
    for i in 19..=50 {
        let line = slot.notice_after(last).context("history")?;
        assert_eq!(line.text.as_str(), i.to_string());
        last = Some(line.id);
    }
    assert_eq!(last, Some(19));
    assert!(slot.runner.history_evicted() >= 18);
    assert!(slot.notice_after(last).is_none());
    Ok(())
}

#[test]
fn full_run_updates_both_section_boards_for_current_runners() -> Result<()> {
    use carve_db::{AdminPort, Sqlite, Zone, ZoneKind};
    use carve_plugins::Setup;
    use carve_sim::{Bounds, Physics, Vec3, game::Pose};
    let arena = common::arena()?;
    let mut db = Sqlite::memory()?;
    let map = db.map("test", 42)?;
    let zone = |x, kind, number| {
        let start = matches!(kind, ZoneKind::Start | ZoneKind::Stage);
        Zone {
            meta: Default::default(),
            brush: 0,
            branch: 0,
            kind,
            number,
            track: 0,
            speed_limit: 350.,
            spawn: start.then_some(Pose {
                position: Vec3::new(x, 0., 1.),
                ..Pose::default()
            }),
            bounds: Bounds::point(Vec3::new(x, 0., 32.)).expand(Vec3::new(1., 60., 50.)),
        }
    };
    db.replace_zones(
        map,
        &[
            zone(0., ZoneKind::Start, 0),
            zone(140., ZoneKind::Checkpoint, 1),
            zone(300., ZoneKind::Stage, 2),
            zone(550., ZoneKind::Finish, 0),
        ],
    )?;
    let mut s = carve_server::Server::configured(
        arena,
        Physics::SURF,
        Box::new(db),
        Setup::for_map("surf_test"),
    )?;
    let full = s.join("Full", false)?;
    let solo = s.join("First", false)?;
    let last = s.join("Last", false)?;
    let second = s.join("Second", false)?;
    s.command(solo, "!s1")?;
    s.command(last, "!s2")?;
    let drive = |tick, view_epoch| TickInput {
        tick,
        input: Input {
            view_epoch,
            cmd: UserCmd {
                forward: 400.,
                ..Default::default()
            },
        },
        line: None,
        missing: false,
    };
    for t in 1..=180 {
        let mut batch = [None; DEFAULT_CAPACITY];
        for i in [full, second] {
            batch[i] = Some(drive(t, s.view(i, 0).context("view")?.view_epoch));
        }
        assert_eq!(s.tick(&batch).errors, 0);
        if t == 100 {
            assert_eq!(s.view(full, 0).context("full")?.hud.phase, Phase::Running);
            assert!(s.view(solo, 0).context("solo")?.hud.wr_ns.is_some());
            assert!(s.view(last, 0).context("last")?.hud.wr_ns.is_none());
        }
    }
    for i in [solo, last] {
        let view = s.view(i, 0).context("view")?;
        assert!(view.hud.wr_ns.is_some() && view.hud.pr_ns.is_none());
        let observer = s.session(i).context("session")?;
        let mut id = None;
        let mut received = vec![];
        while let Some(line) = observer.notice_after(id) {
            received.push(line.text);
            id = Some(line.id);
        }
        assert!(
            received
                .iter()
                .any(|text| text.contains("Full") && text.contains("New WR"))
        );
        assert!(
            received
                .iter()
                .any(|text| text.contains("Second") && text.contains("New PR"))
        );
    }
    for t in 1..=60 {
        let mut batch = [None; DEFAULT_CAPACITY];
        batch[solo] = Some(drive(t, s.view(solo, 0).context("view")?.view_epoch));
        assert_eq!(s.tick(&batch).errors, 0);
    }
    let cp = s
        .view(solo, 0)
        .context("solo")?
        .hud
        .comparison
        .context("checkpoint")?;
    assert_eq!(cp.world.context("active stage WR")?.millis, 0);
    assert!(cp.personal.is_none());
    Ok(())
}

#[test]
fn committed_world_records_survive_restart_disconnect_and_shutdown() -> Result<()> {
    use carve_db::{BoardReader, MediaReader, Sqlite};
    use carve_sim::Physics;
    use std::{fs, path::Path, time::SystemTime};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    fs::create_dir_all(&root)?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    for mode in ["online", "restart", "leave", "drop"] {
        let path = root.join(format!("finish-{}-{now}-{mode}.sqlite", std::process::id()));
        let mut db = Sqlite::open(&path)?;
        common::add_course(&mut db)?;
        let mut s = carve_server::Server::new(common::arena()?, Physics::BHOP, Box::new(db))?;
        let runner = s.join("Ace", false)?;
        let watcher = s.join("Bee", false)?;
        let board = s.session(runner).context("runner")?.runner.board();
        let mut next = 1;
        loop {
            let mut batch = [None; DEFAULT_CAPACITY];
            batch[runner] = Some(TickInput {
                tick: next,
                input: Input {
                    view_epoch: s.view(runner, 0).context("runner")?.view_epoch,
                    cmd: UserCmd {
                        forward: 400.,
                        ..UserCmd::default()
                    },
                },
                line: None,
                missing: false,
            });
            assert_eq!(s.tick(&batch).errors, 0);
            if s.view(runner, 0).context("runner")?.hud.phase == Phase::Finished {
                break;
            }
            next += 1;
            assert!(next < 250);
        }
        let at = s.view(runner, 0).context("runner")?.hud;
        // The commit runs separately. The finish event cannot announce a
        // new record to anyone until the server actually sees a receipt.
        assert_eq!((at.pr_ns, at.wr_ns), (None, None));
        assert_eq!(s.view(watcher, 0).context("watcher")?.hud.wr_ns, None);
        if mode == "restart" {
            s.command(runner, "!r")?;
        }
        if mode == "leave" {
            s.leave(runner);
        }
        if mode != "drop" {
            s.flush_records()?;
            assert_eq!(
                s.view(watcher, 0).context("watcher")?.hud.wr_ns,
                Some(at.elapsed_ns)
            );
            if mode != "leave" {
                let after = s.view(runner, 0).context("runner")?.hud;
                assert_eq!(after.pr_ns, Some(at.elapsed_ns));
                if mode == "restart" {
                    assert_eq!(
                        (after.phase, after.elapsed_ns, after.comparison),
                        (Phase::Idle, 0, None)
                    );
                } else {
                    assert_eq!(after.phase, Phase::Finished);
                    assert_eq!(
                        s.view(runner, 0).context("runner")?.timer_tone,
                        Some((next, carve_net::TimerTone::WorldRecord))
                    );
                    assert!(matches!(
                        after.comparison.map(|c| c.gate),
                        Some(carve_sim::game::Gate::Finish)
                    ));
                    assert!(
                        s.session(watcher)
                            .map(|s| s.runner.latest_notice())
                            .is_some_and(|v| v.text.contains("New WR"))
                    );
                }
            }
        }
        drop(s);
        let db = Sqlite::open(path)?;
        let record = db.best(board, None)?.context("WR not committed")?;
        assert_eq!(record.run.elapsed_ns, at.elapsed_ns);
        assert_eq!(db.splits(record.id)?.len(), 1);
        assert!(carve_plugins::ghost::Ghost::open(db.replay(record.id)?).is_ok());
    }
    Ok(())
}

#[test]
fn latency_injected_worker_never_blocks_32_active_slots() -> Result<()> {
    use carve_db::{Sqlite, delayed};
    use std::time::{Duration, Instant};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&root)?;
    let path = root.join(format!(
        "lag-{}-{}.db",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed()?.as_nanos()
    ));
    let mut db = Sqlite::open(&path)?;
    common::add_course(&mut db)?;
    let latency = Duration::from_millis(50);
    let worker = delayed(Box::new(db), "test", 42, latency)?;
    let mut server = carve_server::Server::new(common::arena()?, carve_sim::Physics::BHOP, worker)?;
    let mut worst = Duration::ZERO;
    for slot in 0..32 {
        let now = Instant::now();
        assert_eq!(server.join(&format!("runner_{slot}"), slot == 0)?, slot);
        worst = worst.max(now.elapsed());
    }
    for tick in 1..=256 {
        let mut batch = [None; DEFAULT_CAPACITY];
        let now = Instant::now();
        for (i, v) in batch.iter_mut().take(32).enumerate() {
            let line = match (i, tick) {
                (0, 1) => Some("!zone start"),
                (1, 2) => Some("!style scroll"),
                (2, 3) => Some("!mapsleft"),
                (3, 4) => Some("!top"),
                (4, 5) => Some("!wr"),
                (5, 6) => Some("!pr"),
                _ => None,
            };
            *v = Some(TickInput {
                tick,
                input: Input {
                    view_epoch: server.session(i).context("runner")?.runner.view_epoch,
                    cmd: UserCmd {
                        forward: 400.,
                        ..Default::default()
                    },
                },
                line: line.map(|s| Line {
                    id: 1,
                    text: Text::from(s).unwrap_or_default(),
                }),
                missing: false,
            });
        }
        let stats = server.tick(&batch);
        worst = worst.max(now.elapsed());
        assert_eq!(stats.players, 32);
        assert_eq!(stats.errors, 0);
    }
    println!("32 joins + 256 ticks with 50ms/operation, longest foreground call {worst:?}");
    assert!(worst < latency);
    server.flush_records()?;
    drop(server);
    // Slot 0 edited a start, each of the 31 finishers kept its CIN.
    let sql = rusqlite::Connection::open(path)?;
    assert_eq!(
        sql.query_row(
            "SELECT count(*) FROM runs WHERE cin_sha256 IS NOT NULL",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        31
    );
    Ok(())
}

#[test]
#[ignore = "requires MAPS and one CARVE_COOKED path without a supplement"]
fn standalone_and_fallback_cooked_arena() -> Result<()> {
    use carve_server::Arena;
    use std::{env, path::PathBuf};
    let file = PathBuf::from(env::var("CARVE_COOKED")?);
    let source = PathBuf::from(env::var("MAPS")?)
        .join(file.file_name().context("missing filename")?)
        .with_extension("bsp");
    let direct = Arena::open(&file, None)?;
    let raw = Arena::open(&source, None)?;
    assert_eq!(direct.identity, raw.identity);
    assert_eq!(direct.reads.bytes, std::fs::metadata(&file)?.len());
    assert!(!direct.reads.read_assets());
    let recovered = Arena::load_cooked(
        std::path::Path::new("Cargo.toml"),
        Some(&source),
        None,
        None,
    )?;
    assert_eq!(recovered.identity, raw.identity);
    assert_eq!(recovered.reads.bytes, raw.reads.bytes);
    Ok(())
}

#[test]
fn signed_roles_invalidation_zone_and_thirty_second_report() -> Result<()> {
    use carve_db::{AccountId, AdminPort, BoardReader, RecordSink, Run, Sqlite};
    use carve_server::Server;
    use carve_sim::Physics;
    use std::{
        path::Path,
        time::{Duration, Instant, SystemTime},
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&root)?;
    let path = root.join(format!(
        "admin-{}-{}.db",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_nanos()
    ));
    let make = || -> Result<Server> {
        Server::new(
            common::arena()?,
            Physics::BHOP,
            Box::new(Sqlite::open(&path)?),
        )
    };
    let mut db = Sqlite::open(&path)?;
    common::add_course(&mut db)?;
    let names = [
        "owner", "admin", "mod", "mapper", "runner", "expired", "other",
    ];
    for (i, name) in names.iter().enumerate() {
        db.account(AccountId(i as i64 + 1), "issuer", name)?;
    }
    drop(db);
    let sql = rusqlite::Connection::open(&path)?;
    sql.execute_batch("INSERT INTO roles VALUES(2,'Admin',NULL),(3,'Moderator',NULL),(4,'ZoneMapper',NULL),(6,'Owner',1);
        INSERT INTO bans(account_id,expires,reason) VALUES(5,1,'expired');
        INSERT INTO mutes VALUES(5,1,'expired');")?;
    let board = {
        let mut s = make()?;
        let i = s.join_as(AccountId(5), "issuer", "runner", false)?;
        s.session(i).context("runner")?.runner.board()
    };
    let mut db = Sqlite::open(&path)?;
    let mut add = |id, ticks| -> Result<_> {
        let run = Run {
            board,
            player: AccountId(id),
            rate: TickRate::Hundred,
            ticks,
            elapsed_ns: u64::from(ticks) * 10_000_000,
            strafes: 1,
            jumps: 1,
            sync: 9900,
            finish_speed: None,
        };
        db.submit(run, &[], None)?.saved.context("new PB")
    };
    let legit = add(5, 130)?;
    let world = add(7, 120)?;
    let fast = add(5, 100)?;
    drop(db);
    let mut s = make()?;
    s.set_owners(&[1])?;
    for (i, name) in names.iter().enumerate() {
        assert_eq!(
            s.join_as(AccountId(i as i64 + 1), "issuer", name, false)?,
            i
        );
    }
    let [owner, admin, moderator, mapper, runner, expired, other] = [0, 1, 2, 3, 4, 5, 6];
    s.command(runner, "say allowed")?;
    for i in [moderator, mapper, runner, expired] {
        assert!(s.command(i, "say !DELWR unauthorized").is_err());
        assert!(
            s.command(i, &format!("sm_invalidate {} unauthorized", fast.0))
                .is_err()
        );
    }
    for i in [moderator, runner, expired] {
        assert!(s.command(i, "!zone nobhop 1").is_err());
        assert!(s.command(i, "!settier 2").is_err());
    }
    assert!(s.command(admin, "!kick owner").is_err());
    assert!(s.command(moderator, "!ban other perm no").is_err());
    assert!(s.command(moderator, "!mute runner 1dX invalid").is_err());
    assert!(s.command(mapper, "!ban runner 60 no").is_err());
    assert!(s.command(owner, "!settier 9").is_err());
    let wait = |s: &mut Server, ready: &mut dyn FnMut(&mut Server) -> Result<bool>| -> Result<()> {
        let now = Instant::now();
        loop {
            s.tick(&[None; DEFAULT_CAPACITY]);
            if ready(s)? {
                return Ok(());
            }
            anyhow::ensure!(
                now.elapsed() < Duration::from_secs(3),
                "publication timeout"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    s.command(admin, "!delwr invalid time")?;
    wait(&mut s, &mut |s| {
        Ok(s.session(runner).context("player")?.runner.wr_ns() == Some(1_200_000_000))
    })?;
    let r = s.host.storage().rank(board, AccountId(5))?;
    assert_eq!(r.personal.map(|(rank, pb)| (rank, pb.id)), Some((2, legit)));
    s.command(owner, &format!("!invalidate {} second review", world.0))?;
    wait(&mut s, &mut |s| {
        Ok(s.session(runner).context("player")?.runner.wr_ns() == Some(1_300_000_000))
    })?;
    assert_eq!(
        s.host
            .storage()
            .rank(board, AccountId(5))?
            .personal
            .map(|p| p.0),
        Some(1)
    );
    s.command(mapper, "!settier 4")?;
    wait(&mut s, &mut |s| {
        Ok(s.host
            .storage()
            .tier(board.map)?
            .is_some_and(|t| t.tier == Some(4) && t.provenance == "account 4"))
    })?;
    let mut batch = [None; DEFAULT_CAPACITY];
    for tick in 1..=3210 {
        let view_epoch = s.session(runner).context("player")?.runner.view_epoch;
        batch[runner] = Some(TickInput {
            tick,
            input: Input {
                view_epoch,
                cmd: UserCmd::default(),
            },
            line: None,
            missing: false,
        });
        assert_eq!(s.tick(&batch).errors, 0);
    }
    s.command(runner, "say hello there")?;
    s.command(runner, "/pm admin private")?;
    s.command(runner, "/pm other seen")?;
    s.command(other, "!report runner inspect movement")?;
    s.command(moderator, "!mute runner 10m spam")?;
    wait(&mut s, &mut |s| {
        Ok(s.command(runner, "say disallowed")
            .is_err_and(|e| e.to_string() == "chat muted"))
    })?;
    for text in ["/pm other muted", "/hub muted", "say /world muted"] {
        assert_eq!(
            s.command(runner, text).unwrap_err().to_string(),
            "chat muted"
        );
    }
    s.command(runner, "!pr")?;
    let context: String = sql.query_row(
        "SELECT body FROM audit_detail JOIN audit_log ON id=event WHERE action='report' AND actor=7 AND target=5",
        [],
        |row| row.get(0),
    )?;
    assert!(
        context.contains("\trunner\thello there\n") && context.contains("\trunner\tseen\n"),
        "{context:?}"
    );
    assert!(!context.contains("private"));
    assert!(context.contains("inspect movement"));
    assert_eq!(
        sql.query_row("SELECT count(*) FROM reports", [], |row| row
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        sql.query_row("SELECT count(*) FROM incident_pins", [], |row| row
            .get::<_, i64>(0))?,
        0
    );
    s.command(mapper, "!zone autobhop 1")?;
    s.command(moderator, "!kick expired testing")?;
    assert!(s.session(expired).is_none());
    // A failed operation may share a publication with a committed ban.
    s.command(owner, "!invalidate 999999 unknown")?;
    s.command(admin, "!ban runner 60s conduct")?;
    wait(&mut s, &mut |s| Ok(s.session(runner).is_none()))?;
    assert!(s.join_as(AccountId(5), "issuer", "newname", false).is_err());
    s.command(owner, "!unban #5 cleared")?;
    wait(&mut s, &mut |s| {
        Ok(s.join_as(AccountId(5), "issuer", "newname", false).is_ok())
    })?;
    drop(s);
    assert_eq!(
        sql.query_row("SELECT count(*) FROM audit_log", [], |r| r.get::<_, i64>(0))?,
        9
    );
    assert!(sql.execute("UPDATE audit_log SET detail='no'", []).is_err());
    assert!(sql.execute("DELETE FROM audit_log", []).is_err());
    let mut db = Sqlite::open(&path)?;
    assert!(
        db.zones(board.map)?
            .iter()
            .any(|z| z.kind == carve_db::ZoneKind::AutoBhop)
    );
    assert_eq!(db.gc(false)?.0, 0);
    Ok(())
}

#[test]
fn kernel_signals_are_allocation_free_and_never_write_incident_rows() -> Result<()> {
    use carve_db::{AccountId, AdminPort, Sqlite};
    use carve_server::Server;
    use carve_sim::Physics;
    use std::{path::Path, time::SystemTime};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&root)?;
    for rate in TickRate::ALL {
        let path = root.join(format!(
            "signals-{}-{}.db",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_nanos()
        ));
        let mut db = Sqlite::open(&path)?;
        let account = AccountId(101);
        db.account(account, "test", "runner")?;
        drop(db);
        let arena = common::arena()?;
        let service = carve_db::StorageService::sqlite(&path, &[])?;
        let open = || {
            service.world_gameplay(
                &arena.name,
                arena.identity.directory,
                arena.map.collision.content.map_sha256,
            )
        };
        let mut s = Server::new(
            arena.clone(),
            Physics {
                rate,
                ..Physics::BHOP
            },
            open()?,
        )?;
        let id = s.join_as(account, "test", "runner", false)?;
        // Opening a second endpoint fences the asynchronous mount and join.
        // Record v10's one mount *before* producing any detector samples.
        drop(open()?);
        drop(service);
        let sql = rusqlite::Connection::open(&path)?;
        let data_version = || sql.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0));
        let baseline = data_version()?;
        use sha2::{Digest, Sha256};
        let expected = carve_db::Hash::from(Sha256::digest(arena.map.revision(42, 0).encode()?));
        let mounted = || {
            sql.query_row("SELECT revision_sha256 FROM sim_revisions", [], |row| {
                row.get::<_, carve_db::Hash>(0)
            })
        };
        assert_eq!(mounted()?, expected);
        let epoch = s.session(id).context("runner")?.runner.view_epoch;
        let mut batch = [None; DEFAULT_CAPACITY];
        let time = rate.ticks(31.);
        let stats = allocation_counter::measure(|| {
            for tick in 1..=time + 60 {
                let frame = tick.saturating_sub(time);
                let cmd = UserCmd {
                    yaw: if frame >= 52 { 160. } else { 0. },
                    buttons: if (1..=31).contains(&frame) && frame % 3 == 1 {
                        buttons::JUMP
                    } else {
                        0
                    },
                    side: if (3..=17).contains(&frame) {
                        if frame % 2 == 0 { 400. } else { -400. }
                    } else {
                        0.
                    },
                    ..Default::default()
                };
                batch[id] = Some(TickInput {
                    tick,
                    input: Input {
                        view_epoch: epoch,
                        cmd,
                    },
                    line: None,
                    missing: false,
                });
                let step = s.tick(&batch);
                assert_eq!((step.players, step.errors), (1, 0));
            }
        });
        let counts = s
            .session(id)
            .context("runner removed")?
            .runner
            .signals()
            .context("monitor")?;
        println!(
            "synthetic {} Hz {counts} foreground allocations {}",
            rate.label(),
            stats.count_total
        );
        assert_eq!(counts.flags, [1, 1, 1]);
        assert_eq!(counts.samples, u64::from(time + 60));
        assert_eq!(stats.count_total, 0);
        assert_eq!(s.online(), 1);
        drop(s);
        assert_eq!(data_version()?, baseline, "detector changed the database");
        assert_eq!(mounted()?, expected);
        for table in ["sim_revisions", "sim_revision_objects"] {
            assert_eq!(
                sql.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))?,
                1
            );
        }
        for table in [
            "bans",
            "reports",
            "anticheat_flags",
            "incident_pins",
            "runs",
        ] {
            assert_eq!(
                sql.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
        }
    }
    Ok(())
}

#[test]
fn live_watch_notice_uses_the_session_command() -> Result<()> {
    let mut server = server()?;
    let target = server.join("Ace", false)?;
    let viewer = server.join("Bee", false)?;
    let session = server.session(target).context("runner")?.session;
    let command = format!("!spec live {session}");
    server.command(viewer, &command)?;
    let viewer = server.session(viewer).context("viewer")?;
    assert_eq!(viewer.target().context("live")?.session, session);
    assert_eq!(
        viewer.runner.latest_notice().text.as_str(),
        format!("Live  •  {command}  Ace  •  !spec to return")
    );
    Ok(())
}

#[test]
fn live_spectators_keep_their_own_checkpoints_and_are_not_spec_targets() -> Result<()> {
    use carve_db::{AdminPort, BoardReader, Sqlite};
    use carve_sim::{Physics, Vec3};

    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let map = db.map("test", 42)?;
    let mut zones = db.zones(map)?;
    let offset = Vec3::Y * 300.;
    for mut bonus in zones.clone() {
        bonus.track = 1;
        bonus.bounds = bonus.bounds.translated(offset);
        if let Some(p) = &mut bonus.spawn {
            p.position += offset;
        }
        zones.push(bonus);
    }
    db.replace_zones(map, &zones)?;
    let mut s = carve_server::Server::new(common::arena()?, Physics::BHOP, Box::new(db))?;
    let main = s.join("Ace", false)?;
    let bonus = s.join("Bee", false)?;
    let viewer = s.join("Cee", false)?;
    s.command(main, "!saveloc")?;
    s.command(bonus, "!b 1")?;
    s.command(bonus, "!saveloc")?;
    let target = s.session(main).context("runner")?.session;
    s.watch(bonus, target)?;
    assert_eq!(s.view(bonus, 0).context("live view")?.hud.track, 0);

    let rows = s.score_page(viewer, 0, |_| None).context("scores")?;
    let runner = rows.slots[main].context("target")?;
    let watcher = rows.slots[bonus].context("watcher")?;
    assert!(!runner.spectating && watcher.spectating);
    assert_eq!((runner.track, runner.stage, watcher.track), (0, 0, 1));
    for (id, track) in [(main, 0), (bonus, 1)] {
        let t = s.session(id).context("owner")?.tools();
        let data = t.encode().context("tools")?;
        let t = carve_net::tools::Tools::decode(&data).context("private tools")?;
        assert_eq!(
            (
                t.checkpoint_track,
                t.checkpoints.len(),
                t.checkpoints[0].stage
            ),
            (track, 1, 0)
        );
    }
    s.command(bonus, "!m")?;
    let t = s.session(bonus).context("returned")?.tools();
    assert!(t.checkpoints.is_empty());
    assert_eq!(t.checkpoint_track, 0);
    let rows = s.score_page(viewer, 0, |_| None).context("updated")?;
    assert!(!rows.slots[bonus].context("running again")?.spectating);
    Ok(())
}

#[test]
fn watched_card_cannot_follow_a_reused_slot() -> Result<()> {
    let mut s = server()?;
    let slot = s.join("one", false)?;
    let viewer = s.join("viewer", false)?;
    let first = s.session(slot).context("one")?.session;
    s.watch(viewer, first)?;
    s.tick(&[]);
    let old = s.course_context(viewer).context("old card")?;
    assert_eq!(s.view(viewer, 0).context("old view")?.focus, Some(first));
    s.leave(slot);
    assert_eq!(s.join("two", false)?, slot);
    let second = s.session(slot).context("two")?.session;
    assert_ne!(first, second);
    assert!(s.focus(viewer).is_none());
    s.tick(&[]);
    let v = s.view(viewer, 0).context("returned")?;
    assert!(v.focus.is_none() && !old.matches(&v));
    assert!(s.watch(viewer, first).is_err());
    s.watch(viewer, second)?;
    s.tick(&[]);
    let v = s.view(viewer, 0).context("new view")?;
    assert_eq!(v.focus, Some(second));
    assert!(!old.matches(&v));
    assert!(s.course_context(viewer).context("new card")?.matches(&v));
    Ok(())
}

#[test]
fn context_tracks_live_watchers_without_polling() -> Result<()> {
    let mut server = server()?;
    let target = server.join("Ace", false)?;
    let a = server.join("Bee", false)?;
    let b = server.join("Cee", false)?;
    let session = server.session(target).context("runner")?.session;
    let count = |s: &carve_server::Server| s.session(target).unwrap().context().spectators;
    assert_eq!(count(&server), 0);
    server.watch(a, session)?;
    server.tick(&[]);
    assert_eq!(count(&server), 1);
    server.watch(b, session)?;
    for _ in 0..99 {
        server.tick(&[]);
        assert_eq!(count(&server), 1);
    }
    server.tick(&[]);
    assert_eq!(count(&server), 2);
    server.leave(a);
    server.command(b, "!r")?;
    for _ in 0..100 {
        server.tick(&[]);
    }
    assert_eq!(count(&server), 0);
    Ok(())
}

#[test]
fn competition_binds_only_validated_trusted_issuers() -> Result<()> {
    use carve_net::auth::{Issuer, IssuerKey};
    use carve_plugins::{
        IdentityScope,
        NetworkCompetition::{Practice, Ranked},
    };
    use carve_server::ServerConfig;
    let mut config = ServerConfig::default();
    assert_eq!(config.network_competition()?, Practice);
    config.competition = Some(Ranked);
    assert!(
        config
            .network_competition()
            .unwrap_err()
            .to_string()
            .contains("trusted")
    );
    config.auth.issuer = "invalid".into();
    assert!(config.network_competition().is_err());
    config.auth.issuer = Issuer::generate()?.public_key();
    config.competition = None;
    assert_eq!(config.network_competition()?, Ranked);
    config.auth.policy.keys.push(IssuerKey {
        iss: "example".into(),
        kid: "current".into(),
        issuer: std::mem::take(&mut config.auth.policy.issuer),
        revoked: vec![],
    });
    assert_eq!(config.network_competition()?, Ranked);
    config.competition = Some(Practice);
    assert_eq!(config.network_competition()?, Practice);
    assert!(!IdentityScope::Signed.allows(carve_db::AccountId::LOCAL));
    assert!(!IdentityScope::Signed.allows(carve_db::AccountId::guest(17)));
    assert!(IdentityScope::Local.allows(carve_db::AccountId::LOCAL));
    Ok(())
}

#[test]
fn practice_and_guests_finish_without_writes_signed_cin_survives_disconnect_without_ghost()
-> Result<()> {
    use carve_db::{AccountId, BoardReader, MediaReader, Sqlite};
    use carve_plugins::{
        NetworkCompetition::{Practice, Ranked},
        Setup, Tone,
    };
    use carve_server::{Arena, Server};
    use carve_sim::{Physics, game::Map};
    use std::{
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };

    struct Blocked {
        arena: Arc<Arena>,
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl AsRef<Map> for Blocked {
        fn as_ref(&self) -> &Map {
            assert_eq!(std::thread::current().name(), Some("carve-verifier"));
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(8))
                .unwrap();
            &self.arena.map
        }
    }

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&root)?;
    for (policy, id) in [
        (Practice, AccountId(101)),
        (Ranked, AccountId::guest(9)),
        (Ranked, AccountId(101)),
    ] {
        let path = root.join(format!(
            "matrix-{}-{}.db",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
        let mut db = Sqlite::open(&path)?;
        common::add_course(&mut db)?;
        let mut setup = Setup::for_map("test");
        setup.features.replays = false;
        let arena = common::arena()?;
        let mut world = Server::configured(arena.clone(), Physics::BHOP, Box::new(db), setup)?;
        world.host.network(policy)?;
        let (entered, wait) = mpsc::sync_channel(1);
        let (resume, release) = mpsc::sync_channel(1);
        world.host.set_playback_map(Arc::new(Blocked {
            arena: arena.clone(),
            entered,
            release: Mutex::new(release),
        }));
        let runner = world.join_as(
            id,
            if id.unranked() { "guest" } else { "test" },
            "Racer",
            false,
        )?;
        let observer = world.join_as(AccountId::guest(42), "guest", "Viewer", false)?;
        for tick in 1..250 {
            let view = world.view(runner, 0).context("runner")?;
            if view.hud.phase == Phase::Finished {
                break;
            }
            let mut batch = [None; DEFAULT_CAPACITY];
            batch[runner] = Some(TickInput {
                tick,
                input: Input {
                    view_epoch: view.view_epoch,
                    cmd: UserCmd {
                        forward: 400.,
                        ..Default::default()
                    },
                },
                line: None,
                missing: false,
            });
            assert_eq!(world.tick(&batch).errors, 0);
        }
        let r = &world.session(runner).context("runner")?.runner;
        assert_eq!(r.phase(), Phase::Finished);
        let board = r.board();
        let official = policy == Ranked && id.0 > 0;
        assert_eq!(r.signals().is_some(), policy == Ranked);
        if official {
            wait.recv_timeout(Duration::from_secs(8))?;
            world.leave(runner);
            assert!(Sqlite::open(&path)?.best(board, None)?.is_none());
            resume.send(())?;
            world.flush_records()?;
            assert!(
                world
                    .session(observer)
                    .context("observer")?
                    .runner
                    .notices()
                    .any(|n| n.tone == Tone::WR)
            );
        } else {
            assert!(r.notices().any(|n| n.text.contains("unranked")));
            world.flush_records()?;
        }
        drop(world);
        let count = rusqlite::Connection::open(&path)?.query_row(
            "SELECT count(*) FROM runs",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        assert_eq!(count, i64::from(official));
        let db = Sqlite::open(&path)?;
        if official {
            let record = db.best(board, None)?.context("missing WR")?;
            let (_, _, proof) = db.stored_inputs(record.id)?;
            assert_eq!(
                carve_plugins::cin::verify(&arena.map, &proof)?.run,
                record.run
            );
            assert!(db.replay(record.id).is_err());
            assert!(rusqlite::Connection::open(&path)?.query_row(
                "SELECT cgh_sha256 IS NULL FROM runs WHERE id=?1",
                [record.id.0],
                |row| row.get::<_, bool>(0)
            )?);
        }
    }
    Ok(())
}

#[test]
fn rapid_board_clicks_complete_while_local_play_is_paused() -> Result<()> {
    use carve_net::browse::{Ask, Jump, Page, Request};
    use std::time::{Duration, Instant};
    let mut db = carve_db::Sqlite::memory()?;
    common::add_course(&mut db)?;
    let server =
        carve_server::Server::new(common::arena()?, carve_sim::Physics::BHOP, Box::new(db))?;
    let mut local = Local::new(server, "runner")?;
    for _ in 0..250 {
        local.step(
            UserCmd {
                forward: 400.,
                ..Default::default()
            },
            None,
        )?;
    }
    let clock = local.server.clock();
    local.browse(Request {
        serial: 1,
        ask: Ask::Records {
            map: Text::from("test")?,
            board: Default::default(),
            jump: Jump::Wr,
        },
    })?;
    let page = local.take_browse().context("local reply")?.page;
    let Page::Records(page) = page else {
        anyhow::bail!("records: {page:?}")
    };
    assert_eq!(page.total, 1);
    let generation = page.generation;
    // Leave an error unread, then start a successful asynchronous action.
    local.browse(Request {
        serial: 17,
        ask: Ask::SpecRecord {
            generation,
            row_index: 1,
            paused: true,
        },
    })?;
    local.browse(Request {
        serial: 2,
        ask: Ask::SpecRecord {
            generation,
            row_index: 0,
            paused: true,
        },
    })?;
    let unread = local
        .take_browse()
        .context("action erased previous notice")?;
    assert_eq!(unread.serial, 17);
    assert!(matches!(unread.page, Page::Notice(_)));
    local.browse(Request {
        serial: 3,
        ask: Ask::ToggleGhostRecord {
            generation,
            row_index: 0,
        },
    })?;
    let start = Instant::now();
    loop {
        local.poll_menu()?;
        if local
            .server
            .session(local.id())
            .context("runner")?
            .tools()
            .count()
            == 1
        {
            break;
        }
        anyhow::ensure!(
            start.elapsed() < Duration::from_secs(3),
            "comparison not ready"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let playback = local.view()?.playback.context("missing camera")?;
    assert_eq!((playback.tick, playback.quarters), (0, 0));
    assert_eq!(local.server.clock(), clock);
    assert_eq!(local.server.host.replay_counts().0, 1);
    Ok(())
}
