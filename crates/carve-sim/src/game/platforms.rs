//! A linear pusher is present at its Hammer position in the immutable tree.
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
    pub position: f32,
}

pub(super) struct Platform {
    pub node: Id,
    pub length: f32,
    pub initial: f32,
    pub speed: f32,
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

impl Platform {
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
}

impl Map {
    pub(super) fn request_motion(&self, io: &mut MapState, index: Id, open: bool) {
        let Some(p) = self.platforms.get(index as usize) else {
            return;
        };
        let target = if open { p.length } else { 0. };
        if let Some(i) = io.moving.iter().position(|m| m.index == index) {
            if io.moving[i].position == target && target == p.initial {
                io.moving.remove(i);
            } else {
                io.moving[i].opening = open;
            }
        } else if p.initial != target
            && io
                .moving
                .try_push(Motion {
                    index,
                    opening: open,
                    position: p.initial,
                })
                .is_err()
        {
            io.overflow();
        }
    }

    /// The stable entity ID and absolute scalar travel of each moving brush.
    pub fn moved_brushes<'a>(
        &'a self,
        state: &'a MapState,
    ) -> impl Iterator<Item = (u32, f32)> + Clone + 'a {
        state.moving.iter().filter_map(|m| {
            let p = self.platforms.get(m.index as usize)?;
            (m.position != p.initial).then_some((p.brush, m.position))
        })
    }

    /// Displacements from the BSP pose, suitable for rendering.
    pub fn brush_offsets<'a>(
        &'a self,
        state: &'a MapState,
    ) -> impl Iterator<Item = (u32, Vec3)> + Clone + 'a {
        state.moving.iter().filter_map(|m| {
            let p = self.platforms.get(m.index as usize)?;
            (m.position != p.initial).then_some((p.brush, p.offset(m.position)))
        })
    }

    pub fn replay_offsets(&self, preview: &mut MapState, changes: &[(u32, f32)]) -> Result<()> {
        let mut moving = ArrayVec::new();
        for &(entity, position) in changes {
            let Some(Node {
                kind: Kind::Linear(index),
                ..
            }) = self.nodes.get(self.node_id(entity) as usize)
            else {
                anyhow::bail!("unknown replay platform");
            };
            let index = *index;
            ensure!(
                (0. ..=self.platforms[index as usize].length).contains(&position)
                    && !moving.iter().any(|m: &Motion| m.index == index),
                "invalid replay offset"
            );
            ensure!(
                moving
                    .try_push(Motion {
                        index,
                        position,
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
            queries: self.collision.queries(),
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
            if let Kind::Linear(index) = self.map.nodes[id as usize].kind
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
            let offset = p.offset(m.position);
            if !p.solid
                || !p.intersects(region.translated(-offset))
                || !self.map.enabled(p.node, self.switches)
            {
                continue;
            }
            let mut add =
                self.map
                    .collision
                    .trace_if(from - offset, to - offset, hull, mask, |id| id == p.brush);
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
