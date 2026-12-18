//! Tick-locked measurements belong to the game. Interpolated presentation
//! belongs to the interface. A catch-up frame can contain several ticks.
use crate::config::Cadence;
use carve_ext_abi::JumpStats;
use carve_net::{HudSlot, View};
use carve_sim::{
    Physics, Weapon,
    game::{Phase, Step},
};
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
    pub spectator: super::spectator::Spectator,
    phase: Phase,
    serial: u32,
    gate: u32,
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
        *self = Self {
            serial: self.serial.wrapping_add(1),
            accel: self.accel,
            ..Default::default()
        };
        if v.hud.watching.is_some() {
            self.watch(v, cfg);
            return;
        }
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
        self.spectator.observe(v, cfg.rate);
        self.phase = v.hud.phase;
        self.vh = vh(v).round() as i32;
        self.show_vz = self.spectator.vertical.is_some();
        self.vz = self.spectator.vertical.unwrap_or(0);
        self.capped = false;
    }
    pub fn snap(&mut self, v: &View) {
        self.phase = v.hud.phase;
        self.vh = vh(v).round() as i32;
        self.vz = vertical(v);
        self.gate = 0;
    }
    pub fn tick(&mut self, v: &View, step: &Step, cfg: &Physics, limit: Option<f32>) {
        if v.hud.watching.is_some() {
            self.watch(v, cfg);
            return;
        }
        let dt = u64::from(cfg.rate.interval().subsec_nanos());
        self.ns += dt;
        let speed = vh(v);
        self.acceleration
            .append(Point { ns: self.ns, speed }, self.accel);
        self.prespeed.update(speed, limit);
        self.gate += 1;
        if self.phase != v.hud.phase || step.movement.jumped {
            self.snap(v);
        } else if self.gate >= cfg.rate.ticks(1. / 15.) {
            self.gate = 0;
            if (speed - self.vh as f32).abs() >= 0.75 {
                self.vh = speed.round() as i32;
            }
            if (v.player.velocity.z - self.vz as f32).abs() >= 7.5 {
                self.vz = vertical(v);
            }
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
            self.vz = vertical(v);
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

#[derive(Default, Copy, Clone)]
pub(crate) struct Jump {
    pub n: i32,
    pub speed: i32,
    pub delta: i32,
    pub stats: JumpStats,
}

#[derive(Default)]
pub(crate) struct History {
    pub jumps: [Jump; 6],
    last: i32,
    linger: Duration,
    age: Duration,
}
impl History {
    pub fn row_blend(&self) -> f32 {
        smooth(self.age.as_secs_f32() / 0.18)
    }
    pub fn opacity(&self) -> f32 {
        if self.last > 0 {
            1.
        } else {
            smooth(self.linger.as_secs_f32() / 0.5)
        }
    }
    fn update(&mut self, v: &View, cadence: Cadence, dt: Duration) {
        self.age = self.age.saturating_add(dt);
        let [n, speed, delta] = v.widgets.get(HudSlot::SSJ);
        if n == 0 && self.last > 0 {
            self.linger = Duration::from_millis(6500);
        } else if n == 0 {
            self.linger = self.linger.saturating_sub(dt);
        } else if n != self.last {
            if n < self.last || self.last == 0 {
                self.jumps.fill(Jump::default());
            }
            if cadence.accepts(n) {
                self.age = Duration::ZERO;
                self.jumps.rotate_right(1);
                self.jumps[0] = Jump {
                    n,
                    speed,
                    delta,
                    stats: v.widgets.1,
                };
            }
        }
        self.last = n;
    }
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
    pub ssj: History,
    context: Fade,
    course: super::context::Context,
    peek: Fade,
    vertical: Fade,
    active: Weapon,
    flash: Duration,
}
impl Flow {
    pub fn surface(&self) -> super::ContextSurface {
        self.course.surface
    }
    pub fn result(&self) -> super::ResultKind {
        self.course.result
    }
    pub fn launch_speed(&self) -> Option<i32> {
        self.course.launch_speed
    }
    pub fn context(&self) -> f32 {
        self.context.value().max(self.peek())
    }
    pub fn peek(&self) -> f32 {
        self.peek.value()
    }
    pub fn vertical(&self) -> f32 {
        self.vertical.value()
    }
    pub fn weapon(&self) -> f32 {
        smooth(self.flash.as_secs_f32() / 0.3)
    }
    pub fn update(
        &mut self,
        motion: &Motion,
        v: &View,
        peek: bool,
        cadence: Cadence,
        dt: Duration,
    ) {
        let active = v
            .hud
            .watching
            .map_or(v.player.equipment.active, |w| w.weapon);
        let card = matches!(
            v.hud.phase,
            Phase::Ready | Phase::Finished | Phase::Practice | Phase::Idle
        );
        if self.cut.is_none() {
            self.context.0 = if card { 1. } else { 0. };
        }
        if self.cut != Some(motion.serial) {
            self.cut = Some(motion.serial);
            self.tint = 0.;
            self.vertical.0 = 0.;
            self.ssj = History::default();
            self.active = active;
            self.flash = Duration::ZERO;
        }
        self.tint +=
            (motion.acceleration.target - self.tint) * (1. - (-dt.as_secs_f32() / 0.06).exp());
        self.context.update(dt, card, 160, 200);
        self.peek.update(dt, peek, 90, 120);
        self.course.update(
            v,
            dt,
            peek || self.peek() > 0.,
            self.context.value() > 0.,
            motion.vh,
        );
        self.vertical.update(dt, motion.show_vz, 120, 120);
        self.flash = if self.active != active {
            self.active = active;
            Duration::from_millis(1500)
        } else {
            self.flash.saturating_sub(dt)
        };
        self.ssj.update(v, cadence, dt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::Interface;
    use carve_sim::TickRate;

    fn close(actual: f32, want: f32) {
        assert!((actual - want).abs() < 0.00001, "{actual} vs {want}");
    }

    #[test]
    fn digits_stay_tick_locked_between_snaps() {
        for (rate, k) in TickRate::ALL.into_iter().zip([4, 7, 9]) {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut v = View::default();
            v.player.velocity.x = 1599.6;
            v.player.velocity.z = -420.;
            let mut m = Motion::new(&v, &cfg);
            let mut step = Step::default();
            for i in 0..(60 * k) {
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
            let frame =
                |ui: &mut Interface, m: &Motion| ui.flow.update(m, &v, false, Cadence::Every, dt);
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
    fn context_peek_weapon_and_history_are_frame_timed() {
        let mut v = View::default();
        let m = Motion::new(&v, &Physics::SURF);
        let mut f = Flow::default();
        let tick = |f: &mut Flow, v: &View, peek, ms| {
            f.update(&m, v, peek, Cadence::Sixth, Duration::from_millis(ms))
        };
        tick(&mut f, &v, false, 0);
        close(f.context(), 1.);
        v.hud.phase = Phase::Running;
        tick(&mut f, &v, false, 100);
        close(f.context(), 0.5);
        tick(&mut f, &v, false, 100);
        close(f.context(), 0.);
        tick(&mut f, &v, true, 45);
        close(f.peek(), 0.5);
        tick(&mut f, &v, true, 45);
        close(f.context(), 1.);
        tick(&mut f, &v, false, 120);
        close(f.context(), 0.);
        v.hud.phase = Phase::Practice;
        tick(&mut f, &v, false, 80);
        close(f.context(), 0.5);
        tick(&mut f, &v, false, 80);
        close(f.context(), 1.);
        v.player.equipment.active = Weapon::Scout;
        tick(&mut f, &v, false, 1);
        close(f.weapon(), 1.);
        tick(&mut f, &v, false, 1200);
        close(f.weapon(), 1.);
        tick(&mut f, &v, false, 150);
        close(f.weapon(), 0.5);
        tick(&mut f, &v, false, 150);
        close(f.weapon(), 0.);
        for n in 1..=17 {
            v.widgets.set(HudSlot::SSJ, [n, 0, 0]);
            tick(&mut f, &v, false, 15);
        }
        assert_eq!(f.ssj.jumps.map(|j| j.n), [12, 6, 5, 4, 3, 2]);
        v.widgets.set(HudSlot::SSJ, [0; 3]);
        tick(&mut f, &v, false, 15);
        tick(&mut f, &v, false, 6000);
        close(f.ssj.opacity(), 1.);
        tick(&mut f, &v, false, 250);
        close(f.ssj.opacity(), 0.5);
        tick(&mut f, &v, false, 250);
        close(f.ssj.opacity(), 0.);
    }
}
