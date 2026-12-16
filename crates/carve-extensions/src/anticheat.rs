//! Review signals only. A cadence or a reversal is not a verdict. The ABI
//! allows this extension to emit a scalar flag and nothing else.
use carve_ext_abi::*;

pub const CADENCE: u8 = 1;
pub const REVERSALS: u8 = 2;
pub const YAW_SNAP: u8 = 3;

#[derive(Default)]
struct Pattern {
    tick: Option<u32>,
    pressed: bool,
    last_edge: Option<u32>,
    spacing: u32,
    intervals: u8,
    side: i8,
    first_flip: u32,
    flips: u8,
}
#[derive(Default)]
pub struct Anticheat {
    pattern: Pattern,
    last: [Option<u32>; 3],
}
impl Anticheat {
    fn sample(&mut self, t: ExtTelemetry, emit: &mut dyn FnMut(ExtEffect)) {
        let p = &mut self.pattern;
        if t.has(TELEPORT) || !t.has(WALK) || t.dt_ns == 0 {
            self.pattern = Pattern::default();
            return;
        }
        let adjacent = p.tick.is_some_and(|last| last.wrapping_add(1) == t.tick);
        if !adjacent {
            *p = Pattern::default();
        }
        p.tick = Some(t.tick);
        let mut flag = |code: u8, value: i32| {
            let last = &mut self.last[usize::from(code - 1)];
            if last.is_none_or(|last| {
                u64::from(t.tick.wrapping_sub(last)) * u64::from(t.dt_ns) >= 5_000_000_000
            }) {
                *last = Some(t.tick);
                emit(ExtEffect::FlagTelemetry {
                    code,
                    tick: t.tick,
                    value,
                });
            }
        };
        // Repeated fresh edges, never an ordinary held autojump.
        let press = t.has(PRESSED);
        if press
            && !p.pressed
            && let Some(old) = p.last_edge.replace(t.tick)
        {
            let span = t.tick.wrapping_sub(old);
            if span >= 2 && u64::from(span) * u64::from(t.dt_ns) <= 150_000_000 {
                p.intervals = if span == p.spacing {
                    p.intervals.saturating_add(1)
                } else {
                    1
                };
                p.spacing = span;
                if p.intervals >= 7 {
                    flag(CADENCE, span as i32);
                }
            } else {
                p.intervals = 0;
            }
        }
        p.pressed = press;
        // Count full-strength left/right transitions with zero neutral ticks.
        let side = if !t.has(AIR) {
            0
        } else if t.side >= 100. {
            1
        } else if t.side <= -100. {
            -1
        } else {
            0
        };
        if side == 0 {
            p.flips = 0;
        } else if side == -p.side {
            if p.flips == 0
                || u64::from(t.tick.wrapping_sub(p.first_flip)) * u64::from(t.dt_ns) > 400_000_000
            {
                p.first_flip = t.tick;
                p.flips = 0;
            }
            p.flips = p.flips.saturating_add(1);
            if p.flips >= 6 {
                flag(REVERSALS, i32::from(p.flips));
                p.flips = 0;
            }
        }
        p.side = side;
        if adjacent && !t.has(TURN_KEY) && t.yaw_delta.abs() >= 120. {
            flag(YAW_SNAP, libm::roundf(t.yaw_delta * 100.) as i32);
        }
    }
}
impl Extension for Anticheat {
    fn capabilities(&self) -> u8 {
        TELEMETRY_FLAG
    }
    fn dispatch(&mut self, event: ExtEvent, emit: &mut dyn FnMut(ExtEffect)) {
        match event {
            ExtEvent::Telemetry(t) => self.sample(t, emit),
            ExtEvent::Reset | ExtEvent::Init { .. } => self.pattern = Pattern::default(),
            ExtEvent::Command(..) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turn_keys_exempt_yaw_only() {
        let mut detector = Anticheat::default();
        let mut signals = [(0, 0); 2];
        let mut len = 0;
        for tick in 1..=12 {
            let t = ExtTelemetry {
                tick,
                flags: WALK | AIR | if tick < 12 { TURN_KEY } else { 0 },
                dt_ns: 10_000_000,
                yaw_delta: 140.,
                side: if tick % 2 == 0 { 400. } else { -400. },
                ..Default::default()
            };
            let event = ExtEvent::Telemetry(t);
            assert_eq!(ExtEvent::decode(&event.encode()), Some(event));
            detector.dispatch(event, &mut |e| {
                if let ExtEffect::FlagTelemetry { code, tick, .. } = e {
                    signals[len] = (code, tick);
                    len += 1;
                }
            });
        }
        assert_eq!(signals, [(REVERSALS, 7), (YAW_SNAP, 12)]);
    }
    #[test]
    fn signals_are_byte_identical_allocation_free_and_log_only() {
        for dt_ns in [15_000_000, 10_000_000, 7_812_500] {
            let mut a = Anticheat::default();
            let mut b = Anticheat::default();
            assert_eq!(a.capabilities(), TELEMETRY_FLAG);
            let mut flags = [0; 3];
            let stats = allocation_counter::measure(|| {
                for tick in 1..=200 {
                    let event = ExtEvent::Telemetry(ExtTelemetry {
                        tick,
                        dt_ns,
                        flags: WALK
                            | AIR
                            | if (20..=60).contains(&tick) && tick % 3 == 0 || tick > 120 {
                                PRESSED
                            } else {
                                0
                            }
                            | if tick == 15 { TELEPORT } else { 0 },
                        side: if (70..=81).contains(&tick) {
                            if tick % 2 == 0 { 400. } else { -400. }
                        } else {
                            0.
                        },
                        yaw_delta: if matches!(tick, 1 | 15 | 16 | 111) {
                            160.
                        } else {
                            0.
                        },
                        ..Default::default()
                    });
                    let mut native = None;
                    a.dispatch(event, &mut |e| {
                        if let ExtEffect::FlagTelemetry { code, tick, .. } = e {
                            assert!(!matches!(tick, 1 | 15 | 16));
                            flags[usize::from(code - 1)] += 1;
                            native = Some(e);
                        } else {
                            panic!("ungranted effect")
                        }
                    });
                    let mut wire = None;
                    b.dispatch(ExtEvent::decode(&event.encode()).unwrap(), &mut |e| {
                        wire = ExtEffect::decode(&e.encode())
                    });
                    assert_eq!(native, wire);
                }
            });
            assert_eq!(flags, [1, 1, 1]);
            assert_eq!(stats.count_total, 0);
        }
    }
}
