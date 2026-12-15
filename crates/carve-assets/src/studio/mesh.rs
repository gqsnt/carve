use super::{MAX_MESHES, MAX_VERTICES, Mesh, Record, Vertex};
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::Bounds;
use std::ops::Range;

struct Budget {
    groups: usize,
    strips: usize,
    elements: usize,
    vertices: usize,
}

fn strips(
    x: Record<'_>,
    range: Range<usize>,
    extended: bool,
    budget: &mut Budget,
) -> Result<Vec<u16>> {
    // Models from newer compilers include two additional topology fields.
    let groups = x.table(0, if extended { 33 } else { 25 }, budget.groups)?;
    budget.groups -= groups.n;
    let mut result = vec![];
    for i in 0..groups.n {
        let group = groups.at(i)?;
        let vertices = group.table(0, 9, MAX_VERTICES)?;
        let raw = group.table(8, 2, 1_048_576)?;
        let strips = group.table(16, if extended { 35 } else { 27 }, budget.strips)?;
        budget.strips -= strips.n;
        for j in 0..strips.n {
            let strip = strips.at(j)?;
            let n = strip.index(0)?;
            let first = strip.index(4)?;
            ensure!(
                first <= raw.n && n <= raw.n - first && n <= budget.elements,
                "VTX strip length"
            );
            budget.elements -= n;
            let order = |k: usize| -> Result<u16> {
                let local = usize::from(raw.at(first + k)?.word(0)?);
                let index = usize::from(vertices.at(local)?.word(4)?);
                ensure!(index < range.len(), "VTX vertex outside MDL mesh");
                Ok((range.start + index) as u16)
            };
            match strip.slice(19)?[18] & 3 {
                1 => {
                    ensure!(n.is_multiple_of(3), "incomplete triangle list");
                    for k in 0..n {
                        result.push(order(k)?);
                    }
                }
                2 if n >= 3 => {
                    let (mut a, mut b) = (order(0)?, order(1)?);
                    for k in 2..n {
                        let c = order(k)?;
                        if a != b && a != c && b != c {
                            if k & 1 == 0 {
                                result.extend([a, b, c]);
                            } else {
                                result.extend([b, a, c]);
                            }
                        }
                        (a, b) = (b, c);
                    }
                }
                _ => bail!("unknown VTX primitive"),
            }
        }
    }
    Ok(result)
}

pub(super) fn read(
    m: Record<'_>,
    x: Record<'_>,
    vertices: &[Vertex],
    materials: usize,
    extended: bool,
) -> Result<Vec<Mesh>> {
    let parts = m.table(232, 16, 128)?;
    let vparts = x.table(28, 8, 128)?;
    ensure!(parts.n == vparts.n, "VTX body count");
    let mut budget = Budget {
        groups: 8192,
        strips: 32768,
        elements: 1_048_576,
        vertices: vertices.len(),
    };
    let mut out = vec![];
    for part in 0..parts.n {
        let body = parts.at(part)?;
        let models = vparts.at(part)?.table(0, 8, 256)?;
        ensure!(body.index(4)? == models.n, "VTX model count");
        if models.n == 0 {
            continue;
        }
        let model = body.skip(body.index(12)?)?;
        let size = model.index(80)?;
        let offset = model.index(84)?;
        ensure!(
            offset.is_multiple_of(48) && size <= budget.vertices,
            "MDL vertex count"
        );
        let base = offset / 48;
        ensure!(base + size <= vertices.len(), "MDL model vertex offset");
        let meshes = model.table(72, 116, MAX_MESHES - out.len())?;
        let lods = models.at(0)?.table(0, 12, 8)?;
        let lod = lods.at(0)?.table(0, 9, MAX_MESHES)?;
        ensure!(meshes.n == lod.n, "VTX mesh count");
        for i in 0..meshes.n {
            let mesh = meshes.at(i)?;
            let mat = mesh.index(0)?;
            let count = mesh.index(8)?;
            let start = mesh.index(12)?;
            ensure!(
                mat < materials
                    && start <= size
                    && count <= size - start
                    && count <= budget.vertices,
                "MDL mesh fields"
            );
            budget.vertices -= count;
            let range = base + start..base + start + count;
            let indices = strips(lod.at(i)?, range.clone(), extended, &mut budget)?;
            if indices.is_empty() {
                continue;
            }
            let bounds = vertices
                .get(range.clone())
                .context("mesh vertices")?
                .iter()
                .fold(Bounds::EMPTY, |b, v| b.union(Bounds::point(v.position)));
            out.push(Mesh {
                vertices: range,
                indices,
                bounds,
                material: mat,
            });
        }
    }
    Ok(out)
}
