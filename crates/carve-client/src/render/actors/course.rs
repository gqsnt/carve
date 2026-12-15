use super::{BLUE, GOLD, MINT, Part};
use carve_bsp::{
    Bounds, Vec3,
    collision::{Collision, PLAYER_SOLID},
};
use carve_db::{Zone, ZoneKind};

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
        world: &Collision,
        zones: &[Zone],
        eye: Vec3,
        parts: &mut Vec<Part>,
    ) -> usize {
        if self.zones != zones {
            self.strips.clear();
            self.zones.clear();
            self.zones.extend_from_slice(zones);
            for z in zones {
                self.add(world, z);
            }
        }
        let visible = |p: Vec3, q: Vec3| eye.distance(eye.clamp(p, q));
        for s in &self.strips {
            let d = visible(s.a.min(s.b), s.a.max(s.b));
            if d > 5000. {
                continue;
            }
            let radius = s.width * (0.62 + d * 0.00115).min(4.0);
            // Negative aspect marks emissive course edges.
            parts.push(Part::new(
                s.a,
                s.b,
                [radius; 2],
                s.axis,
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
    fn add(&mut self, world: &Collision, z: &Zone) {
        let color = match z.kind {
            ZoneKind::Start => MINT,
            ZoneKind::Finish => GOLD,
            ZoneKind::Checkpoint => BLUE,
            ZoneKind::Stage => Vec3::new(0.65, 0.32, 1.),
        };
        let b = z.bounds;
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
                        self.floor(world, b, p, end, color);
                    }
                }
            }
        }
    }

    fn floor(&mut self, world: &Collision, b: Bounds, start: Vec3, end: Vec3, color: Vec3) {
        let n = ((start.distance(end) / 44.).ceil() as i32).clamp(2, 64);
        let step = (end - start) / n as f32;
        let inside = (b.min.lerp(b.max, 0.5) - start.lerp(end, 0.5))
            .with_z(0.)
            .normalize_or_zero();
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
