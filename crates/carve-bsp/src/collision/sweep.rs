use super::{Bounds, ContactRule, EPSILON, Item, Plane, Trace, Vec3};

pub(super) struct Ray {
    start: Vec3,
    end: Vec3,
    half: Vec3,
    pub bounds: Bounds,
}

impl Ray {
    #[inline]
    pub fn new(from: Vec3, to: Vec3, hull: Bounds) -> Self {
        let center = hull.center();
        Self {
            start: from + center,
            end: to + center,
            half: hull.half_size(),
            bounds: hull
                .translated(from)
                .union(hull.translated(to))
                .expand(Vec3::splat(EPSILON)),
        }
    }
}

pub(super) struct Hit {
    pub leave: f32,
    pub fraction: f32,
    pub normal: Vec3,
    pub start: bool,
    pub end: bool,
}

/// Intersect the interval inside every halfspace. A moving trace backs off
/// from the entering plane in world units. Trigger queries use exact overlap.
#[inline]
pub(super) fn clip_brush<const PROP: bool>(
    ray: &Ray,
    planes: &[Plane],
    epsilon: f32,
    rule: ContactRule,
) -> Option<Hit> {
    clip_planes::<PROP>(ray, planes.iter().copied(), epsilon, rule)
}

#[inline]
pub(super) fn clip_planes<const PROP: bool>(
    ray: &Ray,
    planes: impl Iterator<Item = Plane>,
    epsilon: f32,
    rule: ContactRule,
) -> Option<Hit> {
    // A prop is a convex mesh leaf, not a BSP brush. Compute the
    // intersection on the actual shape before backing off from the contact
    // plane. Padding each interval first creates spurious corner contacts.
    let margin = if PROP { 0. } else { epsilon };
    let mut backed_off = 0.;
    let mut enter = -f32::INFINITY;
    let mut leave = 1.0;
    let mut normal = Vec3::ZERO;
    let mut start = true;
    let mut end = true;
    for p in planes {
        let dot = |v: Vec3| {
            let t = p.normal * v;
            t.x + (t.y + t.z)
        };
        // Add extents one axis at a time. Summing the support first
        // changes the contact by an ULP in distant, narrow surf troughs.
        let projection = p.normal.abs() * ray.half;
        let expanded = p.distance + projection.x + projection.y + projection.z;
        let a = dot(ray.start) - expanded;
        let b = dot(ray.end) - expanded;
        let a_out = a > 0.0 || (a == 0.0 && epsilon > 0.0);
        let b_out = b > 0.0 || (b == 0.0 && epsilon > 0.0);
        if a_out {
            if b >= a || (b > 0. && (rule == ContactRule::Crossing || b >= epsilon)) {
                return None;
            }
            start = false;
            end &= !b_out;
            let f = (a - margin) / (a - b);
            if f > enter {
                normal = p.normal;
                enter = f;
                if PROP {
                    backed_off = (a - epsilon) / (a - b);
                }
            }
        } else if b_out {
            end = false;
            let f = (a + margin) / (a - b);
            if f < leave {
                leave = f;
            }
        }
        if enter > leave {
            return None;
        }
    }
    Some(Hit {
        leave,
        fraction: if PROP { backed_off } else { enter }.max(0.0),
        normal,
        start,
        end,
    })
}

/// Each tile references a 5x5 window in a shared displacement grid.
pub(super) fn clip_tile(ray: &Ray, item: &Item, grid: &[Vec3], best: &mut Trace) {
    let w = usize::from(item.stride);
    for row in 0..4 {
        for col in 0..4 {
            let i = item.start as usize + row * w + col;
            let (a, b, c, d) = (grid[i], grid[i + w], grid[i + w + 1], grid[i + 1]);
            let quad = Bounds::new(a.min(b).min(c).min(d), a.max(b).max(c).max(d));
            if !ray.bounds.overlaps(quad) {
                continue;
            }
            if (row + col) & 1 == 0 {
                triangle(ray, item, [a, b, c], best);
                triangle(ray, item, [a, c, d], best);
            } else {
                triangle(ray, item, [a, b, d], best);
                triangle(ray, item, [d, b, c], best);
            }
        }
    }
}

/// Swept separating axes for a box and a triangle. Triangle storage follows
/// Source's clockwise face convention. The reverse side is open.
fn triangle(ray: &Ray, item: &Item, [a, b, c]: [Vec3; 3], best: &mut Trace) {
    let ab = b - a;
    let ac = c - a;
    let Some(n) = ac.cross(ab).try_normalize() else {
        return;
    };
    let delta = ray.end - ray.start;
    if n.dot(delta) > 0.0 {
        return;
    }
    let p = ray.start - a;
    let mut enter = -f32::INFINITY;
    let mut exit = 1.0_f32;
    let mut normal = n;
    let mut start = true;
    let mut end = true;

    // Project in triangle-local space to retain precision on large maps.
    let mut test = |axis: Vec3| {
        let b = axis.dot(ab);
        let c = axis.dot(ac);
        let h = axis.abs().dot(ray.half);
        let lo = 0.0_f32.min(b).min(c) - h;
        let hi = 0.0_f32.max(b).max(c) + h;
        let x = p.dot(axis);
        let v = delta.dot(axis);
        start &= x > lo && x < hi;
        end &= x + v > lo && x + v < hi;
        if v == 0.0 {
            return x >= lo && x <= hi;
        }
        let (near, far, sign) = if v > 0.0 {
            (lo, hi, -1.0)
        } else {
            (hi, lo, 1.0)
        };
        let f = (near - x) / v;
        if f > enter {
            enter = f;
            normal = axis * sign;
        }
        exit = exit.min((far - x) / v);
        enter <= exit && exit >= 0.0
    };
    if !test(n) {
        return;
    }
    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
        if !test(axis) {
            return;
        }
        for edge in [ab, ac, c - b] {
            let axis = edge.cross(axis);
            if axis.length_squared() > 1.0e-12 && !test(axis) {
                return;
            }
        }
    }
    if start {
        best.start_solid = true;
        if end {
            best.all_solid = true;
            best.fraction = 0.0;
            best.normal = Vec3::ZERO;
            best.contents = item.contents;
            best.displacement = true;
        }
    } else if enter >= 0.0 && enter <= exit {
        // At a shared diagonal the face and an edge axis can enter at
        // exactly the same instant. Roundoff must not turn a smooth ramp
        // into a row of sideways deflectors. Prefer the actual face when
        // the box support point lies on it.
        let separation = (p + delta * enter).dot(n) - ray.half.dot(n.abs());
        let normal = if separation.abs() <= EPSILON / 32.0 && n.dot(delta) < 0.0 {
            n
        } else {
            normal.normalize_or_zero()
        };
        let speed = -delta.dot(normal);
        if speed <= 0.0 {
            return;
        }
        let fraction = (enter - EPSILON / speed).max(0.0);
        if fraction < best.fraction {
            best.normal = normal;
            best.fraction = fraction;
            best.entity = item.entity;
            best.contents = item.contents;
            best.displacement = true;
        }
    }
}
