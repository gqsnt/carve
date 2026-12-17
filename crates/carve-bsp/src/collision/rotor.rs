//! Convex brush collision at an angular pose. BSP bevels belong to the
//! original orientation. A moving, axis-aligned player can also hit a
//! newly exposed edge, so rotate faces and reconstruct the separating axes.
use super::{
    Bounds, BrushModel, ContactRule, EPSILON, Plane, Ray, Trace, Vec3, sweep::clip_planes,
};
use anyhow::{Result, ensure};
use glam::{DVec3, Mat3};

/// Immutable contact rules for derived submodels. The BVH, stored
/// planes and map identity remain shared with the archival simulation.
#[derive(Default)]
pub struct BrushContacts(Vec<(u32, ContactShape)>);

pub(super) enum ContactShape {
    Tilted(Box<[Plane]>),
    StaticWall,
}

impl BrushContacts {
    pub fn heap_bytes(&self) -> usize {
        self.0.capacity() * size_of::<(u32, ContactShape)>()
            + self
                .0
                .iter()
                .map(|(_, shape)| match shape {
                    ContactShape::Tilted(planes) => std::mem::size_of_val(planes.as_ref()),
                    ContactShape::StaticWall => 0,
                })
                .sum::<usize>()
    }

    #[inline]
    pub(super) fn get(&self, first: u32) -> Option<&ContactShape> {
        let i = self.0.binary_search_by_key(&first, |pair| pair.0).ok()?;
        Some(&self.0[i].1)
    }
}

impl super::Collision {
    /// A solid brush is inset by half a unit during BSP decoding. Shifting
    /// a bevel by the same amount as a face leaves a fictitious lip on a
    /// tilted edge. Reproject the support planes of the *inset* polytope.
    pub fn brush_contacts(
        &self,
        is_block: impl Fn(u32) -> bool,
        is_wall: impl Fn(u32) -> bool,
    ) -> Result<BrushContacts> {
        let mut out = BrushContacts::default();
        let mut budget = 128_000_000usize;
        for item in &self.tree.items {
            if item.entity == 0
                || item.contents & super::PLAYER_SOLID == 0
                || item.start >= self.first_prop
            {
                continue;
            }
            let sides = self.planes(item);
            // A static func_wall uses BSP contact. Only undo the legacy
            // submodel inset when all six raw bounds attest to it. Thin
            // brushes, solidbsp and uninset synthetic solids pass through.
            if is_wall(item.entity)
                && let Some(bounds) = super::build::axial_bounds(sides)
                && bounds.expand(Vec3::splat(0.5)) == item.bounds
            {
                out.0.push((item.start, ContactShape::StaticWall));
                continue;
            }
            if item.sides <= 6 || !is_block(item.entity) {
                continue;
            }
            let work = sides
                .len()
                .checked_pow(3)
                .and_then(|n| budget.checked_sub(n));
            budget = work.ok_or_else(|| anyhow::anyhow!("excessive block bevel work"))?;
            let piece = Piece::read(item.contents, sides, Vec3::ZERO)?;
            let mut planes = sides.to_vec();
            for plane in &mut planes {
                // BrushContacts that no longer touch even one vertex must be moved
                // inwards. Don't perturb actual faces by a rounding error.
                let d = piece
                    .vertices
                    .iter()
                    .map(|v| plane.normal.dot(*v))
                    .fold(f32::NEG_INFINITY, f32::max);
                if plane.distance - d > EPSILON / 8. {
                    plane.distance = d;
                }
            }
            if planes != sides {
                out.0
                    .push((item.start, ContactShape::Tilted(planes.into_boxed_slice())));
            }
        }
        out.0.sort_unstable_by_key(|pair| pair.0);
        Ok(out)
    }
}

/// Offsets are relative to the hinge to keep the arithmetic local.
pub struct Rotor {
    entity: u32,
    pivot: Vec3,
    pieces: Box<[Piece]>,
}

struct Piece {
    bounds: Bounds,
    contents: u32,
    sides: Box<[Plane]>,
    vertices: Box<[Vec3]>,
    edges: Box<[Vec3]>,
    cuboid: bool,
}

impl Rotor {
    pub fn new(entity: u32, pivot: Vec3, model: &BrushModel) -> Result<Self> {
        ensure!(pivot.is_finite(), "non-finite hinge");
        let mut pieces = Vec::new();
        let mut budget = 16_000_000usize;
        for (contents, sides) in model.solids() {
            ensure!(
                sides.len() <= 128 && pieces.len() < 256,
                "excessive rotating brush complexity"
            );
            budget = budget
                .checked_sub(sides.len().pow(3))
                .ok_or_else(|| anyhow::anyhow!("excessive hinge work"))?;
            pieces.push(Piece::read(contents, sides, pivot)?);
        }
        Ok(Self {
            entity,
            pivot,
            pieces: pieces.into_boxed_slice(),
        })
    }

    /// Sweep at a fixed orientation. World movement of the hinge itself
    /// is handled separately by the runner's pusher step.
    pub fn trace(&self, rotation: Mat3, from: Vec3, to: Vec3, hull: Bounds, mask: u32) -> Trace {
        let ray = Ray::new(from - self.pivot, to - self.pivot, hull);
        let mut best = Trace::clear(to);
        for p in &self.pieces {
            if p.contents & mask == 0 {
                continue;
            }
            let bounds = p.bounds.transformed(rotation, Vec3::ZERO);
            if !bounds.overlaps(ray.bounds) {
                continue;
            }
            let Some(hit) = clip_planes::<true>(
                &ray,
                p.axes(rotation, bounds),
                EPSILON,
                ContactRule::Crossing,
            ) else {
                continue;
            };
            if hit.start {
                best.start_solid = true;
                if !hit.end {
                    continue;
                }
                best.all_solid = true;
                best.fraction = 0.;
                best.normal = Vec3::ZERO;
            } else if hit.fraction < best.fraction {
                best.fraction = hit.fraction;
                best.normal = hit.normal;
            } else {
                continue;
            }
            best.entity = self.entity;
            best.contents = p.contents;
            if best.all_solid {
                break;
            }
        }
        if best.fraction < 1. {
            best.end = from + (to - from) * best.fraction;
        }
        best
    }
}

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

impl Piece {
    // At load time intersect each pair of planes and clip its line
    // against the rest. An interval of positive length is a convex edge.
    fn read(contents: u32, input: &[Plane], pivot: Vec3) -> Result<Self> {
        let sides = input
            .iter()
            .map(|p| Plane {
                normal: p.normal,
                distance: (f64::from(p.distance) - p.normal.as_dvec3().dot(pivot.as_dvec3()))
                    as f32,
            })
            .collect::<Box<[_]>>();
        let mut vertices = Vec::<Vec3>::new();
        let mut edges = Vec::<Vec3>::new();
        for (i, p) in sides.iter().enumerate() {
            let a = p.normal.as_dvec3();
            for (j, q) in sides[..i].iter().enumerate() {
                let b = q.normal.as_dvec3();
                let direction = a.cross(b);
                let det = direction.length_squared();
                if det < 1e-14 {
                    continue;
                }
                let at = (b.cross(direction) * f64::from(p.distance)
                    + direction.cross(a) * f64::from(q.distance))
                    / det;
                let axis = direction / det.sqrt();
                let Some((lo, hi)) = segment(&sides, i, j, at, axis) else {
                    continue;
                };
                for x in [lo, hi] {
                    let v = (at + axis * x).as_vec3();
                    ensure!(
                        v.is_finite() && v.abs().max_element() <= 1e7,
                        "invalid hinge extent"
                    );
                    if vertices
                        .iter()
                        .all(|other| other.distance_squared(v) > 1e-10)
                    {
                        ensure!(vertices.len() < 256, "too many rotating vertices");
                        vertices.push(v);
                    }
                }
                let unit = axis.as_vec3();
                if edges
                    .iter()
                    .all(|other| other.cross(unit).length_squared() > 1e-10)
                {
                    ensure!(edges.len() < 384, "too many rotating edges");
                    edges.push(unit);
                }
            }
        }
        ensure!(vertices.len() >= 4, "degenerate rotating solid");
        let bounds = vertices
            .iter()
            .fold(Bounds::EMPTY, |b, &v| b.union(Bounds::point(v)));
        let cuboid = edges.len() == 3 && edges.iter().all(|e| AXES.contains(&e.abs()));
        Ok(Self {
            bounds,
            contents,
            sides,
            vertices: vertices.into_boxed_slice(),
            edges: edges.into_boxed_slice(),
            cuboid,
        })
    }

    fn axes(&self, r: Mat3, b: Bounds) -> impl Iterator<Item = Plane> + '_ {
        let faces = self.sides.iter().map(move |p| Plane {
            normal: r * p.normal,
            distance: p.distance,
        });
        // A cuboid rotated about a coordinate axis only needs the original
        // faces and the world bounds. The other cross products coincide.
        let simple = self.cuboid && AXES.iter().any(|&axis| (r * axis).abs() == axis);
        let dirs = self
            .edges
            .iter()
            .flat_map(move |&e| {
                let edge = r * e;
                AXES.into_iter().filter_map(move |a| {
                    let n = edge.cross(a);
                    (n.length_squared() > 1e-10).then(|| n.normalize())
                })
            })
            .take(if simple { 0 } else { usize::MAX });
        let inverse = r.transpose();
        let supports = move |n: Vec3| {
            let local = inverse * n;
            let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
            for &v in &self.vertices {
                let t = v.dot(local);
                lo = lo.min(t);
                hi = hi.max(t);
            }
            [
                Plane {
                    normal: n,
                    distance: hi,
                },
                Plane {
                    normal: -n,
                    distance: -lo,
                },
            ]
        };
        let world = AXES.into_iter().enumerate().flat_map(move |(i, n)| {
            if simple {
                [
                    Plane {
                        normal: n,
                        distance: b.max[i],
                    },
                    Plane {
                        normal: -n,
                        distance: -b.min[i],
                    },
                ]
            } else {
                supports(n)
            }
        });
        faces.chain(world).chain(dirs.flat_map(supports))
    }
}

fn segment(sides: &[Plane], i: usize, j: usize, at: DVec3, axis: DVec3) -> Option<(f64, f64)> {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (k, p) in sides.iter().enumerate() {
        if k == i || k == j {
            continue;
        }
        let n = p.normal.as_dvec3();
        let gap = f64::from(p.distance) - n.dot(at);
        let speed = n.dot(axis);
        if speed > 1e-10 {
            hi = hi.min(gap / speed);
        } else if speed < -1e-10 {
            lo = lo.max(gap / speed);
        } else if gap < -1e-6 {
            return None;
        }
        if hi - lo < 1e-5 {
            return None;
        }
    }
    Some((lo, hi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::{CollisionBuilder, SOLID};
    use glam::DVec2;

    /// Independent planar construction. Take the convex hull of every
    /// door vertex minus every foot-box corner in double precision.
    fn perimeter(mut points: Vec<DVec2>) -> Vec<DVec2> {
        points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        let mut polygon = Vec::<DVec2>::new();
        for _ in 0..2 {
            let start = polygon.len();
            for &p in &points {
                while polygon.len() >= start + 2 {
                    let i = polygon.len() - 2;
                    let a = polygon[i];
                    if (polygon[i + 1] - a).perp_dot(p - a) > 0. {
                        break;
                    }
                    polygon.pop();
                }
                polygon.push(p);
            }
            polygon.pop();
            points.reverse();
        }
        polygon
    }

    fn crossing(path: &[DVec2], a: DVec2, b: DVec2) -> Option<f64> {
        let mut best = f64::INFINITY;
        for i in 0..path.len() {
            let v = path[i];
            let line = path[(i + 1) % path.len()] - v;
            let det = (b - a).perp_dot(line);
            if det.abs() < 1e-10 {
                continue;
            }
            let edge = (v - a).perp_dot(b - a) / det;
            let t = (v - a).perp_dot(line) / det;
            if (0. ..=1.).contains(&edge) && (0. ..=1.).contains(&t) {
                best = best.min(t);
            }
        }
        best.is_finite().then_some(best)
    }

    #[test]
    fn hinge_sweeps_match_explicit_minkowski_hulls() -> Result<()> {
        let pivot = Vec3::new(14900., -14210., 32.);
        let hull = Bounds::new(Vec3::new(-16., -16., 0.), Vec3::new(16., 16., 62.));
        let mut hits = 0;
        for triangle in [false, true] {
            let lo = Vec3::new(0., -1., -24.);
            let hi = Vec3::new(56., 1., 88.);
            let bounds = Bounds::new(lo + pivot, hi + pivot);
            let mut b = CollisionBuilder::default();
            let mut corners = vec![
                lo.truncate(),
                Vec3::new(56., -1., 0.).truncate(),
                Vec3::new(0., 1., 0.).truncate(),
            ];
            if triangle {
                // Use a wider triangular leaf with an exact 3:4:5 diagonal.
                let lo = Vec3::new(0., 0., -24.);
                let hi = Vec3::new(32., 24., 88.);
                let box3 = Bounds::new(lo + pivot, hi + pivot);
                let mut planes = vec![];
                for n in [
                    -Vec3::X,
                    -Vec3::Y,
                    Vec3::Z,
                    -Vec3::Z,
                    Vec3::new(0.6, 0.8, 0.),
                ] {
                    let point = if n.z > 0. {
                        hi
                    } else if n.x > 0. {
                        Vec3::X * 32.
                    } else {
                        lo
                    };
                    planes.push(Plane {
                        normal: n,
                        distance: n.dot(pivot + point),
                    });
                }
                b.convex(box3, &planes, SOLID, 3)?;
                corners = vec![
                    lo.truncate(),
                    Vec3::X.truncate() * 32.,
                    Vec3::Y.truncate() * 24.,
                ];
            } else {
                b.cuboid(bounds, SOLID, 3)?;
                corners.push(hi.truncate());
            }
            let world = b.finish();
            let model = world
                .brush_model(bounds.expand(Vec3::splat(30.)), SOLID, 3)
                .unwrap();
            let rotor = Rotor::new(3, pivot, &model)?;
            for degree in -90..90 {
                let angle = (degree as f32 + 0.125).to_radians();
                let matrix = Mat3::from_rotation_z(angle);
                let (s, c) = libm::sincos(f64::from(angle));
                let mut points = vec![];
                for v in &corners {
                    let p = v.as_dvec2();
                    let q = DVec2::new(c * p.x - s * p.y, s * p.x + c * p.y);
                    for i in [-16., 16.] {
                        for j in [-16., 16.] {
                            points.push(q + DVec2::new(i, j));
                        }
                    }
                }
                let boundary = perimeter(points);
                for k in -10..=10 {
                    for side in [-1., 1.] {
                        let shift = k as f32 * 7.451 + 0.737;
                        let a = pivot + Vec3::new(shift, -side * 120., 0.);
                        let b = pivot + Vec3::new(shift + 3., side * 120., 0.);
                        let p = (a - pivot).truncate().as_dvec2();
                        let q = (b - pivot).truncate().as_dvec2();
                        let expected = crossing(&boundary, p, q);
                        let tr = rotor.trace(matrix, a, b, hull, SOLID);
                        assert_eq!(
                            tr.hit(),
                            expected.is_some(),
                            "{triangle} {degree} {k} {side}"
                        );
                        if let Some(t) = expected {
                            hits += 1;
                            assert_eq!(tr.entity, 3);
                            let delta = q - p;
                            let d = (t - f64::from(tr.fraction))
                                * (-delta.dot(tr.normal.truncate().as_dvec2()));
                            assert!(
                                (d - f64::from(EPSILON)).abs() < 0.002,
                                "{triangle} {degree} {k} {side} {d}"
                            );
                        }
                    }
                }
            }
        }
        assert!(hits > 5000);
        Ok(())
    }
}
