//! Some maps build a volume out of contiguous copies of a translucent
//! polygon. Integrate small slabs at load time, before sorting draw pieces.
use super::{Bounds, Piece, Vertex};

pub(super) const LAYERS: u32 = 20;
pub(super) const MASK: u32 = 255 << LAYERS;
const SAMPLES: usize = 10;

pub(super) struct Slice {
    key: (u32, usize, [i32; 4]),
    depth: f32,
    piece: usize,
    first: usize,
    count: usize,
}

impl Slice {
    pub fn new(bounds: Bounds, piece: usize, first: usize, vertices: &[Vertex]) -> Option<Self> {
        let span = bounds.max - bounds.min;
        let axis = (0..3).find(|&i| span[i] < 0.01)?;
        let a = (axis + 1) % 3;
        let b = (axis + 2) % 3;
        if span[a].min(span[b]) < 128. {
            return None;
        }
        let footprint = [bounds.min[a], bounds.min[b], bounds.max[a], bounds.max[b]]
            .map(|x| (x * 16.).round() as i32);
        Some(Self {
            key: (vertices.first()?.id, axis, footprint),
            depth: bounds.center()[axis],
            piece,
            first,
            count: vertices.len(),
        })
    }
}

pub(super) fn integrate(slices: &mut [Slice], pieces: &mut Vec<Piece>, vertices: &mut [Vertex]) {
    slices.sort_unstable_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then(a.depth.total_cmp(&b.depth))
            .then(a.piece.cmp(&b.piece))
    });
    for run in slices.chunk_by(|a, b| a.key == b.key && b.depth - a.depth <= 32.1) {
        if run.len() < 2 * SAMPLES
            || run
                .last()
                .is_none_or(|last| last.depth - run[0].depth < 16.)
        {
            continue;
        }
        // Preserve optical depth, not just average alpha. Leave the source
        // index buffer immutable. Only the representative enters the plan.
        let n = run.len().div_ceil(SAMPLES).min(255);
        for (i, slab) in run.chunks(n).enumerate() {
            // Keep the entry and exit planes so the volume retains its
            // silhouette even when crossing it in the reverse direction.
            let mid = &slab[if i == 0 {
                0
            } else if (i + 1) * n >= run.len() {
                slab.len() - 1
            } else {
                slab.len() / 2
            }];
            for s in slab {
                if s.piece != mid.piece {
                    pieces[s.piece].indices = 0..0;
                }
            }
            for v in &mut vertices[mid.first..mid.first + mid.count] {
                // Each slab now represents a volume, visible from inside
                // either end. Ordinary brush faces retain Source culling.
                v.id = (v.id & !super::ONE_SIDED) | ((slab.len() as u32) << LAYERS);
            }
        }
    }
    pieces.retain(|p| !p.indices.is_empty());
}

#[test]
fn only_dense_matching_runs_are_integrated() {
    use super::{Batch, Members, ONE_SIDED, Pass, Vec3};
    use bytemuck::Zeroable;
    let mut pieces = Vec::new();
    let mut vertices = Vec::new();
    let mut slices = Vec::new();
    // Two overlaid materials, sparse copies and one dense stack.
    for (mat, count, spacing) in [(1, 144, 4.), (2, 8, 4.), (3, 60, 64.)] {
        for i in 0..count {
            let index = pieces.len();
            let center = Vec3::X * (i as f32 * spacing);
            let bounds = Bounds::point(center).expand(Vec3::new(0., 128., 128.));
            let start = vertices.len();
            vertices.extend(
                [Vertex {
                    id: mat | ONE_SIDED,
                    ..Vertex::zeroed()
                }; 4],
            );
            slices.push(Slice::new(bounds, index, start, &vertices[start..]).unwrap());
            pieces.push(Piece {
                gate: 0,
                batch: Batch {
                    pass: Pass::Blend,
                    primary: 0,
                    secondary: 0,
                },
                center,
                radius: 182.,
                indices: start as u32..start as u32 + 6,
                instance: 0,
                members: Members::Free,
            });
        }
    }
    integrate(&mut slices, &mut pieces, &mut vertices);
    assert_eq!(pieces.len(), SAMPLES + 68);
    assert_eq!(pieces[0].center.x, 0.);
    assert_eq!(pieces[SAMPLES - 1].center.x, 572.);
    let mut total = 0;
    for p in &pieces {
        let start = p.indices.start as usize;
        let id = vertices[start].id;
        assert!(vertices[start..start + 4].iter().all(|v| v.id == id));
        if id & 65535 == 1 {
            assert_eq!(id & ONE_SIDED, 0);
            total += id >> LAYERS;
        } else {
            assert_eq!(id >> LAYERS, 0);
            assert_ne!(id & ONE_SIDED, 0);
        }
    }
    assert_eq!(total, 144);
}
