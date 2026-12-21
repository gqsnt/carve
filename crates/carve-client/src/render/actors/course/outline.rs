//! Recover the visible edges from a mapper's convex pieces. Only runs
//! when the F8 course or inspector neighborhood changes. No map render materials are required.
use anyhow::{Result, ensure};
use carve_bsp::{
    Bounds, Vec3,
    collision::{BrushModel, Plane},
};

pub(super) struct Edge {
    pub a: Vec3,
    pub b: Vec3,
    pub normal: Vec3,
    pub floor: bool,
}

/// Intersect the two supporting planes and trim their line to all the
/// remaining half spaces. Work in f64 here to avoid unstable distant corners.
fn segment(p: Plane, q: Plane, planes: &[Plane]) -> Option<(Vec3, Vec3)> {
    let n = p.normal.as_dvec3();
    let m = q.normal.as_dvec3();
    let direction = n.cross(m);
    let len2 = direction.length_squared();
    if len2 < 1e-12 {
        return None;
    }
    let origin = (m.cross(direction) * f64::from(p.distance)
        + direction.cross(n) * f64::from(q.distance))
        / len2;
    let axis = direction / len2.sqrt();
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for plane in planes {
        let v = plane.normal.as_dvec3();
        let k = v.dot(axis);
        let room = f64::from(plane.distance) - v.dot(origin);
        if k.abs() < 1e-10 {
            if room < -0.003 {
                return None;
            }
        } else if k < 0. {
            lo = lo.max(room / k);
        } else {
            hi = hi.min(room / k);
        }
    }
    if !lo.is_finite() || !hi.is_finite() || hi - lo < 0.05 {
        return None;
    }
    Some((
        (origin + axis * lo).as_vec3(),
        (origin + axis * hi).as_vec3(),
    ))
}

// Test the four sectors around a candidate. An internal seam has material
// on both sides, or on exactly two adjacent sectors of one flat face.
// Split at partial overlaps so a notch only removes its own part of a line.
fn exterior(
    model: &BrushModel,
    a: Vec3,
    b: Vec3,
    p: Vec3,
    q: Vec3,
    mut edge: impl FnMut(Vec3, Vec3),
) -> Result<()> {
    if model.parts().len() == 1 {
        edge(a, b);
        return Ok(());
    }
    let sum = (p + q).normalize_or_zero() * 0.06;
    let diff = (p - q).normalize_or_zero() * 0.06;
    let hull = Bounds::point(Vec3::ZERO);
    let mut cuts = vec![0., 1.];
    let mut spans = Vec::with_capacity(4);
    for d in [sum, diff, -sum, -diff] {
        let intervals = model.intervals(a + d, b + d, hull)?;
        for &(lo, hi) in &intervals {
            cuts.extend([lo, hi]);
        }
        spans.push(intervals);
    }
    cuts.sort_unstable_by(f32::total_cmp);
    for pair in cuts.windows(2) {
        let u = (pair[0] + pair[1]) * 0.5;
        let inside = |i: usize| spans[i].iter().any(|&(s, t)| s <= u && u <= t);
        if inside(0) ^ inside(1) ^ inside(2) ^ inside(3) {
            let from = a.lerp(b, pair[0]);
            let to = a.lerp(b, pair[1]);
            if from.distance_squared(to) > 0.0025 {
                edge(from, to);
            }
        }
    }
    Ok(())
}

/// Each pair of support planes has to visit every other side.
pub(super) fn work(counts: impl Iterator<Item = usize>) -> usize {
    let (pairs, sides) = counts.fold((0usize, 0usize), |(pairs, sides), n| {
        (
            pairs.saturating_add(n.saturating_pow(2)),
            sides.saturating_add(n),
        )
    });
    pairs.saturating_mul(sides)
}

pub(super) fn edges(model: &BrushModel, budget: &mut usize) -> Result<Vec<Edge>> {
    let cost = work(model.parts().map(|(_, planes)| planes.len()));
    ensure!(cost <= *budget, "brush outline exceeds work limit");
    *budget -= cost;
    let mut out = vec![];
    for (bounds, planes) in model.parts() {
        let outer = bounds.expand(Vec3::splat(1.));
        for (i, &p) in planes.iter().enumerate() {
            for &q in &planes[..i] {
                let Some((a, b)) = segment(p, q, planes) else {
                    continue;
                };
                if !outer.contains(a) || !outer.contains(b) {
                    continue;
                }
                let (p, q) = (p.normal, q.normal);
                let floor = p.z.min(q.z) < -0.9999;
                let normal = if p.z.abs() < q.z.abs() { p } else { q };
                exterior(model, a, b, p, q, |a, b| {
                    out.push(Edge {
                        a,
                        b,
                        normal,
                        floor,
                    })
                })?;
                ensure!(out.len() <= 8192, "too many brush edges");
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_bsp::collision::{CollisionBuilder, TRIGGER};
    #[test]
    fn remove_flat_seams_and_keep_exposed_part_of_cutout() -> Result<()> {
        let mut b = CollisionBuilder::default();
        let a = Bounds::new(Vec3::ZERO, Vec3::new(20., 40., 35.));
        let c = Bounds::new(Vec3::new(20., 0., 0.), Vec3::new(40., 20., 35.));
        b.cuboid(a, TRIGGER, 1)?;
        b.cuboid(c, TRIGGER, 1)?;
        let map = b.finish();
        let shape = map.brush_model(a.union(c), TRIGGER, 1).unwrap();
        let lines = edges(&shape, &mut 100000)?;
        let mut seam = 0.;
        let mut perimeter = 0.;
        for e in lines.iter().filter(|e| e.floor) {
            let d = e.a.distance(e.b);
            if e.a.x == 20. && e.b.x == 20. {
                assert!(e.a.y.min(e.b.y) >= 19.99);
                seam += d;
            }
            perimeter += d;
        }
        assert!((perimeter - 160.).abs() < 0.05, "{perimeter}");
        assert!((seam - 20.).abs() < 0.05, "{seam}");
        assert!(edges(&shape, &mut 0).is_err());
        Ok(())
    }
}
