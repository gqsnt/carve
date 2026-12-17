mod duck;
mod slide;
mod specials;

use crate::{Bounds, MoveMode, Physics, Player, Style, UserCmd, Vec3, buttons::*};
use carve_bsp::collision::{Collision, EPSILON, PLAYER_SOLID, Trace};

/// A map view can filter disabled submodels without mutating static geometry.
pub trait TraceWorld {
    fn trace(&self, from: Vec3, to: Vec3, hull: Bounds, mask: u32) -> Trace;
    fn contents(&self, point: Vec3, mask: u32) -> u32;
    fn block(&self, _entity: u32) -> bool {
        false
    }
}

impl TraceWorld for Collision {
    #[inline]
    fn trace(&self, from: Vec3, to: Vec3, hull: Bounds, mask: u32) -> Trace {
        self.trace(from, to, hull, mask)
    }
    #[inline]
    fn contents(&self, point: Vec3, mask: u32) -> u32 {
        self.point_contents(point, mask)
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Impact {
    /// Brush entity of the first non-world contact on the selected slide.
    /// Zero if no submodel was hit.
    pub entity: u32,
    pub speed_sq: f32,
    pub normal: Vec3,
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct MoveResult {
    /// One actual attack after cooldown, independent of whether it hit.
    pub attack: crate::Weapon,
    /// Full-input air acceleration limits before collision. Read-only
    /// telemetry, independent of how much input was actually supplied.
    pub air_cap: f32,
    pub air_step: f32,
    pub impact: Impact,
    /// TryPlayerMove registers a touch on both StepMove attempts, even
    /// if the alternate path is later discarded. Used by touch doors.
    pub step_contact: u32,
    pub jumped: bool,
    pub landed: bool,
    pub ramp_touch: bool,
    #[cfg(test)]
    pub(crate) crease: bool,
    /// Descent on an airborne approach that reached the two-unit ground
    /// probe without a slide impact. Includes the second gravity half.
    pub probe_velocity_z: f32,
    /// Air movement before contact response, with both gravity halves.
    /// A preserving teleport on a block can precede its wall/ground clip.
    pub approach: Option<Vec3>,
    pub ramp_retries: u8,
    pub step_height: f32,
    pub blocked: bool,
}

pub fn clip_velocity(input: Vec3, normal: Vec3, overbounce: f32) -> Vec3 {
    let v = input - normal * (input.dot(normal) * overbounce);
    let inward = v.dot(normal);
    if inward < 0. { v - normal * inward } else { v }
}

// Keep the SDK epsilon and product order. The reciprocal is taken
// after a rounded square root, independent of CPU estimate tables.
impl Physics {
    #[inline]
    fn normalize(&self, v: Vec3) -> (Vec3, f32) {
        let square = v.length_squared() + 1.0e-10;
        let inverse = match self.arithmetic {
            crate::Arithmetic::Portable => square.sqrt().recip(),
            #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
            crate::Arithmetic::IntelFixture => {
                use safe_arch::{reciprocal_sqrt_m128_s, set_m128_s};
                let r = reciprocal_sqrt_m128_s(set_m128_s(square)).to_array()[0];
                r * ((3.0 - (r * r) * square) * 0.5)
            }
        };
        (v * inverse, square * inverse)
    }
}

/// Plane response is independent of crouch dimensions when comparing
/// branch-neutral movement against the game-specific hull overrides.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SlideRule {
    Shared,
    Css,
}

struct Movement<'a, W> {
    world: &'a W,
    cfg: &'a Physics,
    p: &'a mut Player,
    cmd: UserCmd,
    speed: f32,
    dt: f32,
    forward: Vec3,
    right: Vec3,
    out: MoveResult,
    response: SlideRule,
    allow_auto: bool,
}

impl SlideRule {
    fn for_profile(cfg: &Physics) -> Self {
        match cfg.body {
            crate::Body::Standard => Self::Shared,
            crate::Body::Css => Self::Css,
        }
    }
}

/// One command on one fixed tick. The server and the client predictor call
/// this exact function, including duck timers and prior-button semantics.
pub fn move_player<W: TraceWorld>(
    world: &W,
    cfg: &Physics,
    p: &mut Player,
    cmd: UserCmd,
) -> MoveResult {
    move_in_zone(world, cfg, p, cmd, 1., true)
}

/// Test the same movement with an explicit slide response. Gameplay and
/// prediction always select the matching rule through [move_player].
pub fn move_with_slide_rule<W: TraceWorld>(
    world: &W,
    cfg: &Physics,
    p: &mut Player,
    cmd: UserCmd,
    response: SlideRule,
) -> MoveResult {
    integrate(world, cfg, p, cmd, 1., true, response)
}

/// Map time is fixed. A player_speedmod changes only the frame time
/// passed to ProcessMovement, never the game or entity I/O clock.
pub(crate) fn move_in_zone<W: TraceWorld>(
    world: &W,
    cfg: &Physics,
    p: &mut Player,
    cmd: UserCmd,
    scale: f32,
    allow_auto: bool,
) -> MoveResult {
    integrate(
        world,
        cfg,
        p,
        cmd,
        scale,
        allow_auto,
        SlideRule::for_profile(cfg),
    )
}

/// Test actual operations, including the input side of flush-to-zero.
/// Read no control registers and leave the caller's FP state untouched.
pub fn check_environment() -> anyhow::Result<()> {
    use std::hint::black_box;
    let min = black_box(f32::MIN_POSITIVE);
    let half = black_box(f32::from_bits(0x0040_0000));
    anyhow::ensure!(
        (min * black_box(0.5)).to_bits() == half.to_bits(),
        "FP environment flushes subnormal results (FTZ)"
    );
    anyhow::ensure!(
        (half * black_box(2.0)).to_bits() == min.to_bits(),
        "FP environment discards subnormal inputs (DAZ)"
    );
    // Both ties are necessary. Rounding up fails on the even low bit,
    // truncation or rounding down fails on the odd low bit.
    let midpoint = black_box(f32::EPSILON * 0.5);
    anyhow::ensure!(
        (black_box(1.0) + midpoint).to_bits() == 1.0f32.to_bits()
            && (black_box(1.0 + f32::EPSILON) + midpoint).to_bits() == 1.0f32.to_bits() + 2,
        "FP environment requires round-to-nearest-even"
    );
    Ok(())
}

fn integrate<W: TraceWorld>(
    world: &W,
    cfg: &Physics,
    p: &mut Player,
    mut cmd: UserCmd,
    scale: f32,
    allow_auto: bool,
    response: SlideRule,
) -> MoveResult {
    #[cfg(debug_assertions)]
    debug_assert!(check_environment().is_ok());
    if !cmd.valid() {
        cmd = p.look();
    }
    let grounded = p.grounded();
    cmd = p.style_input(cmd);
    let scroll;
    let cfg = if p.style == Style::Scroll {
        scroll = Physics {
            run_speed: 250.,
            air_accel: 100.,
            autobhop: false,
            jump_align: false,
            ..*cfg
        };
        &scroll
    } else {
        cfg
    };
    p.pitch = cmd.pitch;
    p.yaw = cmd.yaw;
    let (run_speed, attack) = if cfg.revision == crate::SimRevision::V2 {
        let attack = p.equipment.update(cmd, cfg.rate);
        let speed = p
            .equipment
            .active
            .speed(cfg.run_speed, cfg.equalize_weapon_speed);
        (speed, attack)
    } else {
        (cfg.run_speed, crate::Weapon::Empty)
    };
    let speed = if cmd.held(SPEED) {
        run_speed * 0.52
    } else {
        run_speed
    };
    if p.mode != MoveMode::Noclip {
        let n = cmd.forward * cmd.forward + cmd.side * cmd.side + cmd.up * cmd.up;
        if n > speed * speed {
            let ratio = speed / n.sqrt();
            cmd.forward *= ratio;
            cmd.side *= ratio;
            cmd.up *= ratio;
        }
    }
    let (forward, right) = match cfg.arithmetic {
        crate::Arithmetic::Portable => cmd.axes(),
        #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
        crate::Arithmetic::IntelFixture => {
            let (sy, cy) = cmd.yaw.to_radians().sin_cos();
            let (sp, cp) = cmd.pitch.to_radians().sin_cos();
            (Vec3::new(cp * cy, cp * sy, -sp), Vec3::new(sy, -cy, 0.))
        }
    };
    let mut m = Movement {
        world,
        cfg,
        p,
        cmd,
        speed,
        dt: cfg.rate.dt() * scale,
        forward,
        right,
        out: MoveResult {
            attack,
            ..MoveResult::default()
        },
        response,
        allow_auto,
    };
    m.p.duck_ms = (m.p.duck_ms - 1000. * m.dt).max(0.);
    if m.p.mode != MoveMode::Walk {
        m.categorize();
    } else if m.p.velocity.z > 250. {
        m.p.ground = None;
    }
    m.duck();
    if m.p.mode == MoveMode::Noclip {
        m.noclip();
    } else if m.ladder() {
        m.slide_with_base();
    } else {
        m.walk();
    }
    m.p.old_buttons = m.cmd.buttons & !crate::buttons::EQUIP;
    m.out.landed = !grounded && m.p.grounded();
    m.out
}

impl<W: TraceWorld> Movement<'_, W> {
    #[inline]
    fn trace(&self, from: Vec3, to: Vec3) -> Trace {
        self.world
            .trace(from, to, self.cfg.body.hull(self.p.ducked), PLAYER_SOLID)
    }

    fn clamp_velocity(&mut self) {
        let v = Vec3::splat(self.cfg.max_velocity);
        self.p.velocity = self.p.velocity.clamp(-v, v);
    }

    fn gravity(&self) -> f32 {
        let factor = if self.p.gravity == 0. {
            1.
        } else {
            self.p.gravity
        };
        let style = if self.p.style == Style::LowGravity {
            0.5
        } else {
            1.0
        };
        (factor * style) * self.cfg.gravity
    }

    fn start_gravity(&mut self) {
        // StartGravity's unsuffixed 0.5 promotes this product before the
        // subtraction. Round once, on assignment to the f32 velocity.
        self.p.velocity.z = (f64::from(self.p.velocity.z)
            - f64::from(self.gravity()) * 0.5 * f64::from(self.dt))
            as f32;
        self.p.velocity.z += self.p.base_velocity.z * self.dt;
        self.p.base_velocity.z = 0.;
        self.clamp_velocity();
    }

    fn finish_gravity(&mut self) {
        if self.p.water_jump_ms == 0. {
            self.p.velocity.z -= self.gravity() * self.dt * 0.5;
            self.clamp_velocity();
        }
    }

    fn walk(&mut self) {
        let water = self.check_water();
        if self.p.water_level < 2 {
            self.start_gravity();
        }
        if self.p.water_jump_ms > 0. {
            self.water_jump();
            return;
        }
        if self.p.water_level >= 2 {
            self.swim(water);
            return;
        }
        // Momentum's PreventBunnyHopping scales the full vector, even
        // before rejecting a repeated press. Airborne ramp contact alone
        // does not constitute a takeoff.
        if self.cmd.held(JUMP)
            && self.p.grounded()
            && let Some(factor) = self.cfg.bunnyhop_cap
        {
            let limit = factor * self.speed;
            let speed = self.p.velocity.length();
            if limit > 0. && speed > limit {
                self.p.velocity *= limit / speed;
            }
        }
        let held = self.p.old_buttons & JUMP != 0;
        if self.cmd.held(JUMP)
            && self.p.grounded()
            && (self.cfg.autobhop || !held)
            && (self.cfg.body == crate::Body::Css || !(self.p.ducking && self.p.ducked))
        {
            if self.cfg.jump_align && !self.cmd.held(DUCK) {
                // Some bhop servers keep the takeoff gap away from either
                // edge of the two-unit ground probe. Trace from the current
                // feet so the sweep epsilon is applied exactly once.
                let feet = self.p.position;
                let down = self.trace(feet, feet - Vec3::Z * (2. + EPSILON));
                if down.hit() && !down.start_solid && down.normal.z >= 0.7 {
                    let height = (feet.z - down.end.z).clamp(0.49, 1.5);
                    let dest = down.end + Vec3::Z * height;
                    if !self.trace(feet, dest).hit() {
                        self.p.position = dest;
                    }
                }
            }
            self.p.ground = None;
            if self.p.ducking || self.p.ducked {
                self.p.velocity.z = self.cfg.jump_impulse;
            } else {
                self.p.velocity.z += self.cfg.jump_impulse;
            }
            self.finish_gravity();
            self.out.jumped = true;
        }
        if self.p.grounded() {
            self.p.velocity.z = 0.;
            self.friction();
        }
        self.clamp_velocity();
        if self.p.grounded() {
            self.ground_move();
        } else {
            if self.p.water_level == 0 {
                self.out.air_cap = self.speed.min(30.);
                self.out.air_step =
                    (self.cfg.air_accel * self.speed * self.dt * self.p.surface_friction)
                        .clamp(0., self.out.air_cap);
            }
            let (direction, speed) = self.wish(true);
            self.accelerate(direction, speed, self.cfg.air_accel, true);
            if self.cfg.revision == crate::SimRevision::V2 {
                let mut v = self.p.velocity;
                if self.p.water_level < 2 && self.p.water_jump_ms == 0. {
                    v.z -= self.gravity() * self.dt * 0.5;
                }
                let cap = Vec3::splat(self.cfg.max_velocity);
                self.out.approach = Some(v.clamp(-cap, cap));
            }
            self.slide_with_base();
        }
        let incoming = self.p.velocity.z;
        let airborne = !self.p.grounded();
        self.categorize();
        self.clamp_velocity();
        if self.p.water_level < 2 {
            self.finish_gravity();
        }
        if self.p.grounded() {
            if airborne && incoming < 0. {
                // Categorize zeroes the support velocity. At this point
                // velocity.z therefore holds just the gravity correction.
                self.out.probe_velocity_z =
                    (incoming + self.p.velocity.z).max(-self.cfg.max_velocity);
            }
            self.p.velocity.z = 0.;
        }
    }

    fn wish(&self, air: bool) -> (Vec3, f32) {
        let mut f = self.forward;
        if air || f.z != 0. {
            f.z = 0.;
            f = self.cfg.normalize(f).0;
        }
        let r = if air {
            self.cfg.normalize(self.right).0
        } else {
            self.right
        };
        let (dir, speed) = self.cfg.normalize(f * self.cmd.forward + r * self.cmd.side);
        (dir, speed.min(self.speed))
    }

    fn accelerate(&mut self, wish: Vec3, speed: f32, accel: f32, air: bool) {
        let cap = if air { speed.min(30.) } else { speed };
        let add = cap - self.p.velocity.dot(wish);
        if add <= 0. {
            return;
        }
        let delta = if air {
            accel * speed * self.dt
        } else {
            accel * self.dt * speed
        };
        self.p.velocity += wish * (delta * self.p.surface_friction).min(add);
    }

    fn friction(&mut self) {
        let speed = self.p.velocity.length();
        if speed < 0.1 {
            return;
        }
        let friction = self.cfg.friction * self.p.surface_friction;
        let drop = speed.max(self.cfg.stop_speed) * friction * self.dt;
        self.p.velocity *= (speed - drop).max(0.) / speed;
    }

    fn ground_move(&mut self) {
        let (wish, speed) = self.wish(false);
        self.accelerate(wish, speed, self.cfg.accel, false);
        self.p.velocity.z = 0.;
        self.p.velocity += self.p.base_velocity;
        if self.p.velocity.length_squared() < 1. {
            self.p.velocity = -self.p.base_velocity;
            return;
        }
        let mut target = self.p.position + self.p.velocity * self.dt;
        target.z = self.p.position.z;
        let hit = self.trace(self.p.position, target);
        if hit.fraction == 1. {
            self.p.position = hit.end;
        } else {
            self.step_move(target, hit);
        }
        self.p.velocity -= self.p.base_velocity;
        let from = self.p.position;
        let up = self.trace(from, from + Vec3::Z * 2.);
        let down = self.trace(up.end, from - Vec3::Z * self.cfg.step_size);
        if down.fraction > 0.
            && down.fraction < 1.
            && !down.start_solid
            && down.normal.z >= 0.7
            && (from.z - down.end.z).abs() > EPSILON * 0.5
        {
            self.p.position = down.end;
        }
    }

    fn categorize(&mut self) {
        self.p.surface_friction = 1.;
        self.check_water();
        let vz = self.p.velocity.z;
        if vz > 140. || (vz > 0. && self.p.mode == MoveMode::Ladder) {
            self.p.ground = None;
            return;
        }
        let p = self.p.position;
        let end = p - Vec3::Z * 2.;
        let mut hit = self.trace(p, end);
        // A completely clear full hull also proves that all four sub-hulls
        // miss. Retry only when a steep face could obscure a support.
        if hit.hit() && hit.normal.z < 0.7 {
            let z = self.cfg.body.hull(self.p.ducked).max.z;
            for (x, y) in [(-16., -16.), (0., 0.), (-16., 0.), (0., -16.)] {
                let quadrant = Bounds::new(Vec3::new(x, y, 0.), Vec3::new(x + 16., y + 16., z));
                hit = self.world.trace(p, end, quadrant, PLAYER_SOLID);
                if hit.hit() && hit.normal.z >= 0.7 {
                    break;
                }
            }
        }
        if hit.hit() && hit.normal.z >= 0.7 {
            // Slope fix. A two-unit ground probe can catch a downhill
            // landing one tick before the actual collision. Retain the
            // lateral impulse if it would carry the runner down the slope.
            if self.cfg.ramp_fix
                && !self.p.grounded()
                && self.p.mode == MoveMode::Walk
                && vz < 0.
                && hit.normal.z < 1.
            {
                let v = clip_velocity(self.p.velocity, hit.normal, 1.);
                if v.truncate().length_squared() > self.p.velocity.truncate().length_squared() {
                    self.p.velocity = v;
                }
            }
            self.p.ground = Some(hit.entity);
            self.p.water_jump_ms = 0.;
            self.p.velocity.z = 0.;
        } else {
            self.p.ground = None;
            if vz > 0. && self.p.mode != MoveMode::Noclip {
                self.p.surface_friction = 0.25;
            }
        }
    }
}
