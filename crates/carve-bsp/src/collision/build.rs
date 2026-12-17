use super::{Collision, Item, LADDER, PLAYER_SOLID, Plane, SOLID, TRIGGER, Tree, WATER};
use crate::{Bounds, Bsp, Displacement, Entities, Entity, Model, Vec3, lump::*, records::range};
use anyhow::{Context, Result, ensure};
use glam::Mat3;
use std::io::{Read, Seek};

pub struct Level {
    pub entities: Entities,
    pub models: Vec<Model>,
    pub collision: Collision,
}
impl Level {
    /// Allocated vector payload, including spare capacity. Excludes the
    /// allocator's headers and rounding. Used only to charge the arena LRU.
    pub fn heap_bytes(&self) -> usize {
        let c = &self.collision;
        self.entities.heap_bytes()
            + self.models.capacity() * size_of::<Model>()
            + c.tree.nodes.capacity() * size_of::<super::tree::Node>()
            + c.tree.items.capacity() * size_of::<Item>()
            + c.initially_off.capacity() * size_of::<u32>()
            + c.planes.capacity() * size_of::<Plane>()
            + c.grid.capacity() * size_of::<Vec3>()
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct CollisionStats {
    pub disk_brushes: usize,
    pub unreferenced: usize,
    pub unowned_models: usize,
    pub non_axial: usize,
    pub solid_brushes: usize,
    pub prop_hulls: usize,
    pub trigger_brushes: usize,
    pub grids: usize,
    pub hull_triangles: usize,
    pub excluded_triangles: usize,
}

#[derive(Default)]
pub struct CollisionBuilder {
    items: Vec<Item>,
    planes: Vec<Plane>,
    grid: Vec<Vec3>,
    stats: CollisionStats,
}

impl CollisionBuilder {
    /// Add a synthetic convex volume. Bounds must enclose the entire volume.
    pub fn convex(
        &mut self,
        bounds: Bounds,
        planes: &[Plane],
        contents: u32,
        entity: u32,
    ) -> Result<()> {
        ensure!(
            bounds.valid() && (4..=u16::MAX as usize).contains(&planes.len()),
            "invalid convex volume"
        );
        ensure!(planes.iter().all(|p|p.distance.is_finite() && (0.9..=1.1).contains(&p.normal.length_squared())),"invalid brush plane");
        self.add_volume(bounds, planes, contents, entity)
    }

    pub fn cuboid(&mut self, b: Bounds, contents: u32, entity: u32) -> Result<()> {
        let planes = std::array::from_fn::<_, 6, _>(|i| {
            let axis = i / 2;
            let sign = if i % 2 == 0 { -1.0 } else { 1.0 };
            let mut normal = Vec3::ZERO;
            normal[axis] = sign;
            Plane {
                normal,
                distance: if sign < 0.0 {
                    -b.min[axis]
                } else {
                    b.max[axis]
                },
            }
        });
        self.convex(b, &planes, contents, entity)
    }

    fn add_volume(
        &mut self,
        bounds: Bounds,
        planes: &[Plane],
        contents: u32,
        entity: u32,
    ) -> Result<()> {
        ensure!(
            self.planes.len() + planes.len() <= 2_000_000,
            "excessive brush expansion"
        );
        let start = self.planes.len() as u32;
        self.planes.extend_from_slice(planes);
        if contents & TRIGGER != 0 {
            self.stats.trigger_brushes += 1;
        } else {
            self.stats.solid_brushes += 1;
        }
        self.items.push(Item {
            bounds,
            contents,
            entity,
            start,
            sides: planes.len() as u16,
            stride: 0,
        });
        Ok(())
    }

    pub(super) fn displacement(&mut self, d: Displacement) {
        self.stats.grids += 1;
        let width = d.width();
        let triangles = (width - 1) * (width - 1) * 2;
        if d.flags & 4 != 0 || d.contents & PLAYER_SOLID == 0 {
            self.stats.excluded_triangles += triangles;
            return;
        }
        self.stats.hull_triangles += triangles;
        let start = self.grid.len();
        self.grid.extend(d.vertices.iter().map(|v| v.position));
        for y in (0..width - 1).step_by(4) {
            for x in (0..width - 1).step_by(4) {
                let base = start + y * width + x;
                let mut bounds = Bounds::EMPTY;
                for row in 0..5 {
                    for &p in &self.grid[base + row * width..base + row * width + 5] {
                        bounds = bounds.union(Bounds::point(p));
                    }
                }
                self.items.push(Item {
                    bounds,
                    contents: d.contents & PLAYER_SOLID,
                    entity: 0,
                    start: base as u32,
                    sides: 0,
                    stride: width as u16,
                });
            }
        }
    }

    /// Static props form a contiguous tail of the shared plane array.
    /// Their swept convex tests apply contact backoff after finding a hit.
    pub fn finish_with_props(mut self, hulls: Vec<super::Hull>) -> Result<Collision> {
        let first = self.planes.len() as u32;
        self.stats.prop_hulls = hulls.len();
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        digest.update(b"carve/hulls/v1");
        digest.update((hulls.len() as u32).to_le_bytes());
        for hull in hulls {
            digest.update((hull.planes.len() as u32).to_le_bytes());
            for v in hull
                .bounds
                .min
                .to_array()
                .into_iter()
                .chain(hull.bounds.max.to_array())
                .chain(
                    hull.planes
                        .iter()
                        .flat_map(|p| p.normal.to_array().into_iter().chain([p.distance])),
                )
            {
                digest.update(v.to_le_bytes());
            }
            self.convex(hull.bounds, &hull.planes, SOLID, 0)?;
        }
        let mut world = self.finish();
        world.first_prop = first;
        world.content.supplement_sha256 = digest.finalize().into();
        Ok(world)
    }

    pub fn finish(self) -> Collision {
        self.finish_with_rule(super::ContactRule::Crossing)
    }

    pub fn finish_with_rule(self, rule: super::ContactRule) -> Collision {
        Collision {
            content: Default::default(),
            rule,
            tree: Tree::build(self.items),
            initially_off: Vec::new(),
            first_prop: self.planes.len() as u32,
            planes: self.planes,
            grid: self.grid,
            stats: self.stats,
        }
    }
}

impl<R: Read + Seek> Bsp<R> {
    pub fn level(&mut self) -> Result<Level> {
        self.level_with_props(Vec::new())
    }

    pub fn level_with_props(&mut self, hulls: Vec<super::Hull>) -> Result<Level> {
        self.begin_level();
        let entities = self.entities()?;
        ensure!(!entities.is_empty(), "no world entity");
        let models = self.models(&entities)?;
        let mut builder = CollisionBuilder::default();
        builder.stats.unowned_models = models.iter().filter(|m| m.entity.is_none()).count();
        self.collision_grids(|d| builder.displacement(d))?;
        self.brushes(&models, &entities, &mut builder)?;
        let mut collision = builder.finish_with_props(hulls)?;
        collision.content.map_sha256 = self.gameplay_digest();
        collision.initially_off = entities
            .iter()
            .filter(|e| match e.class() {
                "func_brush" | "func_reflective_glass" => e.disabled() && e.int("Solidity", 0) != 2,
                "func_wall_toggle" => e.flags() & 1 != 0,
                _ => false,
            })
            .map(|e| e.id)
            .collect();
        Ok(Level {
            entities,
            models,
            collision,
        })
    }

    /// The leaf lists are authoritative for model membership. Brush records
    /// absent from the tree may include discarded solids outside the playable BSP.
    fn owners(&mut self, models: &[Model], count: usize) -> Result<Vec<u16>> {
        let stride = match self.header().lumps[LEAVES].version {
            0 => 56,
            1 => 32,
            v => anyhow::bail!("unsupported leaf version {v}"),
        };
        let nodes = self.records(NODES, 32)?;
        let leaves = self.records(LEAVES, stride)?;
        let indices = self.records(LEAF_BRUSHES, 2)?;
        let mut seen = vec![false; nodes.len()];
        let mut owners = vec![u16::MAX; count];
        let mut pending = Vec::new();
        let mut refs = 0usize;
        for (index, m) in models.iter().enumerate() {
            pending.push(m.head);
            while let Some(child) = pending.pop() {
                if child >= 0 {
                    let i = child as usize;
                    let node = nodes.get(i)?;
                    ensure!(!seen[i], "cyclic or shared BSP node {i}");
                    seen[i] = true;
                    pending.extend([node.i32(4), node.i32(8)]);
                } else {
                    let leaf = leaves.get(!child as usize)?;
                    let first = usize::from(leaf.u16(24));
                    let len = usize::from(leaf.u16(26));
                    refs += len;
                    ensure!(refs <= 4_000_000, "excessive leaf references");
                    for id in range(first, len, indices.len())? {
                        let b = usize::from(indices.get(id)?.u16(0));
                        let slot = owners.get_mut(b).context("invalid leaf brush")?;
                        ensure!(
                            *slot == u16::MAX || *slot == index as u16,
                            "brush {b} belongs to multiple models"
                        );
                        *slot = index as u16;
                    }
                }
            }
        }
        Ok(owners)
    }

    fn brushes(
        &mut self,
        models: &[Model],
        entities: &Entities,
        builder: &mut CollisionBuilder,
    ) -> Result<()> {
        let brushes = self.records(BRUSHES, 12)?;
        ensure!(brushes.len() <= 65_536, "too many brushes");
        builder.stats.disk_brushes = brushes.len();
        let owners = self.owners(models, brushes.len())?;
        let sides = self.records(BRUSH_SIDES, 8)?;
        let planes = self.records(PLANES, 20)?;
        let mut convex = Vec::new();
        for (i, (r, owner)) in brushes.iter().zip(owners).enumerate() {
            if owner == u16::MAX {
                builder.stats.unreferenced += 1;
                continue;
            }
            let model = &models[usize::from(owner)];
            let Some(e) = model.entity.and_then(|id| entities.get(id)) else {
                continue;
            };
            let contents = if owner == 0 {
                r.u32(8) & (PLAYER_SOLID | LADDER | WATER)
            } else {
                model_contents(e, r.u32(8))
            };
            if contents == 0 {
                continue;
            }
            let count = r.u32(4) as usize;
            ensure!(
                (4..=4096).contains(&count),
                "invalid side count {count} in brush {i}"
            );
            convex.clear();
            for s in range(r.u32(0) as usize, count, sides.len())? {
                let p = planes.get(usize::from(sides.get(s)?.u16(0)))?;
                let normal = model.rotation * p.vec3(0);
                let distance = p.float(12) + normal.dot(model.origin);
                ensure!(
                    distance.is_finite()
                        && distance.abs() < 1.0e8
                        && (0.9..=1.1).contains(&normal.length_squared()),
                    "invalid plane in brush {i}"
                );
                convex.push(Plane { normal, distance });
            }
            let bounds = if let Some(b) = axial_bounds(&convex) {
                b
            } else {
                builder.stats.non_axial += 1;
                oriented_bounds(&convex).unwrap_or(model.bounds)
            };
            // The observed solid submodels (e.g. moving doors and glass)
            // contact half a unit inside their raw brush planes. Leave BSP
            // solids, triggers and thin volumes at authored dimensions.
            if owner != 0
                && contents & PLAYER_SOLID != 0
                && e.int("solidbsp", 0) == 0
                && bounds.half_size().min_element() > 0.5
            {
                for plane in &mut convex {
                    plane.distance -= 0.5;
                }
            }
            builder.add_volume(bounds, &convex, contents, e.id)?;
        }
        Ok(())
    }
}

fn model_contents(e: Entity<'_>, raw: u32) -> u32 {
    let c = e.class();
    if c.starts_with("trigger_") {
        return TRIGGER;
    }
    match c {
        "func_illusionary" | "func_detail" | "func_areaportal" | "func_occluder" => 0,
        "func_brush" | "func_reflective_glass" if e.int("Solidity", 0) == 1 => 0,
        "func_door" | "func_door_rotating" if e.flags() & 12 != 0 => 0,
        "func_conveyor" if e.flags() & 2 != 0 => 0,
        "func_movelinear" if e.flags() & 8 != 0 => 0,
        "func_rotating" if e.flags() & 64 != 0 => 0,
        "func_water_analog" => WATER & 0x20,
        "func_ladder" => LADDER | SOLID,
        "func_brush"
        | "func_reflective_glass"
        | "func_wall"
        | "func_wall_toggle"
        | "func_door"
        | "func_door_rotating"
        | "func_button"
        | "func_rot_button"
        | "func_breakable"
        | "func_movelinear"
        | "func_conveyor"
        | "func_rotating"
        | "func_tracktrain"
        | "func_train" => {
            let contents = raw & (PLAYER_SOLID | LADDER | WATER);
            if contents == 0 { SOLID } else { contents }
        }
        _ => 0,
    }
}

pub(super) fn axial_bounds(planes: &[Plane]) -> Option<Bounds> {
    let mut b = Bounds::new(Vec3::splat(f32::NEG_INFINITY), Vec3::splat(f32::INFINITY));
    for plane in planes {
        let n = plane.normal;
        for (axis, unit) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().enumerate() {
            if n == unit {
                b.max[axis] = b.max[axis].min(plane.distance);
            } else if n == -unit {
                b.min[axis] = b.min[axis].max(-plane.distance);
            }
        }
    }
    b.valid().then_some(b)
}

/// Some compilers rotate the conventional first three bevel pairs together.
/// Their three slabs still enclose the brush in a different coordinate basis.
fn oriented_bounds(planes: &[Plane]) -> Option<Bounds> {
    let p = planes.get(..6)?;
    let mut lo = Vec3::ZERO;
    let mut hi = Vec3::ZERO;
    for i in 0..3 {
        if (p[2 * i].normal + p[2 * i + 1].normal).length_squared() > 1.0e-10 {
            return None;
        }
        lo[i] = -p[2 * i + 1].distance;
        hi[i] = p[2 * i].distance;
    }
    let basis = Mat3::from_cols(p[0].normal, p[2].normal, p[4].normal).transpose();
    if basis.determinant().abs() < 0.1 {
        return None;
    }
    let b = Bounds::new(lo, hi)
        .transformed(basis.inverse(), Vec3::ZERO)
        .expand(Vec3::splat(0.25));
    b.valid().then_some(b)
}
