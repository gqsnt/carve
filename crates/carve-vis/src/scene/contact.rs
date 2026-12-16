//! Bounded CPU index for material-aware client feedback. Never consulted by
//! movement or collision. Unknown surfaces use the neutral stone response.
use super::{SKY_BOX, SKY_WORLD, Scene, Semantic, Vec3, props};

struct Floor {
    a: Vec3,
    b: Vec3,
    c: Vec3,
    kind: Semantic,
}
#[derive(Default)]
pub struct Contacts(Vec<Floor>);

impl Contacts {
    pub fn new(s: &Scene) -> Self {
        let mut floors = Vec::new();
        for p in &s.plan.pieces {
            let transform = p
                .instance
                .checked_sub(props::PROP_START)
                .and_then(|i| s.placements.get((i >> 16) as usize));
            let base = transform.map_or(0, |t| t.info[0]);
            let points = &s.plan.source[p.indices.start as usize..p.indices.end as usize];
            if points.is_empty() {
                continue;
            }
            let vertex = |i: u32| s.vertices[(base + i) as usize];
            let id = vertex(points[0]).id;
            if id & (SKY_WORLD | SKY_BOX) != 0 || transform.is_some_and(|t| t.info[1] != 0) {
                continue;
            }
            let kind = s.library.references[(id & 65535) as usize].semantic;
            if !matches!(
                kind,
                Semantic::Metal | Semantic::Wood | Semantic::Glass | Semantic::Water
            ) {
                continue;
            }
            let at = |i| {
                let p = Vec3::from_array(vertex(i).position);
                transform.map_or(p, |t| {
                    let dot = |[x, y, z, w]: [f32; 4]| Vec3::new(x, y, z).dot(p) + w;
                    Vec3::new(dot(t.x), dot(t.y), dot(t.z))
                })
            };
            for &[i, j, k] in points.as_chunks::<3>().0 {
                let a = at(i);
                let b = at(j) - a;
                let c = at(k) - a;
                let n = b.cross(c);
                if n.z.abs() > 0.65 * n.length() {
                    floors.push(Floor { a, b, c, kind });
                    if floors.len() >= 32768 {
                        return Self(floors);
                    }
                }
            }
        }
        Self(floors)
    }
    pub fn at(&self, p: Vec3) -> Semantic {
        let mut hit = Semantic::Concrete;
        let mut distance = 4.;
        for f in &self.0 {
            let d = p - f.a;
            let b = f.b.truncate();
            let c = f.c.truncate();
            let den = b.perp_dot(c);
            let u = d.truncate().perp_dot(c) / den;
            if !(0. ..=1.).contains(&u) {
                continue;
            }
            let v = b.perp_dot(d.truncate()) / den;
            if v < 0. || u + v > 1. {
                continue;
            }
            let dz = (d.z - u * f.b.z - v * f.c.z).abs();
            if dz < distance {
                hit = f.kind;
                distance = dz;
            }
        }
        hit
    }
}
