//! Original procedural geometry, dedicated under CC0-1.0. The game world
//! supplies world-space collision planes only. Decorative model data is optional.
use super::*;
use carve_bsp::collision::{Collision, Plane};

struct Builder {
    poly: Vec<Vec3>,
    next: Vec<Vec3>,
    work: usize,
}

impl Builder {
    // Clip a face-sized quad against the remaining half spaces. Bevel
    // planes can yield empty sections. Do not treat those as missing faces.
    fn face(&mut self, planes: &[Plane], i: usize, bounds: Bounds) -> Result<()> {
        let p = planes[i];
        let normal = p.normal.normalize();
        let center = bounds.center()
            + normal * ((p.distance - p.normal.dot(bounds.center())) / p.normal.length());
        let axis = if normal.z.abs() > 0.9 {
            Vec3::Y
        } else {
            Vec3::Z
        };
        let radius = bounds.half_size().length() + 1.;
        let u = normal.cross(axis).normalize();
        let v = normal.cross(u);
        self.poly.clear();
        for corner in [-u - v, u - v, u + v, -u + v] {
            self.poly.push(center + corner * radius);
        }
        for (j, &plane) in planes.iter().enumerate() {
            if i == j {
                continue;
            }
            if self.poly.len() < 3 {
                self.poly.clear();
                break;
            }
            self.work = self
                .work
                .checked_sub(self.poly.len())
                .context("prop clipping work budget")?;
            self.next.clear();
            let dist = |v: Vec3| plane.normal.dot(v) - plane.distance;
            let mut a = self.poly[self.poly.len() - 1];
            let mut da = dist(a);
            for &b in &self.poly {
                let db = dist(b);
                if (da > 0.) != (db > 0.) {
                    self.next.push(a.lerp(b, da / (da - db)));
                }
                if db <= 0. {
                    self.next.push(b);
                }
                a = b;
                da = db;
            }
            std::mem::swap(&mut self.poly, &mut self.next);
        }
        Ok(())
    }
    fn emit(&self, s: &mut Scene, n: Vec3, id: u32) -> Result<()> {
        let len = self.poly.len();
        if len < 3 {
            return Ok(());
        }
        let center = self.poly.iter().copied().sum::<Vec3>() / len as f32;
        let base = s.vertices.len() as u32;
        let size = self
            .poly
            .iter()
            .map(|&v| v.distance(center))
            .fold(0., f32::max);
        ensure!(
            center.is_finite()
                && size < 1e6
                && s.vertices.len() + 2 * len <= MAX_VERTICES
                && s.plan.source.len() + 9 * len <= MAX_INDICES,
            "proxy geometry budget"
        );
        // Seam at the original hull edge. A shallow inset ring adds a
        // small chamfer and a directional rim without an extra draw pass.
        let bevel = (size * 0.055).min(0.65);
        let right = n
            .cross(if n.z.abs() > 0.9 { Vec3::X } else { Vec3::Z })
            .normalize();
        let up = right.cross(n);
        for &v in &self.poly {
            let radial = (v - center).normalize_or_zero();
            for (p, normal) in [
                (v, (n + radial * 0.65).normalize()),
                (v - radial * bevel + n * (bevel * 0.32), n),
            ] {
                s.vertices.push(Vertex {
                    position: p.to_array(),
                    normal: normal_bytes(normal, 0.),
                    uv: [right.dot(p) / 64., up.dot(p) / 64.],
                    light: [-1.; 2],
                    id,
                });
            }
        }
        for i in 0..len as u32 {
            let a = base + 2 * i;
            let b = base + 2 * ((i + 1) % len as u32);
            s.plan.source.extend([a, b, b + 1, a, b + 1, a + 1]);
            if i >= 1 && i + 1 < len as u32 {
                s.plan.source.extend([base + 1, a + 1, b + 1]);
            }
        }
        Ok(())
    }
}
impl Scene {
    pub fn complete_props(&mut self, collision: &Collision) -> Result<()> {
        if self.counts.proxies != 0
            || collision.stats.prop_hulls == 0
            || (self.counts.props > 0
                && self.counts.missing_props + self.counts.invalid_props == 0
                && self.counts.model_vertices > 0)
        {
            return Ok(());
        }
        let material =
            self.library
                .resolve(None, "carve/metal_chamfer", Vec3::new(0.32, 0.44, 0.49))?;
        let surface = &mut self.library.entries[material as usize];
        surface.paint.tint = self.library.fallback[material as usize];
        self.library.stats.fallbacks += 1;
        let batch = surface.batch;
        let mut builder = Builder {
            poly: Vec::new(),
            next: Vec::new(),
            work: 180_000_000,
        };
        let mut hulls: Vec<_> = collision.prop_hulls().collect();
        // Both readers may build the BVH in different traversals. Keep the
        // emitted order canonical across equivalent source worlds.
        hulls.sort_by(|(a, _), (b, _)| {
            a.min
                .x
                .total_cmp(&b.min.x)
                .then(a.min.y.total_cmp(&b.min.y))
                .then(a.min.z.total_cmp(&b.min.z))
        });
        ensure!(
            hulls.len() == collision.stats.prop_hulls,
            "prop range mismatch"
        );
        for (bounds, planes) in hulls {
            ensure!(planes.len() <= 1024, "oversized prop convex");
            let first = self.plan.source.len() as u32;
            for (i, p) in planes.iter().enumerate() {
                builder.face(planes, i, bounds)?;
                builder.emit(self, p.normal.normalize(), material)?;
            }
            let end = self.plan.source.len() as u32;
            ensure!(first < end, "empty prop proxy");
            self.plan.pieces.push(Piece {
                gate: 0,
                center: bounds.center(),
                radius: bounds.half_size().length() + 1.,
                instance: 0,
                indices: first..end,
                members: Members::Free,
                batch,
            });
            self.counts.proxies += 1;
        }
        self.plan.pieces.sort_by_key(|p| p.batch);
        Ok(())
    }

    /// Keep all routing and lighting with no mounted media. When an archive
    /// contains installed models, replace their placements from collision.
    pub fn without_game(&mut self, collision: &Collision) -> Result<()> {
        self.atmosphere.correction = None;
        self.atmosphere.lut = None;
        self.library.groups.truncate(1);
        self.library.blend_sheets.fill(0);
        self.library.stats.textures = 0;
        for (m, &tint) in self.library.entries.iter_mut().zip(&self.library.fallback) {
            m.paint.params[0] = 0;
            m.paint.params[1] = 0;
            m.paint.params[2] &= !15;
            m.paint.tint = tint;
            m.batch.primary = 0;
            m.batch.secondary = 0;
        }
        for piece in &mut self.plan.pieces {
            piece.batch.primary = 0;
            piece.batch.secondary = 0;
        }
        if self.counts.model_vertices > 0 {
            self.plan
                .pieces
                .retain(|p| p.instance < props::PROP_START + ((self.moving.len() as u32) << 16));
            self.placements.truncate(self.moving.len());
            self.counts.model_vertices = 0;
        }
        self.complete_props(collision)
    }
}
