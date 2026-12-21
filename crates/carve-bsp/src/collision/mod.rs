//! Hull sweeps against convex map brushes (including bevels) and one-sided
//! displacement triangles. Queries are read-only and use no scratch allocator.
mod build;
pub mod cooked;
mod model;
pub use model::{BrushModel, BrushRef, Intervals};
mod rotor;
pub use rotor::{BrushContacts, Rotor};
mod props;
pub use props::{Hull, read_hulls, write_hulls};
mod sweep;
mod tree;

use crate::{Bounds, Vec3};
use sweep::{Ray, clip_brush, clip_tile};
use tree::Tree;

pub use build::{CollisionBuilder, CollisionStats, Level};

/// The BSP digest covers only framed, decoded simulation lumps. Neither
/// texture bytes nor a changed compression level should partition scores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct ContentIdentity {
    pub map_sha256: [u8; 32],
    pub supplement_sha256: [u8; 32],
}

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
    pub content: ContentIdentity,
    rule: ContactRule,
    tree: Tree,
    initially_off: Vec<u32>,
    first_prop: u32,
    planes: Vec<Plane>,
    grid: Vec<Vec3>,
    pub stats: CollisionStats,
}

impl Collision {
    /// World-space compact convex solids, excluding BSP brushes and grids.
    pub fn prop_hulls(&self) -> impl Iterator<Item = (Bounds, &[Plane])> {
        self.tree
            .items
            .iter()
            .filter(|v| v.sides > 0 && v.start >= self.first_prop)
            .map(|v| (v.bounds, self.planes(v)))
    }
    pub fn trace(&self, from: Vec3, to: Vec3, hull: Bounds, mask: u32) -> Trace {
        self.trace_if(from, to, hull, mask, |id| {
            id == 0 || self.initially_off.binary_search(&id).is_err()
        })
    }

    pub fn trace_if(
        &self,
        from: Vec3,
        to: Vec3,
        hull: Bounds,
        mask: u32,
        include: impl Fn(u32) -> bool,
    ) -> Trace {
        self.queries().trace_if(from, to, hull, mask, include)
    }

    pub fn point_contents(&self, p: Vec3, mask: u32) -> u32 {
        self.queries().point_contents(p, mask)
    }

    pub fn contacts(&self, from: Vec3, to: Vec3, hull: Bounds, f: impl FnMut(Contact)) {
        self.queries().contacts(from, to, hull, f)
    }

    pub fn queries(&self) -> Queries<'_> {
        Queries {
            world: self,
            brush_contacts: None,
            region: Bounds::EMPTY,
            nearby: arrayvec::ArrayVec::new(),
        }
    }

    /// Reuse a single broad-phase walk for nearby traces on one movement
    /// step. Gather every mask in the original BVH traversal order.
    pub fn nearby(&self, region: Bounds) -> Queries<'_> {
        let mut batch = self.queries();
        batch.region = region;
        self.tree.visit(region, u32::MAX, |item| {
            if batch.nearby.try_push(item).is_err() {
                batch.region = Bounds::EMPTY;
            }
        });
        batch
    }

    #[inline]
    fn planes(&self, item: &Item) -> &[Plane] {
        let start = item.start as usize;
        &self.planes[start..start + usize::from(item.sides)]
    }
}

pub struct Queries<'a> {
    world: &'a Collision,
    brush_contacts: Option<&'a BrushContacts>,
    region: Bounds,
    nearby: arrayvec::ArrayVec<&'a Item, 32>,
}

impl<'a> Queries<'a> {
    #[inline]
    pub fn with_brush_contacts(mut self, brush_contacts: &'a BrushContacts) -> Self {
        self.brush_contacts = Some(brush_contacts);
        self
    }

    #[inline]
    fn visit(&self, bounds: Bounds, mask: u32, mut visit: impl FnMut(&Item)) {
        // A dense cluster, a deflection, a long water or ladder probe, or
        // motion beyond the estimate always falls back to the full tree.
        if self.region.min.cmple(bounds.min).all() && self.region.max.cmpge(bounds.max).all() {
            for &item in &self.nearby {
                if item.contents & mask != 0 && bounds.overlaps(item.bounds) {
                    visit(item);
                }
            }
        } else {
            self.world.tree.visit(bounds, mask, visit);
        }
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
        self.visit(ray.bounds, mask, |item| {
            if best.all_solid || !include(item.entity) {
                return;
            }
            if item.sides == 0 {
                clip_tile(&ray, item, &self.world.grid, &mut best);
                return;
            }
            let hit = if item.entity != 0
                && let Some(shape) = self.brush_contacts.and_then(|table| table.get(item.start))
            {
                match shape {
                    rotor::ContactShape::StaticWall => sweep::clip_planes::<false>(
                        &ray,
                        self.world.planes(item).iter().map(|p| Plane {
                            distance: p.distance + 0.5,
                            ..*p
                        }),
                        EPSILON,
                        self.world.rule,
                    ),
                    rotor::ContactShape::Tilted(sides) => {
                        // A vertical support probe includes the 1/32 clearance
                        // at its far end. Lateral motion must actually cross the
                        // bevel, otherwise a glancing pass sticks to the wall.
                        if from.z > to.z && from.truncate() == to.truncate() {
                            clip_brush::<false>(&ray, sides, EPSILON, ContactRule::Padded)
                        } else {
                            clip_brush::<true>(&ray, sides, EPSILON, ContactRule::Crossing)
                        }
                    }
                }
            } else if item.start >= self.world.first_prop {
                clip_brush::<true>(
                    &ray,
                    self.world.planes(item),
                    EPSILON,
                    ContactRule::Crossing,
                )
            } else {
                clip_brush::<false>(&ray, self.world.planes(item), EPSILON, self.world.rule)
            };
            let Some(hit) = hit else { return };
            if hit.start {
                best.start_solid = true;
                if !hit.end {
                    return;
                }
                best.all_solid = true;
                best.fraction = 0.0;
                best.normal = Vec3::ZERO;
            // At a V seam both approach fractions can clamp to zero.
            // Approximate a near-child-first BSP walk by preferring the
            // face opposing the motion least, independent of BVH packing.
            } else if hit.fraction < best.fraction
                || (hit.fraction == 0. && best.fraction == 0. && !best.displacement && {
                    let approach = (hit.normal - best.normal).dot(to - from);
                    // On a perfectly symmetric split visit the positive
                    // half-space first (the inward normal is negative).
                    approach > 0.
                        || (approach == 0. && hit.normal.to_array() < best.normal.to_array())
                })
            {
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
        self.visit(Bounds::point(p), mask, |item| {
            if item.sides != 0
                && self
                    .world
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
        self.visit(ray.bounds, TRIGGER, |item| {
            if let Some(hit) =
                clip_brush::<false>(&ray, self.world.planes(item), 0.0, ContactRule::Crossing)
            {
                f(Contact {
                    entity: item.entity,
                    fraction: hit.fraction,
                    inside: hit.end,
                });
            }
        });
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
    fn batch_matches_direct_traces_including_escapes_and_overflow() -> Result<()> {
        let mut b = CollisionBuilder::default();
        for i in 0..96 {
            let at = Vec3::new(i as f32 * 4. - 192., 0., 10.);
            b.cuboid(
                Bounds::point(at).expand(Vec3::new(1.75, 20., 16.)),
                [TRIGGER, SOLID, WATER, LADDER][i as usize % 4],
                i,
            )?;
        }
        let world = b.finish();
        let direct = world.queries();
        let hull = standing();
        for radius in [60., 250.] {
            let batch = world.nearby(Bounds::new(
                Vec3::splat(-radius),
                Vec3::new(radius, radius, 128.),
            ));
            assert_eq!(batch.region == Bounds::EMPTY, radius == 250.);
            for i in -240..=240 {
                let from = Vec3::new(i as f32, 0., 10.);
                let to = from + Vec3::new(-15., 4., -24.);
                let run = |q: &Queries<'_>| {
                    let mut contacts = Vec::new();
                    q.contacts(from, to, hull, |h| {
                        contacts.push((h.entity, h.inside, h.fraction))
                    });
                    let solid = q.trace_if(from, to, hull, PLAYER_SOLID | LADDER, |e| e % 3 != 0);
                    (contacts, solid, q.point_contents(from, WATER))
                };
                assert_eq!(run(&batch), run(&direct));
            }
        }
        Ok(())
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
    fn zero_time_trough_ties_follow_motion_not_insertion_order() -> Result<()> {
        for order in [[1., -1.], [-1., 1.]] {
            let mut b = CollisionBuilder::default();
            let bounds = Bounds::point(Vec3::ZERO).expand(Vec3::splat(100.));
            for sign in order {
                let mut planes = [Plane {
                    normal: Vec3::Z,
                    distance: 0.,
                }; 6];
                for (p, n) in
                    planes
                        .iter_mut()
                        .zip([Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, -Vec3::Z])
                {
                    *p = Plane {
                        normal: n,
                        distance: 100.,
                    };
                }
                planes[5].normal = Vec3::new(0., 0.8 * sign, 0.6);
                b.convex(bounds, &planes, SOLID, 0)?;
            }
            let c = b.finish();
            for y in [-0.25, 0., 0.25] {
                let tr = c.trace(
                    Vec3::Z * 0.02,
                    Vec3::new(5., y, -1.),
                    Bounds::point(Vec3::ZERO),
                    PLAYER_SOLID,
                );
                assert_eq!(tr.fraction, 0.);
                assert!(!tr.start_solid);
                assert_eq!(tr.normal.y, if y > 0. { 0.8 } else { -0.8 });
            }
        }
        Ok(())
    }

    #[test]
    fn prop_corner_requires_overlapping_unpadded_intervals() -> Result<()> {
        let mut b = CollisionBuilder::default();
        b.cuboid(Bounds::new(-Vec3::ONE, Vec3::ONE), SOLID, 0)?;
        let mut world = b.finish();
        world.first_prop = 0;
        let point = Bounds::point(Vec3::ZERO);
        let from = Vec3::new(1.04, 0.99, 0.);
        // Y is already outside at t = 1/9, X only enters at t = 1/2.
        let miss = world.trace(from, Vec3::new(0.96, 1.08, 0.), point, SOLID);
        assert!(!miss.hit());
        let hit = world.trace(from, Vec3::new(0.96, 1.005, 0.), point, SOLID);
        assert_eq!(hit.normal, Vec3::X);
        assert_eq!(hit.end.x, 1. + EPSILON);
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
