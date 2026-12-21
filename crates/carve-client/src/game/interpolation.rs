//! Camera time is independent of predicted input and of duplicate snapshots.
use super::{Avatar, Duration, Game, Offsets, PoseClock, View, changed_camera};
use arrayvec::ArrayVec;

#[derive(Clone, Copy)]
struct Sample {
    tick: u32,
    bot: Avatar,
    height: f32,
}
impl Sample {
    fn read(view: &View) -> Option<Self> {
        let w = view.hud.watching?;
        Some(Self {
            tick: view.tick,
            bot: view.ghosts[usize::from(!w.world)]?,
            height: f32::from(w.eye) / 64.,
        })
    }
}

/// Keep two ticks of headroom. Times are relative to the most recent
/// authority tick, so long sessions and tick wrap do not lose precision.
#[derive(Default)]
pub(super) struct Live {
    history: ArrayVec<Sample, 5>,
    behind: f32,
}
impl Live {
    fn update(&mut self, previous: &View, view: &View, dt: f32) {
        let (Some(a), Some(b)) = (Sample::read(previous), Sample::read(view)) else {
            *self = Self::default();
            return;
        };
        let gap = b.tick.wrapping_sub(a.tick);
        if changed_camera(previous, view)
            || gap > 4
            || a.bot.position.distance_squared(b.bot.position) > 512. * 512.
        {
            *self = Self::default();
            return;
        }
        if self.history.is_empty() {
            self.history.push(a);
        }
        if gap != 0 {
            if self.history.is_full() {
                self.history.remove(0);
            }
            self.history.push(b);
            self.behind += gap as f32;
        }
        // Underflow holds the newest pose. Ease back to the target delay
        // after bursty arrivals, without ever rewinding the playhead.
        let span = b.tick.wrapping_sub(self.history[0].tick) as f32;
        if span >= 2. {
            let speed = (1. + (self.behind - 2.) * 0.1).clamp(0.85, 1.15);
            self.behind = (self.behind - dt * speed).clamp(0., span);
        }
    }
    fn sample(&self) -> Option<(Avatar, f32)> {
        let last = self.history.last()?;
        for pair in self.history.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let ahead = self.behind - last.tick.wrapping_sub(b.tick) as f32;
            if ahead >= 0. {
                let t = (1. - ahead / b.tick.wrapping_sub(a.tick) as f32).clamp(0., 1.);
                return Some((
                    a.bot.between(b.bot, t),
                    a.height + (b.height - a.height) * t,
                ));
            }
        }
        Some((last.bot, last.height))
    }
}

impl Game {
    pub(super) fn buffered(&self) -> Option<(Avatar, f32)> {
        if self.spectate_smooth && self.view.focus.is_some() && self.view.playback.is_none() {
            self.live.sample()
        } else {
            None
        }
    }

    pub(super) fn update_poses(
        &mut self,
        previous: &View,
        offsets: Option<Offsets>,
        snapshot: Option<(Duration, Duration)>,
    ) {
        let p = self.view.playback;
        let held = p
            .zip(previous.playback)
            .is_some_and(|(a, b)| a.tick == b.tick);
        // Pausing snaps to the named frame. A rate change at that same
        // cursor must never rewind a partly or fully displayed segment.
        let rate_changed = held && p != previous.playback;
        if let Some((age, delta)) = snapshot {
            let dt = delta.as_secs_f32() / self.physics.rate.dt();
            if self.spectate_smooth && self.view.focus.is_some() && p.is_none() {
                self.live.update(previous, &self.view, dt);
            } else {
                self.live = Live::default();
            }
            self.pose_clock = match self.pose_clock {
                _ if rate_changed => PoseClock::Snapshot(4.),
                PoseClock::Snapshot(t) if held => PoseClock::Snapshot((t + dt).min(4.)),
                _ => PoseClock::Snapshot(age.as_secs_f32() / self.physics.rate.dt()),
            };
            if previous.tick == self.view.tick && p == previous.playback {
                return;
            }
        } else {
            self.pose_clock = match self.pose_clock {
                _ if rate_changed => PoseClock::Input(4),
                PoseClock::Input(n) if held => PoseClock::Input(n.saturating_add(1)),
                _ => PoseClock::Input(0),
            };
        }
        if !held {
            self.ghosts = previous.ghosts;
            self.from_height = previous.hud.watching.map_or(0, |w| w.eye);
            if let Some(old) = offsets {
                self.from_offsets = old;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        input::{Bindings, Controls, Key},
        test_level::instrumented_level,
    };
    use carve_net::{ReplayTimeline, SessionId, Watching};
    use carve_sim::{Mode, Weapon};
    use winit::keyboard::KeyCode::*;

    fn game(mode: Mode) -> anyhow::Result<Game> {
        Game::local(
            instrumented_level(carve_db::Sqlite::memory()?, mode)?,
            Bindings::default(),
        )
    }

    fn set_pose(v: &mut View, x: f32, height: u16) {
        v.ghosts[0] = Some(Avatar {
            position: carve_sim::Vec3::X * x,
            yaw: x,
            ..Default::default()
        });
        v.hud.watching = Some(Watching {
            world: true,
            eye: height * 64,
            weapon: Weapon::Empty,
            speed: 0,
            buttons: 0,
        });
    }
    fn slow(online: bool) -> anyhow::Result<()> {
        for quarters in [1, 2] {
            let mut g = game(Mode::Surf)?;
            let dt = g.physics.rate.interval();
            let count = 4 / quarters;
            g.view.playback = Some(ReplayTimeline {
                tick: 7,
                last: 30,
                quarters,
                cin: true,
            });
            set_pose(&mut g.view, 0., 64);
            g.cut(false);
            let mut last = -1.;
            for i in 0..count * 6 {
                let previous = g.view;
                if i % 6 == 0 {
                    g.view.tick += 1;
                }
                if i == 0 {
                    set_pose(&mut g.view, 12., 52);
                    g.view.playback.as_mut().unwrap().tick += 1;
                }
                let age = dt * u32::from(i % 6) / 6;
                if online {
                    g.update_poses(&previous, None, Some((age, dt / 6)));
                } else {
                    if i % 6 == 0 {
                        g.update_poses(&previous, None, None);
                    }
                    g.elapsed = age;
                }
                let c = g.camera(1., 90.);
                assert!(c.eye.x > last);
                last = c.eye.x;
                let x = 12. * f32::from(i) / f32::from(count * 6);
                assert!((c.eye.x - x).abs() < 0.0001 && (c.yaw - x).abs() < 0.0001);
                assert!((c.eye.z - (64. - x)).abs() < 0.0001);
            }
            for rate in [0, quarters] {
                let previous = g.view;
                g.view.playback.as_mut().unwrap().quarters = rate;
                g.update_poses(&previous, None, online.then_some((Duration::ZERO, dt)));
                assert_eq!(g.camera(1., 90.).eye.x, 12.);
                assert_eq!(g.ghosts[0].unwrap().position.x, 0.);
            }
        }
        Ok(())
    }

    #[test]
    fn slow_replay_glides_across_local_ticks() -> anyhow::Result<()> {
        slow(false)
    }
    #[test]
    fn slow_replay_glides_across_online_snapshots() -> anyhow::Result<()> {
        slow(true)
    }

    #[test]
    fn jitter_buffer_absorbs_a_gap_and_drops_history_on_cuts() -> anyhow::Result<()> {
        let mut g = game(Mode::Surf)?;
        g.view.focus = Some(SessionId(4));
        set_pose(&mut g.view, 0., 64);
        g.cut(false);
        assert!(g.buffered().is_none());
        g.spectate_smooth = true;
        let dt = g.physics.rate.interval();
        let mut last = 0.;
        for n in [1, 2, 3, 3, 5, 6, 7, 8] {
            let previous = g.view;
            g.view.tick = n;
            set_pose(&mut g.view, n as f32 * 10., 64);
            g.update_poses(&previous, None, Some((Duration::ZERO, dt)));
            let x = g.camera(1., 90.).eye.x;
            assert!(x >= last && x < n as f32 * 10.);
            if n > 2 {
                assert!(x > last);
            }
            last = x;
        }
        for teleport in [true, false] {
            let previous = g.view;
            g.view.tick += 1;
            let a = g.view.ghosts[0].as_mut().unwrap();
            a.position.x += 50.;
            if teleport {
                a.cut += 1;
            } else {
                g.view.view_epoch += 1;
            }
            g.update_poses(&previous, None, Some((Duration::ZERO, dt)));
            assert!(g.buffered().is_none());
            g.cut(false);
            assert_eq!(
                g.camera(1., 90.).eye.x,
                g.view.ghosts[0].unwrap().position.x
            );
        }
        Ok(())
    }

    #[test]
    fn visual_turns_at_360_hz_do_not_change_user_commands() -> anyhow::Result<()> {
        for mode in [Mode::Surf, Mode::Bhop] {
            let mut g = game(mode)?;
            let rate = g.physics.rate;
            let mut reference = Controls::default();
            for c in [&mut reference, &mut g.controls] {
                c.aim(0., 0.);
                c.bindings.cl_yawspeed = 300.;
            }
            for (key, slow, sign) in [(ArrowLeft, false, 1.), (ArrowRight, true, -1.)] {
                for c in [&mut reference, &mut g.controls] {
                    c.key(Key::code(key), true);
                    c.key(Key::code(ShiftLeft), slow);
                    c.motion((2., 1.));
                }
                for tick in 0..8 {
                    let [pitch, base] = reference.look();
                    for frame in 0..6 {
                        g.elapsed = Duration::from_secs_f64(f64::from(frame) / 360.);
                        g.acquire_wait = Duration::from_micros(110);
                        let f = ((g.elapsed + g.acquire_wait).as_secs_f32() / rate.dt()).min(1.);
                        let expected = if mode == Mode::Surf {
                            base + sign
                                * f
                                * 300.
                                * rate.dt()
                                * if slow { 0.67 } else { 1. }
                                * if tick == 0 { 0.5 } else { 1. }
                        } else {
                            base
                        };
                        let cam = g.camera(1., 90.);
                        assert_eq!(cam.pitch, pitch);
                        assert!((cam.yaw - expected).abs() < 0.00001);
                    }
                    assert_eq!(
                        g.controls.sample_mode(mode, false, rate),
                        reference.sample_mode(mode, false, rate)
                    );
                }
                for c in [&mut reference, &mut g.controls] {
                    c.key(Key::code(key), false);
                }
            }
        }
        Ok(())
    }
}
