//! The visual cache shares the same spatial classifier as the raw reader.
//! Validate the graph once, including disconnected components.
use super::*;

impl Visibility {
    pub fn face_count(&self) -> usize {
        self.ranges.len().saturating_sub(1)
    }

    pub fn cache_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(self.root.to_le_bytes());
        for n in [
            self.tree.len(),
            self.leaves.len(),
            self.ranges.len(),
            self.membership.len(),
        ] {
            bytes.extend((n as u32).to_le_bytes());
        }
        for node in &self.tree {
            for v in node.normal.to_array().into_iter().chain([node.distance]) {
                bytes.extend(v.to_le_bytes());
            }
            for i in node.sides {
                bytes.extend(i.to_le_bytes());
            }
        }
        for v in self.leaves.iter().chain(&self.membership) {
            bytes.extend(v.cluster.to_le_bytes());
            bytes.extend(v.area.to_le_bytes());
        }
        for &v in &self.ranges {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend(&self.bytes);
        bytes
    }

    pub fn from_cache(data: &[u8]) -> Result<Self> {
        let head = Row(data.get(..20).context("short visibility header")?);
        let root = head.i32(0);
        let [nodes, n, spans, m] = [4, 8, 12, 16].map(|i| head.u32(i) as usize);
        ensure!(
            nodes <= 1 << 18
                && (1..=1 << 18).contains(&n)
                && (1..=(1 << 18) + 1).contains(&spans)
                && m <= 1 << 22,
            "visibility limits"
        );
        let required = 20 + nodes * 24 + (n + m + spans) * 4;
        ensure!(
            data.len() >= required && data.len() - required <= 32 << 20,
            "invalid visibility size"
        );
        let valid = |id: i32| {
            if id < 0 {
                (!id as usize) < n
            } else {
                (id as usize) < nodes
            }
        };
        ensure!(valid(root), "invalid visibility root");
        let mut tree = Vec::with_capacity(nodes);
        for bytes in data[20..20 + nodes * 24].as_chunks::<24>().0 {
            let r = Row(bytes);
            let normal = r.vec3(0);
            let distance = r.float(12);
            let sides = [r.i32(16), r.i32(20)];
            ensure!(
                normal.is_finite()
                    && normal.length_squared() <= 4.
                    && distance.is_finite()
                    && sides.into_iter().all(valid),
                "invalid visibility split"
            );
            tree.push(Split {
                normal,
                distance,
                sides,
            });
        }
        // Three-color iterative DFS with memoized heights. Even a DAG with
        // repeated references stays linear and cannot exhaust the call stack.
        let mut heights = vec![0u16; nodes];
        let mut stack = Vec::new();
        for start in 0..nodes {
            stack.push((start, false));
            while let Some((i, exit)) = stack.pop() {
                if exit {
                    let child = tree[i]
                        .sides
                        .map(|v| if v >= 0 { heights[v as usize] } else { 0 });
                    let height = child[0].max(child[1]);
                    ensure!(height < 2048, "visibility tree too deep");
                    heights[i] = height + 1;
                } else {
                    ensure!(heights[i] != u16::MAX, "cyclic visibility tree");
                    if heights[i] != 0 {
                        continue;
                    }
                    heights[i] = u16::MAX;
                    stack.push((i, true));
                    for k in tree[i].sides {
                        if k >= 0 {
                            stack.push((k as usize, false));
                        }
                    }
                    ensure!(stack.len() <= 4100, "excessive visibility depth");
                }
            }
        }
        let offset = 20 + nodes * 24;
        let mut rows = data[offset..required]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| Row(b));
        let mut leaf = || {
            let r = rows.next().context("missing leaf")?;
            Ok(Leaf {
                cluster: r.u16(0) as i16,
                area: r.u16(2),
            })
        };
        let leaves = (0..n).map(|_| leaf()).collect::<Result<Vec<_>>>()?;
        let membership = (0..m).map(|_| leaf()).collect::<Result<Vec<_>>>()?;
        let ranges: Vec<_> = rows.map(|r| r.u32(0)).collect();
        ensure!(
            ranges.first() == Some(&0) && ranges.last() == Some(&(m as u32)) && ranges.is_sorted(),
            "bad face membership"
        );
        let pvs = &data[required..];
        let clusters = if pvs.is_empty() {
            0
        } else {
            Row(pvs.get(..4).context("short PVS")?).u32(0) as usize
        };
        ensure!(
            clusters <= 65536 && (pvs.is_empty() || 4 + clusters * 8 <= pvs.len()),
            "invalid PVS directory"
        );
        // PVS rows are RLE. Bad references fail closed at the cache boundary.
        for i in 0..clusters {
            let off = Row(pvs).i32(4 + i * 8);
            ensure!(
                off == -1 || (off >= 0 && (4 + clusters * 8..pvs.len()).contains(&(off as usize))),
                "bad PVS offset"
            );
        }
        Ok(Self {
            root,
            tree,
            leaves,
            ranges,
            membership,
            bytes: pvs.to_vec(),
            clusters,
        })
    }
}

#[test]
fn rejects_cycles_even_if_node_indices_are_in_range() {
    let v = Visibility {
        root: 0,
        tree: vec![Split {
            normal: Vec3::X,
            distance: 0.,
            sides: [-1, 0],
        }],
        leaves: vec![Leaf {
            area: 0,
            cluster: -1,
        }],
        ranges: vec![0],
        membership: vec![],
        bytes: vec![],
        clusters: 0,
    };
    assert!(Visibility::from_cache(&v.cache_bytes()).is_err());
}
