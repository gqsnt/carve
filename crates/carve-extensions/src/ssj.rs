//! One sample per takeoff. The jump command belongs to the new flight,
//! and a tick whose air move ends on the ground belongs to the old one.
use super::{def, notice};
use carve_ext_abi::{ExtEffect::*, *};

#[derive(Default)]
struct Flight {
    ticks: u32,
    strafes: u8,
    gaining: u32,
    actual: f64,
    possible: f64,
    turns: f64,
}

impl Flight {
    fn observe(&mut self, t: ExtTelemetry) {
        if t.has(STRAFE) {
            self.strafes = self.strafes.saturating_add(1);
        }
        if t.air_cap <= 0. {
            return;
        }
        self.ticks = self.ticks.saturating_add(1);
        self.gaining = self.gaining.saturating_add(u32::from(t.after > t.speed));
        self.actual += f64::from(t.after) - f64::from(t.speed);

        // Source adds min(budget, cap - projection) along the wish vector.
        // The largest squared speed increase is at the knee of that
        // function, or straight ahead if even full alignment falls short.
        let s = t.speed;
        let a = t.air_step;
        if a <= 0. {
            return;
        }
        let projection = (t.air_cap - a).min(s);
        let square = a * (a + 2. * projection);
        // Rationalized sqrt(s² + square) - s stays precise at high speed.
        self.possible += f64::from(square / (libm::sqrtf(s * s + square) + s));

        // Compare turn in the commanded direction against the heading
        // change of that optimal impulse. Idle and wrong-way ticks score
        // zero. Turning twice as far scores the same as turning half as far.
        let turn = if t.side.abs() >= 1. {
            if t.side > 0. {
                -t.yaw_delta
            } else {
                t.yaw_delta
            }
        } else if t.forward.abs() >= 1. {
            t.yaw_delta.abs()
        } else {
            0.
        };
        if s >= 1. && turn > 0. {
            let cos = projection / s;
            let sin = libm::sqrtf((1. - cos * cos).max(0.));
            let ideal = libm::atan2f(a * sin, s + a * cos).to_degrees();
            self.turns += f64::from(turn.min(ideal) / turn.max(ideal));
        }
    }

    fn stats(&self) -> JumpStats {
        let n = f64::from(self.ticks.max(1));
        let mut flags = u8::from(self.ticks != 0) * JumpStats::FLIGHT;
        let mut pack = |v: f64, bit| {
            let nearest = libm::round(v);
            if nearest > v {
                flags |= bit;
            }
            nearest
        };
        JumpStats {
            strafes: self.strafes,
            air_ticks: self.ticks.min(u32::from(u16::MAX)) as u16,
            gain: if self.possible > 0. {
                pack(
                    self.actual * 10_000. / self.possible,
                    JumpStats::GAIN_ROUNDED_UP,
                ) as i32
            } else {
                0
            },
            sync: pack(
                f64::from(self.gaining) * 10_000. / n,
                JumpStats::SYNC_ROUNDED_UP,
            ) as u16,
            efficiency: pack(self.turns * 10_000. / n, JumpStats::EFF_ROUNDED_UP) as u16,
            flags,
        }
    }
}

#[derive(Default)]
pub struct Ssj {
    enabled: bool,
    interval: u32,
    count: u32,
    ground: u32,
    previous: f32,
    flight: Flight,
}
impl Ssj {
    fn reset(&mut self, emit: &mut dyn FnMut(ExtEffect)) {
        let changed = self.count != 0;
        self.count = 0;
        self.ground = 0;
        self.previous = 0.;
        self.flight = Flight::default();
        if changed {
            emit(UpdateWidgetVal(Widget::Ssj, [0; 3]));
            emit(UpdateJumpStats(JumpStats::default()));
        }
    }
}
impl Extension for Ssj {
    fn capabilities(&self) -> u8 {
        NOTICE | WIDGET
    }
    fn dispatch(&mut self, event: ExtEvent, emit: &mut dyn FnMut(ExtEffect)) {
        use Widget::Ssj;
        match event {
            ExtEvent::Init { .. } => {
                // A server chooses the module. Visibility is a per-mode
                // client preference. Notices require an explicit command.
                self.enabled = true;
                def(Ssj, true, emit);
            }
            ExtEvent::Command(Ssj, arg) => {
                let n = match arg {
                    0 | 1 | 6 => arg,
                    255 if self.enabled => 0,
                    255 => 6,
                    _ => return,
                };
                self.interval = u32::from(n);
                self.enabled = n != 0;
                self.reset(emit);
                def(Ssj, self.enabled, emit);
                notice(
                    emit,
                    Ssj,
                    format_args!(
                        "SSJ  •  {}",
                        match n {
                            0 => "off",
                            1 => "every jump",
                            _ => "first six, then every sixth",
                        }
                    ),
                );
            }
            ExtEvent::Reset => self.reset(emit),
            ExtEvent::Telemetry(t) if self.enabled => {
                if t.has(TELEPORT) || !t.has(WALK) {
                    self.reset(emit);
                } else if t.has(JUMP) {
                    let speed = t.speed;
                    let delta = if self.count == 0 {
                        0.
                    } else {
                        speed - self.previous
                    };
                    let mut stats = core::mem::take(&mut self.flight).stats();
                    let centi = libm::roundf(delta * 100.) as i32;
                    if f64::from(centi) > f64::from(delta) * 100. {
                        stats.flags |= JumpStats::DELTA_ROUNDED_UP;
                    } else if centi == 0 && delta > 0. {
                        stats.flags |= JumpStats::TINY_POSITIVE_DELTA;
                    }
                    self.previous = speed;
                    self.ground = 0;
                    self.count = self.count.saturating_add(1);
                    let count = self.count;
                    emit(UpdateWidgetVal(
                        Ssj,
                        [
                            count.min(i32::MAX as u32) as i32,
                            libm::roundf(speed * 100.) as i32,
                            centi,
                        ],
                    ));
                    emit(UpdateJumpStats(stats));
                    if self.interval != 0 && (count <= 6 || count.is_multiple_of(self.interval)) {
                        notice(
                            emit,
                            Ssj,
                            format_args!(
                                "SSJ  {count}   {speed:.2} u/s  Δ{delta:+.2}   Gain {:.1}%  Sync {:.1}%  Eff {:.1}%",
                                f64::from(stats.gain) * 0.01,
                                f64::from(stats.sync) * 0.01,
                                f64::from(stats.efficiency) * 0.01,
                            ),
                        );
                    }
                } else if t.has(GROUND) && self.count != 0 {
                    self.ground = self.ground.saturating_add(1);
                    if u64::from(self.ground) * u64::from(t.dt_ns) + u64::from(t.dt_ns) / 2
                        >= 100_000_000
                    {
                        self.reset(emit);
                    }
                } else {
                    self.ground = 0;
                }
                if self.count != 0 {
                    self.flight.observe(t);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn air(speed: f32) -> ExtTelemetry {
        ExtTelemetry {
            flags: WALK | AIR,
            dt_ns: 10_000_000,
            speed,
            after: libm::sqrtf(speed * speed + 900.),
            side: 400.,
            yaw_delta: -libm::atan2f(30., speed).to_degrees(),
            air_cap: 30.,
            air_step: 30.,
            ..Default::default()
        }
    }

    #[test]
    fn below_threshold_survives_rounding_and_the_wire() {
        let flight = Flight {
            ticks: 50_000,
            gaining: 42_499,
            actual: 69.998,
            possible: 100.,
            turns: 41_499.,
            ..Default::default()
        };
        let got = JumpStats::from_words(flight.stats().words()).unwrap();
        assert_eq!((got.gain, got.sync, got.efficiency), (7000, 8500, 8300));
        assert_eq!(
            got.flags,
            JumpStats::FLIGHT
                | JumpStats::GAIN_ROUNDED_UP
                | JumpStats::SYNC_ROUNDED_UP
                | JumpStats::EFF_ROUNDED_UP
        );
        let exact = Flight {
            gaining: 42_500,
            actual: 70.,
            turns: 41_500.,
            ..flight
        }
        .stats();
        assert_eq!(
            (exact.gain, exact.sync, exact.efficiency),
            (7000, 8500, 8300)
        );
        assert_eq!(exact.flags, JumpStats::FLIGHT);
    }

    #[test]
    fn perfect_off_timing_idle_reverse_and_low_acceleration() {
        let mut f = Flight::default();
        let mut t = air(400.);
        f.observe(t);
        assert_eq!(
            f.stats(),
            JumpStats {
                gain: 10000,
                sync: 10000,
                efficiency: 10000,
                air_ticks: 1,
                flags: JumpStats::FLIGHT | JumpStats::GAIN_ROUNDED_UP,
                strafes: 0,
            }
        );
        t.yaw_delta *= 0.5;
        t.after = t.speed;
        t.flags = WALK | GROUND;
        f.observe(t);
        assert_eq!(
            f.stats(),
            JumpStats {
                gain: 5000,
                sync: 5000,
                efficiency: 7500,
                air_ticks: 2,
                flags: JumpStats::FLIGHT | JumpStats::GAIN_ROUNDED_UP,
                strafes: 0,
            }
        );
        t.yaw_delta *= -2.;
        f.observe(t);
        assert_eq!(f.stats().efficiency, 5000);
        t.side = 0.;
        t.yaw_delta *= -1.;
        f.observe(t);
        assert_eq!(f.stats().efficiency, 3750);
        t.air_step = 10.;
        // cap 30, impulse 10, ideal projection 20, squared gain 500.
        t.after = libm::sqrtf(160500.);
        let mut low = Flight::default();
        low.observe(t);
        assert_eq!(low.stats().gain, 10000);
    }

    #[test]
    fn takeoff_delta_includes_previous_flight_and_resets_on_cuts() {
        let mut ext = Ssj::default();
        ext.dispatch(ExtEvent::Command(Widget::Ssj, 6), &mut |_| {});
        let mut speed = 400.;
        for jump in 1..=12 {
            let mut t = air(speed);
            t.flags |= JUMP;
            let mut note = None;
            let mut row = None;
            let mut stats = None;
            ext.dispatch(ExtEvent::Telemetry(t), &mut |fx| match fx {
                UpdateJumpStats(s) => stats = Some(s),
                UpdateWidgetVal(Widget::Ssj, v) => row = Some(v),
                Notice(Widget::Ssj, line) => note = Some(line),
                _ => {}
            });
            assert_eq!(note.is_some(), jump <= 6 || jump == 12);
            if let Some(line) = note {
                for key in ["u/s", "Δ", "Gain", "Sync", "Eff"] {
                    assert!(line.contains(key));
                }
            }
            let [n, v, d] = row.unwrap();
            assert_eq!(n, jump);
            assert_eq!(v, libm::roundf(speed * 100.) as i32);
            assert_eq!(d > 0, jump > 1);
            let metrics = stats.unwrap();
            assert_eq!(metrics.sync, if jump > 1 { 10000 } else { 0 });
            speed = t.after;
        }
        let mut cut = air(speed);
        cut.flags |= TELEPORT;
        ext.dispatch(ExtEvent::Telemetry(cut), &mut |_| {});
        assert_eq!(ext.count, 0);
        assert_eq!(ext.flight.ticks, 0);
    }
}
