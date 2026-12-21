use super::*;
use crate::{
    chat::{LOCAL_SSJ, SsjTone::*},
    interface::Interface,
};
use anyhow::Context;
use carve_net::watch::Launch;
use carve_sim::{UserCmd, buttons};
use std::time::{Duration, Instant};

fn all() -> Ssj {
    Ssj {
        trigger: Trigger::Every,
        strafes: true,
        height: true,
        ticks: true,
        ..Default::default()
    }
}

#[test]
fn own_takeoff_start_carry_and_recorded_double_speed_are_identical() -> Result<()> {
    let root = crate::test_level::directory()?;
    let result = run(carve_db::Sqlite::open(root.join("ssj.sqlite"))?, true);
    std::fs::remove_dir_all(&root)?;
    result?;
    run(carve_db::Sqlite::memory()?, false)
}

fn run(db: carve_db::Sqlite, cin: bool) -> Result<()> {
    let mut g = Game::local(crate::test_level::cinema(db)?, Default::default())?;
    let mut ui = Interface::default();
    g.set_ssj(all())?;
    ui.chat.sync(&mut g)?;
    let forward = UserCmd {
        forward: 400.,
        buttons: buttons::FORWARD,
        ..Default::default()
    };
    for _ in 0..18 {
        g.step(forward)?;
    }
    let mut jumps = 0;
    for _ in 0..700 {
        g.step(UserCmd {
            buttons: buttons::JUMP | buttons::FORWARD,
            ..forward
        })?;
        if g.last_step.movement.jumped {
            jumps += 1;
            if jumps == 1 {
                assert_eq!(g.view.hud.phase, Phase::Ready);
            }
        }
        if g.view.hud.phase == Phase::Finished {
            break;
        }
    }
    assert!(jumps >= 3);
    ui.update(&g, Duration::ZERO);
    let own: Vec<_> = ui
        .text
        .log
        .iter()
        .filter(|l| l.span.channel == LOCAL_SSJ)
        .map(|l| l.text)
        .collect();
    assert_eq!(own.len(), jumps);
    assert!(own[0].starts_with("J1 · ") && own[0].ends_with(" u/s"));
    assert!(own[1].starts_with("J2 · ") && own[1].contains("% eff"));
    for _ in 0..100 {
        ui.update(&g, Duration::ZERO);
    }
    assert_eq!(
        ui.recent(true)
            .filter(|l| l.span.channel == LOCAL_SSJ)
            .count(),
        jumps.min(4)
    );
    let started = Instant::now();
    while g.view.hud.pr_ns.is_none() {
        anyhow::ensure!(started.elapsed() < Duration::from_secs(5), "record receipt");
        g.step(UserCmd::default())?;
        std::thread::yield_now();
    }
    assert!(g.enqueue("!spec wr"));
    while g.view.playback.is_none() {
        anyhow::ensure!(started.elapsed() < Duration::from_secs(10), "replay");
        g.step(UserCmd::default())?;
        std::thread::yield_now();
    }
    assert_eq!(g.view.playback.context("missing cursor")?.cin, cin);
    assert_eq!(
        g.watch_meta().context("missing presentation")?.selector,
        Selector::Wr
    );
    if cin {
        let generation = g.watch_meta().context("WR")?.generation;
        for _ in 0..15 {
            g.step(UserCmd::default())?;
        }
        let index = g.ssj.flight.index;
        let ticks = g.ssj.flight.air.as_ref().context("mid-flight")?.air;
        for _ in 0..2 {
            assert!(g.enqueue("!seek pause"));
            g.step(UserCmd::default())?;
            assert_eq!(g.watch_meta().context("WR")?.generation, generation);
            assert_eq!(g.ssj.flight.index, index);
            assert!(g.ssj.flight.air.as_ref().context("flight")?.air >= ticks);
        }
    }
    assert!(g.enqueue("!seek speed 2"));
    loop {
        g.step(UserCmd::default())?;
        let p = g.view.playback.context("lost cursor")?;
        assert_eq!(p.quarters, 8);
        if p.tick == p.last {
            break;
        }
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(10),
            "cursor stalled"
        );
    }
    ui.update(&g, Duration::ZERO);
    let replay: Vec<_> = ui
        .text
        .log
        .iter()
        .filter_map(|l| l.text.strip_prefix("[WR] "))
        .collect();
    if !cin {
        assert!(replay.is_empty());
        assert!(g.fixture_local()?.watch_samples().is_none());
        return Ok(());
    }
    assert_eq!(replay, own.iter().map(|t| t.as_str()).collect::<Vec<_>>());
    assert!(g.enqueue("!seek pause"));
    g.step(UserCmd::default())?;
    let seen = g.ssj.serial;
    for _ in 0..5 {
        g.step(UserCmd::default())?;
    }
    assert_eq!(g.ssj.serial, seen);
    // A seek produces a new SSJ generation without replacing the
    // selected recording. The same pointer drag can traverse all of them.
    use crate::{input::InputOwner, interface::Scrub};
    g.controls.route(InputOwner::Watch);
    let focus = g.watch_meta().context("paused metadata")?.focus_epoch;
    let last = g.view.playback.unwrap().last;
    Scrub::Tick(0).press(&mut g, &mut ui);
    for (x, expected) in [(0., 0), (640., last.div_ceil(2)), (1280., last)] {
        Scrub::drag(&g, &mut ui, [1280., 720.], x);
        Scrub::flush(&mut g, &mut ui);
        g.step(UserCmd::default())?;
        Scrub::reconcile(&g, &mut ui);
        assert!(ui.seek.is_some());
        assert_eq!(g.view.playback.unwrap().tick, expected);
        assert_eq!(g.watch_meta().context("seek metadata")?.focus_epoch, focus);
        assert_eq!(g.ssj.serial, seen);
    }
    Scrub::release(&mut ui);
    assert!(ui.seek.is_none());
    paused_record_start(&mut g, &own)
}

// !wr → Spec installs a paused viewer at zero. Its first delivered
// sample must include the same real launch as direct !spec wr.
fn paused_record_start(g: &mut Game, own: &[carve_net::Text]) -> Result<()> {
    use carve_net::browse::{Ask, Jump, Page, Request};
    let cmd = UserCmd::default();
    assert!(g.enqueue("!spec off"));
    g.step(cmd)?;
    assert!(g.view.playback.is_none());
    g.browse(Request {
        serial: 1,
        ask: Ask::Records {
            map: carve_net::Text::from(&g.arena.name)
                .ok()
                .context("map name")?,
            board: Default::default(),
            jump: Jump::Wr,
        },
    })?;
    let Page::Records(records) = g.take_browse().context("missing WR page")?.page else {
        anyhow::bail!("WR page unavailable");
    };
    let mut seen = g.ssj.serial;
    g.browse(Request {
        serial: 2,
        ask: Ask::SpecRecord {
            generation: records.generation,
            row_index: 0,
            paused: true,
        },
    })?;
    let started = Instant::now();
    while g.view.playback.is_none() {
        anyhow::ensure!(started.elapsed() < Duration::from_secs(5), "inspecting WR");
        g.poll_menu()?;
        std::thread::yield_now();
    }
    let p = g.view.playback.context("missing cursor")?;
    assert_eq!((p.tick, p.quarters), (0, 0));
    g.step(cmd)?;
    assert_eq!(g.ssj.serial, seen);
    assert!(g.enqueue("!seek speed 2"));
    for _ in 0..=p.last {
        g.step(cmd)?;
        if g.view.playback.context("lost viewer")?.tick == p.last {
            break;
        }
    }
    let replay: Vec<_> = g.ssj_lines(&mut seen).map(|l| l.text).collect();
    assert_eq!(replay.len(), own.len(), "from paused zero: {replay:?}");
    for (line, expected) in replay.iter().zip(own) {
        assert_eq!(
            line.split_once("] ").map(|(_, text)| text),
            Some(expected.as_str())
        );
    }
    // A real launch can be consumed before the cursor advances off
    // tick zero. An ordinary pause/resume there cannot play it twice.
    for line in ["!seek pause", "!seek start", "!seek speed 0.25"] {
        assert!(g.enqueue(line));
        g.step(cmd)?;
    }
    assert_eq!(g.view.playback.context("missing cursor")?.tick, 0);
    assert_eq!(g.ssj.serial, seen + 1);
    for _ in 0..2 {
        assert!(g.enqueue("!seek pause"));
        g.step(cmd)?;
    }
    for _ in 0..6 {
        g.step(cmd)?;
    }
    assert!(g.view.playback.context("missing cursor")?.tick > 0);
    assert_eq!(g.ssj.serial, seen + 1);
    Ok(())
}

#[test]
fn bhop_efficiency_at_100_hz_survives_ssj_formatting() {
    for (start, end, expected) in [(260., 353., "87% eff"), (593., 640., "89% eff")] {
        let mut f = Flight::start();
        f.takeoff(all(), None, start, 0.);
        for tick in 0..72 {
            let speed = |n: i32| start + (end - start) * n as f32 / 72.;
            let s = Sample {
                before: speed(tick),
                after: speed(tick + 1),
                air_cap: 30.,
                air: true,
                strafing: true,
                phase: Phase::Running,
                ..Default::default()
            };
            assert!(f.tick(all(), None, s).is_none());
        }
        let line = f.takeoff(all(), None, end, 0.).unwrap();
        assert!(line.as_str().contains(expected), "{}", line.as_str());
        assert!(line.as_str().ends_with("72t"));
    }
}

#[test]
fn exact_flights_cutoffs_and_zero_alloc_spans() {
    let mut f = Flight::start();
    let mut s = Sample {
        jumped: true,
        air: true,
        before: 301.6,
        after: 302.6,
        z: 14.,
        phase: Phase::Ready,
        air_cap: 30.,
        strafing: true,
        strafe: true,
        ..Default::default()
    };
    assert_eq!(f.tick(all(), None, s).unwrap().as_str(), "J1 · 303 u/s");
    s.phase = Phase::Running;
    s.jumped = false;
    s.z = 70.;
    s.strafe = false;
    s.strafing = false;
    s.before = 302.6;
    s.after = 303.83;
    f.tick(all(), None, s);
    s.jumped = true;
    s.after = 375.6;
    let line = f.tick(all(), None, s).unwrap();
    assert_eq!(
        line.as_str(),
        "J2 · 376 u/s · +73 · 50% sync · 75% eff · 1 str · +56h · 2t"
    );
    assert_eq!(
        line.colors[..4].iter().map(|t| t.2).collect::<Vec<_>>(),
        [Paper, Mint, Coral, Amber]
    );
    assert!(
        f.tick(
            all(),
            None,
            Sample {
                phase: Phase::Finished,
                ..s
            }
        )
        .is_none()
    );
    assert!(f.tick(all(), None, Sample { cut: true, ..s }).is_none());
    assert_eq!(f.tick(all(), None, s).unwrap().as_str(), "J1 · 376 u/s");
    let empty = Ssj {
        speed: false,
        gain: false,
        sync: false,
        eff: false,
        trigger: Trigger::Every,
        ..Default::default()
    };
    assert!(
        f.tick(empty, None, s).is_none()
            && line::report(empty, None, Some(2), 500., Some(AirTotals::default())).is_none()
    );
    let counts = allocation_counter::measure(|| {
        for (gain, sync, eff, ink) in [
            (65, 90, 86, Mint),
            (64, 89, 85, Amber),
            (25, 78, 72, Amber),
            (24, 77, 71, Coral),
            (-12, 0, 0, Coral),
        ] {
            let old = AirTotals {
                speed: 400.,
                air: 100,
                gaining: sync,
                gain: f64::from(eff),
                cap: if eff == 0 { 0. } else { 100. },
                ..Default::default()
            };
            let line = line::report(all(), None, Some(3), 400. + gain as f32, Some(old)).unwrap();
            assert!(line.colors[1..4].iter().all(|c| c.2 == ink));
            assert!(
                line.colors
                    .iter()
                    .all(|&(i, j, _)| line.text.get(i as usize..j as usize).is_some())
            );
            if gain < 0 {
                assert!(line.text.contains("−12 · 0% sync · 0% eff"));
            }
        }
    });
    assert_eq!(counts.count_total, 0);
}

#[test]
fn overlap_recovery_gaps_rewind_unknown_ordinal_and_live_switch() {
    let mut t = Tracker {
        cfg: all(),
        ..Default::default()
    };
    let mut m = WatchMeta {
        generation: 1,
        world_epoch: 3,
        last: 800,
        selector: Selector::Rank(27),
        ..Default::default()
    };
    let jump = Sample {
        jumped: true,
        air: true,
        before: 200.,
        after: 211.,
        phase: Phase::Running,
        ..Default::default()
    };
    let air = Sample {
        jumped: false,
        ..jump
    };
    let mut w = WatchSamples {
        generation: 1,
        world_epoch: 3,
        launch: Some(Launch {
            speed: 111.,
            air: 5,
            ..Default::default()
        }),
        ..Default::default()
    };
    w.samples.extend([air, air, jump, air]);
    t.watch(&m, &w);
    assert_eq!(t.serial, 2);
    assert_eq!(t.emitted[0].as_str(), "[#27] J1 · 111 u/s");
    assert!(t.emitted[1].as_str().ends_with("7t"));
    w.samples.extend([air, air, jump]);
    for _ in 0..3 {
        t.watch(&m, &w);
    }
    assert_eq!(t.serial, 3);
    w.base_tick = 41;
    w.launch = None;
    t.cfg.trigger = Trigger::Jump;
    t.cfg.jump = 1;
    t.watch(&m, &w);
    assert_eq!(t.serial, 3);
    m.generation += 1;
    w.generation = m.generation;
    w.base_tick = 35;
    t.watch(&m, &w);
    assert_eq!(t.serial, 3);
    assert_eq!(t.flight.index, None);
    t.cfg.trigger = Trigger::Every;
    w.base_tick += 7;
    t.watch(&m, &w);
    assert_eq!(t.serial, 5);
    assert!(
        t.emitted
            .back()
            .unwrap()
            .as_str()
            .starts_with("[#27] J— · ")
    );
    // A 2x frame can contain both the teleport and the next takeoff.
    let mut numbered = Tracker {
        cfg: Ssj {
            trigger: Trigger::Jump,
            jump: 1,
            ..all()
        },
        ..Default::default()
    };
    let mut pair = WatchSamples {
        generation: m.generation,
        world_epoch: m.world_epoch,
        base_tick: 72,
        ..Default::default()
    };
    pair.samples.extend([Sample { cut: true, ..air }, jump]);
    numbered.watch(&m, &pair);
    numbered.watch(&m, &pair);
    assert_eq!(numbered.serial, 1);
    assert_eq!(numbered.emitted[0].as_str(), "[#27] J1 · 211 u/s");

    m.selector = Selector::Live(carve_net::SessionId(85));
    m.holder_name = "Kuro".try_into().unwrap();
    m.generation += 1;
    w.generation = m.generation;
    w.base_tick = u32::MAX - 2;
    w.samples[0] = Sample {
        grounded: true,
        phase: Phase::Ready,
        ..Default::default()
    };
    t.watch(&m, &w);
    t.watch(&m, &w);
    assert_eq!(t.serial, 7);
    assert_eq!(t.emitted[5].as_str(), "[Kuro] J1 · 211 u/s");
    assert!(t.emitted[6].as_str().starts_with("[Kuro] J2 · "));
}

#[test]
fn delayed_local_replay_reclaims_play_after_chat_only_while_requested() -> Result<()> {
    use crate::{
        input::InputOwner,
        interface::{ClientModal, Intent},
    };
    let mut g = Game::local(
        crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
        Default::default(),
    )?;
    let mut ui = Interface::default();
    for cancelled in [false, true] {
        g.view.hud.watching = None;
        g.view.playback = None;
        ui.request_camera(&g, Intent::typed("!spec wr".try_into()?));
        ui.open(&mut g, ClientModal::Chat);
        ui.open(&mut g, ClientModal::Play);
        if cancelled {
            ui.request_camera(&g, Intent::typed("!spec off".try_into()?));
        }
        assert_eq!(g.controls.owner(), InputOwner::Play);
        g.view.view_epoch += 1;
        g.view.hud.watching = Some(carve_net::Watching {
            world: true,
            weapon: carve_sim::Weapon::Empty,
            speed: 0,
            buttons: 0,
            eye: 4096,
        });
        g.view.playback = Some(carve_net::ReplayTimeline {
            tick: 0,
            last: 100,
            quarters: 4,
            cin: true,
        });
        ui.reconcile_camera(&mut g);
        assert_eq!(
            g.controls.owner(),
            if cancelled {
                InputOwner::Play
            } else {
                InputOwner::Watch
            }
        );
    }
    Ok(())
}
