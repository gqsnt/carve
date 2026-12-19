mod outline;

use super::{BLUE, GOLD, MINT, Part};
use crate::scene::Camera;
use carve_bsp::{
    Bounds, Vec3,
    collision::{Collision, PLAYER_SOLID, TRIGGER},
};
use carve_sim::game::Map;
use carve_sim::game::{Zone, ZoneKind};

#[derive(Default)]
pub(super) struct Lines {
    zones: Vec<Zone>,
    strips: Vec<Strip>,
}

struct Strip {
    a: Vec3,
    b: Vec3,
    axis: Vec3,
    width: f32,
    color: Vec3,
    alpha: f32,
}

impl Lines {
    // Zone edits replace the course. Keep all probes out of the steady
    // drawing path. Retain the actual box even if no floor is found.
    pub fn draw(
        &mut self,
        map: &Map,
        zones: &[Zone],
        cam: Camera,
        height: u32,
        parts: &mut Vec<Part>,
    ) -> usize {
        if self.zones != zones {
            self.strips.clear();
            self.zones.clear();
            self.zones.extend_from_slice(zones);
            let mut work = 8_000_000;
            let mut seen = std::collections::BTreeSet::new();
            for z in zones {
                let id = u32::from(z.brush);
                if id != 0
                    && (!seen.insert(id)
                        || !map
                            .markers
                            .iter()
                            .any(|m| m.entity == id && m.bounds == z.bounds))
                {
                    eprintln!("F8 skipped unmatched zone brush {id}");
                    continue;
                }
                self.add(&map.collision, z, &mut work);
            }
        }
        let eye = cam.eye;
        let front = cam.axes().0;
        // Taper against view depth so distant oblique edges stay continuous.
        let units_per_pixel = 2. * cam.slope() / height.max(1) as f32;
        let scale = (height as f32 / 840.).sqrt().clamp(0.9, 1.8);
        let visible = |p: Vec3, q: Vec3| eye.distance(eye.clamp(p, q));
        for s in &self.strips {
            let d = visible(s.a.min(s.b), s.a.max(s.b));
            if d > 5000. {
                continue;
            }
            let mut a = s.a;
            let mut b = s.b;
            let za = front.dot(a - eye);
            let zb = front.dot(b - eye);
            if za.max(zb) <= 1. {
                continue;
            }
            if za < 1. {
                a = a.lerp(b, (1. - za) / (zb - za));
            }
            if zb < 1. {
                b = b.lerp(s.a, (1. - zb) / (za - zb));
            }
            if a.distance_squared(b) < 0.00001 {
                continue;
            }
            let radius = scale * (0.78 + s.width * 0.94) * units_per_pixel;
            let axis = (a - eye).cross(b - a).try_normalize().unwrap_or(s.axis);
            // Negative aspect marks emissive course edges.
            parts.push(Part::new(
                a,
                b,
                [za.max(1.) * radius, zb.max(1.) * radius],
                axis,
                -1.,
                s.color,
                s.alpha,
            ));
        }
        zones
            .iter()
            .filter(|z| visible(z.bounds.min, z.bounds.max) <= 5000.)
            .count()
    }
    fn add(&mut self, world: &Collision, z: &Zone, work: &mut usize) {
        let color = match z.kind {
            ZoneKind::AutoBhop => Vec3::new(0.01, 0.94, 1.),
            ZoneKind::NoBhop => Vec3::new(1., 0.06, 0.12),
            ZoneKind::AntiPrespeed => Vec3::new(1., 0.31, 0.025),
            ZoneKind::Start => MINT,
            ZoneKind::Finish => GOLD,
            ZoneKind::Checkpoint => BLUE,
            ZoneKind::Stage => Vec3::new(0.65, 0.32, 1.),
        };
        let b = z.bounds;
        if let Some(model) = world.brush_model(b, TRIGGER, u32::from(z.brush)) {
            match outline::edges(&model, work) {
                Ok(edges) if !edges.is_empty() => {
                    for e in edges {
                        let (width, alpha) = if e.floor {
                            (1., 0.97)
                        } else if (e.a.z - e.b.z).abs() > 1. {
                            (0.57, 0.82)
                        } else {
                            (0.5, 0.7)
                        };
                        self.strips.push(Strip {
                            a: e.a,
                            b: e.b,
                            axis: e.normal,
                            width,
                            color,
                            alpha,
                        });
                        if e.floor {
                            self.floor(
                                world,
                                b,
                                e.a,
                                e.b,
                                -e.normal.with_z(0.).normalize_or_zero(),
                                color,
                            );
                        }
                    }
                    return;
                }
                Ok(_) => eprintln!("F8 empty brush {} outline, showing its bounds", z.brush),
                Err(e) => eprintln!(
                    "F8 brush {} outline failed ({e}), showing its bounds",
                    z.brush
                ),
            }
        }
        for axis in 0..3 {
            let i = (axis + 1) % 3;
            let j = (axis + 2) % 3;
            for high_i in [false, true] {
                for high_j in [false, true] {
                    let mut p = b.min;
                    if high_i {
                        p[i] = b.max[i];
                    }
                    if high_j {
                        p[j] = b.max[j];
                    }
                    let mut end = p;
                    end[axis] = b.max[axis];
                    let (width, alpha) = if axis == 2 {
                        (0.57, 0.82)
                    } else if p.z == b.max.z {
                        (0.5, 0.70)
                    } else {
                        (1., 0.97)
                    };
                    let side = Vec3::AXES[i];
                    self.strips.push(Strip {
                        a: p,
                        b: end,
                        axis: side,
                        width,
                        color,
                        alpha,
                    });
                    if axis != 2 && p.z == b.min.z {
                        let inside = (b.center() - p.lerp(end, 0.5))
                            .with_z(0.)
                            .normalize_or_zero();
                        self.floor(world, b, p, end, inside, color);
                    }
                }
            }
        }
    }

    fn floor(
        &mut self,
        world: &Collision,
        b: Bounds,
        start: Vec3,
        end: Vec3,
        inside: Vec3,
        color: Vec3,
    ) {
        let n = ((start.distance(end) / 44.).ceil() as i32).clamp(2, 64);
        let step = (end - start) / n as f32;
        let top = (b.max.z - b.min.z).min(72.);
        let first = self.strips.len();
        for i in 0..n {
            let p = start + step * i as f32;
            let sample = p + step * 0.5 + inside;
            let trace = world.trace(
                sample + Vec3::Z * top,
                sample,
                Bounds::point(Vec3::ZERO),
                PLAYER_SOLID,
            );
            if trace.start_solid || trace.normal.z < 0.7 || trace.end.z <= p.z + 0.4 {
                continue;
            }
            let height = |x: Vec3| {
                (x + inside).with_z(
                    trace.end.z + 0.42
                        - (x + inside - trace.end).with_z(0.).dot(trace.normal) / trace.normal.z,
                )
            };
            let a = height(p);
            let b = height(p + step);
            if self.strips.len() > first
                && let Some(s) = self.strips.last_mut()
                && s.b.abs_diff_eq(a, 0.01)
                && (s.a.z - a.z).abs() < 0.01
                && (b.z - a.z).abs() < 0.01
            {
                s.b = b;
            } else {
                self.strips.push(Strip {
                    a,
                    b,
                    axis: inside,
                    width: 1.55,
                    color,
                    alpha: 0.96,
                });
            }
        }
    }
}
