//! Hull sweeps against convex map brushes (including bevels) and one-sided
//! displacement triangles. Queries are read-only and use no scratch allocator.
mod build;
mod props;
pub use props::{Hull, read_hulls, write_hulls};
mod sweep;
mod tree;

use crate::{Bounds, Vec3};
use sweep::{Ray, clip_brush, clip_tile};
use tree::Tree;

pub use build::{CollisionBuilder, CollisionStats, Level};

pub const EPSILON: f32 = 1.0 / 32.0;
pub const SOLID: u32 = 1;
pub const WATER: u32 = 0x10 | 0x20;
pub const PLAYERCLIP: u32 = 0x10000;
pub const PLAYER_SOLID: u32 = SOLID | 2 | 8 | 0x4000 | PLAYERCLIP | 0x2000000;
pub const LADDER: u32 = 0x20000000;
/// Private broad-phase bit. BSP hitboxes are never static map brushes.
pub const TRIGGER: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub normal: Vec3,
    pub distance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trace {
    pub fraction: f32,
    pub end: Vec3,
    pub normal: Vec3,
    pub start_solid: bool,
    pub all_solid: bool,
    pub entity: u32,
    pub contents: u32,
    pub displacement: bool,
}

impl Trace {
    pub fn clear(end: Vec3) -> Self {
        Self {
            fraction: 1.0,
            end,
            normal: Vec3::ZERO,
            start_solid: false,
            all_solid: false,
            entity: 0,
            contents: 0,
            displacement: false,
        }
    }

    pub fn hit(&self) -> bool {
        self.fraction < 1.0 || self.start_solid
    }
}

/// A trigger may comprise several convex pieces. The caller merges by ID.
#[derive(Clone, Copy, Debug)]
pub struct Contact {
    pub entity: u32,
    pub fraction: f32,
    pub inside: bool,
}

#[derive(Clone, Copy, Debug)]
struct Item {
    bounds: Bounds,
    contents: u32,
    entity: u32,
    start: u32,
    // Zero denotes a displacement tile. Other items index contiguous planes.
    sides: u16,
    stride: u16,
}

/// Both sweeps stop 1/32 short of a contacted plane. A padded sweep
/// additionally treats motion ending inside that clearance as a hit.
/// The recorded V-shaped ramps require the crossing rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContactRule {
    #[default]
    Crossing,
    Padded,
}

#[derive(Default)]
pub struct Collision {
    rule: ContactRule,
    tree: Tree,
    initially_off: Vec<u32>,
    planes: Vec<Plane>,
    grid: Vec<Vec3>,
    pub stats: CollisionStats,
}

impl Collision {
    pub fn trace(&self, from: Vec3, to: Vec3, hull: Bounds, mask: u32) -> Trace {
        self.trace_if(from, to, hull, mask, |id| {
            id == 0 || self.initially_off.binary_search(&id).is_err()
        })
    }

    #[inline]
    pub fn trace_if(
        &self,
        from: Vec3,
        to: Vec3,
        hull: Bounds,
        mask: u32,
        include: impl Fn(u32) -> bool,
    ) -> Trace {
        let ray = Ray::new(from, to, hull);
        let mut best = Trace::clear(to);
        self.tree.visit(ray.bounds, mask, |item| {
            if best.all_solid || !include(item.entity) {
                return;
            }
            if item.sides == 0 {
                clip_tile(&ray, item, &self.grid, &mut best);
                return;
            }
            let Some(hit) = clip_brush(&ray, self.planes(item), EPSILON, self.rule) else {
                return;
            };
            if hit.start {
                best.start_solid = true;
                if !hit.end {
                    return;
                }
                best.all_solid = true;
                best.fraction = 0.0;
                best.normal = Vec3::ZERO;
            } else if hit.fraction < best.fraction {
                best.fraction = hit.fraction;
                best.normal = hit.normal;
            } else {
                return;
            }
            best.displacement = false;
            best.entity = item.entity;
            best.contents = item.contents;
        });
        if best.fraction < 1.0 {
            best.end = from + (to - from) * best.fraction;
        }
        best
    }

    pub fn point_contents(&self, p: Vec3, mask: u32) -> u32 {
        let mut bits = 0;
        self.tree.visit(Bounds::point(p), mask, |item| {
            if item.sides != 0
                && self
                    .planes(item)
                    .iter()
                    .all(|s| p.dot(s.normal) <= s.distance)
            {
                bits |= item.contents;
            }
        });
        bits
    }

    pub fn contacts(&self, from: Vec3, to: Vec3, hull: Bounds, mut f: impl FnMut(Contact)) {
        let ray = Ray::new(from, to, hull);
        self.tree.visit(ray.bounds, TRIGGER, |item| {
            if let Some(hit) = clip_brush(&ray, self.planes(item), 0.0, ContactRule::Crossing) {
                f(Contact {
                    entity: item.entity,
                    fraction: hit.fraction,
                    inside: hit.end,
                });
            }
        });
    }

    #[inline]
    fn planes(&self, item: &Item) -> &[Plane] {
        let start = item.start as usize;
        &self.planes[start..start + usize::from(item.sides)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DispVertex, Displacement};
    use anyhow::Result;

    fn standing() -> Bounds {
        Bounds::new(Vec3::new(-16., -16., 0.), Vec3::new(16., 16., 72.))
    }

    #[test]
    fn swept_feet_touch_floor_and_leave_cleanly() -> Result<()> {
        let mut b = CollisionBuilder::default();
        b.cuboid(
            Bounds::new(Vec3::splat(-100.), Vec3::new(100., 100., 0.)),
            PLAYERCLIP,
            5,
        )?;
        let c = b.finish();
        let p = Vec3::Z * 10.;
        let t = c.trace(p, -p, standing(), PLAYER_SOLID);
        assert_eq!(t.end.z, EPSILON);
        assert_eq!(t.normal, Vec3::Z);
        assert_eq!(t.entity, 5);
        assert!(!c.trace(t.end, p, standing(), PLAYER_SOLID).hit());
        assert!(!c.trace(p, -p, standing(), SOLID).hit());
        let inside = c.trace(-p, -p, standing(), PLAYER_SOLID);
        assert!(inside.all_solid && inside.start_solid);
        let leaving = c.trace(-p, p, standing(), PLAYER_SOLID);
        assert!(leaving.start_solid && !leaving.all_solid);
        assert_eq!(leaving.fraction, 1.0);
        Ok(())
    }

    #[test]
    fn approach_inside_clearance_is_distinct_from_plane_crossing() -> Result<()> {
        for rule in [ContactRule::Crossing, ContactRule::Padded] {
            let mut b = CollisionBuilder::default();
            b.cuboid(
                Bounds::new(Vec3::splat(-100.), Vec3::new(100., 100., 0.)),
                SOLID,
                0,
            )?;
            let world = b.finish_with_rule(rule);
            let above = world.trace(Vec3::Z, Vec3::Z * (EPSILON * 0.5), standing(), PLAYER_SOLID);
            assert_eq!(above.hit(), rule == ContactRule::Padded);
            assert_eq!(
                world
                    .trace(Vec3::Z, -Vec3::Z, standing(), PLAYER_SOLID)
                    .end
                    .z,
                EPSILON
            );
        }
        Ok(())
    }

    #[test]
    fn convex_trigger_sweep_and_volume_contents() -> Result<()> {
        let mut b = CollisionBuilder::default();
        for i in 0..100 {
            let at = Vec3::X * (i as f32 * 128.);
            b.cuboid(
                Bounds::point(at).expand(Vec3::new(0.5, 50., 50.)),
                TRIGGER,
                i,
            )?;
        }
        b.cuboid(
            Bounds::point(Vec3::ZERO).expand(Vec3::splat(1.)),
            WATER,
            200,
        )?;
        let c = b.finish();
        assert_eq!(c.point_contents(Vec3::ZERO, WATER), WATER);
        assert_eq!(c.point_contents(Vec3::X * 2., WATER), 0);
        let mut hits = Vec::new();
        c.contacts(-Vec3::X * 50., Vec3::X * 128., standing(), |h| hits.push(h));
        hits.sort_by_key(|h| h.entity);
        assert_eq!(hits.len(), 2);
        assert!(!hits[0].inside && hits[1].inside);
        assert_eq!(hits[0].fraction, 33.5 / 178.);
        Ok(())
    }

    fn slope(flags: u32) -> Collision {
        let mut builder = CollisionBuilder::default();
        let mut vertices = Vec::new();
        for y in 0..9 {
            for x in 0..9 {
                let position = Vec3::new(x as f32 * 32., y as f32 * 32., x as f32 * 16.);
                vertices.push(DispVertex {
                    flat: position,
                    position,
                    alpha: 0.,
                });
            }
        }
        builder.displacement(Displacement {
            face: 0,
            contents: SOLID,
            flags,
            width: 9,
            vertices,
        });
        builder.finish()
    }

    #[test]
    fn swept_triangle_surface_normal_and_grid_seams() {
        let world = slope(0);
        assert_eq!(world.stats.hull_triangles, 128);
        let normal = Vec3::new(-0.5, 0., 1.).normalize();
        for x in 16..=239 {
            let p = Vec3::new(x as f32, 128., 200.);
            let hit = world.trace(p, p - Vec3::Z * 240., standing(), PLAYER_SOLID);
            assert!(hit.hit());
            assert!(hit.normal.distance(normal) < 0.0001, "x={x} {hit:?}");
            let z = (x as f32 + 16.) * 0.5 + EPSILON / normal.z;
            assert!((hit.end.z - z).abs() < 0.0001, "x={x} {hit:?}");
        }
        assert_eq!(slope(4).stats.excluded_triangles, 128);
    }
}
