//! Per-runner swing doors. The gameplay and replay scalar is a signed
//! angle in degrees around the original brush pivot.
use super::*;
use anyhow::ensure;
use carve_bsp::{
    Entity, Mat3,
    collision::{PLAYER_SOLID, Rotor},
    rotation,
};

const BACKWARDS: u32 = 2;
const PASSABLE: u32 = 4 | 8;
const ONE_WAY: u32 = 16;
const NO_RETURN: u32 = 32;
const ROLL: u32 = 64;
const PITCH: u32 = 128;
const USE: u32 = 256;
const TOUCH: u32 = 1024;
const LOCKED: u32 = 2048;
const USE_CLOSES: u32 = 8192;

pub(super) struct Hinge {
    pub pivot: Vec3,
    pub region: Bounds,
    pub solid: Option<Rotor>,
    pub wait: Option<f32>,
    axis: Vec3,
    angles: Vec3,
    bounds: Bounds,
    flags: u32,
}

impl Hinge {
    pub fn read(e: Entity<'_>, bounds: Option<Bounds>, collision: &Collision) -> Result<Self> {
        let pivot = e.origin();
        let flags = e.flags();
        let shape = if flags & PASSABLE == 0 {
            let region = bounds.unwrap_or_else(|| Bounds::point(pivot).expand(Vec3::splat(1e6)));
            collision.brush_model(region, PLAYER_SOLID, e.id)
        } else {
            None
        };
        let b = shape.as_ref().map_or_else(
            || bounds.unwrap_or_else(|| Bounds::point(pivot)),
            |m| m.parts().fold(Bounds::EMPTY, |all, (b, _)| all.union(b)),
        );
        ensure!(b.valid(), "invalid rotating door bounds");
        let delta = if flags & ROLL != 0 {
            Vec3::Z
        } else if flags & PITCH != 0 {
            Vec3::X
        } else {
            Vec3::Y
        };
        let axis = if (flags & BACKWARDS != 0) ^ (e.number("distance", 0.) < 0.) {
            -delta
        } else {
            delta
        };
        let radius = radius(b, pivot);
        let wait = e.number("wait", 4.);
        Ok(Self {
            pivot,
            axis,
            flags,
            angles: e.angles(),
            bounds: b,
            region: Bounds::point(pivot).expand(Vec3::splat(radius + 1.)),
            solid: shape.map(|m| Rotor::new(e.id, pivot, &m)).transpose()?,
            wait: (flags & NO_RETURN == 0 && wait >= 0.).then_some(wait.min(86400.)),
        })
    }

    pub fn active(e: Entity<'_>) -> bool {
        // Initially-open inversions need a different base transform.
        e.flags() & 1 == 0 && e.int("spawnpos", 0) == 0 && e.number("distance", 0.) != 0.
    }

    pub fn matrix(&self, travel: f32) -> Mat3 {
        if travel == 0. {
            return Mat3::IDENTITY;
        }
        let delta = self.axis * travel;
        if self.angles == Vec3::ZERO {
            rotation(delta)
        } else {
            rotation(self.angles + delta) * rotation(self.angles).transpose()
        }
    }

    pub fn locked(&self) -> bool {
        self.flags & LOCKED != 0
    }

    pub fn bidirectional(&self) -> bool {
        self.axis.y != 0. && self.flags & ONE_WAY == 0
    }

    pub fn reverse(&self, activator: Option<Vec3>) -> bool {
        // CBaseDoor::DoorGoUp swings a horizontal leaf away from the
        // activator. A map input without an activator uses its authored arc.
        self.bidirectional()
            && activator.is_some_and(|p| {
                let contact = p.clamp(self.bounds.min, self.bounds.max);
                (self.pivot - p).cross(contact - p).z > 0.
            })
    }

    pub fn interact(&self, pressed: bool, touched: bool, open: bool) -> Option<bool> {
        let used = pressed && self.flags & USE != 0;
        if self.locked() || !(used || (touched && self.flags & TOUCH != 0)) {
            return None;
        }
        if !open {
            Some(true)
        } else if used && self.flags & (NO_RETURN | USE_CLOSES) != 0 {
            Some(false)
        } else {
            None
        }
    }

    // Test along the arc, not just at the endpoint. Doors reopening on
    // obstruction must never close through a crouched runner.
    pub fn clear_arc(&self, player: &Player, hull: Bounds, a: f32, b: f32) -> bool {
        let Some(shape) = &self.solid else {
            return true;
        };
        let body = hull.translated(player.position);
        if !self.region.overlaps(body) {
            return true;
        }
        let distance = radius(body, self.pivot) * (b - a).to_radians().abs();
        let steps = (distance / 8.).ceil().max(1.) as u32;
        if steps > 64 {
            return false;
        }
        (1..=steps).all(|n| {
            let angle = if n == steps {
                b
            } else {
                a + (b - a) * n as f32 / steps as f32
            };
            !shape
                .trace(
                    self.matrix(angle),
                    player.position,
                    player.position,
                    hull,
                    PLAYER_SOLID,
                )
                .start_solid
        })
    }
}

pub(super) fn radius(b: Bounds, pivot: Vec3) -> f32 {
    (b.min - pivot).abs().max((b.max - pivot).abs()).length()
}
