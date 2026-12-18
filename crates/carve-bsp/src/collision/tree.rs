//! CVMAPSIM v1 stores the actual traversal order. The cooker partitions at
//! floor(n/2) above six items, splitting the widest center extent (X, Y, Z
//! on ties). Its unstable selection compares center[axis] by f32::total_cmp,
//! then start. Plane and grid offsets use different namespaces, and even a
//! unique pivot leaves leaf order unspecified across library versions.
//! The ordered nodes and items participate in the canonical SHA-256. Equal
//! hit fractions can expose their order. Validate and restore the saved tree
//! verbatim, never rebuild or replace a retained v1 object with a fresh cook.
//!
//! A v2+ cooker must specify the entire permutation. Keep the axis tie order,
//! split size, leaf threshold and left-first depth-first emission explicit.
//! At each node, including leaves, fully order by the selected center then
//! the other center coordinates in X/Y/Z order (f32::total_cmp on finite
//! values), then item kind (brush before tile), start, entity, contents,
//! sides, stride and a unique source ordinal assigned in canonical input
//! order before partitioning. The ordinal breaks even identical geometry
//! ties and must be independent of worker completion and hash iteration.
//! Version that rule and its digest together before changing this builder.

use super::{Bounds, Item};

/// Depth-first, stackless BVH. An internal node's escape index jumps over
/// both children on a miss. Each brush or displacement tile occurs once.
#[derive(Default)]
pub(super) struct Tree {
    pub(super) nodes: Vec<Node>,
    pub(super) items: Vec<Item>,
}

pub(super) struct Node {
    pub(super) bounds: Bounds,
    pub(super) contents: u32,
    pub(super) escape: u32,
    pub(super) first: u32,
    pub(super) count: u32,
}

impl Tree {
    pub fn build(mut items: Vec<Item>) -> Self {
        let mut nodes = Vec::with_capacity(items.len() / 2 + 1);
        if !items.is_empty() {
            build(&mut nodes, &mut items, 0);
        }
        Self { nodes, items }
    }

    #[inline]
    pub fn visit<'a>(&'a self, query: Bounds, mask: u32, mut f: impl FnMut(&'a Item)) {
        let mut i = 0;
        while i < self.nodes.len() {
            let n = &self.nodes[i];
            if n.contents & mask == 0 || !query.overlaps(n.bounds) {
                i = n.escape as usize;
                continue;
            }
            if n.count != 0 {
                for entry in &self.items[n.first as usize..(n.first + n.count) as usize] {
                    if entry.contents & mask != 0 && query.overlaps(entry.bounds) {
                        f(entry)
                    }
                }
            }
            i += 1;
        }
    }
}

fn build(nodes: &mut Vec<Node>, items: &mut [Item], first: u32) {
    let index = nodes.len();
    let mut bounds = Bounds::EMPTY;
    let mut centers = Bounds::EMPTY;
    let mut contents = 0;
    for item in &*items {
        bounds = bounds.union(item.bounds);
        centers = centers.union(Bounds::point(item.bounds.center()));
        contents |= item.contents;
    }
    let is_leaf = items.len() <= 6;
    nodes.push(Node {
        bounds,
        contents,
        first,
        count: if is_leaf { items.len() as u32 } else { 0 },
        escape: 0,
    });
    if !is_leaf {
        let size = centers.max - centers.min;
        let axis = if size.x >= size.y && size.x >= size.z {
            0
        } else if size.y >= size.z {
            1
        } else {
            2
        };
        let mid = items.len() / 2;
        items.select_nth_unstable_by(mid, |a, b| {
            a.bounds.center()[axis]
                .total_cmp(&b.bounds.center()[axis])
                .then(a.start.cmp(&b.start))
        });
        let (left, right) = items.split_at_mut(mid);
        build(nodes, left, first);
        build(nodes, right, first + mid as u32);
    }
    nodes[index].escape = nodes.len() as u32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Entities, Mat3, Model, Vec3,
        collision::{Collision, CollisionBuilder, Level, SOLID, cooked},
    };
    use anyhow::Result;

    #[test]
    fn cvmapsim_v1_restores_the_serialized_bvh_order() -> Result<()> {
        // Four leaves, equal centers and equal positive ray fractions. The
        // first entity visited wins, so a reordered tree can change gameplay.
        let bounds = Bounds::new(-Vec3::ONE, Vec3::ONE);
        let mut builder = CollisionBuilder::default();
        for i in 0..16 {
            builder.cuboid(bounds, SOLID, 1 + i % 2)?;
        }
        let mut level = Level {
            collision: builder.finish(),
            entities: Entities::parse(
                br#"{"classname" "worldspawn"}
                {"classname" "func_wall"} {"classname" "func_wall"}"#
                    .to_vec(),
            )?,
            models: vec![Model {
                bounds,
                origin: Vec3::ZERO,
                rotation: Mat3::IDENTITY,
                entity: Some(0),
                head: -1,
                faces: 0..0,
            }],
        };
        let visit = |c: &Collision| {
            let mut order = Vec::new();
            c.tree
                .visit(bounds, SOLID, |i| order.push((i.start, i.entity)));
            order
        };
        let check = |level: &Level| -> Result<_> {
            let packed = cooked::cook(
                level,
                cooked::Source::default(),
                cooked::Provenance::LocalCache,
            )?;
            assert_eq!(&packed[..10], b"CVMAPSIM\x01\0");
            let (restored, manifest) = cooked::decode(&packed)?;
            let order = visit(&level.collision);
            assert_eq!(restored.collision.tree.nodes.len(), 7);
            assert_eq!(visit(&restored.collision), order);
            let hit = restored.collision.trace(
                Vec3::X * -4.,
                Vec3::X * 4.,
                Bounds::point(Vec3::ZERO),
                SOLID,
            );
            assert!(hit.hit() && hit.fraction > 0.);
            assert_eq!(hit.entity, order[0].1);
            assert_eq!(
                cooked::cook(&restored, manifest.source, manifest.provenance)?,
                packed
            );
            Ok(manifest.sha256)
        };
        let built = check(&level)?;
        // A different, valid producer order. Identical bounds and masks keep
        // all node summaries valid. Pin this explicit order independently of
        // the standard library's unstable partition implementation.
        level
            .collision
            .tree
            .items
            .sort_unstable_by_key(|i| std::cmp::Reverse(i.start));
        let reversed = check(&level)?;
        assert_ne!(built, reversed);
        assert_eq!(
            reversed,
            [
                0x66, 0x7d, 0x0d, 0x89, 0x5f, 0xb0, 0xf2, 0x4a, 0x1e, 0x2f, 0xea, 0xd5, 0x9a, 0xab,
                0x2c, 0x1a, 0xbf, 0x3e, 0xe5, 0x4f, 0x06, 0x37, 0x2f, 0xfc, 0x91, 0xa5, 0x14, 0x22,
                0x38, 0xef, 0x1f, 0x92
            ]
        );
        Ok(())
    }
}
