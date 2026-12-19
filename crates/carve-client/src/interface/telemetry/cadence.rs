//! A single presentation sample for the clock, speeds, counters, replay
//! cursor and all widget lanes. Never round a period to whole physics ticks.
use crate::config::HUD_CADENCE_MS;
use carve_net::{Readout, ReplayTimeline, TimerTone, Values, View};
use carve_sim::{Vec3, game::Phase};

const PERIOD_NS: u64 = HUD_CADENCE_MS as u64 * 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sample {
    Wait,
    Periodic,
    Snap,
}

#[derive(Default)]
pub(crate) struct HudCadence {
    pub hud: Readout,
    pub widgets: Values,
    pub playback: Option<ReplayTimeline>,
    pub position: Vec3,
    pub revision: u64,
    pub paused: bool,
    remainder_ns: u64,
    source_tick: u32,
    cursor: Option<ReplayTimeline>,
    elapsed_ns: u64,
    tone: Option<(u32, TimerTone)>,
}

impl HudCadence {
    pub(super) fn ticks_since(&self, v: &View) -> u32 {
        v.tick.wrapping_sub(self.source_tick)
    }

    fn transition(&self, v: &View) -> bool {
        let (a, b) = (&self.hud, &v.hud);
        a.phase != b.phase
            || a.track != b.track
            || a.stage != b.stage
            || a.checkpoint != b.checkpoint
            || a.split_ns != b.split_ns
            || a.watching.is_some() != b.watching.is_some()
            || b.elapsed_ns < self.elapsed_ns
            || v.timer_tone.is_some() && self.tone != v.timer_tone
            || match (self.cursor, v.playback) {
                (Some(old), Some(now)) => {
                    let advance = now.tick.wrapping_sub(old.tick);
                    old.quarters != now.quarters
                        || old.last != now.last
                        || now.quarters == 0 && advance != 0
                        || advance > self.ticks_since(v).saturating_mul(2)
                }
                (None, None) => false,
                _ => true,
            }
    }

    /// The periodic phase survives non-integral intervals and catch-up.
    /// Authority-only updates advance zero time but can still deliver a split.
    pub(super) fn observe(&mut self, v: &View, delta_ns: u64, force: bool) -> Sample {
        let snap = force || self.transition(v);
        self.source_tick = v.tick;
        self.cursor = v.playback;
        self.elapsed_ns = v.hud.elapsed_ns;
        self.tone = v.timer_tone;
        self.remainder_ns += delta_ns;
        let due = self.remainder_ns >= PERIOD_NS;
        if due {
            self.remainder_ns %= PERIOD_NS;
        }
        if !snap && !due {
            return Sample::Wait;
        }
        self.revision = self.revision.wrapping_add(1);
        let last_time = self.hud.elapsed_ns;
        self.hud = v.hud;
        self.widgets = v.widgets;
        self.playback = v.playback;
        self.position = v.player.position;
        if snap {
            if v.hud.phase == Phase::Running {
                self.remainder_ns = v.hud.elapsed_ns % PERIOD_NS;
            }
            return Sample::Snap;
        }
        if !self.paused
            && self.hud.phase == Phase::Running
            && self.playback.is_none_or(|t| t.quarters == 4)
        {
            // An exact split or delayed authority packet may land between
            // boundaries. Never undo that snap by flooring the next value.
            self.hud.elapsed_ns =
                last_time.max(self.hud.elapsed_ns - self.hud.elapsed_ns % PERIOD_NS);
        }
        Sample::Periodic
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::telemetry::Motion;
    use carve_net::{Avatar, SessionId, Watching};
    use carve_sim::{Physics, TickRate, Weapon, game::Step};

    fn base(watch: bool, replay: bool) -> View {
        let mut v = View::default();
        v.hud.phase = Phase::Running;
        v.hud.stage = 1;
        if watch {
            v.hud.watching = Some(Watching {
                world: true,
                weapon: Weapon::Empty,
                speed: 0,
                buttons: 0,
                eye: 4096,
            });
            v.ghosts[0] = Some(Avatar::default());
            if replay {
                v.playback = Some(ReplayTimeline {
                    tick: 0,
                    last: 10_000,
                    quarters: 4,
                    cin: true,
                });
            } else {
                v.focus = Some(SessionId(4));
            }
        }
        v
    }

    fn set_digits(v: &mut View, n: u32, rate: TickRate) -> (i32, i32) {
        v.tick = v.tick.wrapping_add(1);
        let x = 200 + n as i32;
        let z = -200 - 10 * (n as i32 % 31);
        v.hud.elapsed_ns += u64::from(rate.interval().subsec_nanos());
        v.hud.sync = n as u16;
        v.hud.jumps = n;
        v.hud.strafes = n * 2;
        for (i, lanes) in v.widgets.0.iter_mut().enumerate() {
            *lanes = [x, z, n as i32 + i as i32];
        }
        if let Some(w) = v.hud.watching.as_mut() {
            w.speed = x as u32 * 100;
            v.ghosts[0].as_mut().unwrap().position.z += z as f32 * rate.dt();
            if let Some(t) = v.playback.as_mut() {
                t.tick += 1;
            }
        } else {
            v.player.velocity.x = x as f32;
            v.player.velocity.z = z as f32;
        }
        (x, z)
    }

    #[test]
    fn a_split_just_before_a_deadline_cannot_make_the_running_clock_go_back() {
        let mut v = base(false, false);
        let mut c = HudCadence::default();
        c.observe(&v, 0, true);
        v.hud.elapsed_ns = 117_000_000;
        v.hud.split_ns = v.hud.elapsed_ns;
        assert!(c.observe(&v, 45_000_000, false) == Sample::Snap);
        v.hud.elapsed_ns += 10_000_000;
        assert!(c.observe(&v, 10_000_000, false) == Sample::Wait);
        assert_eq!(c.hud.elapsed_ns, 117_000_000);
        v.hud.elapsed_ns = 150_000_000;
        assert!(c.observe(&v, 23_000_000, false) == Sample::Periodic);
        assert_eq!(c.hud.elapsed_ns, 150_000_000);
        v.hud.elapsed_ns = 0;
        c.observe(&v, 0, false);
        assert_eq!(c.hud.elapsed_ns, 0);
    }

    #[test]
    fn nonzero_run_phase_and_jumps_preserve_each_clock_step() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = base(false, false);
            v.hud.elapsed_ns = 37_000_000;
            let mut m = Motion::new(&v, &cfg);
            let mut last = 0;
            for n in 1..=200 {
                let (x, z) = set_digits(&mut v, n, rate);
                let mut step = Step::default();
                step.movement.jumped = true;
                m.tick(&v, &step, &cfg, None);
                assert_eq!((m.vh, m.vz), (x, z));
                let next = v.hud.elapsed_ns / PERIOD_NS;
                assert_eq!(
                    m.cadence.hud.elapsed_ns,
                    if next == 0 {
                        37_000_000
                    } else {
                        next * PERIOD_NS
                    }
                );
                if next != last {
                    assert_eq!(next, last + 1);
                    assert_eq!(m.cadence.hud.jumps, n);
                    last = next;
                }
            }
        }
    }

    #[test]
    fn twenty_hz_at_all_rates_across_local_live_and_replay_numbers() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let dt = u64::from(rate.interval().subsec_nanos());
            let ticks = (3_000_000_000 / dt) as u32;
            for (watch, replay) in [(false, false), (true, false), (true, true)] {
                let mut v = base(watch, replay);
                // Establish a vertical derivative, then cross the tick wrap.
                v.tick = u32::MAX - ticks - 3;
                let mut m = Motion::new(&v, &cfg);
                let mut expected = (0, 0);
                let mut last = v;
                let mut count = 0;
                for n in 1..=ticks * 2 {
                    let speed = set_digits(&mut v, n, rate);
                    let before = m.cadence.revision;
                    m.tick(&v, &Step::default(), &cfg, None);
                    // Polling a second time must not consume another interval.
                    for _ in 0..4 {
                        if watch {
                            m.watch(&v, &cfg);
                        } else {
                            m.authority(&v);
                        }
                    }
                    let ns = u64::from(n) * dt;
                    let due = ns / PERIOD_NS != (ns - dt) / PERIOD_NS;
                    if due {
                        last = v;
                        expected = speed;
                    }
                    if n <= ticks {
                        continue;
                    }
                    count += u32::from(due);
                    let c = &m.cadence;
                    assert_eq!(
                        c.revision,
                        before + u64::from(due),
                        "{rate:?} {n} watch={watch} replay={replay}"
                    );
                    assert_eq!((m.vh, m.vz), expected);
                    assert_eq!(c.widgets, last.widgets);
                    assert_eq!(
                        (c.hud.sync, c.hud.jumps, c.hud.strafes),
                        (last.hud.sync, last.hud.jumps, last.hud.strafes)
                    );
                    assert_eq!(c.hud.elapsed_ns, ns / PERIOD_NS * PERIOD_NS);
                    assert_eq!(c.playback, last.playback);
                }
                assert_eq!(count, 60);
                println!(
                    "HUD {} Hz watch={watch} replay={replay} updates={count} in 3s",
                    rate.label()
                );
            }
        }
    }

    #[test]
    fn start_split_checkpoint_stage_finish_and_pause_snap_every_lane_between_ticks() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = base(false, false);
            v.hud.phase = Phase::Ready;
            let mut m = Motion::new(&v, &cfg);
            for edge in 1..=12 {
                let digits = set_digits(&mut v, edge, rate);
                let revision = m.cadence.revision;
                match edge {
                    1 => v.hud.phase = Phase::Running,
                    2 => v.hud.split_ns = v.hud.elapsed_ns,
                    3 => v.hud.checkpoint += 1,
                    4 => v.hud.stage += 1,
                    5 => v.timer_tone = Some((edge, TimerTone::Split)),
                    6 | 7 => m.pause(&v, edge == 6),
                    8 => v.hud.phase = Phase::Finished,
                    9 => v.hud.phase = Phase::Ready,
                    // Camera cuts, respawn and teleport all call Motion::cut.
                    10..=12 => m.cut(&v, &cfg),
                    _ => unreachable!(),
                }
                m.authority(&v);
                assert_eq!(m.cadence.revision, revision + 1, "edge {edge}");
                assert_eq!((m.vh, m.vz), digits);
                assert_eq!(m.cadence.widgets, v.widgets);
                assert_eq!(m.cadence.hud, v.hud);
            }
        }
    }

    #[test]
    fn replay_pause_step_seek_and_resume_never_wait_for_the_next_sample() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = base(true, true);
            let mut m = Motion::new(&v, &cfg);
            for (n, (tick, quarters)) in [
                (1, 4),
                (1, 0),
                (2, 0),
                (3, 0),
                (120, 0),
                (120, 4),
                (71, 4),
                (235, 4),
            ]
            .into_iter()
            .enumerate()
            {
                let digits = set_digits(&mut v, n as u32 + 1, rate);
                let p = v.playback.as_mut().unwrap();
                (p.tick, p.quarters) = (tick, quarters);
                m.watch(&v, &cfg);
                assert_eq!(m.vh, digits.0);
                assert_eq!(m.cadence.hud, v.hud);
                assert_eq!(m.cadence.widgets, v.widgets);
                assert_eq!(m.cadence.playback, v.playback);
                if n == 2 || n == 3 {
                    assert_eq!(m.vz, digits.1);
                }
                if tick != 1 && (n == 4 || n >= 6) {
                    assert!(!m.show_vz, "no derivative across seek");
                }
            }
        }
    }
}
