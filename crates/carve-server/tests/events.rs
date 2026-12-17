#[allow(dead_code)]
mod common;
use anyhow::{Context, Result};
use carve_db::Sqlite;
use carve_net::{
    AvatarStyle, Input, TickInput,
    group::{Stage, Status},
    menu::Selection,
};
use carve_server::{Server, events::SyncStart};
use carve_sim::{Physics, TickRate, UserCmd, game::Phase};

const N: usize = 32;
fn world(count: usize, rate: TickRate) -> Result<Server> {
    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let mut s = Server::new(
        common::arena()?,
        Physics {
            rate,
            ..Physics::BHOP
        },
        Box::new(db),
    )?;
    for p in ["race", "knockout", "wrpace"] {
        s.enable_event(p)?;
    }
    s.set_capacity(count.max(32))?;
    for i in 0..count {
        s.join(&format!("Runner{i}"), false)?;
    }
    Ok(s)
}
fn step(s: &mut Server, drive: bool) {
    let ticks = s.clock() + 1;
    let batch: [_; N] = std::array::from_fn(|i| {
        let p = s.session(i)?;
        Some(TickInput {
            tick: ticks,
            input: Input {
                cmd: UserCmd {
                    forward: if drive { 400. } else { 0. },
                    ..Default::default()
                },
                view_epoch: p.runner.view_epoch,
            },
            missing: false,
            line: None,
        })
    });
    let stats = s.tick(&batch);
    assert_eq!((stats.errors, stats.overflows), (0, 0));
}
#[test]
fn shared_tick_boundary_and_freeze_across_rates_and_wrap() -> Result<()> {
    let start = SyncStart::at(u32::MAX - 100, 300, 10_000_000, 41);
    assert_eq!((start.freeze_ticks, start.release), (307, 206));
    for rate in [
        TickRate::Source,
        TickRate::Hundred,
        TickRate::OneTwentyEight,
    ] {
        let mut s = world(2, rate)?;
        s.command(0, "!race menu")?;
        let sheet = s
            .session(0)
            .unwrap()
            .sheet()
            .context("missing extension sheet")?;
        let bytes = sheet.encode().context("extension table")?;
        let decoded = carve_net::menu::Sheet::decode(&bytes).context("extension roundtrip")?;
        assert_eq!(decoded.kind, carve_net::menu::Kind::Extension);
        let menu = &decoded.table;
        let join = Selection {
            generation: menu.generation,
            digit: 1,
        };
        let action = decoded.ask(carve_net::menu::Choice::Pick(0));
        s.ask(
            0,
            carve_net::menu::Ask::decode(&action.encode().context("encode")?).context("decode")?,
        )?;
        assert!(s.ask(0, action).is_err());
        assert!(s.select(0, join).is_err());
        s.command(1, "say !race join")?;
        s.command(1, "!race start")?;
        assert_eq!(s.standings(0).unwrap().phase, Stage::Forming);
        s.command(0, "!race start")?;
        step(&mut s, true);
        let at = s.view(0, 0).unwrap();
        let n = at.group.unwrap().freeze_ticks;
        assert!(u32::from(n) >= rate.ticks(3.));
        assert_eq!(s.view(1, 0).unwrap().group.unwrap().freeze_ticks, n);
        for cmd in [
            "!saveloc",
            "!save",
            "sm_tele",
            "!noclip",
            "say !noclip",
            "!style scroll",
            "!r",
        ] {
            assert!(s.command(1, cmd).is_err(), "allowed {cmd} while frozen");
        }
        assert!(s.watch(1, s.session(0).unwrap().session).is_err());
        for _ in 0..n {
            step(&mut s, true);
        }
        assert_eq!(s.view(1, 0).unwrap().player.position, at.player.position);
        assert_eq!(s.view(0, 0).unwrap().group.unwrap().freeze_ticks, 0);
        step(&mut s, true);
        assert_eq!(s.standings(0).unwrap().phase, Stage::Running);
        assert_eq!(s.view(1, 0).unwrap().group.unwrap().elapsed, 1);
        assert!(s.command(1, "!noclip").is_err());
        for _ in 0..212 {
            step(&mut s, true);
        }
        assert_eq!(s.standings(1).unwrap().phase, Stage::Complete);
        let rows = &s.standings(0).unwrap().rows;
        assert_eq!(rows[0].ticks, rows[1].ticks);
        assert!(rows[0].user < rows[1].user);
        assert_eq!(rows[0].status, Status::Winner);
    }
    Ok(())
}

#[test]
fn open_grid_32_finish_rank_toggle_and_webhook() -> Result<()> {
    let mut s = world(N, TickRate::Hundred)?;
    let wr = s.subscribe_world_records();
    let board = s.session(0).unwrap().runner.board();
    let player = s.session(0).unwrap().runner.id;
    for eligible in [false, true] {
        for i in 0..N {
            s.command(i, "!race")?;
        }
        if eligible {
            s.command(0, "!race ranked on")?;
        }
        s.command(0, "!race start")?;
        step(&mut s, false);
        assert!(s.command(0, "say !tele").is_err());
        for i in 0..800 {
            step(&mut s, true);
            if i == 355 {
                s.command(31, "!race dnf")?;
            }
            if s.standings(0).unwrap().phase == Stage::Complete {
                break;
            }
        }
        let g = s.standings(0).unwrap();
        assert_eq!(g.phase, Stage::Complete);
        assert_eq!(g.rows.len(), N);
        assert_eq!(g.rows[31].status, Status::Dnf);
        assert_eq!(g.rows[0].status, Status::Winner);
        assert!(g.rows[0].gate > 0 && g.rows[0].ticks > 0);
        let mut tints = vec![];
        for e in &g.rows[..3] {
            if let AvatarStyle::Ghost { tint, .. } = e.style {
                assert!(!tints.contains(&tint));
                tints.push(tint);
            }
        }
        assert_eq!(tints.len(), 3);
        assert_eq!(s.focus(31).unwrap().session, g.rows[0].user);
        s.flush_records()?;
        let count = s.host.storage().rank(board, player)?.total;
        assert_eq!(count, if eligible { 31 } else { 0 });
        if eligible {
            let committed = wr.try_recv().context("missing WR")?;
            assert_eq!(committed.run.board, board);
            assert_eq!(committed.run.player, player);
        }
        assert!(wr.try_recv().is_err());
        s.command(0, "!race end")?;
        assert!(s.standings(0).is_none());
    }
    Ok(())
}
#[test]
fn thirty_two_player_knockout_seeding_to_final_and_zero_slot_observers() -> Result<()> {
    let mut s = world(N, TickRate::Hundred)?;
    for i in 0..N {
        s.command(i, "!knockout")?;
    }
    s.command(0, "!knockout start")?;
    let mut seen = Vec::new();
    let mut prior = None;
    let mut live_seed = false;
    for _ in 0..15000 {
        step(&mut s, true);
        let g = s.standings(0).unwrap();
        let now = Some((g.phase, g.round));
        if g.phase == Stage::Running && g.round == 0 && g.rows[0].gate == 1 {
            live_seed = true
        }
        if now != prior && matches!(g.phase, Stage::Complete | Stage::Intermission) {
            let through = g.rows.iter().filter(|r| r.status != Status::Out).count();
            seen.push(through);
            for i in through..N {
                assert!(s.session(i).unwrap().runner.live());
                assert_eq!(s.focus(i).unwrap().session, g.rows[0].user);
                assert!(s.peers().poses[i].is_none());
            }
            if g.phase == Stage::Complete {
                break;
            }
        }
        prior = now;
    }
    assert!(live_seed);
    assert_eq!(seen, [32, 24, 18, 13, 9, 6, 4, 3, 2, 1]);
    assert_eq!(s.standings(0).unwrap().rows[0].status, Status::Winner);
    assert_eq!(s.online(), 32);
    Ok(())
}

#[test]
fn event_tick_allocation_gate() -> Result<()> {
    let mut s = world(32, TickRate::Hundred)?;
    for i in 0..32 {
        s.command(i, if i < 16 { "!race" } else { "!knockout" })?;
        s.command(i, "!ssj all")?;
        s.command(i, "!strafetrainer")?;
        s.command(i, "!wrpace on")?;
        assert!(s.session(i).unwrap().runner.signals().is_some());
    }
    s.command(0, "!race start")?;
    s.command(16, "!knockout start")?;
    for _ in 0..340 {
        step(&mut s, true);
    }
    for slot in [0, 16] {
        assert_eq!(s.standings(slot).unwrap().phase, Stage::Running);
        assert_eq!(s.view(slot, 0).unwrap().hud.phase, Phase::Running);
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..32 {
            step(&mut s, true);
        }
    });
    println!(
        "32 active × 32 ticks at 100 Hz, 16+16 grids, SSJ + StrafeTrainer + anticheat + WR pace  {allocations:?}"
    );
    assert_eq!(allocations.count_total, 0);
    Ok(())
}

#[test]
fn predicted_inputs_cross_freeze_boundary_without_correction() -> Result<()> {
    for rate in [
        TickRate::Source,
        TickRate::Hundred,
        TickRate::OneTwentyEight,
    ] {
        let mut s = world(2, rate)?;
        for i in [0, 1] {
            s.command(i, "!race")?;
        }
        s.command(0, "!race start")?;
        step(&mut s, true);
        let freeze = s.view(0, 0).unwrap().group.unwrap().freeze_ticks;
        for _ in 0..freeze - 10 {
            step(&mut s, true);
        }
        let current = |s: &Server| carve_net::Authoritative {
            view: s.view(0, 0).unwrap(),
            io: s.session(0).unwrap().runner.io.clone(),
        };
        let mut c = carve_net::Client::new(s.host.physics(), &current(&s));
        let cmd = UserCmd {
            forward: 400.,
            ..Default::default()
        };
        for _ in 0..4 {
            c.predict(&s.arena.map, cmd);
        }
        for tick in 1..=35 {
            c.predict(&s.arena.map, cmd);
            step(&mut s, true);
            if tick % 2 == 0 || tick == 35 {
                let adjust = c.reconcile(&s.arena.map, &current(&s)).unwrap();
                assert!(
                    adjust.matched && adjust.replayed == 0,
                    "{rate:?} {tick} {adjust:?}"
                );
            }
        }
        assert!(c.current.player.position.x > 0.);
    }
    Ok(())
}

#[test]
fn wr_pace_alert_requires_opt_in_and_world_split() -> Result<()> {
    let mut s = world(2, TickRate::Hundred)?;
    s.command(0, "!wrpace on")?;
    for turn in 0..3 {
        for i in 0..2 {
            s.command(i, "!r")?;
        }
        if turn == 2 {
            s.command(0, "!wrpace")?;
        }
        let before = [0, 1].map(|i| s.session(i).unwrap().runner.notice.serial);
        for _ in 0..220 {
            step(&mut s, true);
        }
        s.flush_records()?;
        for (i, id) in before.into_iter().enumerate() {
            let r = &s.session(i).unwrap().runner;
            let pace = r
                .notices()
                .any(|n| n.serial > id && n.text.contains("WR pace  •  split"));
            assert_eq!(
                pace,
                turn == 1 && i == 0,
                "pass {turn} runner {i} {:?}",
                r.notices().map(|n| &n.text).collect::<Vec<_>>()
            );
        }
    }
    Ok(())
}

#[test]
fn full_standings_and_one_tick_mass_cutoff() -> Result<()> {
    use carve_net::group::{MAX_BYTES, MAX_GROUP, Table};
    let mut s = world(MAX_GROUP, TickRate::Hundred)?;
    for slot in 0..MAX_GROUP {
        s.command(slot, "!knockout")?;
    }
    s.command(0, "!knockout start")?;
    for _ in 0..550 {
        let input = TickInput {
            tick: s.clock() + 1,
            input: Input {
                cmd: UserCmd {
                    forward: 400.,
                    ..Default::default()
                },
                view_epoch: s.session(0).unwrap().runner.view_epoch,
            },
            missing: false,
            line: None,
        };
        s.tick(&[Some(input)]);
    }
    let top = s.session(0).unwrap().session;
    let field = s.standings(0).unwrap();
    assert_eq!(
        (field.rows[0].user, field.rows[0].status),
        (top, Status::Finished)
    );
    assert_eq!(field.rows.len(), 200);
    for slot in 1..MAX_GROUP {
        s.command(slot, "!knockout dnf")?;
    }
    s.tick(&[]);
    let g = s.standings(0).context("lost grid at cutoff")?;
    assert_eq!(g.phase, Stage::Complete);
    let bytes = g.encode().context("standings size")?;
    assert!(bytes.len() <= MAX_BYTES);
    assert_eq!(&Table::decode(&bytes).unwrap(), g);
    for slot in 1..MAX_GROUP {
        assert_eq!(s.focus(slot).unwrap().session, top);
        assert_eq!(g.rows[slot].status, Status::Out);
    }
    Ok(())
}

#[test]
fn full_world_registered_admission_and_synchronized_finish() -> Result<()> {
    const COUNT: usize = carve_net::MAX_RUNNERS;
    let mut s = world(COUNT, TickRate::Hundred)?;
    assert_eq!(s.online(), COUNT);
    let mut batch = vec![None; COUNT];
    let mut finished = false;
    for tick in 1..=230 {
        for (i, p) in batch.iter_mut().enumerate() {
            *p = Some(TickInput {
                tick,
                input: Input {
                    cmd: UserCmd {
                        forward: 400.,
                        ..Default::default()
                    },
                    view_epoch: s.session(i).unwrap().runner.view_epoch,
                },
                missing: false,
                line: None,
            });
        }
        let stats = s.tick(&batch);
        assert_eq!(stats.players as usize, COUNT);
        assert_eq!((stats.errors, stats.overflows, stats.gaps), (0, 0, 0));
        if s.session(0).unwrap().runner.phase() == Phase::Finished {
            assert!((0..COUNT).all(|p| s.session(p).unwrap().runner.phase() == Phase::Finished));
            finished = true;
            break;
        }
    }
    assert!(finished);
    let last = &s.session(COUNT - 1).unwrap().runner;
    let (board, account) = (last.board(), last.id);
    s.flush_records()?;
    assert_eq!(s.host.storage().rank(board, account)?.total as usize, COUNT);
    Ok(())
}
