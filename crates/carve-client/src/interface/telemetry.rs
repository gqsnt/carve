//! Tick-locked measurements belong to the game. Interpolated presentation
//! belongs to the interface. A catch-up frame can contain several ticks.
pub(crate) const HUD_CADENCE_MS: u16 = 50;
mod cadence;
use cadence::{HudCadence, Sample};
use carve_net::View;

const WINDOW: usize = 256;

/// One bounded window per signal. Input events can be much sparser than frames.
#[derive(Default)]
struct Window {
    values: arrayvec::ArrayVec<u32, WINDOW>,
    cursor: usize,
}
impl Window {
    fn push(&mut self, sample: Duration) {
        let us = sample.as_micros().min(u128::from(u32::MAX)) as u32;
        if self.values.is_full() {
            self.values[self.cursor] = us;
            self.cursor = (self.cursor + 1) % WINDOW;
        } else {
            self.values.push(us);
        }
    }
    fn p99_ms(&self) -> f32 {
        if self.values.is_empty() {
            return 0.;
        }
        let mut samples = self.values.clone();
        let rank = (samples.len() * 99).div_ceil(100) - 1;
        *samples.select_nth_unstable(rank).1 as f32 * 0.001
    }
}
#[derive(Default)]
pub(crate) struct Latency {
    frame: Window,
    input: Window,
    acquire: Window,
    last_event: Option<std::time::Instant>,
}
impl Latency {
    pub fn input(&mut self, now: std::time::Instant) {
        self.last_event = Some(now);
    }
    pub fn prepare(&mut self, now: std::time::Instant, wait: Duration) {
        if let Some(at) = self.last_event.take() {
            self.input.push(now.saturating_duration_since(at));
        }
        self.acquire.push(wait);
    }
    pub fn presented(&mut self, elapsed: Duration) {
        self.frame.push(elapsed);
    }
    pub fn percentiles(&self) -> [f32; 3] {
        [
            self.frame.p99_ms(),
            self.input.p99_ms(),
            self.acquire.p99_ms(),
        ]
    }
}

#[derive(Default)]
pub(crate) struct Diagnostics {
    pub revision: u64,
    pub ticks: u64,
    pub stalls: u64,
    pub draws: usize,
    pub fps: f32,
    pub network: Option<(carve_net::NetworkStats, Duration)>,
    pub p99_ms: [f32; 3],
    pub catch_up: u64,
    pub correction_units: f32,
    pub camera_cuts: u64,
}
use carve_sim::{Physics, Weapon, game::Step};
use std::time::Duration;

#[derive(Default, Copy, Clone)]
struct Point {
    ns: u64,
    speed: f32,
}

#[derive(Default)]
struct Acceleration {
    // At 128 Hz seven intervals span 54.6875 ms. Retain both endpoints.
    samples: [Point; 8],
    head: usize,
    since: u64,
    sign: i8,
    target: f32,
}
impl Acceleration {
    fn append(&mut self, now: Point, thresholds: [f32; 3]) {
        self.samples[self.head] = now;
        self.head = (self.head + 1) % self.samples.len();
        let Some(at) = now.ns.checked_sub(50_000_000) else {
            return;
        };
        let mut next = now;
        for offset in 2..=self.samples.len() {
            let prev = self.samples[(self.head + self.samples.len() - offset) % self.samples.len()];
            if prev.ns <= at {
                let t = (at - prev.ns) as f32 / (next.ns - prev.ns) as f32;
                let before = prev.speed + (next.speed - prev.speed) * t;
                self.classify(now.speed - before, now.ns, thresholds);
                break;
            }
            next = prev;
        }
    }

    fn classify(&mut self, dv: f32, ns: u64, [enter, exit, full]: [f32; 3]) {
        if self.sign != 0 && dv * f32::from(self.sign) <= exit && ns - self.since >= 60_000_000 {
            self.sign = 0;
        }
        if self.sign == 0 && dv.abs() >= enter {
            self.sign = if dv < 0. { -1 } else { 1 };
            self.since = ns;
        }
        // A reversal within the dwell cannot amplify the old direction.
        let signed = dv * f32::from(self.sign);
        self.target =
            f32::from(self.sign) * (0.35 + 0.5 * smooth((signed - enter) / (full - enter)));
    }
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Prespeed {
    #[default]
    Normal,
    Warning,
    Over,
}
impl Prespeed {
    fn update(&mut self, vh: f32, limit: Option<f32>) {
        use Prespeed::*;
        *self = match limit {
            Some(m) if vh > m || (*self == Over && vh >= m * 0.98) => Over,
            Some(m) if vh >= m * 0.90 || (*self != Normal && vh >= m * 0.87) => Warning,
            _ => Normal,
        };
    }
}

#[derive(Default)]
pub(crate) struct Motion {
    pub vh: i32,
    pub vz: i32,
    pub show_vz: bool,
    pub capped: bool,
    pub prespeed: Prespeed,
    pub accel: [f32; 3],
    pub indicators: super::spectator::Indicators,
    pub cadence: HudCadence,
    serial: u32,
    acceleration: Acceleration,
    ns: u64,
    quiet: u64,
    ground: u64,
}
impl Motion {
    pub fn new(v: &View, cfg: &Physics) -> Self {
        let mut motion = Self {
            accel: crate::config::HudOptions::default().accel,
            ..Default::default()
        };
        motion.cut(v, cfg);
        motion
    }
    pub fn cut(&mut self, v: &View, cfg: &Physics) {
        let revision = self.cadence.revision;
        let paused = self.cadence.paused;
        *self = Self {
            serial: self.serial.wrapping_add(1),
            accel: self.accel,
            ..Default::default()
        };
        self.cadence.revision = revision;
        self.cadence.paused = paused;
        if v.hud.watching.is_some() {
            self.indicators.observe(v, cfg.rate);
            self.snap(v);
            return;
        }
        self.indicators.start(v.player.yaw);
        self.snap(v);
        self.capped = v.player.velocity.z.abs() >= cfg.max_velocity * 0.95;
        self.show_vz = !v.player.grounded() && v.player.velocity.z.abs() >= 120.;
        self.acceleration.append(
            Point {
                ns: 0,
                speed: vh(v),
            },
            self.accel,
        );
    }
    pub fn watch(&mut self, v: &View, cfg: &Physics) {
        // Repeated predictions and redraws of the same authoritative pose
        // must never advance the spectator clock.
        let ticks = self.cadence.ticks_since(v);
        let dt = u64::from(ticks) * u64::from(cfg.rate.interval().subsec_nanos());
        self.indicators.observe(v, cfg.rate);
        let discontinuity = self.show_vz != self.indicators.vertical.is_some();
        self.sample(v, dt, discontinuity);
    }

    pub fn snap(&mut self, v: &View) {
        self.sample(v, 0, true);
    }

    pub fn authority(&mut self, v: &View) {
        self.sample(v, 0, false);
    }

    pub fn pause(&mut self, v: &View, paused: bool) {
        if paused != self.cadence.paused {
            self.cadence.paused = paused;
            self.snap(v);
        }
    }

    fn sample(&mut self, v: &View, dt: u64, force: bool) {
        let sample = self.cadence.observe(v, dt, force);
        if sample == Sample::Wait {
            return;
        }
        let speed = vh(v);
        if v.hud.watching.is_some() {
            self.vh = speed.round() as i32;
            self.show_vz = self.indicators.vertical.is_some();
            self.vz = self.indicators.vertical.unwrap_or(0);
            self.capped = false;
        } else {
            // Suppress sub-digit jitter, but never filter a transition.
            if sample == Sample::Snap || (speed - self.vh as f32).abs() >= 0.75 {
                self.vh = speed.round() as i32;
            }
            if sample == Sample::Snap || (v.player.velocity.z - self.vz as f32).abs() >= 7.5 {
                self.vz = vertical(v);
            }
        }
    }

    pub fn tick(&mut self, v: &View, step: &Step, cfg: &Physics, limit: Option<f32>) {
        if v.hud.watching.is_some() {
            self.watch(v, cfg);
            return;
        }
        let held = v.player.old_buttons
            | if step.movement.jumped {
                carve_sim::buttons::JUMP
            } else {
                0
            };
        self.indicators.tick(v.player.yaw, held, cfg.rate);
        let dt = u64::from(cfg.rate.interval().subsec_nanos());
        self.ns += dt;
        let speed = vh(v);
        self.acceleration
            .append(Point { ns: self.ns, speed }, self.accel);
        self.prespeed.update(speed, limit);
        self.sample(v, dt, false);
        if step.movement.jumped {
            self.vh = speed.round() as i32;
            self.vz = vertical(v);
        }

        let z = v.player.velocity.z.abs();
        let grounded = v.player.grounded() && !step.movement.ramp_touch;
        self.capped = z >= cfg.max_velocity * if self.capped { 0.92 } else { 0.95 };
        self.quiet = if z < 60. { self.quiet + dt } else { 0 };
        self.ground = if grounded { self.ground + dt } else { 0 };
        if self.quiet >= 250_000_000 || self.ground >= 100_000_000 {
            self.show_vz = false;
        } else if !grounded && z >= 120. && !self.show_vz {
            self.show_vz = true;
        }
    }
}

fn vh(v: &View) -> f32 {
    v.hud
        .watching
        .map_or_else(|| v.player.speed(), |w| w.speed as f32 * 0.01)
}
fn vertical(v: &View) -> i32 {
    ((v.player.velocity.z * 0.1).round() * 10.) as i32
}
fn smooth(v: f32) -> f32 {
    let v = v.clamp(0., 1.);
    v * v * (3. - 2. * v)
}

#[derive(Default)]
struct Fade(f32);
impl Fade {
    fn update(&mut self, dt: Duration, on: bool, enter: u32, exit: u32) {
        let ms = dt.as_secs_f32() * 1000.;
        let change = if on {
            ms / enter as f32
        } else {
            -ms / exit as f32
        };
        self.0 = (self.0 + change).clamp(0., 1.);
    }
    fn value(&self) -> f32 {
        smooth(self.0)
    }
}

#[derive(Default)]
pub(crate) struct Flow {
    cut: Option<u32>,
    pub tint: f32,
    peek: Fade,
    vertical: Fade,
    active: Weapon,
    flash: Duration,
}
impl Flow {
    pub fn peek(&self) -> f32 {
        self.peek.value()
    }
    pub fn vertical(&self) -> f32 {
        self.vertical.value()
    }
    pub fn weapon(&self) -> f32 {
        smooth(self.flash.as_secs_f32() / 0.3)
    }
    pub fn update(&mut self, motion: &Motion, v: &View, peek: bool, dt: Duration) {
        let active = v
            .hud
            .watching
            .map_or(v.player.equipment.active, |w| w.weapon);
        if self.cut.is_none() {
            self.peek.0 = if peek { 1. } else { 0. };
        }
        if self.cut != Some(motion.serial) {
            self.cut = Some(motion.serial);
            self.tint = 0.;
            self.vertical.0 = 0.;
            self.active = active;
            self.flash = Duration::ZERO;
        }
        self.tint +=
            (motion.acceleration.target - self.tint) * (1. - (-dt.as_secs_f32() / 0.06).exp());
        self.peek.update(dt, peek, 90, 120);
        self.vertical.update(dt, motion.show_vz, 120, 120);
        self.flash = if self.active != active {
            self.active = active;
            Duration::from_millis(1500)
        } else {
            self.flash.saturating_sub(dt)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::Interface;
    use carve_sim::{TickRate, game::Phase};

    fn close(actual: f32, want: f32) {
        assert!((actual - want).abs() < 0.00001, "{actual} vs {want}");
    }

    #[test]
    fn digits_stay_tick_locked_between_snaps() {
        for (rate, k) in TickRate::ALL.into_iter().zip([4, 5, 7]) {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = View::default();
            v.player.velocity.x = 1599.6;
            v.player.velocity.z = -420.;
            let mut m = Motion::new(&v, &cfg);
            let mut step = Step::default();
            for i in 0..(6_000_000_000_u64 / u64::from(rate.interval().subsec_nanos())) {
                v.player.velocity.x = if i % 2 == 0 { 1600.4 } else { 1599.6 };
                v.player.velocity.z = if i % 2 == 0 { -427.49 } else { -412.51 };
                m.tick(&v, &step, &cfg, None);
                assert_eq!((m.vh, m.vz), (1600, -420));
            }
            v.player.velocity.x = 1600.75;
            v.player.velocity.z = -427.5;
            for _ in 1..k {
                m.tick(&v, &step, &cfg, None);
                assert_eq!((m.vh, m.vz), (1600, -420));
            }
            m.tick(&v, &step, &cfg, None);
            assert_eq!((m.vh, m.vz), (1601, -430));
            v.player.velocity.x = 1957.;
            step.movement.jumped = true;
            m.tick(&v, &step, &cfg, None);
            assert_eq!(m.vh, 1957);
            v.player.velocity.x = 1316.;
            v.hud.phase = Phase::Running;
            step.movement.jumped = false;
            m.tick(&v, &step, &cfg, None);
            assert_eq!(m.vh, 1316);
            v.player.velocity.x = 30.;
            m.cut(&v, &cfg);
            assert_eq!((m.vh, m.acceleration.target), (30, 0.));
        }
    }

    #[test]
    fn dv50_interpolates_at_all_rates_and_schmitt_holds_for_60ms() {
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = View::default();
            let mut m = Motion::new(&v, &cfg);
            for i in 1..=200 {
                v.player.velocity.x = i as f32 * cfg.rate.dt() * 380.;
                m.tick(&v, &Step::default(), &cfg, None);
                let want = if m.ns < 50_000_000 { 0. } else { 0.6 };
                close(m.acceleration.target, want);
            }
        }
        let bands = [8., 3., 30.];
        for sign in [1., -1.] {
            let mut a = Acceleration::default();
            a.classify(sign * 7.99, 0, bands);
            close(a.target, 0.);
            a.classify(sign * 8., 0, bands);
            close(a.target, sign * 0.35);
            a.classify(sign * 30., 1, bands);
            close(a.target, sign * 0.85);
            a.classify(0., 59_999_999, bands);
            close(a.target, sign * 0.35);
            a.classify(sign * 3.01, 60_000_000, bands);
            close(a.target, sign * 0.35);
            a.classify(sign * 3., 60_000_001, bands);
            close(a.target, 0.);
        }
    }

    #[test]
    fn horizontal_tint_eases_at_render_rate_and_resets_on_camera_cuts() {
        for hz in [60., 144., 360., 540.] {
            let mut ui = Interface::default();
            let v = View::default();
            let mut m = Motion::new(&v, &Physics::SURF);
            let dt = Duration::from_secs_f32(1. / hz);
            let frame = |ui: &mut Interface, m: &Motion| ui.flow.update(m, &v, false, dt);
            frame(&mut ui, &m);
            assert_eq!(ui.speed_tint(), 0.);
            m.acceleration.classify(30., 0, m.accel);
            for i in 1..=hz as u32 {
                frame(&mut ui, &m);
                close(
                    ui.speed_tint(),
                    0.85 * (1. - (-(i as f32) * dt.as_secs_f32() / 0.06).exp()),
                );
            }
            let positive = ui.speed_tint();
            m.acceleration.classify(-40., 1_000_000_000, m.accel);
            frame(&mut ui, &m);
            assert!((0. ..positive).contains(&ui.speed_tint()));
            for _ in 0..(hz * 0.08) as u32 {
                frame(&mut ui, &m);
            }
            assert!(ui.speed_tint() < 0.);
            ui.mode_hud.speed_delta_color = false;
            assert_eq!(ui.speed_tint(), 0.);
            ui.mode_hud.speed_delta_color = true;
            m.cut(&v, &Physics::SURF);
            frame(&mut ui, &m);
            assert_eq!(ui.speed_tint(), 0.);
        }
    }

    #[test]
    fn vertical_thresholds_count_surf_ramps_as_air() {
        let cfg = Physics {
            rate: TickRate::Hundred,
            max_velocity: 1000.,
            ..Physics::SURF
        };
        let mut v = View::default();
        v.player.ground = Some(0);
        let mut m = Motion::new(&v, &cfg);
        let mut run = |m: &mut Motion, n, z, ramp| {
            v.player.velocity.z = z;
            let mut step = Step::default();
            step.movement.ramp_touch = ramp;
            for _ in 0..n {
                m.tick(&v, &step, &cfg, None);
            }
        };
        run(&mut m, 1, 119.99, true);
        assert!(!m.show_vz);
        run(&mut m, 1, -120., true);
        assert!(m.show_vz);
        run(&mut m, 50, 60., true);
        assert!(m.show_vz);
        run(&mut m, 24, 59.9, true);
        assert!(m.show_vz);
        run(&mut m, 1, 60., true);
        run(&mut m, 24, 59.9, true);
        assert!(m.show_vz);
        run(&mut m, 1, 59.9, true);
        assert!(!m.show_vz);
        run(&mut m, 1, 950., true);
        assert!(m.show_vz && m.capped);
        run(&mut m, 1, -920., true);
        assert!(m.capped);
        run(&mut m, 1, -919., true);
        assert!(!m.capped);
        run(&mut m, 9, 0., false);
        assert!(m.show_vz);
        run(&mut m, 1, 0., false);
        assert!(!m.show_vz);
        // A cut starts a new hysteresis interval at the map's own cap.
        v.player.ground = None;
        v.player.velocity.z = -950.;
        m.cut(&v, &cfg);
        assert!(m.capped && m.show_vz && m.vz == -950);
        v.player.velocity.z = 949.;
        m.cut(&v, &cfg);
        assert!(!m.capped && m.show_vz);
        let mut p = Prespeed::Normal;
        use Prespeed::*;
        for (speed, expected) in [
            (899., Normal),
            (900., Warning),
            (870., Warning),
            (869., Normal),
            (1000., Warning),
            (1001., Over),
            (980., Over),
            (979., Warning),
        ] {
            p.update(speed, Some(1000.));
            assert_eq!(p, expected);
        }
    }

    #[test]
    fn peek_weapon_and_vertical_emphasis_are_frame_timed() {
        let mut v = View::default();
        v.player.ground = None;
        v.player.velocity.z = 400.;
        let m = Motion::new(&v, &Physics::SURF);
        let mut f = Flow::default();
        let tick =
            |f: &mut Flow, v: &View, peek, ms| f.update(&m, v, peek, Duration::from_millis(ms));
        tick(&mut f, &v, false, 0);
        close(f.peek(), 0.);
        close(f.vertical(), 0.);
        tick(&mut f, &v, false, 60);
        close(f.vertical(), 0.5);
        tick(&mut f, &v, false, 60);
        close(f.vertical(), 1.);
        tick(&mut f, &v, true, 45);
        close(f.peek(), 0.5);
        tick(&mut f, &v, true, 45);
        close(f.peek(), 1.);
        tick(&mut f, &v, false, 120);
        close(f.peek(), 0.);
        v.player.equipment.active = Weapon::Scout;
        tick(&mut f, &v, false, 1);
        close(f.weapon(), 1.);
        tick(&mut f, &v, false, 1200);
        close(f.weapon(), 1.);
        tick(&mut f, &v, false, 150);
        close(f.weapon(), 0.5);
        tick(&mut f, &v, false, 150);
        close(f.weapon(), 0.);
    }
}

#[test]
fn latency_ring_is_bounded_and_allocation_free() {
    let mut latency = Latency::default();
    let now = std::time::Instant::now();
    let allocations = allocation_counter::measure(|| {
        for i in 1..=512 {
            let d = Duration::from_millis(i);
            latency.input(now);
            latency.prepare(now + d, d);
            latency.presented(d);
        }
        for p in latency.percentiles() {
            assert!((p - 510.).abs() < 0.001);
        }
    });
    assert_eq!(allocations.count_total, 0);
    assert_eq!(latency.input.values.len(), WINDOW);
}
