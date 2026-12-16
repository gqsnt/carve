use crate::{
    Bsp, Entities, Entity, Vec3,
    lump::*,
    records::{Rows, range},
};
use anyhow::{Context, Result, ensure};
use glam::Mat3;
use std::io::{Read, Seek};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Bounds {
    pub const EMPTY: Self = Self {
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
    };

    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    pub fn point(p: Vec3) -> Self {
        Self::new(p, p)
    }

    pub fn union(self, other: Self) -> Self {
        Self::new(self.min.min(other.min), self.max.max(other.max))
    }

    pub fn expand(self, amount: Vec3) -> Self {
        Self::new(self.min - amount, self.max + amount)
    }
    pub fn translated(self, offset: Vec3) -> Self {
        Self::new(self.min + offset, self.max + offset)
    }
    pub fn center(self) -> Vec3 {
        (self.max + self.min) * 0.5
    }
    pub fn half_size(self) -> Vec3 {
        (self.max - self.min) * 0.5
    }
    #[inline]
    pub fn overlaps(self, other: Self) -> bool {
        self.min.cmple(other.max).all() && self.max.cmpge(other.min).all()
    }
    pub fn contains(self, point: Vec3) -> bool {
        self.overlaps(Self::point(point))
    }
    pub fn valid(self) -> bool {
        self.min.is_finite() && self.max.is_finite() && self.min.cmple(self.max).all()
    }
    pub fn transformed(self, rotation: Mat3, translation: Vec3) -> Self {
        Self::point(rotation * self.center() + translation)
            .expand(rotation.abs() * self.half_size())
    }
}

/// Round radians to f32, then evaluate the pair in software at double
/// precision before a single rounding of each component.
#[inline]
pub fn sin_cos_degrees(angle: f32) -> (f32, f32) {
    let (s, c) = libm::sincos(f64::from(angle.to_radians()));
    (s as f32, c as f32)
}

/// Source pitch/yaw/roll orientation in a right-handed, Z-up coordinate system.
pub fn rotation(angles: Vec3) -> Mat3 {
    let (sy, cy) = sin_cos_degrees(angles.y);
    let (sp, cp) = sin_cos_degrees(angles.x);
    let (sr, cr) = sin_cos_degrees(angles.z);
    Mat3::from_cols(Vec3::new(cy, sy, 0.), Vec3::new(-sy, cy, 0.), Vec3::Z)
        * Mat3::from_cols(Vec3::new(cp, 0., -sp), Vec3::Y, Vec3::new(sp, 0., cp))
        * Mat3::from_cols(Vec3::X, Vec3::new(0., cr, sr), Vec3::new(0., -sr, cr))
}

#[derive(Clone, Debug)]
pub struct Model {
    pub bounds: Bounds,
    pub origin: Vec3,
    pub rotation: Mat3,
    pub entity: Option<u32>,
    pub head: i32,
    pub faces: Range<usize>,
}

impl Model {
    pub fn point(&self, local: Vec3) -> Vec3 {
        self.rotation * local + self.origin
    }
}

#[derive(Clone, Debug)]
pub struct Face {
    pub plane: u16,
    pub back: bool,
    pub texinfo: i16,
    pub displacement: i16,
    pub light_offset: i32,
    pub light_min: [i32; 2],
    pub light_size: [i32; 2],
    pub corners: Range<usize>,
}

/// Vertices are indexed by the start point of each oriented surfedge.
pub struct Geometry {
    pub vertices: Vec<Vec3>,
    pub corners: Vec<u16>,
    pub faces: Vec<Face>,
    pub displacements: Vec<Displacement>,
}

impl Geometry {
    pub fn polygon(&self, face: &Face) -> impl Iterator<Item = Vec3> + '_ {
        self.corners
            .get(face.corners.clone())
            .unwrap_or_default()
            .iter()
            .filter_map(|&v| self.vertices.get(usize::from(v)).copied())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DispVertex {
    pub flat: Vec3,
    pub position: Vec3,
    pub alpha: f32,
}

pub struct Displacement {
    pub face: usize,
    pub contents: u32,
    pub flags: u32,
    pub(crate) width: usize,
    pub vertices: Vec<DispVertex>,
}

impl Displacement {
    pub fn width(&self) -> usize {
        self.width
    }
    /// Alternating diagonals are shared by rendering and swept collision.
    pub fn triangles(&self) -> impl Iterator<Item = [usize; 3]> + '_ {
        let w = self.width;
        (0..w - 1).flat_map(move |y| {
            (0..w - 1).flat_map(move |x| {
                let i = y * w + x;
                if i & 1 == 0 {
                    [[i, i + w, i + w + 1], [i, i + w + 1, i + 1]]
                } else {
                    [[i, i + w, i + 1], [i + 1, i + w, i + w + 1]]
                }
            })
        })
    }
}

impl<R: Read + Seek> Bsp<R> {
    pub fn entities(&mut self) -> Result<Entities> {
        Entities::parse(self.game_lump(ENTITIES)?)
    }

    pub fn models(&mut self, entities: &Entities) -> Result<Vec<Model>> {
        let raw = self.records(MODELS, 48)?;
        ensure!((1..=16_384).contains(&raw.len()), "invalid model count");
        let mut owners = vec![None; raw.len()];
        owners[0] = entities.get(0);
        for e in entities.iter() {
            if let Some(i) = e.model().filter(|&i| i > 0)
                && let Some(slot) = owners.get_mut(i)
            {
                slot.get_or_insert(e);
            }
        }
        let face_count = self.header().lumps[FACES];
        let count = if face_count.uncompressed_size > 0 {
            face_count.uncompressed_size
        } else {
            face_count.size
        } as usize
            / 56;
        raw.iter()
            .zip(owners)
            .enumerate()
            .map(|(i, (r, e))| {
                let origin = if i == 0 {
                    Vec3::ZERO
                } else {
                    e.map(Entity::origin).unwrap_or_default()
                };
                let angles = if i == 0 {
                    Vec3::ZERO
                } else {
                    e.map(Entity::angles).unwrap_or_default()
                };
                let rotation = rotation(angles);
                let local = Bounds::new(r.vec3(0), r.vec3(12));
                ensure!(
                    local.valid() && local.min.abs().max(local.max.abs()).max_element() < 1.0e7,
                    "invalid model {i} bounds"
                );
                let faces = range(r.u32(40) as usize, r.u32(44) as usize, count)?;
                Ok(Model {
                    bounds: local.transformed(rotation, origin),
                    origin,
                    rotation,
                    entity: e.map(|e| e.id),
                    head: r.i32(36),
                    faces,
                })
            })
            .collect()
    }

    /// The server only calls this if there are displacements. Only the client
    /// requests the optional HDR face table, with different lighting offsets.
    fn topology(&mut self, hdr: bool) -> Result<Geometry> {
        let raw = self.records(VERTICES, 12)?;
        let vertices = raw.iter().map(|v| v.vec3(0)).collect::<Vec<_>>();
        ensure!(
            vertices
                .iter()
                .all(|v| v.is_finite() && v.abs().max_element() < 1.0e7),
            "invalid map vertex"
        );
        let edges = self.records(EDGES, 4)?;
        let surfedges = self.records(SURFEDGES, 4)?;
        let corners = surfedges
            .iter()
            .map(|r| {
                let signed = r.i32(0);
                let edge = edges.get(signed.unsigned_abs() as usize)?;
                let index = edge.u16(if signed < 0 { 2 } else { 0 });
                ensure!(
                    usize::from(index) < vertices.len(),
                    "invalid edge vertex {index}"
                );
                Ok(index)
            })
            .collect::<Result<Vec<_>>>()?;
        let faces = if hdr && self.header().lumps[FACES_HDR].size > 0 {
            Rows::new(self.read_lump(FACES_HDR)?, 56)?
        } else {
            self.records(FACES, 56)?
        };
        let faces = faces
            .iter()
            .map(|r| {
                let corners = range(r.u32(4) as usize, r.u16(8) as usize, corners.len())?;
                Ok(Face {
                    plane: r.u16(0),
                    back: r.0[2] != 0,
                    texinfo: r.i16(10),
                    displacement: r.i16(12),
                    light_offset: r.i32(20),
                    light_min: [r.i32(28), r.i32(32)],
                    light_size: [r.i32(36), r.i32(40)],
                    corners,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Geometry {
            vertices,
            corners,
            faces,
            displacements: Vec::new(),
        })
    }

    pub fn geometry(&mut self, hdr: bool) -> Result<Geometry> {
        let mut mesh = self.topology(hdr)?;
        if self.header().lumps[DISP_INFO].size != 0 {
            let bases = self.displacement_bases(&mesh)?;
            self.for_each_grid(bases, |d| mesh.displacements.push(d))?;
        }
        Ok(mesh)
    }

    pub(crate) fn collision_grids(&mut self, f: impl FnMut(Displacement)) -> Result<()> {
        if self.header().lumps[DISP_INFO].size != 0 {
            // Release face topology before inflating the large vertex field.
            let bases = {
                let mesh = self.topology(false)?;
                self.displacement_bases(&mesh)?
            };
            self.for_each_grid(bases, f)?;
        }
        Ok(())
    }

    fn displacement_bases(&mut self, mesh: &Geometry) -> Result<Vec<GridBase>> {
        let infos = self.records(DISP_INFO, 176)?;
        ensure!(infos.len() <= 16_384, "too many displacements");
        let mut total = 0;
        infos
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let face = usize::from(r.u16(36));
                let base = mesh
                    .faces
                    .get(face)
                    .context("invalid displacement parent")?;
                ensure!(
                    base.displacement as usize == i && base.corners.len() == 4,
                    "displacement {i} has invalid parent {face}"
                );
                let mut points = [Vec3::ZERO; 4];
                for (pt, v) in points.iter_mut().zip(mesh.polygon(base)) {
                    *pt = v;
                }
                let start = r.vec3(0);
                ensure!(start.is_finite(), "invalid displacement origin");
                let mut first = 0;
                for j in 1..4 {
                    if points[j].distance_squared(start) < points[first].distance_squared(start) {
                        first = j;
                    }
                }
                points.rotate_left(first);
                let power = r.u32(20);
                ensure!(
                    (2..=4).contains(&power),
                    "invalid displacement power {power}"
                );
                let segments = 1usize << power;
                let width = segments + 1;
                total += width * width;
                ensure!(total <= 1_048_576, "excessive displacement expansion");
                let raw = r.u32(24);
                let flags = if raw & 0x80000000 != 0 {
                    raw & 0x7fffffff
                } else {
                    0
                };
                Ok(GridBase {
                    points,
                    face,
                    contents: r.u32(32),
                    flags,
                    first: r.u32(12) as usize,
                    width,
                })
            })
            .collect()
    }
    fn for_each_grid(
        &mut self,
        bases: Vec<GridBase>,
        mut f: impl FnMut(Displacement),
    ) -> Result<()> {
        let offsets = self.records(DISP_VERTS, 20)?;
        for GridBase {
            points,
            face,
            contents,
            flags,
            first,
            width,
        } in bases
        {
            let segments = width - 1;
            let span = range(first, width * width, offsets.len())?;
            let inv = 1.0 / segments as f32;
            let [a, b, c, d] = points;
            let u = (b - a) * inv;
            let v = (c - d) * inv;
            let mut vertices = Vec::with_capacity(width * width);
            for row in 0..width {
                let from = a + u * row as f32;
                let step = ((d + v * row as f32) - from) * inv;
                for col in 0..width {
                    let t = offsets.get(span.start + row * width + col)?;
                    let flat = from + step * col as f32;
                    let position = flat + t.vec3(0) * t.float(12);
                    let alpha = t.float(16) / 255.0;
                    ensure!(
                        position.is_finite()
                            && position.abs().max_element() < 1.0e7
                            && alpha.is_finite(),
                        "invalid displacement vertex"
                    );
                    vertices.push(DispVertex {
                        flat,
                        position,
                        alpha: alpha.clamp(0.0, 1.0),
                    });
                }
            }
            f(Displacement {
                face,
                contents,
                flags,
                width,
                vertices,
            });
        }
        Ok(())
    }
}

struct GridBase {
    points: [Vec3; 4],
    face: usize,
    contents: u32,
    flags: u32,
    first: usize,
    width: usize,
}
