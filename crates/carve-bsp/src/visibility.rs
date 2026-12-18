//! Compact client-side BSP traversal, face membership and PVS zero runs.
mod cache;
use crate::{
    Bsp, Vec3,
    lump::*,
    records::{Row, Rows, range},
};
use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, Seek};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf {
    pub cluster: i16,
    pub area: u16,
}
impl Leaf {
    pub fn visible(self, pvs: &[u8]) -> bool {
        if self.cluster < 0 {
            return true;
        }
        let n = self.cluster as usize;
        pvs.get(n / 8).is_none_or(|v| v & (1 << (n % 8)) != 0)
    }
}
struct Split {
    normal: Vec3,
    distance: f32,
    sides: [i32; 2],
}

pub struct Visibility {
    root: i32,
    tree: Vec<Split>,
    leaves: Vec<Leaf>,
    ranges: Vec<u32>,
    membership: Vec<Leaf>,
    bytes: Vec<u8>,
    clusters: usize,
}

impl Visibility {
    pub fn clusters(&self) -> usize {
        self.clusters
    }
    pub fn leaf(&self, i: u16) -> Option<Leaf> {
        self.leaves.get(usize::from(i)).copied()
    }
    pub fn locate(&self, point: Vec3) -> Option<Leaf> {
        let mut key = self.root;
        for _ in 0..=self.tree.len().min(2048) {
            if key < 0 {
                return self.leaves.get(!key as usize).copied();
            }
            let split = self.tree.get(key as usize)?;
            key = split.sides[usize::from(split.normal.dot(point) < split.distance)];
        }
        None
    }
    /// Append the non-solid world leaves touched by a static object's box.
    /// On incomplete traversal the caller must discard the partial result
    /// and keep the object visible. Bound both depth and work on bad BSPs.
    pub fn append_leaves(&self, bounds: crate::Bounds, out: &mut Vec<u16>) -> bool {
        let center = bounds.center();
        let half = bounds.half_size();
        let mut pending = [self.root; 64];
        let mut len = 1;
        for _ in 0..1024 {
            if len == 0 {
                return true;
            }
            len -= 1;
            let key = pending[len];
            if key < 0 {
                let Ok(index) = u16::try_from(!key) else {
                    return false;
                };
                let Some(leaf) = self.leaf(index) else {
                    return false;
                };
                if leaf.cluster >= 0 {
                    out.push(index);
                }
                continue;
            }
            let Some(split) = self.tree.get(key as usize) else {
                return false;
            };
            if len + 2 > pending.len() {
                return false;
            }
            let d = split.normal.dot(center) - split.distance;
            let radius = split.normal.abs().dot(half);
            if d >= -radius {
                pending[len] = split.sides[0];
                len += 1;
            }
            if d <= radius {
                pending[len] = split.sides[1];
                len += 1;
            }
        }
        false
    }
    pub fn face(&self, i: usize) -> &[Leaf] {
        let Some(&[start, end]) = self.ranges.get(i..).and_then(|v| v.first_chunk::<2>()) else {
            return &[];
        };
        self.membership
            .get(start as usize..end as usize)
            .unwrap_or_default()
    }

    /// Retain the compressed PVS and only expand a row when the camera
    /// crosses a cluster boundary. An empty row means no visibility culling.
    pub fn pvs(&self, cluster: i16, out: &mut Vec<u8>) -> bool {
        out.clear();
        let Ok(i) = usize::try_from(cluster) else {
            return false;
        };
        if i >= self.clusters {
            return false;
        }
        let offset = Row(&self.bytes).u32(4 + 8 * i) as usize;
        let size = self.clusters.div_ceil(8);
        if offset < 4 + 8 * self.clusters || !decode(&self.bytes, offset, size, out) {
            out.clear();
            return false;
        }
        out[i / 8] |= 1 << (i % 8);
        true
    }
}

fn decode(data: &[u8], mut p: usize, size: usize, out: &mut Vec<u8>) -> bool {
    while out.len() < size {
        let Some(&byte) = data.get(p) else {
            return false;
        };
        p += 1;
        if byte != 0 {
            out.push(byte);
            continue;
        }
        let Some(&n) = data.get(p) else {
            return false;
        };
        p += 1;
        if n == 0 || out.len() + usize::from(n) > size {
            return false;
        }
        out.resize(out.len() + usize::from(n), 0);
    }
    true
}

impl<R: Read + Seek> Bsp<R> {
    pub fn visibility(&mut self, root: i32, faces: usize) -> Result<Visibility> {
        ensure!(faces <= 262144, "excessive face count");
        let planes = self.records(PLANES, 20)?;
        let nodes = self.records(NODES, 32)?;
        let mut tree = Vec::with_capacity(nodes.len());
        for v in nodes.iter() {
            let plane = planes.get(v.u32(0) as usize)?;
            let normal = plane.vec3(0);
            let distance = plane.float(12);
            ensure!(
                normal.is_finite() && distance.is_finite(),
                "invalid splitting plane"
            );
            tree.push(Split {
                normal,
                distance,
                sides: [v.i32(4), v.i32(8)],
            });
        }
        let stride = match self.header().lumps[LEAVES].version {
            0 => 56,
            1 => 32,
            v => bail!("unsupported leaf version {v}"),
        };
        let raw = self.records(LEAVES, stride)?;
        let indices = Rows::new(self.read_lump(LEAF_FACES)?, 2)?;
        let mut leaves = Vec::with_capacity(raw.len());
        let mut ranges = vec![0u32; faces + 1];
        let mut pairs = Vec::with_capacity(indices.len().min(131072));
        for v in raw.iter() {
            let leaf = Leaf {
                area: v.u16(6) & 0x1ff,
                cluster: v.i16(4),
            };
            leaves.push(leaf);
            let spans = range(v.u16(20) as usize, v.u16(22) as usize, indices.len())?;
            ensure!(
                pairs.len() + spans.len() <= 4_194_304,
                "excessive face memberships"
            );
            for i in spans {
                let face = usize::from(indices.get(i)?.u16(0));
                ensure!(face < faces, "leaf refers to invalid face");
                ranges[face + 1] += 1;
                pairs.push((face as u16, leaf));
            }
        }
        let mut membership = vec![
            Leaf {
                area: 0,
                cluster: -1
            };
            pairs.len()
        ];
        // Prefix ends become starts by filling each face's span backwards.
        for i in 1..ranges.len() {
            ranges[i] += ranges[i - 1];
        }
        for (face, leaf) in pairs {
            let end = &mut ranges[face as usize + 1];
            *end -= 1;
            membership[*end as usize] = leaf;
        }
        ranges.copy_within(1.., 0);
        ranges[faces] = membership.len() as u32;

        let bytes = self.read_lump(VISIBILITY)?;
        let clusters = if bytes.is_empty() {
            0
        } else {
            let count = Row(bytes.get(..4).context("PVS header")?).u32(0) as usize;
            ensure!(
                count <= 65536 && 4 + 8 * count <= bytes.len(),
                "invalid visibility directory"
            );
            count
        };
        Ok(Visibility {
            root,
            tree,
            leaves,
            ranges,
            membership,
            bytes,
            clusters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_runs_cannot_cross_the_row_boundary() {
        let mut out = vec![];
        assert!(decode(&[2, 0, 2, 1], 0, 4, &mut out));
        assert_eq!(out, [2, 0, 0, 1]);
        assert!(
            Leaf {
                cluster: 1,
                area: 2
            }
            .visible(&out)
        );
        assert!(
            !Leaf {
                cluster: 2,
                area: 2
            }
            .visible(&out)
        );
        assert!(
            Leaf {
                cluster: 24,
                area: 2
            }
            .visible(&out)
        );
        for data in [&[0u8, 0][..], &[0], &[], &[0, 8], &[1, 2]] {
            assert!(!decode(data, 0, 4, &mut vec![]));
        }
    }
}

#[test]
fn static_boxes_keep_both_sides_of_splits_and_fail_open_on_cycles() {
    use crate::Bounds;
    let mut vis = Visibility {
        root: 0,
        tree: vec![Split {
            normal: Vec3::X,
            distance: 0.,
            sides: [-1, -2],
        }],
        leaves: vec![
            Leaf {
                cluster: 0,
                area: 1,
            },
            Leaf {
                cluster: 1,
                area: 2,
            },
        ],
        ranges: vec![],
        membership: vec![],
        bytes: vec![],
        clusters: 2,
    };
    let mut out = vec![];
    assert!(vis.append_leaves(Bounds::point(Vec3::X), &mut out));
    assert_eq!(out, [0]);
    out.clear();
    assert!(vis.append_leaves(Bounds::point(Vec3::X).expand(Vec3::splat(2.)), &mut out));
    out.sort_unstable();
    assert_eq!(out, [0, 1]);
    vis.tree[0].sides[0] = 0;
    assert!(!vis.append_leaves(Bounds::point(Vec3::X), &mut out));
}
