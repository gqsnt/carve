//! Play indicators sample once per accepted input. Watch indicators use
//! authoritative poses only, even when redraws repeat a slow-motion tick.
use carve_net::{Avatar, SessionId, View};
use carve_sim::{TickRate, buttons};

#[derive(Clone, Copy)]
struct Sample {
    focus: Option<SessionId>,
    slot: usize,
    pose: Avatar,
    tick: u32,
    replay: Option<u32>,
}

#[derive(Default)]
pub(crate) struct Indicators {
    previous: Option<Sample>,
    local_yaw: Option<f32>,
    jump: u32,
    overlap: u32,
    /// Degrees per second, positive to the left. No estimate across a cut.
    pub turn: Option<f32>,
    pub vertical: Option<i32>,
}

impl Indicators {
    pub fn start(&mut self, yaw: f32) {
        self.local_yaw = Some(yaw);
    }

    pub fn tick(&mut self, yaw: f32, held: u32, rate: TickRate) {
        self.turn = self
            .local_yaw
            .replace(yaw)
            .map(|previous| turn(yaw, previous, rate.dt()));
        self.pulse(held, 1, rate);
    }

    pub fn jumping(&self) -> bool {
        self.jump > 0
    }

    pub fn overlap(&self) -> bool {
        self.overlap > 0
    }

    pub fn observe(&mut self, v: &View, rate: TickRate) {
        let Some(w) = v.hud.watching else {
            *self = Self::default();
            return;
        };
        let slot = usize::from(!w.world);
        let Some(pose) = v.ghosts[slot] else {
            *self = Self::default();
            return;
        };
        let now = Sample {
            focus: v.focus,
            slot,
            pose,
            tick: v.tick,
            replay: v.playback.map(|p| p.tick),
        };
        let last = self.previous.replace(now);
        if let Some(old) = last.filter(|s| {
            s.focus == now.focus
                && s.slot == slot
                && s.pose.cut == pose.cut
                && s.replay.is_some() == now.replay.is_some()
        }) {
            let ticks = now.tick.wrapping_sub(old.tick);
            let frames = match (old.replay, now.replay) {
                (Some(a), Some(b)) => b.wrapping_sub(a),
                _ => ticks,
            };
            // Seek commands also change Avatar.cut. Reject a discontinuity
            // independently, including older captures without teleport flags.
            // Two source frames per server tick is the fastest replay rate.
            if frames == 0 && pose == old.pose {
                self.pulse(w.buttons, ticks, rate);
                return;
            }
            if frames > 0
                && frames <= 2 * ticks.min(128)
                && ticks <= 128
                && pose.position.distance_squared(old.pose.position) <= 512. * 512.
            {
                let dt = frames as f32 * rate.dt();
                self.turn = Some(turn(pose.yaw, old.pose.yaw, dt));
                self.vertical = Some(((pose.position.z - old.pose.position.z) / dt).round() as i32);
                self.pulse(w.buttons, ticks, rate);
                return;
            }
        }
        self.turn = None;
        self.vertical = None;
        self.jump = 0;
        self.overlap = 0;
        self.pulse(w.buttons, 0, rate);
    }

    fn pulse(&mut self, held: u32, ticks: u32, rate: TickRate) {
        self.jump = if held & buttons::JUMP != 0 {
            rate.ticks(0.11)
        } else {
            self.jump.saturating_sub(ticks)
        };
        let both = buttons::LEFT | buttons::RIGHT;
        self.overlap = if held & both == both {
            rate.ticks(0.08)
        } else {
            self.overlap.saturating_sub(ticks)
        };
    }
}

fn turn(yaw: f32, previous: f32, dt: f32) -> f32 {
    ((yaw - previous + 180.).rem_euclid(360.) - 180.) / dt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::telemetry::Motion;
    use carve_net::{ReplayTimeline, Watching};
    use carve_sim::{Physics, Weapon, game::Step};

    #[test]
    fn local_indicators_use_wrapped_tick_yaw_and_preserve_transient_buttons() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut view = View::default();
            view.player.yaw = 359.;
            let mut motion = Motion::new(&view, &cfg);
            assert!(motion.indicators.turn.is_none());
            view.player.yaw = 1.;
            view.player.old_buttons = buttons::LEFT | buttons::RIGHT;
            let mut step = Step::default();
            step.movement.jumped = true;
            motion.tick(&view, &step, &cfg, None);
            assert_eq!(motion.indicators.turn, Some(2. / rate.dt()));
            view.player.old_buttons = 0;
            view.player.yaw = 359.;
            for k in 0..=rate.ticks(0.11) {
                for _ in 0..12 {
                    motion.authority(&view);
                }
                assert_eq!(motion.indicators.overlap(), k < rate.ticks(0.08));
                assert_eq!(motion.indicators.jumping(), k < rate.ticks(0.11));
                motion.tick(&view, &Step::default(), &cfg, None);
                assert_eq!(
                    motion.indicators.turn,
                    Some(if k == 0 { -2. / rate.dt() } else { 0. })
                );
            }
            view.player.old_buttons = buttons::JUMP;
            motion.tick(&view, &Step::default(), &cfg, None);
            assert!(motion.indicators.jumping());
            motion.cut(&view, &cfg);
            assert!(motion.indicators.turn.is_none() && !motion.indicators.jumping());
        }
    }

    fn watching() -> View {
        let mut v = View::default();
        v.player.velocity.z = -3500.;
        v.hud.watching = Some(Watching {
            world: true,
            weapon: Weapon::Empty,
            speed: 157_501,
            buttons: 0,
            eye: 4096,
        });
        v.focus = Some(SessionId(4));
        v.ghosts[0] = Some(Avatar {
            yaw: 359.,
            ..Default::default()
        });
        v
    }

    #[test]
    fn source_clock_ignores_prediction_and_redraws_wraps_and_resets() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = watching();
            v.tick = u32::MAX - 2;
            let mut m = Motion::new(&v, &cfg);
            let sample = |m: &mut Motion, v: &View| m.tick(v, &Step::default(), &cfg, None);
            let blank =
                |m: &Motion| assert!(!m.show_vz && m.vz == 0 && m.indicators.turn.is_none());
            blank(&m);
            v.tick = 0;
            let dt = rate.dt() * 3.;
            v.ghosts[0].as_mut().unwrap().position.z = -411. * dt;
            v.ghosts[0].as_mut().unwrap().yaw = 1.;
            v.hud.watching.as_mut().unwrap().buttons =
                buttons::JUMP | buttons::LEFT | buttons::RIGHT;
            for _ in 0..360 {
                sample(&mut m, &v);
                assert!(m.show_vz && !m.capped && m.indicators.overlap() && m.indicators.jumping());
                assert_eq!((m.vh, m.vz), (1575, -411));
                assert!((m.indicators.turn.unwrap() - 2. / dt).abs() < 0.001);
            }
            v.hud.watching.as_mut().unwrap().buttons = 0;
            v.tick += 1;
            v.ghosts[0].as_mut().unwrap().yaw = 359.;
            sample(&mut m, &v);
            assert!(m.indicators.jumping() && m.indicators.overlap());
            assert!((m.indicators.turn.unwrap() + 2. / rate.dt()).abs() < 0.001);
            v.tick += rate.ticks(0.08) - 1;
            sample(&mut m, &v);
            assert!(!m.indicators.overlap() && m.indicators.jumping());
            v.tick += rate.ticks(0.11) - rate.ticks(0.08);
            sample(&mut m, &v);
            assert!(!m.indicators.jumping());
            for cause in 0..4 {
                v.tick += 1;
                match cause {
                    0 => v.ghosts[0].as_mut().unwrap().cut += 1,
                    1 => v.ghosts[0].as_mut().unwrap().position.z += 720.,
                    2 => v.focus = Some(SessionId(22)),
                    _ => v.ghosts[0] = None,
                }
                sample(&mut m, &v);
                blank(&m);
                if v.ghosts[0].is_some() {
                    v.tick += 1;
                    sample(&mut m, &v);
                    assert!(m.show_vz && m.indicators.turn == Some(0.));
                }
            }
        }
    }

    #[test]
    fn replay_uses_cursor_time_and_discards_seeks_in_either_direction() {
        let mut v = watching();
        v.focus = None;
        v.ghosts.swap(0, 1);
        v.hud.watching.as_mut().unwrap().world = false;
        let mut spec = Indicators::default();
        let mut at = |s: &mut Indicators, tick, quarters, cut| {
            v.tick += 1;
            v.playback = Some(ReplayTimeline {
                tick,
                quarters,
                last: 999,
                cin: true,
            });
            let a = v.ghosts[1].as_mut().unwrap();
            a.position.z = tick as f32 * 2.;
            a.yaw = tick as f32;
            a.cut = cut;
            s.observe(&v, TickRate::Hundred);
            (s.turn, s.vertical)
        };
        let blank = (None, None);
        let measured = (Some(100.), Some(200));
        assert_eq!(at(&mut spec, 7, 8, 0), blank);
        assert_eq!(at(&mut spec, 9, 8, 0), measured);
        assert_eq!(at(&mut spec, 9, 0, 0), measured);
        assert_eq!(at(&mut spec, 10, 1, 0), measured);
        assert_eq!(at(&mut spec, 11, 0, 1), blank);
        assert_eq!(at(&mut spec, 11, 0, 1), blank);
        assert_eq!(at(&mut spec, 12, 4, 1), measured);
        assert_eq!(at(&mut spec, 115, 4, 1), blank);
        assert_eq!(at(&mut spec, 116, 4, 1), measured);
        assert_eq!(at(&mut spec, 111, 4, 1), blank);
    }
}

/// Drive an in-memory course through the ordinary client/server link. The
/// parked viewer has no statistics. Both camera sources must show the runner.
#[test]
fn live_focus_and_keyboard_playback_without_a_transport() -> anyhow::Result<()> {
    use crate::{game::Game, interface::Interface, interface::Scrub};
    use carve_sim::UserCmd;
    use std::time::{Duration, Instant};
    use winit::keyboard::KeyCode::*;
    let mut link = crate::test_level::cinema(carve_db::Sqlite::memory()?)?;
    let viewer = link.server.join("Observer", false)?;
    let runner = link.server.session(link.id()).unwrap().session;
    link.server.watch(viewer, runner)?;
    let mut g = Game::local(link, Default::default())?;
    let mut ui = Interface::default();
    ui.configure_hud(&mut g, Default::default())?;
    let forward = UserCmd {
        forward: 400.,
        buttons: buttons::FORWARD,
        ..Default::default()
    };
    for _ in 0..40 {
        g.step(forward)?;
    }
    g.step(UserCmd {
        buttons: buttons::JUMP,
        ..Default::default()
    })?;
    for yaw in [1., 2., 3.] {
        g.step(UserCmd {
            side: -400.,
            buttons: buttons::LEFT,
            yaw,
            ..Default::default()
        })?;
    }
    let live = g.fixture_local()?.server.view(viewer, 0).unwrap();
    assert_eq!(live.focus, Some(runner));
    assert!(live.hud.sync > 0 && live.playback.is_none());
    assert_eq!(live.hud.sync, g.view.hud.sync);
    for _ in 0..230 {
        g.step(forward)?;
    }
    let started = Instant::now();
    while g.view.hud.pr_ns.is_none() {
        anyhow::ensure!(started.elapsed() < Duration::from_secs(5), "record receipt");
        g.step(UserCmd::default())?;
        std::thread::yield_now();
    }
    let record = g.view.hud;
    assert!(record.sync > 0 && record.jumps > 0 && record.strafes > 0);
    for line in ["!r", "!bot"] {
        assert!(g.enqueue(line));
        g.step(UserCmd::default())?;
    }
    while g.view.playback.is_none() {
        anyhow::ensure!(started.elapsed() < Duration::from_secs(10), "replay load");
        g.step(UserCmd::default())?;
        std::thread::yield_now();
    }
    ui.update(&g, Duration::ZERO);
    let mut key = |k, ui: &mut Interface| -> anyhow::Result<_> {
        assert_eq!(
            Scrub::visible(&g, ui),
            !ui.cinema() && g.view.playback.is_some_and(|p| p.quarters == 0)
        );
        let super::Intent::Command(line) = Scrub::shortcut(&g, k).unwrap().intent(&g) else {
            anyhow::bail!("missing transport command")
        };
        assert!(g.enqueue(line.as_str()));
        g.step(UserCmd::default())?;
        ui.update(&g, Duration::ZERO);
        let h = g.view.hud;
        assert_eq!(
            (h.jumps, h.strafes, h.sync),
            (record.jumps, record.strafes, record.sync)
        );
        let playback = g.view.playback.unwrap();
        if playback.quarters == 0 {
            assert_eq!(g.ghost_fraction(), 1.);
            assert_eq!(g.ghosts(), g.view.ghosts);
        }
        Ok(playback)
    };
    assert_eq!(key(Space, &mut ui)?.quarters, 0);
    let t = key(Home, &mut ui)?;
    assert_eq!(t.tick, 0);
    assert_eq!(key(ArrowRight, &mut ui)?.tick, 1);
    ui.cycle_watch(false);
    assert_eq!(key(ArrowLeft, &mut ui)?.tick, 0);
    assert_eq!(key(End, &mut ui)?.tick, t.last);
    assert_eq!(key(Home, &mut ui)?.tick, 0);
    assert_eq!(key(Space, &mut ui)?.quarters, 4);
    assert!(ui.cinema());
    use carve_net::watch::Selector as ReplayTarget;
    assert_eq!(g.watch_meta().map(|m| m.selector), Some(ReplayTarget::Wr));
    for (line, target) in [
        ("!spec #1", ReplayTarget::Rank(1)),
        ("!spec G5", ReplayTarget::Group(5)),
        ("!spec PR", ReplayTarget::Pr),
        ("!spec 1", ReplayTarget::Wr),
    ] {
        assert!(g.enqueue(line));
        let start = Instant::now();
        loop {
            g.step(UserCmd::default())?;
            ui.update(&g, Duration::ZERO);
            if g.watch_meta()
                .is_some_and(|m| m.selector == target && !m.holder_name.is_empty())
            {
                break;
            }
            anyhow::ensure!(
                start.elapsed() < Duration::from_secs(5),
                "missing label for {line}"
            );
            std::thread::yield_now();
        }
        assert_eq!(
            g.view.hud.watching.unwrap().world,
            target == ReplayTarget::Wr
        );
        assert!(g.view.focus.is_none());
    }
    assert_eq!(
        ui.event(&mut g, crate::input::Event::Pause),
        crate::interface::Intent::Overlay
    );
    assert!(g.view.playback.is_some());
    println!(
        "live_sync={} replay_sync={} jumps={} strafes={} frames={}",
        live.hud.sync, record.sync, record.jumps, record.strafes, t.last
    );
    Ok(())
}

#[test]
fn record_link_uses_published_finish_and_seeks_after_archive_metadata() -> anyhow::Result<()> {
    use crate::{
        game::Game,
        interface::Interface,
        link::{Link, Route},
    };
    use anyhow::{Context, ensure};
    use carve_sim::UserCmd;
    use std::time::{Duration, Instant};
    let mut g = Game::local(
        crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
        Default::default(),
    )?;
    let mut ui = Interface::default();
    let start = Instant::now();
    for _ in 0..265 {
        g.step(UserCmd {
            forward: 400.,
            buttons: buttons::FORWARD,
            ..Default::default()
        })?;
    }
    while g
        .run_status()
        .and_then(|s| s.completion)
        .and_then(|c| c.outcome)
        .is_none()
    {
        ensure!(
            start.elapsed() < Duration::from_secs(8),
            "missing durable receipt"
        );
        g.step(UserCmd::default())?;
        std::thread::yield_now();
    }
    let serial = g
        .run_status()
        .and_then(|s| s.completion)
        .context("completion")?
        .serial;
    let key = crate::link::Share::Finish(serial);
    assert!(g.enqueue(&format!("!top link {key}")));
    g.step(UserCmd::default())?;
    let mut last = None;
    let mut found = false;
    while let Some(event) = g.notice_after(last) {
        last = Some(event.line.id);
        if event.line.text.as_str() == format!("Record link {key} #1") {
            assert_eq!(event.tone, carve_net::NoticeTone::Reply);
            found = true;
        }
    }
    assert!(found, "finish link missing");
    let link = Link::parse("carve://v1/record/localhost:4000/1/78")?;
    let Route::Record { id, tick } = link.route else {
        anyhow::bail!("route")
    };
    ui.watch_record(&mut g, id, tick)?;
    // No watch metadata yet. The initial spec command must go first.
    ui.reconcile_camera(&mut g);
    assert!(ui.watch_request.is_some());
    while ui.watch_request.is_some() {
        ensure!(
            start.elapsed() < Duration::from_secs(8),
            "record link timed out"
        );
        g.step(UserCmd::default())?;
        ui.update(&g, Duration::ZERO);
        ui.reconcile_camera(&mut g);
        std::thread::yield_now();
    }
    assert_eq!(
        g.watch_meta().context("archive")?.selector,
        carve_net::watch::Selector::Archive
    );
    g.step(UserCmd::default())?;
    let current = g.view.playback.context("missing requested replay")?.tick;
    assert!((78..=79).contains(&current), "seek landed at {current}");
    Ok(())
}
