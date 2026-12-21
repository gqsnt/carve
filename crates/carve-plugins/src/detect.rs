//! Deterministic telemetry shared by live competition and proof replay.
//! Review signals have no authority over movement or publication.
use super::{Movement, Physics, Player, trial};

pub const GROUND: u16 = 1;
pub const JUMP: u16 = 2;
pub const TELEPORT: u16 = 4;
pub const WALK: u16 = 8;
pub const PRESSED: u16 = 16;
pub const AIR: u16 = 32;
pub const TURN_KEY: u16 = 64;
/// A direction change accepted by the host's style-specific run statistics.
pub const STRAFE: u16 = 128;
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TelemetrySample {
    pub tick: u32,
    pub dt_ns: u32,
    pub flags: u16,
    pub yaw_delta: f32,
    pub side: f32,
    pub forward: f32,
    pub speed: f32,
    pub after: f32,
    /// Full-input projection limit and available change in u/s on this
    /// movement tick. Zero cap means no dry air movement was performed.
    pub air_cap: f32,
    pub air_step: f32,
}
impl TelemetrySample {
    pub fn has(self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}
pub fn observe(tick: u32, cfg: Physics, player: &Player, m: &Movement) -> TelemetrySample {
    sample(tick, cfg, player, m, &mut [0.; 2])
}

pub fn sample(
    tick: u32,
    cfg: Physics,
    player: &Player,
    m: &Movement,
    previous: &mut [f32; 2],
) -> TelemetrySample {
    let cmd = m.before.style_input(m.input);
    let air = !player.grounded() && player.water_level == 0;
    let walk = player.mode == carve_sim::MoveMode::Walk;
    let cut = m.result.teleported || m.result.reset_view || m.result.block_reset;
    let strafe = !cut && air && walk && trial::strafe_edge(player.style, *previous, cmd);
    *previous = if cut {
        [0.; 2]
    } else {
        [cmd.forward, cmd.side]
    };
    let mut flags = 0;
    for (test, flag) in [
        (player.grounded(), GROUND),
        (m.result.movement.jumped, JUMP),
        (cut, TELEPORT),
        (walk, WALK),
        (strafe, STRAFE),
        (cmd.held(carve_sim::buttons::JUMP), PRESSED),
        (
            cmd.held(carve_sim::buttons::TURN_LEFT) ^ cmd.held(carve_sim::buttons::TURN_RIGHT),
            TURN_KEY,
        ),
        (air, AIR),
    ] {
        if test {
            flags |= flag;
        }
    }
    TelemetrySample {
        tick,
        dt_ns: cfg.rate.interval().as_nanos() as u32,
        flags,
        yaw_delta: (cmd.yaw - m.before.yaw + 180.).rem_euclid(360.) - 180.,
        side: cmd.side,
        forward: cmd.forward,
        speed: m.before.speed(),
        after: player.speed(),
        air_cap: m.result.movement.air_cap,
        air_step: m.result.movement.air_step,
    }
}

/// Unrounded movement facts retained by a prepared input timeline. The
/// movement detector still owns style filtering and edge detection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AirTick {
    pub before: f32,
    pub after: f32,
    pub air_cap: f32,
    pub z: f32,
    flags: u16,
}

impl AirTick {
    const STRAFING: u16 = 1 << 8;

    pub fn from_sample(t: TelemetrySample, player: &Player, movement: &Movement) -> Self {
        let cmd = carve_sim::UserCmd {
            forward: t.forward,
            side: t.side,
            ..Default::default()
        };
        let held = trial::strafe_edge(player.style, [0.; 2], cmd);
        Self {
            before: t.speed,
            after: t.after,
            air_cap: t.air_cap,
            z: if t.has(JUMP) {
                movement.before.position.z
            } else {
                player.position.z
            },
            flags: t.flags | if held { Self::STRAFING } else { 0 },
        }
    }

    pub fn has(self, flag: u16) -> bool {
        self.flags & flag == flag
    }
    pub fn strafing(self) -> bool {
        self.has(Self::STRAFING)
    }
    pub fn air(self) -> bool {
        self.has(AIR | WALK)
    }
}

/// Raw moments before replay frame zero. A Bhop launch can leave the
/// ground many commands before crossing Start. Discarding that prefix
/// loses the first jump and changes every measurement of its flight.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct AirTotals {
    pub speed: f32,
    pub z: f32,
    pub peak: f32,
    pub gain: f64,
    pub cap: f64,
    pub air: u32,
    pub gaining: u32,
    pub strafes: u32,
}

impl AirTotals {
    pub fn launch(speed: f32, z: f32) -> Self {
        Self {
            speed,
            z,
            peak: z,
            ..Default::default()
        }
    }

    pub fn airborne(
        &mut self,
        before: f32,
        after: f32,
        air_cap: f32,
        z: f32,
        strafing: bool,
        strafe: bool,
    ) {
        self.air = self.air.saturating_add(1);
        self.peak = self.peak.max(z);
        self.gain += (f64::from(after) - f64::from(before)).max(0.);
        // The cap limits velocity along the wish direction. Maximum
        // horizontal speed gain comes from adding it perpendicularly.
        let v = f64::from(before);
        let l = f64::from(air_cap);
        self.cap += if l > 0. { v.hypot(l) - v } else { 0. };
        self.gaining = self
            .gaining
            .saturating_add(u32::from(after > before && strafing));
        self.strafes = self.strafes.saturating_add(u32::from(strafe));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SignalKind {
    Cadence,
    Reversals,
    YawSnap,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TelemetrySignal {
    pub kind: SignalKind,
    pub tick: u32,
    pub value: i32,
}
pub trait Detector: Send {
    fn reset(&mut self);
    fn sample(&mut self, t: TelemetrySample, emit: &mut dyn FnMut(TelemetrySignal));
}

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
pub struct AnticheatDetector {
    pattern: Pattern,
    last: [Option<u32>; 3],
}
impl Detector for AnticheatDetector {
    fn reset(&mut self) {
        self.pattern = Pattern::default();
    }
    fn sample(&mut self, t: TelemetrySample, emit: &mut dyn FnMut(TelemetrySignal)) {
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
        let mut flag = |kind: SignalKind, value: i32| {
            let last = &mut self.last[kind as usize];
            if last.is_none_or(|last| {
                u64::from(t.tick.wrapping_sub(last)) * u64::from(t.dt_ns) >= 5_000_000_000
            }) {
                *last = Some(t.tick);
                emit(TelemetrySignal {
                    kind,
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
                    flag(SignalKind::Cadence, span as i32);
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
                flag(SignalKind::Reversals, i32::from(p.flips));
                p.flips = 0;
            }
        }
        p.side = side;
        if adjacent && !t.has(TURN_KEY) && t.yaw_delta.abs() >= 120. {
            flag(SignalKind::YawSnap, libm::roundf(t.yaw_delta * 100.) as i32);
        }
    }
}
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub struct SignalCounts {
    pub samples: u64,
    pub flags: [u32; 3],
}
impl std::fmt::Display for SignalCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "samples={} cadence={} reversals={} yaw_snap={}",
            self.samples, self.flags[0], self.flags[1], self.flags[2]
        )
    }
}

#[derive(Default)]
pub struct Monitor {
    detector: AnticheatDetector,
    pub counts: SignalCounts,
}
impl Monitor {
    pub fn reset(&mut self) {
        self.detector.reset();
    }

    pub fn observe(&mut self, t: TelemetrySample) {
        self.counts.samples += 1;
        self.detector.sample(t, &mut |e| {
            let count = &mut self.counts.flags[e.kind as usize];
            *count = count.saturating_add(1);
        });
    }

    /// Mark externally observed transit events independently of simulation.
    pub fn record(&mut self, tick: u32, cfg: Physics, player: &Player, m: &Movement, cut: bool) {
        let mut t = observe(tick, cfg, player, m);
        if cut {
            t.flags |= TELEPORT;
        }
        self.observe(t);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bhop_flight_efficiency_uses_each_ticks_maximum_speed_gain() {
        for (start, end, expected) in [(260_f32, 353_f32, 88.), (593., 640., 89.)] {
            let mut totals = AirTotals::launch(start, 0.);
            let mut before = start;
            for tick in 1..=72 {
                let fraction = tick as f32 / 72.;
                let after = (start * start + fraction * (end * end - start * start)).sqrt();
                totals.airborne(before, after, 30., 0., true, false);
                before = after;
            }
            assert_eq!(totals.air, 72);
            assert_eq!(totals.gain, f64::from(end - start));
            assert_eq!((100. * totals.gain / totals.cap).round(), expected);
            let cap = totals.cap;
            for limit in [0., -1.] {
                totals.airborne(end, end, limit, 0., false, false);
            }
            assert_eq!(totals.cap, cap);
        }
    }

    #[test]
    fn turn_keys_exempt_yaw_only() {
        let mut detector = AnticheatDetector::default();
        let mut signals = [(SignalKind::Cadence, 0); 2];
        let mut len = 0;
        for tick in 1..=12 {
            let t = TelemetrySample {
                tick,
                flags: WALK | AIR | if tick < 12 { TURN_KEY } else { 0 },
                dt_ns: 10_000_000,
                yaw_delta: 140.,
                side: if tick % 2 == 0 { 400. } else { -400. },
                ..Default::default()
            };
            detector.sample(t, &mut |e| {
                signals[len] = (e.kind, e.tick);
                len += 1;
            });
        }
        assert_eq!(
            signals,
            [(SignalKind::Reversals, 7), (SignalKind::YawSnap, 12)]
        );
    }
    #[test]
    fn signals_are_byte_identical_allocation_free_and_log_only() {
        for dt_ns in [15_000_000, 10_000_000, 7_812_500] {
            let mut a = AnticheatDetector::default();
            let mut b = AnticheatDetector::default();
            let mut monitor = Monitor::default();
            let mut flags = [0; 3];
            let stats = allocation_counter::measure(|| {
                for tick in 1..=200 {
                    let event = TelemetrySample {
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
                    };
                    let mut native = None;
                    a.sample(event, &mut |e| {
                        assert!(!matches!(e.tick, 1 | 15 | 16));
                        flags[e.kind as usize] += 1;
                        native = Some(e);
                    });
                    let bytes = |e: TelemetrySignal| {
                        (e.kind as u8, e.tick.to_le_bytes(), e.value.to_le_bytes())
                    };
                    let mut second = None;
                    b.sample(event, &mut |e| second = Some(bytes(e)));
                    monitor.observe(event);
                    assert_eq!(native.map(bytes), second);
                }
            });
            assert_eq!(flags, [1, 1, 1]);
            assert_eq!(
                monitor.counts,
                SignalCounts {
                    samples: 200,
                    flags
                }
            );
            assert_eq!(
                monitor.counts.to_string(),
                "samples=200 cadence=1 reversals=1 yaw_snap=1"
            );
            assert_eq!(stats.count_total, 0);
        }
    }
}

#[cfg(all(test, feature = "experimental-extensions"))]
#[test]
fn shared_signal_masks_match_abi_v4() {
    use carve_ext_abi as abi;
    assert_eq!(abi::VERSION, 4);
    assert_eq!(
        [GROUND, JUMP, TELEPORT, WALK, PRESSED, AIR, TURN_KEY, STRAFE],
        [
            abi::GROUND,
            abi::JUMP,
            abi::TELEPORT,
            abi::WALK,
            abi::PRESSED,
            abi::AIR,
            abi::TURN_KEY,
            abi::STRAFE
        ],
    );
}
