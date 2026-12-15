use super::Vertex;
use glam::Vec3;
use std::f32::consts::TAU;

type Paint = [u8; 3];
const WHITE: Paint = [255, 239, 210];
const COOL: Paint = [132, 178, 204];
const SIDE: Paint = [84, 123, 155];
const INK: Paint = [25, 49, 77];
const PEACH: Paint = [255, 125, 69];
const LIGHT: Paint = [118, 255, 225];
const SLATE: Paint = [48, 91, 117];

fn vertex(p: Vec3, uv: [f32; 2], color: Paint, kind: f32) -> Vertex {
    Vertex {
        position: p.to_array(),
        uv,
        color: [color[0], color[1], color[2], 255],
        kind,
    }
}
#[derive(Default)]
struct Mesh(Vec<Vertex>);

impl Mesh {
    fn quad(&mut self, corners: [Vec3; 4], uv: [f32; 4], paint: Paint, kind: f32) {
        let [a, b, c, d] = corners;
        let [x, y, r, t] = uv;
        let p = vertex(a, [x, y], paint, kind);
        let q = vertex(b, [r, y], paint, kind);
        let s = vertex(c, [r, t], paint, kind);
        let u = vertex(d, [x, t], paint, kind);
        self.0.extend([p, q, s, s, u, p]);
    }

    fn ramp(&mut self, spine: impl Fn(f32) -> Vec3, w: f32, h: f32, trim: Paint) {
        const STEPS: usize = 88;
        let at = |i: usize| spine(i as f32 / STEPS as f32);
        let mut v = 0.;
        let mut a = at(0);
        for i in 1..=STEPS {
            let b = at(i);
            let u = v + b.distance(a);
            let strip = |d: Vec3, e: Vec3| [a + d, a + e, b + e, b + d];
            let right = Vec3::X * 0.095;
            self.quad(strip(-right, right), [0., v, 1., u], WHITE, 2.);
            for sign in [-1., 1.] {
                let edge = Vec3::X * (sign * w) - Vec3::Y * h;
                let top = right * sign;
                let run = edge - top;
                let f = |t: f32| top + t * run;
                let tone = if sign < 0. { WHITE } else { COOL };
                for (start, end, color, k) in [
                    (0., 0.018, INK, 2.),
                    (0.018, 0.065, trim, 2.),
                    (0.065, 0.072, INK, 2.),
                    (0.072, 0.91, tone, 1.),
                    (0.91, 0.94, SIDE, 2.),
                    (0.94, 0.962, LIGHT, 3.),
                    (0.962, 1., INK, 2.),
                ] {
                    self.quad(strip(f(start), f(end)), [start, v, end, u], color, k);
                }
                let base = edge - Vec3::Y * 0.24;
                self.quad(strip(edge, base), [0., v, 1., u], SLATE, 4.);
                let under = Vec3::new(0., -h - 0.52, 0.);
                self.quad(strip(base, under), [0., v, 1., u], INK, 4.);
                if i == 1 || i == STEPS {
                    let end = if i == 1 { a } else { b };
                    self.quad(
                        [end + top, end + edge, end + base, end + under],
                        [0., 0., 1., 1.],
                        SIDE,
                        4.,
                    );
                }
            }
            v = u;
            a = b;
        }
    }

    fn gate(&mut self, origin: Vec3, radius: f32, angle: f32, trim: Paint) {
        let (s, c) = angle.sin_cos();
        let axis = Vec3::new(c, 0., s);
        let normal = Vec3::new(-s, 0., c);
        let dir = |t: f32| axis * t.cos() + Vec3::Y * t.sin();
        for i in 0..96 {
            let t = i as f32 * (TAU / 96.);
            let a = dir(t);
            let b = dir(t + TAU / 96.);
            let arc = |p: Vec3, f: f32, z: f32| origin + radius * (p * f + normal * z);
            for (start, end, paint, kind) in [
                (0.926, 0.94, INK, 2.),
                (0.94, 0.954, trim, 3.),
                (0.954, 0.976, INK, 2.),
                (0.976, 1., WHITE, 2.),
            ] {
                self.quad(
                    [
                        arc(a, start, 0.),
                        arc(a, end, 0.),
                        arc(b, end, 0.),
                        arc(b, start, 0.),
                    ],
                    [0., 0., 1., 1.],
                    paint,
                    kind,
                );
            }
            for (f, p) in [
                (0.926, if a.y > 0. { SIDE } else { WHITE }),
                (1., if a.y > 0. { WHITE } else { SIDE }),
            ] {
                self.quad(
                    [arc(a, f, 0.), arc(a, f, 0.1), arc(b, f, 0.1), arc(b, f, 0.)],
                    [0., 0., 1., 1.],
                    p,
                    2.,
                );
            }
            if (i % 24) < 2 {
                self.quad(
                    [
                        arc(a, 1., 0.),
                        arc(a, 1.04, 0.),
                        arc(b, 1.04, 0.),
                        arc(b, 1., 0.),
                    ],
                    [0., 0., 1., 1.],
                    PEACH,
                    2.,
                );
            }
        }
    }

    fn block(&mut self, at: Vec3, size: Vec3) {
        let x = Vec3::X * size.x * 0.5;
        let y = Vec3::Y * size.y;
        let z = Vec3::Z * size.z * 0.5;
        self.quad(
            [at - x - z, at + x - z, at + x + z, at - x + z],
            [0., 0., 1., size.z],
            WHITE,
            1.,
        );
        for (a, b, tone) in [
            (-x - z, x - z, SLATE),
            (x - z, x + z, COOL),
            (x + z, -x + z, SIDE),
            (-x + z, -x - z, WHITE),
        ] {
            let p = at + a;
            let q = at + b;
            let band = y * 0.085;
            self.quad([p, q, q - band, p - band], [0., 0., 1., 1.], LIGHT, 3.);
            self.quad(
                [p - band, q - band, q - y, p - y],
                [0., 0., 1., size.y],
                tone,
                4.,
            );
        }
        self.quad(
            [
                at - x - z - y,
                at + x - z - y,
                at + x + z - y,
                at - x + z - y,
            ],
            [0., 0., 1., 1.],
            INK,
            2.,
        );
    }
}

pub(super) fn generate() -> Vec<Vertex> {
    let mut m = Mesh::default();
    for [x, y] in [[-1., -1.], [3., -1.], [-1., 3.]] {
        m.0.push(vertex(Vec3::new(x, y, 0.), [0.; 2], WHITE, 0.));
    }
    let crest = |z: f32| {
        Vec3::new(
            -1.85 + z * (0.21 + z * (0.039 - 0.00127 * z)),
            -1.2 + 0.00165 * z * z,
            z,
        )
    };
    m.ramp(|t| crest(1.7 + t * 29.), 2.3, 3.05, PEACH);
    m.ramp(
        |t| Vec3::new(-4.2 + 4.4 * t, -2.72 - 0.6 * t + 2.02 * t * t, 5. + 20. * t),
        1.6,
        2.3,
        PEACH,
    );
    m.ramp(
        |t| Vec3::new(8.7 + 2.7 * t, -1.26 + 2.0 * t, 8. + 15. * t),
        1.55,
        2.4,
        PEACH,
    );
    m.gate(crest(15.7) + Vec3::Y * 0.16, 3.34, -0.28, LIGHT);
    m.gate(Vec3::new(0.9, 0.27, 22.7), 1.65, 0.15, LIGHT);
    for i in 0..6 {
        let t = i as f32;
        m.block(
            Vec3::new(-2.2 + 0.55 * t, -1.75 + 0.17 * t, 10.6 + 2.3 * t),
            Vec3::new(1.1, 0.74, 1.22),
        );
    }
    m.0
}
