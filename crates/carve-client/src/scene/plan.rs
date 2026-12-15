use super::{Batch, Camera, Pass};
use carve_bsp::{Leaf, Vec3, Visibility};
use std::ops::Range;

pub(super) enum Members {
    Face(usize),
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
    pub draws: Vec<Draw>,
    blend: Vec<(usize, f32)>,
    last: Option<(i16, Camera)>,
    row: Vec<u8>,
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
            draws: vec![],
            blend: vec![],
            last: None,
            row: vec![],
            cull: true,
            full: false,
        }
    }
    pub fn capacity(&self) -> usize {
        self.source.len()
    }
    pub fn cluster(&self) -> i16 {
        self.last.map_or(-1, |a| a.0)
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
                && draw.batch == piece.batch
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
            if !self.row.is_empty() {
                match &p.members {
                    Members::Face(id) if !visible(self.visibility.face(*id)) => continue,
                    Members::Prop(ids)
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
