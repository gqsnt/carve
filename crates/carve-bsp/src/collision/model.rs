//! Small, independently queryable brush submodels. Only selected gameplay
//! entities need these. A model's enclosing box can include empty corners,
//! multiple disconnected solids or a hole between its constituent brushes.
use super::{Bounds, Collision, ContactRule, Plane, Ray, Vec3, clip_brush};
use anyhow::{Result, ensure};
use arrayvec::ArrayVec;

#[derive(Clone, Debug)]
pub struct BrushModel {
    parts: Box<[Brush]>,
}

#[derive(Clone, Debug)]
struct Brush {
    bounds: Bounds,
    planes: Box<[Plane]>,
    contents: u32,
}

/// Borrowed BSP piece from a bounded spatial query. Entity zero denotes
/// a world brush. Props and displacement grids are never returned here.
#[derive(Clone, Copy)]
pub struct BrushRef<'a> {
    pub bounds: Bounds,
    pub contents: u32,
    pub entity: u32,
    pub planes: &'a [Plane],
}

impl Collision {
    pub fn visit_brushes<'a>(
        &'a self,
        region: Bounds,
        mask: u32,
        mut visit: impl FnMut(BrushRef<'a>),
    ) {
        self.tree.visit(region, mask, |item| {
            if item.sides > 0 && item.start < self.first_prop {
                visit(BrushRef {
                    bounds: item.bounds,
                    contents: item.contents,
                    entity: item.entity,
                    planes: self.planes(item),
                });
            }
        });
    }

    /// Attribute a camera point trace without enlarging the movement Trace.
    /// A prop and the BSP world share entity zero. Check the actual contact,
    /// not just whether a prop's bounding box encloses the end point.
    pub fn point_hit_prop(&self, from: Vec3, to: Vec3, hit: &super::Trace) -> bool {
        if hit.entity != 0 || hit.displacement || hit.fraction >= 1. || self.stats.prop_hulls == 0 {
            return false;
        }
        let ray = Ray::new(from, to, Bounds::point(Vec3::ZERO));
        let mut found = false;
        self.tree.visit(ray.bounds, hit.contents, |item| {
            if !found && item.sides > 0 && item.start >= self.first_prop {
                found = clip_brush::<true>(
                    &ray,
                    self.planes(item),
                    super::EPSILON,
                    ContactRule::Crossing,
                )
                .is_some_and(|h| {
                    if h.start {
                        h.end && hit.all_solid
                    } else {
                        h.fraction == hit.fraction && h.normal == hit.normal
                    }
                });
            }
        });
        found
    }

    /// Retain the selected entity's brushes in map space, including bevels.
    /// The region comes from the model lump, with the entity transform applied.
    pub fn brush_model(&self, region: Bounds, mask: u32, entity: u32) -> Option<BrushModel> {
        if entity == 0 {
            return None;
        }
        let mut parts = Vec::new();
        self.tree.visit(region, mask, |item| {
            if item.entity == entity && item.sides > 0 {
                parts.push(Brush {
                    bounds: item.bounds,
                    planes: self.planes(item).into(),
                    contents: item.contents,
                });
            }
        });
        (!parts.is_empty()).then(|| BrushModel {
            parts: parts.into_boxed_slice(),
        })
    }
}

/// Ordered, disjoint portions of one tick spent inside a trigger.
pub type Intervals = ArrayVec<(f32, f32), 32>;

impl BrushModel {
    /// Copy only the pieces selected for a client-side outline.
    pub fn from_brushes(brushes: &[BrushRef<'_>]) -> Self {
        Self {
            parts: brushes
                .iter()
                .map(|b| Brush {
                    bounds: b.bounds,
                    planes: b.planes.into(),
                    contents: b.contents,
                })
                .collect(),
        }
    }

    pub(super) fn solids(&self) -> impl Iterator<Item = (u32, &[Plane])> {
        self.parts.iter().map(|b| (b.contents, b.planes.as_ref()))
    }

    pub fn parts(&self) -> impl ExactSizeIterator<Item = (Bounds, &[Plane])> {
        self.parts.iter().map(|b| (b.bounds, b.planes.as_ref()))
    }

    /// The common case can use just the six bounds values.
    pub fn is_box(&self, bounds: Bounds) -> bool {
        let [b] = self.parts.as_ref() else {
            return false;
        };
        b.planes.len() == 6 && super::build::axial_bounds(&b.planes) == Some(bounds)
    }

    pub fn overlaps(&self, position: Vec3, hull: Bounds) -> bool {
        let ray = Ray::new(position, position, hull);
        self.parts.iter().any(|b| {
            ray.bounds.overlaps(b.bounds)
                && clip_brush::<false>(&ray, &b.planes, 0., ContactRule::Crossing).is_some()
        })
    }

    /// Clip to each convex piece, then union the intervals. A brush seam
    /// inside a gate must never restart the clock or fire a second split.
    pub fn intervals(&self, from: Vec3, to: Vec3, hull: Bounds) -> Result<Intervals> {
        let mut out = Intervals::new();
        let ray = Ray::new(from, to, hull);
        for b in &self.parts {
            if !ray.bounds.overlaps(b.bounds) {
                continue;
            }
            let Some(hit) = clip_brush::<false>(&ray, &b.planes, 0., ContactRule::Crossing) else {
                continue;
            };
            let (mut a, mut z) = (hit.fraction, hit.leave);
            let first = out.partition_point(|&(_, end)| end < a);
            while first < out.len() && out[first].0 <= z {
                let (x, y) = out.remove(first);
                a = a.min(x);
                z = z.max(y);
            }
            ensure!(!out.is_full(), "too many disjoint brush crossings");
            out.insert(first, (a, z));
            if a == 0. && z == 1. {
                break;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::{CollisionBuilder, TRIGGER};

    #[test]
    fn union_across_seams_retains_holes_and_both_boundaries() -> Result<()> {
        let mut builder = CollisionBuilder::default();
        for (x, y) in [(7., 9.), (2., 4.), (1., 2.), (7., 8.)] {
            builder.cuboid(
                Bounds::new(Vec3::new(x, -2., -2.), Vec3::new(y, 2., 2.)),
                TRIGGER,
                1,
            )?;
        }
        let mask = Bounds::new(Vec3::new(1., -2., -2.), Vec3::new(9., 2., 2.));
        builder.cuboid(mask, TRIGGER, 2)?;
        let collision = builder.finish();
        let union = collision.brush_model(mask, TRIGGER, 1).unwrap();
        assert!(!union.is_box(mask));
        assert!(
            collision
                .brush_model(mask, TRIGGER, 2)
                .unwrap()
                .is_box(mask)
        );
        let hull = Bounds::point(Vec3::ZERO);
        assert_eq!(
            union.intervals(Vec3::ZERO, Vec3::X * 10., hull)?.as_slice(),
            &[(0.1, 0.4), (0.7, 0.9)]
        );
        assert_eq!(
            union.intervals(Vec3::X * 9., Vec3::X, hull)?.as_slice(),
            &[(0., 0.25), (0.625, 1.)]
        );
        assert!(!union.overlaps(Vec3::X * 5., hull));
        assert!(union.overlaps(Vec3::X * 5., hull.expand(Vec3::ONE)));
        Ok(())
    }

    #[test]
    fn trigger_oblique_face_clips_a_hull_in_both_directions() -> Result<()> {
        let bounds = Bounds::new(Vec3::splat(-10.), Vec3::splat(10.));
        let mut builder = CollisionBuilder::default();
        let mut planes: Vec<_> = [Vec3::X, Vec3::Y, Vec3::Z]
            .into_iter()
            .flat_map(|axis| [axis, -axis])
            .map(|normal| Plane {
                normal,
                distance: 10.,
            })
            .collect();
        planes.push(Plane {
            normal: Vec3::new(0.6, 0.8, 0.),
            distance: 0.,
        });
        builder.convex(bounds, &planes, TRIGGER, 1)?;
        let c = builder.finish();
        let v = c.brush_model(bounds, TRIGGER, 1).unwrap();
        assert!(!v.is_box(bounds));
        let hull = Bounds::point(Vec3::ZERO).expand(Vec3::ONE);
        let a = Vec3::new(1., -5., 0.);
        let b = Vec3::new(1., 5., 0.);
        assert!(!v.overlaps(b, hull));
        assert!(v.overlaps(a, hull));
        let f = v.intervals(a, b, hull)?[0];
        let r = v.intervals(b, a, hull)?[0];
        assert!((f.1 - 0.6).abs() < 0.000001 && (r.0 - 0.4).abs() < 0.000001);
        assert_eq!((f.0, r.1), (0., 1.));
        Ok(())
    }
}
