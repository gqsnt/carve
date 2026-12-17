//! A brush pusher is present at its Hammer position in the immutable tree.
//! An active runner omits that copy, traces the same brush at its current
//! offset and can rewind the entire motion in a prediction checkpoint.
use super::*;
use crate::MoveMode;
use anyhow::ensure;
use carve_bsp::{Entity, collision::PLAYER_SOLID, rotation};

pub const MAX_MOVING: usize = 16;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Motion {
    pub index: Id,
    pub opening: bool,
    pub reversed: bool,
    pub position: f32,
}

impl Motion {
    fn signed(self, position: f32) -> f32 {
        if self.reversed { -position } else { position }
    }
}

pub(super) struct Platform {
    pub node: Id,
    pub length: f32,
    pub initial: f32,
    pub speed: f32,
    pub hinge: Option<Box<Hinge>>,
    brush: u32,
    solid: bool,
    axis: Vec3,
    bounds: Option<Bounds>,
}

/// Conservative extra culling radius for a visible BSP model. The same
/// distance and defaults govern both rendering and physical motion.
pub fn linear_travel(e: Entity<'_>, bounds: Bounds) -> Option<f32> {
    if e.class() != "func_movelinear" {
        return None;
    }
    Platform::read(0, e, Some(bounds)).map(|p| p.initial.max(p.length - p.initial))
}

/// Maximum displacement of a model vertex from its authored position.
pub fn brush_travel(e: Entity<'_>, bounds: Bounds) -> Option<f32> {
    if e.class() == "func_door_rotating" && Hinge::active(e) {
        return Some(2. * doors::radius(bounds, e.origin()));
    }
    linear_travel(e, bounds)
}

impl Platform {
    pub fn door(
        node: Id,
        e: Entity<'_>,
        bounds: Option<Bounds>,
        collision: &Collision,
    ) -> Result<Self> {
        let hinge = Hinge::read(e, bounds, collision)?;
        let speed = e.number("speed", 100.);
        let length = e.number("distance", 0.).abs();
        ensure!(length <= 131072., "excessive rotation");
        Ok(Self {
            node,
            brush: e.id,
            solid: hinge.solid.is_some(),
            length,
            initial: 0.,
            speed: if speed > 0. {
                speed.clamp(0.01, 100000.)
            } else {
                100.
            },
            hinge: Some(Box::new(hinge)),
            axis: Vec3::ZERO,
            bounds,
        })
    }

    pub fn read(node: Id, e: Entity<'_>, bounds: Option<Bounds>) -> Option<Self> {
        let mut axis = rotation(e.vector("movedir").unwrap_or_default()).x_axis;
        // Avoid horizontal creep on vertical elevator rides.
        for value in axis.as_mut() {
            if value.abs() < 1e-6 {
                *value = 0.;
            }
        }
        let mut length = e.number("movedistance", 0.);
        if length <= 0. {
            let b = bounds?;
            length = axis.abs().dot(b.max - b.min) - e.number("lip", 0.);
        }
        let speed = e.number("speed", 100.);
        let initial = length * e.number("startposition", 0.).clamp(0., 1.);
        (length > 0. && length <= 131072. && axis.is_finite()).then_some(Self {
            node,
            hinge: None,
            brush: e.id,
            solid: e.flags() & 8 == 0,
            length,
            initial,
            speed: if speed > 0. {
                speed.clamp(0.01, 100000.)
            } else {
                100.
            },
            axis,
            bounds,
        })
    }

    fn offset(&self, position: f32) -> Vec3 {
        self.axis * (position - self.initial)
    }

    // Reject against the model before visiting its old bounds in the BVH.
    fn intersects(&self, sweep: Bounds) -> bool {
        self.bounds.is_none_or(|b| b.overlaps(sweep))
    }

    pub fn valid_position(&self, position: f32, reversed: bool) -> bool {
        (0. ..=self.length).contains(&position)
            && (!reversed || self.hinge.as_ref().is_some_and(|h| h.bidirectional()))
    }
}

impl Map {
    pub fn has_movers(&self) -> bool {
        !self.platforms.is_empty()
    }
    pub(super) fn request_motion(
        &self,
        io: &mut MapState,
        index: Id,
        open: bool,
        activator: Option<Vec3>,
    ) -> bool {
        let Some(p) = self.platforms.get(index as usize) else {
            return false;
        };
        if open && p.hinge.as_ref().is_some_and(|h| h.locked()) {
            return false;
        }
        let target = if open { p.length } else { 0. };
        if let Some(i) = io.moving.iter().position(|m| m.index == index) {
            if io.moving[i].opening == open {
                return false;
            }
            if io.moving[i].position == target && target == p.initial {
                io.moving.remove(i);
            } else {
                io.moving[i].opening = open;
            }
        } else if p.initial == target {
            return false;
        } else if io
            .moving
            .try_push(Motion {
                index,
                opening: open,
                reversed: p.hinge.as_ref().is_some_and(|h| h.reverse(activator)),
                position: p.initial,
            })
            .is_err()
        {
            io.overflow();
            return false;
        }
        true
    }

    /// The stable entity ID and absolute scalar travel of each moving brush.
    pub fn moved_brushes<'a>(
        &'a self,
        state: &'a MapState,
    ) -> impl Iterator<Item = (u32, f32)> + Clone + 'a {
        state.moving.iter().filter_map(|m| {
            let p = self.platforms.get(m.index as usize)?;
            (m.position != p.initial).then_some((p.brush, m.signed(m.position)))
        })
    }

    /// Displacements from the BSP pose, suitable for rendering.
    pub fn brush_offsets<'a>(
        &'a self,
        state: &'a MapState,
    ) -> impl Iterator<Item = (u32, Vec3)> + Clone + 'a {
        state.moving.iter().filter_map(|m| {
            let p = self.platforms.get(m.index as usize)?;
            (m.position != p.initial && p.hinge.is_none())
                .then_some((p.brush, p.offset(m.position)))
        })
    }

    /// Interpolate angular travel before constructing the matrix. Linear
    /// platforms interpolate displacement, including nonzero startposition.
    pub fn brush_pose(
        &self,
        entity: u32,
        previous: Option<f32>,
        state: &MapState,
        t: f32,
    ) -> (carve_bsp::Mat3, Vec3) {
        let Some(Node {
            kind: Kind::Mover(index),
            ..
        }) = self.nodes.get(self.node_id(entity) as usize)
        else {
            return (carve_bsp::Mat3::IDENTITY, Vec3::ZERO);
        };
        let p = &self.platforms[*index as usize];
        let to = state
            .moving
            .iter()
            .find(|m| m.index == *index)
            .map_or(p.initial, |m| m.signed(m.position));
        let from = previous.unwrap_or(p.initial);
        let v = if t >= 1. { to } else { from + (to - from) * t };
        if let Some(h) = &p.hinge {
            let r = h.matrix(v);
            (r, h.pivot - r * h.pivot)
        } else {
            (carve_bsp::Mat3::IDENTITY, p.offset(v))
        }
    }

    pub fn replay_offsets(&self, preview: &mut MapState, changes: &[(u32, f32)]) -> Result<()> {
        let mut moving = ArrayVec::new();
        for &(entity, position) in changes {
            let Some(Node {
                kind: Kind::Mover(index),
                ..
            }) = self.nodes.get(self.node_id(entity) as usize)
            else {
                anyhow::bail!("unknown replay platform");
            };
            let index = *index;
            ensure!(
                self.platforms[index as usize].valid_position(position.abs(), position < 0.)
                    && !moving.iter().any(|m: &Motion| m.index == index),
                "invalid replay offset"
            );
            ensure!(
                moving
                    .try_push(Motion {
                        index,
                        position: position.abs(),
                        reversed: position < 0.,
                        opening: true
                    })
                    .is_ok(),
                "too many moving platforms"
            );
        }
        preview.moving = moving;
        Ok(())
    }

    /// Speculate the linear push with the moving model excluded, as in
    /// CPhysicsPushedEntities. A failed push leaves both positions intact.
    pub(super) fn push(
        &self,
        io: &MapState,
        player: &mut Player,
        hull: Bounds,
        m: Motion,
        next: f32,
    ) -> bool {
        let p = &self.platforms[m.index as usize];
        if !p.solid || player.mode == MoveMode::Noclip {
            return true;
        }
        if let Some(h) = &p.hinge {
            return h.clear_arc(player, hull, m.signed(m.position), m.signed(next));
        }
        let from = p.offset(m.position);
        let to = p.offset(next);
        let a = player.position - from;
        let b = player.position - to;
        let riding = player.ground == Some(p.brush);
        if !riding
            && (!p.intersects(hull.translated(a).union(hull.translated(b)))
                || !self
                    .collision
                    .trace_if(a, b, hull, PLAYER_SOLID, |id| id == p.brush)
                    .hit())
        {
            return true;
        }
        let view = View {
            map: self,
            queries: self
                .collision
                .queries()
                .with_brush_contacts(&self.brush_contacts),
            switches: &io.switches,
            moving: &io.moving,
        };
        let destination = player.position + (to - from);
        let test = view.trace_moving(player.position, destination, hull, PLAYER_SOLID, m.index);
        if test.all_solid || test.start_solid {
            return false;
        }
        if test.fraction < 1. {
            let shifted = test.end - to;
            if self
                .collision
                .trace_if(shifted, shifted, hull, PLAYER_SOLID, |id| id == p.brush)
                .start_solid
            {
                return false;
            }
        }
        player.position = test.end;
        true
    }
}

impl View<'_, '_> {
    /// This path is cold on maps with no active platforms. `skip` temporarily
    /// omits the pusher itself when testing a passenger for obstruction.
    pub(super) fn trace_moving(
        &self,
        from: Vec3,
        to: Vec3,
        hull: Bounds,
        mask: u32,
        skip: Id,
    ) -> Trace {
        let mut best = self.queries.trace_if(from, to, hull, mask, |entity| {
            if entity == 0 {
                return true;
            }
            let id = self.map.node_id(entity);
            if id == NONE {
                return true;
            }
            if let Kind::Mover(index) = self.map.nodes[id as usize].kind
                && self.moving.iter().any(|m| m.index == index)
            {
                return false;
            }
            self.map.enabled(id, self.switches)
        });
        let region = hull
            .translated(from)
            .union(hull.translated(to))
            .expand(Vec3::splat(1.));
        for m in self.moving {
            if skip == m.index || best.all_solid {
                continue;
            }
            let Some(p) = self.map.platforms.get(m.index as usize) else {
                continue;
            };
            if !p.solid || !self.map.enabled(p.node, self.switches) {
                continue;
            }
            let mut add = if let Some(h) = &p.hinge {
                if !h.region.overlaps(region) {
                    continue;
                }
                let Some(shape) = &h.solid else {
                    continue;
                };
                shape.trace(h.matrix(m.signed(m.position)), from, to, hull, mask)
            } else {
                let offset = p.offset(m.position);
                if !p.intersects(region.translated(-offset)) {
                    continue;
                }
                self.map
                    .collision
                    .trace_if(from - offset, to - offset, hull, mask, |id| id == p.brush)
            };
            if add.fraction < best.fraction || add.all_solid {
                add.end = from + (to - from) * add.fraction;
                add.start_solid |= best.start_solid;
                best = add;
            } else {
                best.start_solid |= add.start_solid;
            }
        }
        best
    }
}
