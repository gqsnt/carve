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
