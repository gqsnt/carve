use super::{Batch, Camera, Pass};
use carve_bsp::{Leaf, Vec3, Visibility};
use std::ops::Range;

pub(super) enum Members {
    Face(usize),
    Brush {
        entity: u32,
        visible: bool,
        leaves: Range<usize>,
    },
    Prop(Range<usize>),
    Free,
}

pub(super) struct Piece {
    pub batch: Batch,
    pub center: Vec3,
    pub radius: f32,
    pub indices: Range<u32>,
    pub members: Members,
    pub instance: u32,
}

pub struct Draw {
    pub batch: Batch,
    pub indices: Range<u32>,
}

/// Keep the immutable index runs on the CPU. Upload only the visible subset
/// when entering a different cluster or leaving the padded frustum.
pub struct Plan {
    pub visibility: Visibility,
    pub(super) pieces: Vec<Piece>,
    pub(super) prop_leaves: Vec<u16>,
    pub(super) source: Vec<u32>,
    pub indices: Vec<u32>,
    pub(super) painted: Vec<u16>,
    pub(super) visible: Vec<bool>,
    pub draws: Vec<Draw>,
    blend: Vec<(usize, f32)>,
    last: Option<(i16, Camera)>,
    row: Vec<u8>,
    switches: Vec<(u32, bool)>,
    pub cull: bool,
    pub full: bool,
}

impl Plan {
    pub(super) fn new(visibility: Visibility) -> Self {
        Self {
            visibility,
            pieces: vec![],
            prop_leaves: vec![],
            source: vec![],
            indices: vec![],
            painted: vec![],
            visible: vec![],
            draws: vec![],
            blend: vec![],
            last: None,
            row: vec![],
            switches: Vec::with_capacity(64),
            cull: true,
            full: false,
        }
    }
    // Entity faces have no world leaf-face membership. Classify their
    // complete world bounds, never a single origin or a moving pose.
    pub(super) fn index_brushes(&mut self, vertices: &[super::Vertex]) {
        for p in &mut self.pieces {
            if let Members::Brush { leaves, .. } = &mut p.members
                && p.instance == 0
                && p.batch.pass >= Pass::Blend
            {
                let mut bounds = carve_bsp::Bounds::EMPTY;
                for &index in &self.source[p.indices.start as usize..p.indices.end as usize] {
                    bounds = bounds.union(carve_bsp::Bounds::point(
                        vertices[index as usize].position.into(),
                    ));
                }
                let start = self.prop_leaves.len();
                if self
                    .visibility
                    .append_leaves(bounds.expand(Vec3::splat(1.)), &mut self.prop_leaves)
                    && self.prop_leaves.len() <= 1 << 22
                {
                    *leaves = start..self.prop_leaves.len();
                } else {
                    self.prop_leaves.truncate(start);
                }
            }
        }
    }
    pub fn capacity(&self) -> usize {
        self.source.len()
    }
    pub fn material_in_view(&self, id: usize) -> bool {
        self.visible.get(id).copied().unwrap_or(false)
    }
    pub fn cluster(&self) -> i16 {
        self.last.map_or(-1, |a| a.0)
    }
    /// A runner can open a brush without changing camera or PVS.
    /// Keep the mesh resident for rewinds and course restarts.
    pub fn sync_brushes(&mut self, map: &carve_sim::game::Map, io: &carve_sim::game::MapState) {
        if self.switches.iter().copied().eq(map.brush_changes(io)) {
            return;
        }
        self.switches.clear();
        self.switches.extend(map.brush_changes(io));
        self.last = None;
    }
    pub fn update(&mut self, camera: Camera) -> bool {
        let cluster = if self.cull {
            self.visibility.locate(camera.eye).map_or(-1, |s| s.cluster)
        } else {
            -1
        };
        if let Some((c, view)) = self.last
            && c == cluster
            && (self.full || view.similar(camera))
        {
            return false;
        }
        if self.last.is_none_or(|(c, _)| c != cluster) {
            self.visibility.pvs(cluster, &mut self.row);
        }
        self.last = Some((cluster, camera));
        self.indices.clear();
        self.visible.fill(false);
        self.draws.clear();
        self.blend.clear();
        let planes = camera.planes();
        let visible = |v: &[Leaf]| v.is_empty() || v.iter().any(|l| l.visible(&self.row));
        let mut append = |piece: &Piece| {
            let offset = self.indices.len() as u32;
            let src = &self.source[piece.indices.start as usize..piece.indices.end as usize];
            if piece.instance == 0 {
                self.indices.extend_from_slice(src);
            } else {
                self.indices.extend(src.iter().map(|&i| piece.instance | i));
            }
            let end = self.indices.len() as u32;
            if let Some(draw) = self.draws.last_mut()
                && draw.batch.join(piece.batch)
            {
                draw.indices.end = end;
            } else {
                self.draws.push(Draw {
                    batch: piece.batch,
                    indices: offset..end,
                });
            }
        };
        for (i, p) in self.pieces.iter().enumerate() {
            let delta = p.center - camera.eye;
            if !self.full && planes.iter().any(|n| delta.dot(*n) < -p.radius - 48.) {
                continue;
            }
            if let Members::Brush {
                entity, visible, ..
            } = p.members
                && !self
                    .switches
                    .iter()
                    .find(|(id, _)| *id == entity)
                    .map_or(visible, |v| v.1)
            {
                continue;
            }
            if !self.row.is_empty() {
                match &p.members {
                    Members::Face(id) if !visible(self.visibility.face(*id)) => continue,
                    Members::Prop(ids) | Members::Brush { leaves: ids, .. }
                        if !ids.is_empty()
                            && !self.prop_leaves[ids.clone()].iter().any(|&id| {
                                self.visibility
                                    .leaf(id)
                                    .is_none_or(|l| l.visible(&self.row))
                            }) =>
                    {
                        continue;
                    }
                    _ => {}
                }
            }
            if let Some(&id) = self.painted.get(i) {
                self.visible[usize::from(id)] = true;
            }
            if p.batch.pass <= Pass::Opaque {
                append(p);
            } else {
                self.blend.push((i, delta.length_squared()));
            }
        }
        self.blend
            .sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for &(i, _) in &self.blend {
            append(&self.pieces[i]);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use carve_bsp::{
        Bounds, Bsp, Entities,
        collision::{CollisionBuilder, Level, TRIGGER},
    };
    use carve_sim::{
        Physics, Player, UserCmd,
        game::{Map, MapState},
    };

    #[test]
    fn wrapped_yaw_reuses_the_visibility_plan() -> Result<()> {
        let mut header = vec![0; 1036];
        header[..4].copy_from_slice(b"VBSP");
        header[4..8].copy_from_slice(&20i32.to_le_bytes());
        let mut bsp = Bsp::new(std::io::Cursor::new(header))?;
        let mut plan = Plan::new(bsp.visibility(0, 0)?);
        let mut camera = Camera {
            eye: Vec3::ZERO,
            pitch: 0.,
            yaw: 179.,
            aspect: 1.75,
            fov: 90.,
        };
        assert!(plan.update(camera));
        let mut rebuilds = 0;
        for yaw in [-179., 179., 181., -181.] {
            camera.yaw = yaw;
            rebuilds += u32::from(plan.update(camera));
        }
        assert_eq!(rebuilds, 0);
        camera.yaw = -175.;
        assert!(plan.update(camera));
        println!("yaw crossings=4 rebuilds={rebuilds} large_turn=1");
        Ok(())
    }

    #[test]
    fn switch_changes_and_rewinds_invalidate_a_stationary_view() -> Result<()> {
        let mut header = vec![0; 1036];
        header[..4].copy_from_slice(b"VBSP");
        header[4..8].copy_from_slice(&20i32.to_le_bytes());
        let mut bsp = Bsp::new(std::io::Cursor::new(header))?;
        let mut plan = Plan::new(bsp.visibility(0, 0)?);
        let mut builder = CollisionBuilder::default();
        builder.cuboid(
            Bounds::point(Vec3::ZERO).expand(Vec3::splat(100.)),
            TRIGGER,
            3,
        )?;
        let map=Map::compile(Level{collision:builder.finish(),models:vec![],entities:Entities::parse(br#"
            { "classname" "worldspawn" }
            { "classname" "func_brush" "targetname" "bridge" "StartDisabled" "1" }
            { "classname" "func_door" "targetname" "gate" }
            { "classname" "trigger_multiple" "spawnflags" "1" "OnTrigger" "bridge,Enable,,0,1" "OnTrigger" "gate,Open,,0,1" }
        "#.to_vec())?})?;
        for (entity, visible) in [(1, false), (2, true)] {
            let at = plan.source.len() as u32;
            plan.source.extend([entity; 3]);
            plan.pieces.push(Piece {
                batch: Batch {
                    pass: Pass::Opaque,
                    primary: 0,
                    secondary: 0,
                },
                center: Vec3::X * 20.,
                radius: 4.,
                indices: at..at + 3,
                instance: 0,
                members: Members::Brush {
                    entity,
                    visible,
                    leaves: 0..0,
                },
            });
        }
        let camera = Camera {
            eye: Vec3::ZERO,
            pitch: 0.,
            yaw: 0.,
            fov: 90.,
            aspect: 1.6,
        };
        assert!(plan.update(camera));
        assert_eq!(plan.indices, [2, 2, 2]);
        let mut io = MapState::default();
        map.step(
            &Physics::SURF,
            &mut Player::default(),
            &mut io,
            UserCmd::default(),
        );
        plan.sync_brushes(&map, &io);
        assert!(plan.update(camera));
        assert_eq!(plan.indices, [1, 1, 1]);
        plan.sync_brushes(&map, &io);
        assert!(!plan.update(camera));
        plan.sync_brushes(&map, &MapState::default());
        assert!(plan.update(camera));
        assert_eq!(plan.indices, [2, 2, 2]);
        Ok(())
    }
}
