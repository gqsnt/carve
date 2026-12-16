use super::{
    Batch, MAX_INDICES, MAX_VERTICES, Members, Pass, Piece, SKY_WORLD, Scene, Vertex, normal_bytes,
};
use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use carve_assets::{Assets, studio::Studio};
use carve_bsp::{Bounds, StaticProp, StaticProps, Vec3, rotation};
use std::ops::Range;

// The BSP uses low indices. A model index packs its placement and its
// local VVD vertex. This permits sorting draws by texture across models
// without expanding a repeated model into per-placement vertex buffers.
pub(super) const PROP_START: u32 = 1 << 24;
const MAX_PROPS: usize = 16384;

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct Placement {
    pub(super) x: [f32; 4],
    pub(super) y: [f32; 4],
    pub(super) z: [f32; 4],
    pub(super) info: [u32; 4],
}

impl Placement {
    pub fn translated(start: u32, shift: Vec3) -> Self {
        Self::transformed(start, carve_bsp::Mat3::IDENTITY, shift)
    }
    pub fn transformed(start: u32, r: carve_bsp::Mat3, shift: Vec3) -> Self {
        Self {
            x: r.row(0).extend(shift.x).to_array(),
            y: r.row(1).extend(shift.y).to_array(),
            z: r.row(2).extend(shift.z).to_array(),
            info: [start, 0, 0, 0],
        }
    }
}

struct Section {
    batch: Batch,
    bounds: Bounds,
    indices: Range<u32>,
}

impl Scene {
    pub(super) fn props(&mut self, assets: &mut Assets, mut props: StaticProps) -> Result<()> {
        self.counts.props = props.props.len();
        if props.props.is_empty() {
            return Ok(());
        }
        ensure!(props.props.len() <= MAX_PROPS, "too many static props");
        self.plan.prop_leaves = props.leaves;
        props.props.sort_by_key(|p| (p.model, p.skin));
        let groups: Vec<_> = props.props.chunk_by(|a, b| a.model == b.model).collect();
        let names = groups
            .iter()
            .map(|g| {
                props
                    .names
                    .get(usize::from(g[0].model))
                    .map(AsRef::as_ref)
                    .context("unknown model")
            })
            .collect::<Result<Vec<&str>>>()?;
        let base = assets.stats.decoded_bytes;
        let mut work = 0;
        assets.studios(&names, |assets, i, result| {
            let mut group = groups[i];
            let name = names[i];
            ensure!(
                assets.stats.decoded_bytes - base < 1024 * 1024 * 1024,
                "model expansion budget"
            );
            let model = match result {
                Ok(Some(m)) => m,
                Ok(None) => {
                    self.library.stats.note(format!("missing model {name}"));
                    self.counts.missing_props += group.len();
                    return Ok(());
                }
                Err(e) => {
                    self.library.stats.note(format!("{name}  {e:#}"));
                    self.counts.invalid_props += group.len();
                    return Ok(());
                }
            };
            self.counts.adjusted_uv += model.adjusted_uv;
            while let Some(first) = group.first() {
                let skin = first.skin;
                let end = group.partition_point(|p| p.skin == skin);
                let (copies, rest) = group.split_at(end);
                group = rest;
                let start = self.vertices.len() as u32;
                let sections = self.sections(&model, skin, assets)?;
                let vertices = model.vertices.len();
                self.counts.model_vertices += vertices;
                self.counts.expanded_vertices += vertices * copies.len();
                let n: usize = sections.iter().map(|s| s.indices.len()).sum();
                ensure!(
                    n <= (48_000_000 - work) / copies.len(),
                    "placed triangle budget"
                );
                work += n * copies.len();
                for copy in copies {
                    self.place(*copy, start, &sections)?;
                }
            }
            Ok(())
        })
    }

    fn sections(&mut self, model: &Studio, skin: i32, assets: &mut Assets) -> Result<Vec<Section>> {
        let base = self.vertices.len();
        ensure!(
            base + model.vertices.len() <= MAX_VERTICES,
            "model vertex budget"
        );
        self.vertices.extend(model.vertices.iter().map(|v| Vertex {
            position: v.position.to_array(),
            normal: normal_bytes(v.normal, 0.),
            uv: v.uv,
            light: [-1.; 2],
            id: 0,
        }));
        let mut sections = Vec::with_capacity(model.meshes.len());
        for mesh in &model.meshes {
            let name = model
                .material(mesh, skin)
                .context("invalid mesh material")?;
            let material = self
                .library
                .resolve(Some(assets), name, Vec3::splat(0.35))?;
            let surface = self.library.entries[material as usize];
            if surface.skip {
                continue;
            }
            for v in &mut self.vertices[base + mesh.vertices.start..base + mesh.vertices.end] {
                v.id = material;
            }
            let offset = self.plan.source.len();
            ensure!(
                offset + mesh.indices.len() <= MAX_INDICES,
                "model index budget"
            );
            self.plan
                .source
                .extend(mesh.indices.iter().copied().map(u32::from));
            sections.push(Section {
                batch: surface.batch,
                bounds: mesh.bounds,
                indices: offset as u32..self.plan.source.len() as u32,
            });
        }
        Ok(sections)
    }

    fn place(&mut self, p: StaticProp, start: u32, sections: &[Section]) -> Result<()> {
        let origin = p.position;
        let first = usize::from(p.first_leaf);
        let last = first + usize::from(p.leaf_count);
        let leaves = &self.plan.prop_leaves[first..last];
        let distant = self.sky.area.is_some_and(|area| {
            if leaves.is_empty() {
                return self
                    .plan
                    .visibility
                    .locate(origin)
                    .is_some_and(|l| l.area == area);
            }
            leaves
                .iter()
                .filter_map(|&id| self.plan.visibility.leaf(id))
                .any(|l| l.area == area)
        });
        let (origin, scale, flags) = if distant {
            (self.sky.position(origin), self.sky.scale, SKY_WORLD)
        } else {
            (origin, 1., 0)
        };
        let transform = rotation(p.angles) * scale;
        let row = |i| transform.row(i).extend(origin[i]).to_array();
        let id = self.placements.len() as u32;
        self.placements.push(Placement {
            x: row(0),
            y: row(1),
            z: row(2),
            info: [start, flags, 0, 0],
        });
        ensure!(
            self.plan.pieces.len() + sections.len() <= 1_000_000,
            "too many pieces"
        );
        for s in sections {
            let mut batch = s.batch;
            let bounds = s.bounds.transformed(transform, origin);
            ensure!(bounds.valid(), "invalid prop bounds");
            let members = if distant {
                batch.pass = Pass::Sky;
                Members::Free
            } else {
                Members::Prop(first..last)
            };
            self.plan.pieces.push(Piece {
                batch,
                center: bounds.center(),
                radius: bounds.half_size().length(),
                indices: s.indices.clone(),
                members,
                instance: PROP_START + (id << 16),
            });
        }
        Ok(())
    }
}
