use super::{Batch, Camera, Pass};
use carve_bsp::{Bounds, Entities, Entity, Leaf, Vec3, Visibility};
use std::{collections::HashMap, ops::Range};

/// One distance test per object, shared by every face or mesh section.
pub(super) struct Gate {
    pub bounds: Bounds,
    pub distance: f32,
    pub beyond: bool,
    pub fade_start: f32,
    visible: bool,
    fading: bool,
}

#[derive(Default)]
pub(super) struct Windows(HashMap<String, f32>);
impl Windows {
    pub fn read(entities: &Entities) -> Self {
        let mut windows = Self::default();
        for e in entities
            .iter()
            .filter(|e| e.class() == "func_areaportalwindow")
        {
            let target = e.string("target").trim();
            let start = e.number("FadeStartDist", 0.).max(0.);
            let end = e.number("FadeDist", start).max(start);
            let limit = e.number("TranslucencyLimit", 0.).clamp(0., 1.);
            // The closing model is opaque. Keep the whole partial fade
            // open. A fully opaque minimum has no open interval.
            if !target.is_empty() && end > 0. && limit < 1. {
                let key = target.to_ascii_lowercase();
                let cut = windows.0.entry(key).or_default();
                *cut = cut.max(end.min(1e7));
            }
        }
        windows
    }
    pub fn closing(&self, e: Entity<'_>) -> Option<f32> {
        // Some authored windows close with a non-solid illusionary model.
        if self.0.is_empty() || !matches!(e.class(), "func_brush" | "func_illusionary") {
            return None;
        }
        self.0
            .get(&e.get("targetname")?.trim().to_ascii_lowercase())
            .copied()
    }
}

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
    pub gate: u32,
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
    pub(super) gates: Vec<Gate>,
    gate_eye: Option<Vec3>,
    margin_sq: f32,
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
            gates: Vec::new(),
            gate_eye: None,
            margin_sq: 0.,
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
        // Instanced models share source ranges but expand in the GPU index buffer.
        self.pieces
            .iter()
            .map(|p| p.indices.len())
            .sum::<usize>()
            .max(self.source.len())
    }
    pub(super) fn gate(&mut self, bounds: Bounds, distance: f32, beyond: bool) -> u32 {
        self.gates.push(Gate {
            bounds,
            distance,
            beyond,
            fade_start: 0.,
            visible: false,
            fading: false,
        });
        self.gates.len() as u32
    }
    // Distance to a point or box changes by at most the camera travel.
    // Reuse every test until the nearest threshold could have been crossed.
    fn crossed(&mut self, eye: Vec3) -> bool {
        if self.gates.is_empty()
            || self
                .gate_eye
                .is_some_and(|p| p == eye || p.distance_squared(eye) < self.margin_sq)
        {
            return false;
        }
        let mut margin = f32::INFINITY;
        let mut changed = false;
        for g in &mut self.gates {
            let distance = eye.distance(eye.clamp(g.bounds.min, g.bounds.max));
            let visible = (distance > g.distance) == g.beyond;
            let fading = visible && g.fade_start > 0. && distance > g.fade_start;
            changed |= visible != g.visible || fading != g.fading;
            g.visible = visible;
            g.fading = fading;
            margin = margin.min((distance - g.distance).abs());
            if g.fade_start > 0. {
                margin = margin.min((distance - g.fade_start).abs());
            }
        }
        self.margin_sq = margin * margin;
        self.gate_eye = Some(eye);
        changed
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
        let crossed = self.crossed(camera.eye);
        if !crossed
            && let Some((c, view)) = self.last
            && c == cluster
            && (self.full || view.similar(camera))
        {
            return false;
        }
        if self.last.is_none() && self.indices.capacity() == 0 {
            self.indices.reserve_exact(self.capacity());
            self.row
                .reserve_exact(self.visibility.clusters().div_ceil(8));
            self.blend.reserve_exact(
                self.pieces
                    .iter()
                    .filter(|p| p.batch.pass >= Pass::Blend || p.gate != 0)
                    .count(),
            );
            self.draws.reserve_exact(self.pieces.len());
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
        let mut append = |piece: &Piece, pass: Pass| {
            let batch = Batch {
                pass,
                ..piece.batch
            };
            let offset = self.indices.len() as u32;
            let src = &self.source[piece.indices.start as usize..piece.indices.end as usize];
            if piece.instance == 0 {
                self.indices.extend_from_slice(src);
            } else {
                self.indices.extend(src.iter().map(|&i| piece.instance | i));
            }
            let end = self.indices.len() as u32;
            if let Some(draw) = self.draws.last_mut()
                && draw.batch.join(batch)
            {
                draw.indices.end = end;
            } else {
                self.draws.push(Draw {
                    batch,
                    indices: offset..end,
                });
            }
        };
        for (i, p) in self.pieces.iter().enumerate() {
            let mut blend = p.batch.pass >= Pass::Blend;
            if p.gate != 0 {
                let gate = &self.gates[p.gate as usize - 1];
                if !gate.visible {
                    continue;
                }
                // Opaque models keep their depth writes outside the fade
                // band. Inside it, sort with the regular translucent draws.
                blend |= gate.fading && p.batch.pass == Pass::Opaque;
            }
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
            if blend {
                self.blend.push((i, delta.length_squared()));
            } else {
                append(p, p.batch.pass);
            }
        }
        self.blend
            .sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        for &(i, _) in &self.blend {
            append(&self.pieces[i], Pass::Blend);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};
    use carve_bsp::{
        Bounds, Bsp, Entities,
        collision::{CollisionBuilder, Level, TRIGGER},
    };
    use carve_sim::{
        Physics, Player, UserCmd,
        game::{Map, MapState},
    };

    #[test]
    fn portal_and_prop_crossings_within_one_cluster() -> Result<()> {
        let entities = Entities::parse(br#"
            { "classname" "func_areaportalwindow" "target" "WindOw" "FadeStartDist" "95" "FadeDist" "100" "TranslucencyLimit" "0" }
            { "classname" "func_brush" "targetname" "window" }
            { "classname" "func_brush" "targetname" "other" }
            { "classname" "func_illusionary" "targetname" "WINDOW" }
            { "classname" "func_door" "targetname" "window" }
        "#.to_vec())?;
        let windows = Windows::read(&entities);
        let threshold = windows
            .closing(entities.get(1).context("closing")?)
            .context("window")?;
        assert_eq!(threshold, 100.);
        assert_eq!(windows.closing(entities.get(2).context("other")?), None);
        assert_eq!(
            windows.closing(entities.get(3).context("non-solid")?),
            Some(threshold)
        );
        assert_eq!(windows.closing(entities.get(4).context("unrelated")?), None);
        let visibility = Visibility::from_cache(
            &[-1i32, 0, 1, 1, 0, 0, 0]
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        )?;
        let mut plan = Plan::new(visibility);
        for (i, beyond) in [true, false].into_iter().enumerate() {
            let bounds = Bounds::new(Vec3::new(100., -80., -40.), Vec3::new(110., 80., 40.));
            let gate = if beyond {
                plan.gate(bounds, threshold, true)
            } else {
                plan.gate(Bounds::point(Vec3::X * 100.), 102., false)
            };
            let start = plan.source.len() as u32;
            plan.source.extend([i as u32; 3]);
            plan.pieces.push(Piece {
                gate,
                instance: 0,
                batch: Batch {
                    pass: Pass::Opaque,
                    primary: 0,
                    secondary: 0,
                },
                center: bounds.center(),
                radius: 5.,
                indices: start..start + 3,
                members: if beyond {
                    Members::Brush {
                        entity: 1,
                        visible: true,
                        leaves: 0..0,
                    }
                } else {
                    Members::Prop(0..0)
                },
            });
        }
        let camera = |x| Camera {
            eye: Vec3::X * x,
            pitch: 0.,
            yaw: 0.,
            fov: 90.,
            aspect: 1.6,
        };
        assert!(plan.update(camera(8.)));
        assert_eq!(plan.cluster(), 0);
        let capacities = (plan.indices.capacity(), plan.draws.capacity());
        assert_eq!(plan.indices, [1; 3]);
        assert!(!plan.update(camera(1.)));
        assert!(!plan.update(camera(0.)));
        assert!(plan.update(camera(-1.)));
        assert_eq!(plan.indices, [0, 0, 0, 1, 1, 1]);
        assert!(plan.update(camera(-3.)));
        assert_eq!(plan.indices, [0; 3]);
        assert!(plan.update(camera(8.)));
        assert_eq!(plan.indices, [1; 3]);
        assert_eq!(plan.cluster(), 0);
        assert_eq!(capacities, (plan.indices.capacity(), plan.draws.capacity()));
        Ok(())
    }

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
                gate: 0,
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
