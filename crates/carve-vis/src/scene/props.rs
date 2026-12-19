use super::{
    Batch, MAX_INDICES, MAX_VERTICES, Members, Pass, Piece, SKY_WORLD, Scene, Vertex, normal_bytes,
};
use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use carve_assets::{Assets, studio::Studio};
use carve_bsp::{Bounds, Entities, StaticProp, StaticProps, Vec3, rotation};
use std::{collections::HashMap, ops::Range};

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

#[derive(Clone, Copy)]
struct Instance {
    prop: StaticProp,
    // Dynamic models have no leaf span in the game lump.
    dynamic_scale: Option<f32>,
}

fn instances(props: &mut StaticProps, entities: &Entities) -> Vec<Instance> {
    let mut list: Vec<_> = props
        .props
        .drain(..)
        .map(|prop| Instance {
            prop,
            dynamic_scale: None,
        })
        .collect();
    let mut names = HashMap::new();
    for p in &list {
        if let Some(name) = props.names.get(usize::from(p.prop.model)) {
            names.entry(name.clone()).or_insert(p.prop.model);
        }
    }
    for e in entities.iter() {
        if list.len() >= MAX_PROPS {
            break;
        }
        if !matches!(e.class(), "prop_dynamic" | "prop_dynamic_override")
            || e.disabled()
            || !super::renderable(e)
        {
            continue;
        }
        let Some(name) = carve_assets::normalize(e.string("model")).filter(|s| s.ends_with(".mdl"))
        else {
            continue;
        };
        let model = if let Some(&id) = names.get(name.as_str()) {
            id
        } else {
            let Ok(id) = u16::try_from(props.names.len()) else {
                continue;
            };
            let name = name.into_boxed_str();
            props.names.push(name.clone());
            names.insert(name, id);
            id
        };
        let scale = e.number("modelscale", 1.);
        list.push(Instance {
            dynamic_scale: Some(if scale > 0. {
                scale.clamp(0.001, 256.)
            } else {
                1.
            }),
            prop: StaticProp {
                model,
                position: e.origin(),
                angles: e.angles(),
                skin: e.int("skin", 0),
                solid: 0,
                first_leaf: 0,
                leaf_count: 0,
                flags: if e.int("screenspacefade", 0) == 1 {
                    StaticProp::SCREEN_SPACE_FADE
                } else {
                    0
                },
                fade_min_dist: e.number("fademindist", 0.).max(0.),
                fade_max_dist: e.number("fademaxdist", 0.).max(0.),
                forced_fade_scale: e.number("fadescale", 1.),
            },
        });
    }
    list
}

fn fade_range(p: StaticProp, sky_scale: f32) -> Option<(f32, f32)> {
    // Screen-space fade expresses projected screen size rather than world
    // Hammer units; skip world-unit fade culling when that flag is set.
    if p.flags & StaticProp::SCREEN_SPACE_FADE != 0 {
        return None;
    }
    // At default detail the positive per-model scale multiplies the
    // authored range. No fade maximum means unlimited visibility.
    let scale = if p.forced_fade_scale > 0. {
        p.forced_fade_scale
    } else {
        1.
    };
    let end = (p.fade_max_dist * scale * sky_scale).min(1e9);
    let start = p.fade_min_dist * scale * sky_scale;
    let interval = start > 0. && start < end;
    (end > 0.).then_some((if interval { start } else { 0. }, end))
}

// Studio exports can use different strip winding. The vertex normals
// identify the authored outside. Reverse Z changes depth, never screen XY.
fn oriented(tri: [u16; 3], model: &Studio) -> [u32; 3] {
    let [a, b, c] = tri.map(|i| model.vertices[usize::from(i)]);
    let cross = (b.position - a.position).cross(c.position - a.position);
    let mut indices = tri.map(u32::from);
    if cross.dot(a.normal + b.normal + c.normal) < 0. {
        indices.swap(1, 2);
    }
    indices
}

impl Scene {
    pub(super) fn props(
        &mut self,
        assets: &mut Assets,
        mut props: StaticProps,
        entities: &Entities,
    ) -> Result<()> {
        ensure!(props.props.len() <= MAX_PROPS, "too many static props");
        let mut list = instances(&mut props, entities);
        self.counts.props = list.len();
        if list.is_empty() {
            return Ok(());
        }
        self.plan.prop_leaves = props.leaves;
        list.sort_by_key(|p| (p.prop.model, p.prop.skin));
        let groups: Vec<_> = list.chunk_by(|a, b| a.prop.model == b.prop.model).collect();
        let names = groups
            .iter()
            .map(|g| {
                props
                    .names
                    .get(usize::from(g[0].prop.model))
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
                let skin = first.prop.skin;
                let end = group.partition_point(|p| p.prop.skin == skin);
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
            let single = surface.paint.params[2] & super::materials::NO_CULL == 0;
            let flags = if single { super::SINGLE_SIDED } else { 0 };
            for v in &mut self.vertices[base + mesh.vertices.start..base + mesh.vertices.end] {
                v.id = material | flags;
            }
            let offset = self.plan.source.len();
            ensure!(
                offset + mesh.indices.len() <= MAX_INDICES,
                "model index budget"
            );
            for &tri in mesh.indices.as_chunks::<3>().0 {
                self.plan.source.extend(if single {
                    oriented(tri, model)
                } else {
                    tri.map(u32::from)
                });
            }
            sections.push(Section {
                batch: surface.batch,
                bounds: mesh.bounds,
                indices: offset as u32..self.plan.source.len() as u32,
            });
        }
        Ok(sections)
    }

    fn place(&mut self, copy: Instance, start: u32, sections: &[Section]) -> Result<()> {
        let p = copy.prop;
        let origin = p.position;
        let basis = rotation(p.angles) * copy.dynamic_scale.unwrap_or(1.);
        let mut first = usize::from(p.first_leaf);
        let mut last = first + usize::from(p.leaf_count);
        if copy.dynamic_scale.is_some() && !sections.is_empty() {
            let bounds = sections
                .iter()
                .fold(Bounds::EMPTY, |b, s| b.union(s.bounds))
                .transformed(basis, origin);
            first = self.plan.prop_leaves.len();
            if !self
                .plan
                .visibility
                .append_leaves(bounds, &mut self.plan.prop_leaves)
                || self.plan.prop_leaves.len() > 1 << 22
            {
                self.plan.prop_leaves.truncate(first);
            }
            last = self.plan.prop_leaves.len();
        }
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
        let mut info = [start, flags, 0, 0];
        let gate = fade_range(p, scale).map_or(0, |(near, far)| {
            let id = self.plan.gate(Bounds::point(origin), far, false);
            if near > 0. && !distant {
                // The spare placement words carry the fade range to the
                // vertex shader without any per-frame transform uploads.
                info[2] = near.to_bits();
                info[3] = far.to_bits();
                self.plan.gates[id as usize - 1].fade_start = near;
            }
            id
        });
        let transform = basis * scale;
        let row = |i| transform.row(i).extend(origin[i]).to_array();
        let id = self.placements.len() as u32;
        self.placements.push(Placement {
            x: row(0),
            y: row(1),
            z: row(2),
            info,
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
                gate,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_space_fade_props_are_not_world_distance_culled() -> Result<()> {
        let base = StaticProp {
            model: 0,
            position: Vec3::ZERO,
            angles: Vec3::ZERO,
            solid: 0,
            flags: 0x01,
            fade_min_dist: 864.,
            fade_max_dist: 1024.,
            forced_fade_scale: 1.,
            first_leaf: 0,
            leaf_count: 0,
            skin: 0,
        };
        assert_eq!(fade_range(base, 1.), Some((864., 1024.)));

        let screen_space = StaticProp {
            flags: StaticProp::SCREEN_SPACE_FADE,
            fade_min_dist: 10.,
            fade_max_dist: 20.,
            ..base
        };
        assert_eq!(fade_range(screen_space, 1.), None);

        let mut props = StaticProps::default();
        let entities = Entities::parse(
            br#"
            { "classname" "prop_dynamic" "model" "models/test.mdl"
              "screenspacefade" "1" "fademindist" "10" "fademaxdist" "20" }
            { "classname" "prop_dynamic" "model" "models/test.mdl"
              "screenspacefade" "0" "fademindist" "100" "fademaxdist" "200" }
            "#
            .to_vec(),
        )?;
        let list = instances(&mut props, &entities);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].prop.flags & StaticProp::SCREEN_SPACE_FADE, 0x20);
        assert_eq!(fade_range(list[0].prop, 1.), None);
        assert_eq!(list[1].prop.flags & StaticProp::SCREEN_SPACE_FADE, 0);
        assert_eq!(fade_range(list[1].prop, 1.), Some((100., 200.)));
        Ok(())
    }
}
