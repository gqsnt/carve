//! Finite differences of authoritative poses only. A predicted command or
//! a redraw may see the same source tick many times, especially in slow motion.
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
pub(crate) struct Spectator {
    previous: Option<Sample>,
    jump: u32,
    overlap: u32,
    /// Degrees per second, positive to the left. No estimate across a cut.
    pub turn: Option<f32>,
    pub vertical: Option<i32>,
}

impl Spectator {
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
                let yaw = (pose.yaw - old.pose.yaw + 180.).rem_euclid(360.) - 180.;
                self.turn = Some(yaw / dt);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::telemetry::Motion;
    use carve_sim::{
        Physics, Weapon,
        game::{ReplayTimeline, Step, Watching},
    };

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
            let blank = |m: &Motion| assert!(!m.show_vz && m.vz == 0 && m.spectator.turn.is_none());
            blank(&m);
            v.tick = 0;
            let dt = rate.dt() * 3.;
            v.ghosts[0].as_mut().unwrap().position.z = -411. * dt;
            v.ghosts[0].as_mut().unwrap().yaw = 1.;
            v.hud.watching.as_mut().unwrap().buttons =
                buttons::JUMP | buttons::LEFT | buttons::RIGHT;
            for _ in 0..360 {
                sample(&mut m, &v);
                assert!(m.show_vz && !m.capped && m.spectator.overlap() && m.spectator.jumping());
                assert_eq!((m.vh, m.vz), (1575, -411));
                assert!((m.spectator.turn.unwrap() - 2. / dt).abs() < 0.001);
            }
            v.hud.watching.as_mut().unwrap().buttons = 0;
            v.tick += 1;
            v.ghosts[0].as_mut().unwrap().yaw = 359.;
            sample(&mut m, &v);
            assert!(m.spectator.jumping() && m.spectator.overlap());
            assert!((m.spectator.turn.unwrap() + 2. / rate.dt()).abs() < 0.001);
            v.tick += rate.ticks(0.08) - 1;
            sample(&mut m, &v);
            assert!(!m.spectator.overlap() && m.spectator.jumping());
            v.tick += rate.ticks(0.11) - rate.ticks(0.08);
            sample(&mut m, &v);
            assert!(!m.spectator.jumping());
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
                    assert!(m.show_vz && m.spectator.turn == Some(0.));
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
        let mut spec = Spectator::default();
        let mut at = |s: &mut Spectator, tick, quarters, cut| {
            v.tick += 1;
            v.playback = Some(ReplayTimeline {
                tick,
                quarters,
                last: 999,
                cin: true,
                trainer: 0,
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
