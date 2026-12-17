//! Convert a model's IVPS convex leaves to Source-space sweep planes.
//! A branch can additionally carry a coarse bounding ledge. Only the leaves
//! are physical, otherwise a concave tunnel would become a solid plug.
use crate::{Assets, bytes::Bytes};
use anyhow::{Context, Result, ensure};
use carve_bsp::{
    Bounds, StaticProps, Vec3,
    collision::{Hull, Plane},
    rotation,
};
use std::collections::{HashMap, HashSet};

#[derive(Default, Debug)]
pub struct ImportStats {
    pub instances: usize,
    pub solid: usize,
    pub included: usize,
    pub missing: usize,
    pub invalid: usize,
    pub hulls: usize,
    pub planes: usize,
    pub diagnostics: Vec<String>,
}

#[derive(Default)]
struct Convex {
    vertices: Vec<Vec3>,
    faces: Vec<[usize; 3]>,
}

fn read(data: &[u8], start: usize, size: usize) -> Result<Bytes<'_>> {
    Ok(Bytes(
        data.get(start..)
            .and_then(|b| b.get(..size))
            .context("invalid physics record")?,
    ))
}

fn point(r: &mut Bytes<'_>) -> Result<Vec3> {
    let p = Vec3::new(
        f32::from_bits(r.dword()?),
        f32::from_bits(r.dword()?),
        f32::from_bits(r.dword()?),
    );
    ensure!(
        p.is_finite() && p.abs().max_element() <= 1e6,
        "invalid physics point"
    );
    Ok(p)
}

fn ledge(data: &[u8], start: usize, budget: &mut usize) -> Result<Convex> {
    let mut r = read(data, start, 16)?;
    let first = start
        .checked_add(r.dword()? as usize)
        .context("vertex offset overflow")?;
    r.take(8)?;
    let count = usize::from(r.word()?);
    ensure!(
        (4..=8192).contains(&count) && count <= *budget,
        "invalid convex triangle count {count}"
    );
    *budget -= count;
    let mut triangles = read(data, start + 16, 16 * count)?;
    let mut shape = Convex::default();
    let mut ids = HashMap::new();
    for _ in 0..count {
        triangles.take(4)?;
        let mut face = [0; 3];
        for i in &mut face {
            let index = triangles.word()?;
            triangles.take(2)?;
            if let Some(&v) = ids.get(&index) {
                *i = v;
                continue;
            }
            let offset = first
                .checked_add(usize::from(index) * 16)
                .context("physics vertex offset")?;
            let v = point(&mut read(data, offset, 16)?)?;
            let position = Vec3::new(v.x, v.z, -v.y) * (1. / 0.0254);
            *i = shape.vertices.len();
            ids.insert(index, *i);
            shape.vertices.push(position);
        }
        shape.faces.push(face);
    }
    ensure!(shape.vertices.len() >= 4, "degenerate convex");
    Ok(shape)
}

fn physics(d: &[u8]) -> Result<Vec<Convex>> {
    let mut header = read(d, 0, 16)?;
    let start = header.dword()? as usize;
    header.dword()?;
    let count = header.dword()?;
    ensure!(
        (1..=64).contains(&count) && start == 16,
        "unsupported physics header"
    );
    let mut r = Bytes(&d[start..]);
    let mut result = Vec::new();
    let mut budget = 131072;
    for _ in 0..count {
        let size = r.dword()? as usize;
        let mut surface = Bytes(r.take(size)?);
        ensure!(
            surface.take(4)? == b"VPHY" && surface.word()? == 0x100 && surface.word()? == 0,
            "unsupported physics surface"
        );
        let size = surface.dword()? as usize;
        surface.take(16)?;
        let data = surface.take(size)?;
        let mut h = read(data, 32, 16)?;
        let root = h.dword()? as usize;
        h.take(8)?;
        ensure!(h.take(4)? == b"IVPS", "invalid IVPS signature");
        let mut q = vec![root];
        let mut visited = HashSet::new();
        while let Some(node) = q.pop() {
            ensure!(
                visited.len() < 65536 && visited.insert(node),
                "invalid physics tree"
            );
            let mut r = read(data, node, 28)?;
            let right = r.dword()? as usize;
            let surface = r.dword()? as i32;
            if right == 0 {
                let base = node
                    .checked_add_signed(surface as isize)
                    .context("invalid convex offset")?;
                result.push(ledge(data, base, &mut budget)?);
            } else {
                ensure!(right >= 56, "overlapping tree children");
                q.push(node.checked_add(right).context("invalid child offset")?);
                q.push(node + 28);
            }
        }
    }
    Ok(result)
}

fn box_model(data: &[u8]) -> Result<Vec<Convex>> {
    ensure!(data.starts_with(b"IDST"), "invalid model header");
    let mut r = read(data, 104, 24)?;
    let bounds = Bounds::new(point(&mut r)?, point(&mut r)?);
    ensure!(
        bounds.valid() && bounds.half_size().min_element() > 0.,
        "empty model box"
    );
    let mut shape = Convex::default();
    for x in [bounds.min.x, bounds.max.x] {
        for y in [bounds.min.y, bounds.max.y] {
            for z in [bounds.min.z, bounds.max.z] {
                shape.vertices.push(Vec3::new(x, y, z));
            }
        }
    }
    Ok(vec![shape])
}

impl Convex {
    fn hull(&self, angles: Vec3, budget: &mut usize) -> Result<Hull> {
        let matrix = rotation(angles);
        let mut bounds = Bounds::EMPTY;
        let mut points = Vec::with_capacity(self.vertices.len());
        // Build in the oriented local frame so world translation does not
        // discard small differences between distant vertices.
        for &v in &self.vertices {
            let point = matrix * v;
            bounds = bounds.union(Bounds::point(point));
            points.push(point);
        }
        let mut planes: Vec<Plane> = Vec::new();
        let center = points.iter().copied().sum::<Vec3>() / points.len() as f32;
        let tolerance =
            8. * f32::EPSILON * bounds.min.abs().max(bounds.max.abs()).max_element().max(1.);
        let mut add = |normal: Vec3, edge: Option<Vec3>| -> Result<()> {
            // Charge worst-case comparisons as well as support queries. A malformed
            // mesh with many distinct edge normals must not trigger unbounded scans.
            *budget = budget
                .checked_sub(planes.len() + points.len())
                .context("prop expansion budget exceeded")?;
            let Some(normal) = normal.try_normalize() else {
                return Ok(());
            };
            if planes
                .iter()
                .any(|p| p.normal.distance_squared(normal) < 1e-10)
            {
                return Ok(());
            }
            let local = points
                .iter()
                .map(|p| p.dot(normal))
                .fold(f32::NEG_INFINITY, f32::max);
            // An edge and an axis of the swept box define a bevel only
            // if the supporting plane actually contains that edge. Reject
            // internal diagonals and edges on the far side of the solid.
            if let Some(p) = edge
                && local - p.dot(normal) > tolerance
            {
                return Ok(());
            }
            ensure!(planes.len() < 4096, "excessive planes");
            planes.push(Plane {
                normal,
                distance: local,
            });
            Ok(())
        };
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            add(axis, None)?;
            add(-axis, None)?;
        }
        let mut edges = HashSet::new();
        for &[a, b, c] in &self.faces {
            let n = (points[b] - points[a]).cross(points[c] - points[a]);
            let outward = if n.dot(points[a] - center) < 0. {
                -n
            } else {
                n
            };
            add(outward, None)?;
            for (i, j) in [(a, b), (b, c), (c, a)] {
                if edges.insert((i.min(j), i.max(j))) {
                    let edge = points[j] - points[i];
                    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                        let n = axis.cross(edge);
                        add(n, Some(points[i]))?;
                        add(-n, Some(points[i]))?;
                    }
                }
            }
        }
        ensure!(
            planes.len() <= 4096 && bounds.valid(),
            "invalid transformed hull"
        );
        Ok(Hull { bounds, planes })
    }
}

fn translate(hull: &mut Hull, offset: Vec3) {
    hull.bounds = hull.bounds.translated(offset);
    for plane in &mut hull.planes {
        plane.distance += plane.normal.dot(offset);
    }
}

pub fn import_props(assets: &mut Assets, props: &StaticProps) -> Result<(Vec<Hull>, ImportStats)> {
    let mut stats = ImportStats {
        instances: props.props.len(),
        ..ImportStats::default()
    };
    let mut models = HashMap::new();
    let mut hulls: Vec<Hull> = Vec::new();
    let mut oriented = HashMap::new();
    let mut placements = Vec::new();
    let mut budget = 512_000_000;
    for prop in &props.props {
        if prop.solid == 0 {
            continue;
        }
        stats.solid += 1;
        let name = props
            .names
            .get(usize::from(prop.model))
            .context("unknown prop")?;
        let model = models.entry((prop.model, prop.solid)).or_insert_with(|| {
            let base = name.strip_suffix(".mdl").unwrap_or(name);
            let physics_path;
            let source = if prop.solid == 6 {
                physics_path = format!("{base}.phy");
                physics_path.as_str()
            } else {
                name.as_ref()
            };
            let mut load = || -> Result<Option<Vec<Convex>>> {
                match prop.solid {
                    6 => assets.get(source)?.map(|d| physics(&d)).transpose(),
                    2 => assets.get(name)?.map(|d| box_model(&d)).transpose(),
                    _ => anyhow::bail!("unsupported solidity {}", prop.solid),
                }
            };
            let result = load();
            if stats.diagnostics.len() < 32 {
                match &result {
                    Ok(None) if prop.solid == 6 && assets.contains(name) => stats.diagnostics.push(
                        format!("missing {source} (render model present, no physics hull)"),
                    ),
                    Ok(None) => stats.diagnostics.push(format!("missing {source}")),
                    Err(e) => stats.diagnostics.push(format!("{source} {e:#}")),
                    _ => {}
                }
            }
            result
        });
        let shapes = match model {
            Ok(Some(shapes)) => shapes,
            Ok(None) => {
                stats.missing += 1;
                continue;
            }
            Err(_) => {
                stats.invalid += 1;
                continue;
            }
        };
        // Preserve original prop order. Keep the first placement local
        // until all instances of that orientation have been copied.
        let key = (
            prop.model,
            prop.solid,
            prop.angles.to_array().map(f32::to_bits),
        );
        let start = hulls.len();
        let original = *oriented.entry(key).or_insert(start);
        for (i, shape) in shapes.iter().enumerate() {
            let hull = if start == original {
                shape.hull(prop.angles, &mut budget)?
            } else {
                hulls[original + i].clone()
            };
            stats.planes += hull.planes.len();
            ensure!(
                stats.planes <= 1_500_000 && hulls.len() < 131072,
                "excessive static prop collision"
            );
            hulls.push(hull);
        }
        placements.push((start..hulls.len(), prop.position));
        stats.included += 1;
    }
    for (range, offset) in placements {
        for hull in &mut hulls[range] {
            translate(hull, offset);
        }
    }
    stats.hulls = hulls.len();
    Ok((hulls, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tetrahedron() -> Vec<u8> {
        let mut data = vec![0; 48];
        data[32..36].copy_from_slice(&48u32.to_le_bytes());
        data[44..48].copy_from_slice(b"IVPS");
        data.extend([0; 4]); // leaf
        data.extend(28i32.to_le_bytes());
        data.extend([0; 20]);
        data.extend(80u32.to_le_bytes()); // vertex offset from ledge
        data.extend([0; 8]);
        data.extend(4u32.to_le_bytes());
        for tri in [[0u32, 1, 2], [0, 2, 3], [0, 3, 1], [1, 3, 2]] {
            data.extend([0; 4]);
            for i in tri {
                data.extend(i.to_le_bytes());
            }
        }
        for p in [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z] {
            for x in p.to_array() {
                data.extend((0.0254 * x).to_le_bytes());
            }
            data.extend([0; 4]);
        }
        let mut file = vec![0; 16];
        file[0] = 16;
        file[8] = 1;
        file.extend((28 + data.len() as u32).to_le_bytes());
        file.extend(b"VPHY");
        file.extend(0x100u32.to_le_bytes());
        file.extend((data.len() as u32).to_le_bytes());
        file.extend([0; 16]);
        file.extend(data);
        file
    }

    #[test]
    fn rotated_box_matches_fifteen_axis_sweep() -> Result<()> {
        use carve_bsp::collision::{CollisionBuilder, EPSILON, SOLID};
        let radius = Vec3::new(8., 14., 24.);
        let mut cube = Convex::default();
        for axis in 0..3 {
            for side in [0, 1 << axis] {
                let b = side | (1 << ((axis + 1) % 3));
                let c = side | (1 << ((axis + 2) % 3));
                cube.faces.extend([[side, b, c], [c, b, c | b]]);
            }
        }
        for i in 0..8 {
            cube.vertices
                .push(Vec3::from_array(std::array::from_fn(|k| {
                    if i & (1 << k) == 0 {
                        -radius[k]
                    } else {
                        radius[k]
                    }
                })));
        }
        let angles = Vec3::new(17., -36., 11.);
        assert_eq!(cube.hull(Vec3::ZERO, &mut 1_000_000)?.planes.len(), 6);
        let shape = cube.hull(angles, &mut 1_000_000)?;
        assert_eq!(shape.planes.len(), 30);
        let collision = CollisionBuilder::default().finish_with_props(vec![shape])?;
        // Direct projection of both boxes onto the 15 SAT axes, independent
        // of the triangle mesh and the generated supporting planes.
        let m = rotation(angles);
        let mut axes = Vec::from(Vec3::AXES);
        for local in [m.x_axis, m.y_axis, m.z_axis] {
            axes.push(local);
            axes.extend(Vec3::AXES.map(|axis| axis.cross(local).normalize()));
        }
        for half in [Vec3::ZERO, Vec3::new(16., 16., 36.)] {
            for i in 0..2048 {
                let z = (i as f32 + 0.5) / 1024. - 1.;
                let (x, y) = (2.399963 * i as f32).sin_cos();
                let p = Vec3::new(x, y, 0.) * (1. - z * z).sqrt() + Vec3::Z * z;
                let start = p * 128.;
                let hit = collision.trace(start, Vec3::ZERO, Bounds::new(-half, half), SOLID);
                let mut enter = 0.0_f32;
                let mut expected = 0.0_f32;
                for &axis in &axes {
                    let distance = axis.dot(start).abs();
                    let reach = (m.transpose() * axis).abs().dot(radius) + axis.abs().dot(half);
                    if distance > reach && (distance - reach) / distance > enter {
                        enter = (distance - reach) / distance;
                        expected = (distance - reach - EPSILON) / distance;
                    }
                }
                assert!(
                    (hit.fraction - expected).abs() < 0.000002,
                    "{i}  {hit:?} vs {expected}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn converts_axes_and_rejects_bad_tree_ranges() -> Result<()> {
        let mut data = tetrahedron();
        let mesh = physics(&data)?;
        assert_eq!(mesh.len(), 1);
        let at = Vec3::new(8192., 7., -12000.);
        let mut h = mesh[0].hull(Vec3::ZERO, &mut 10_000)?;
        translate(&mut h, at);
        assert_eq!(h.bounds.min, at - Vec3::Z);
        assert_eq!(h.bounds.max, at + Vec3::X + Vec3::Y);
        assert!(
            h.planes
                .iter()
                .any(|p| p.normal.x > 0.57 && p.normal.y > 0.57 && p.normal.z < -0.57)
        );
        assert!(mesh[0].hull(Vec3::ZERO, &mut 6).is_err());
        for n in 0..data.len() {
            assert!(physics(&data[..n]).is_err());
        }
        data[96..100].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(physics(&data).is_err());
        Ok(())
    }
}
