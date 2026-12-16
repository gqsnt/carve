use super::*;
use carve_bsp::collision::{LADDER, SOLID, WATER};

impl<W: TraceWorld> Movement<'_, W> {
    pub(super) fn check_water(&mut self) -> u32 {
        let p = self.p.position;
        let water = |z: f32| self.world.contents(p + Vec3::Z * z, WATER) & WATER;
        let feet = water(1.);
        self.p.water_level = if feet == 0 {
            0
        } else if water(self.cfg.body.hull(self.p.ducked).max.z * 0.5) == 0 {
            1
        } else if water(self.p.eye_height) == 0 {
            2
        } else {
            3
        };
        feet
    }

    pub(super) fn swim(&mut self, water: u32) {
        if self.p.water_level == 2 {
            self.check_water_jump();
        }
        if self.p.velocity.z < 0. {
            self.p.water_jump_ms = 0.;
        }
        let mut wish = self.forward * self.cmd.forward + self.right * self.cmd.side;
        if self.cmd.held(JUMP) {
            if self.p.water_jump_ms > 0. {
                self.p.water_jump_ms = (self.p.water_jump_ms - self.dt).max(0.);
            } else {
                self.p.ground = None;
                self.p.velocity.z = if water & 0x20 != 0 { 100. } else { 80. };
            }
            wish.z += self.speed;
        } else if self.cmd.forward == 0. && self.cmd.side == 0. && self.cmd.up == 0. {
            wish.z -= 60.;
        } else {
            wish.z += self.cmd.up + (self.cmd.forward * self.forward.z * 2.).clamp(0., self.speed);
        }
        let (_, mut speed) = self.cfg.normalize(wish);
        if speed > self.speed {
            wish *= self.speed / speed;
            speed = self.speed;
        }
        speed = (f64::from(speed) * 0.8) as f32;
        let (_, old) = self.cfg.normalize(self.p.velocity);
        let mut new = old - self.dt * old * self.cfg.friction * self.p.surface_friction;
        if new < 0.1 {
            new = 0.;
        }
        if old != 0. {
            self.p.velocity *= new / old;
        }
        if speed >= 0.1 && speed > new {
            let gain =
                (self.cfg.accel * speed * self.dt * self.p.surface_friction).min(speed - new);
            self.p.velocity += self.cfg.normalize(wish).0 * gain;
        }
        self.p.velocity += self.p.base_velocity;
        let end = self.p.position + self.p.velocity * self.dt;
        let hit = self.trace(self.p.position, end);
        if hit.fraction == 1. {
            let lift = if self.allow_auto {
                self.cfg.step_size + 1.
            } else {
                0.
            };
            let down = self.trace(end + Vec3::Z * lift, end);
            if down.start_solid || down.all_solid {
                self.slide(None);
            } else {
                self.p.position = down.end;
            }
        } else if self.p.grounded() {
            self.step_move(end, hit);
        } else {
            self.slide(None);
        }
        self.p.velocity -= self.p.base_velocity;
        self.categorize();
        if self.p.grounded() {
            self.p.velocity.z = 0.;
        }
    }

    fn check_water_jump(&mut self) {
        if self.p.velocity.z < -180. {
            return;
        }
        let (dir, _) = self.cfg.normalize(self.forward.with_z(0.));
        if self.p.velocity.with_z(0.).dot(dir) < 0. {
            return;
        }
        let mid = self.p.position + self.cfg.body.hull(self.p.ducked).center();
        let delta = dir * 24.;
        let wall = self.trace(mid, mid + delta);
        if wall.fraction == 1. {
            return;
        }
        let head = self.p.eye() + Vec3::Z * 8.;
        self.p.water_jump_velocity = wall.normal * (-50.);
        if self.trace(head, head + delta).fraction == 1. {
            let down = self.trace(head + delta, head + delta - Vec3::Z * 1024.);
            if down.fraction < 1. && down.normal.z >= 0.7 {
                self.p.velocity.z = 256.;
                self.p.water_jump_ms = 2000.;
            }
        }
    }

    pub(super) fn water_jump(&mut self) {
        self.p.water_jump_ms = (self.p.water_jump_ms.min(10000.) - self.dt * 1000.).max(0.);
        if self.p.water_level == 0 {
            self.p.water_jump_ms = 0.;
        }
        self.p.velocity.x = self.p.water_jump_velocity.x;
        self.p.velocity.y = self.p.water_jump_velocity.y;
        self.slide(None);
        self.check_water();
    }

    pub(super) fn noclip(&mut self) {
        let factor = self.cfg.noclip_speed;
        let max_speed = 320. * factor;
        let factor = if self.cmd.held(SPEED) {
            factor * 0.5
        } else {
            factor
        };
        let mut wish = self.cfg.normalize(self.forward).0 * (self.cmd.forward * factor)
            + self.cfg.normalize(self.right).0 * (self.cmd.side * factor);
        wish.z += self.cmd.up * factor;
        let (dir, mut speed) = self.cfg.normalize(wish);
        if speed > max_speed {
            wish *= max_speed / speed;
            speed = max_speed;
        }
        let accel = self.cfg.noclip_accel;
        if accel > 0. {
            self.accelerate(dir, speed, accel, false);
            let v = self.p.velocity.length();
            if v < 1. {
                self.p.velocity = Vec3::ZERO;
                return;
            }
            let drop =
                v.max(max_speed * 0.25) * (self.cfg.friction * self.p.surface_friction) * self.dt;
            self.p.velocity *= (v - drop).max(0.) / v;
        } else {
            self.p.velocity = wish;
        }
        self.p.position += self.p.velocity * self.dt;
        if accel < 0. {
            self.p.velocity = Vec3::ZERO;
        }
    }

    pub(super) fn ladder(&mut self) -> bool {
        let direction = if self.p.mode == MoveMode::Ladder {
            -self.p.ladder_normal
        } else if self.cmd.forward != 0. || self.cmd.side != 0. {
            self.cfg
                .normalize(self.forward * self.cmd.forward + self.right * self.cmd.side)
                .0
        } else {
            return false;
        };
        let p = self.p.position;
        let tr = self.world.trace(
            p,
            p + direction * 2.,
            self.cfg.body.hull(self.p.ducked),
            PLAYER_SOLID | LADDER,
        );
        if tr.fraction == 1. || tr.contents & LADDER == 0 {
            self.p.mode = MoveMode::Walk;
            return false;
        }
        let n = tr.normal;
        self.p.mode = MoveMode::Ladder;
        self.p.ladder_normal = n;
        self.p.gravity = 0.;
        if self.cmd.held(JUMP) {
            self.p.mode = MoveMode::Walk;
            self.p.velocity = n * 270.;
            return false;
        }
        let axis = |pos, neg| {
            200. * (i32::from(self.cmd.held(pos)) - i32::from(self.cmd.held(neg))) as f32
        };
        let v = self.forward * axis(FORWARD, BACK) + self.right * axis(RIGHT, LEFT);
        let perp = self.cfg.normalize(Vec3::Z.cross(n)).0;
        let normal = v.dot(n);
        let cross = n * normal;
        let mut lateral = v - cross;
        let vertical = n.cross(perp);
        let across = perp.dot(lateral);
        let facing = self.cfg.normalize(perp * across + cross).0;
        if facing.dot(n) < -0.707 {
            lateral = vertical * vertical.dot(lateral) + perp * 0.2 * across;
        }
        self.p.velocity = lateral - vertical * normal;
        if normal > 0. && (self.p.grounded() || self.world.contents(p - Vec3::Z, SOLID) != 0) {
            self.p.velocity += n * 200.;
        }
        true
    }
}
