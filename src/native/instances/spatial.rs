//! Static placement BVH. Row ordinals always refer to the original columns.
use super::{Cells, Leaf, radius};

#[derive(Clone, Copy)]
struct Candidate {
    center: [f32; 3],
    radius: f32,
    row: u32,
}

#[derive(Clone, Copy, Default)]
struct Bounds {
    lo: [f32; 3],
    hi: [f32; 3],
    radius: f32,
    count: u32,
}

impl Bounds {
    fn include(&mut self, other: Self) {
        if other.count == 0 {
            return;
        }
        if self.count == 0 {
            *self = other;
            return;
        }
        for axis in 0..3 {
            self.lo[axis] = self.lo[axis].min(other.lo[axis]);
            self.hi[axis] = self.hi[axis].max(other.hi[axis]);
        }
        self.radius = self.radius.max(other.radius);
        self.count += other.count;
    }

    fn add(&mut self, c: Candidate) {
        self.include(Self {
            lo: c.center,
            hi: c.center,
            radius: c.radius,
            count: 1,
        });
    }

    fn cost(self) -> f64 {
        let [x, y, z] = std::array::from_fn(|i| {
            f64::from(self.hi[i]) - f64::from(self.lo[i]) + 2. * f64::from(self.radius)
        });
        f64::from(self.count) * (x * y + x * z + y * z)
    }
}

const BINS: usize = 12;

fn split(items: &mut [Candidate], bounds: Bounds) -> Option<usize> {
    let mut best = bounds.cost();
    let mut choice = None;
    for axis in 0..3 {
        let start = f64::from(bounds.lo[axis]);
        let span = f64::from(bounds.hi[axis]) - start;
        if span == 0. {
            continue;
        }
        let bin = |p: &Candidate| {
            (((f64::from(p.center[axis]) - start) * BINS as f64 / span) as usize).min(BINS - 1)
        };
        let mut bins = [Bounds::default(); BINS];
        for p in items.iter() {
            bins[bin(p)].add(*p);
        }
        let mut suffix = bins;
        for i in (0..BINS - 1).rev() {
            let next = suffix[i + 1];
            suffix[i].include(next);
        }
        let mut left = Bounds::default();
        for i in 1..BINS {
            left.include(bins[i - 1]);
            let cost = left.cost() + suffix[i].cost();
            if left.count != 0 && suffix[i].count != 0 && cost < best {
                best = cost;
                choice = Some((axis, left.count as usize));
            }
        }
    }
    let (axis, mid) = choice?;
    // The total order resolves ties and keeps the partition deterministic.
    items.select_nth_unstable_by(mid, |a, b| {
        a.center[axis]
            .total_cmp(&b.center[axis])
            .then(a.row.cmp(&b.row))
    });
    Some(mid)
}

struct Node {
    bounds: Bounds,
    skip: u32,
    first: u32,
    count: u32,
}

pub(crate) struct Tree {
    nodes: Vec<Node>,
    pub rows: Vec<u32>,
}

impl Tree {
    pub fn build(set: &Cells<usize>, leaves: &[Leaf]) -> Option<Self> {
        if set.count < 128 || !set.irregular() || !set.anchors.is_empty() || !set.lights.is_empty()
        {
            return None;
        }
        let extent = leaves
            .iter()
            .map(|leaf| {
                let [x, y, z] = leaf.pose.position;
                (x * x + y * y + z * z).sqrt() + radius(leaf)
            })
            .fold(0., f32::max);
        let fields = set.fields();
        let mut items = Vec::with_capacity(set.count as usize);
        for row in 0..set.count {
            let value = |axis: usize| {
                set.columns[axis]
                    .as_ref()
                    .map_or(fields[axis], |c| c[row as usize])
            };
            let radius = (7..10).map(|a| value(a).abs()).fold(0., f32::max) * extent;
            if !radius.is_finite() {
                return None;
            }
            items.push(Candidate {
                center: std::array::from_fn(value),
                radius,
                row,
            });
        }
        let mut nodes = Vec::new();
        // Exit events finalize the forward skip after both children.
        enum Work {
            Enter(usize, usize, u8),
            Exit(usize),
        }
        let mut stack = vec![Work::Enter(0, items.len(), 0)];
        while let Some(work) = stack.pop() {
            match work {
                Work::Exit(i) => {
                    let end = u32::try_from(nodes.len()).ok()?;
                    let node: &mut Node = &mut nodes[i];
                    node.skip = end;
                }
                Work::Enter(first, end, depth) => {
                    let slice = &mut items[first..end];
                    let mut bounds = Bounds::default();
                    for c in slice.iter() {
                        bounds.add(*c);
                    }
                    let mut node = Node {
                        bounds,
                        skip: 0,
                        first: first as u32,
                        count: bounds.count,
                    };
                    stack.push(Work::Exit(nodes.len()));
                    if slice.len() > 8
                        && depth < 40
                        && let Some(mid) = split(slice, bounds)
                    {
                        node.count = 0;
                        stack.push(Work::Enter(first + mid, end, depth + 1));
                        stack.push(Work::Enter(first, first + mid, depth + 1));
                    }
                    nodes.push(node);
                }
            }
        }
        if nodes.len() == 1 {
            return None;
        }
        Some(Self {
            nodes,
            rows: items.into_iter().map(|c| c.row).collect(),
        })
    }

    pub fn valid(&self, count: u32) -> bool {
        if self.rows.len() != count as usize
            || self
                .nodes
                .first()
                .is_none_or(|n| n.skip as usize != self.nodes.len())
        {
            return false;
        }
        let mut seen = vec![false; self.rows.len()];
        for &row in &self.rows {
            if row >= count || std::mem::replace(&mut seen[row as usize], true) {
                return false;
            }
        }
        let mut cursor = 0;
        for (i, n) in self.nodes.iter().enumerate() {
            if n.skip as usize <= i || n.skip as usize > self.nodes.len() || n.first != cursor {
                return false;
            }
            if n.count != 0 {
                if n.skip as usize != i + 1 || n.count > count - cursor {
                    return false;
                }
                cursor += n.count;
            } else {
                let Some(left) = self.nodes.get(i + 1) else {
                    return false;
                };
                let Some(right) = self.nodes.get(left.skip as usize) else {
                    return false;
                };
                if right.skip != n.skip {
                    return false;
                }
                for child in [left, right] {
                    if n.bounds.radius < child.bounds.radius
                        || (0..3).any(|a| {
                            n.bounds.lo[a] > child.bounds.lo[a]
                                || n.bounds.hi[a] < child.bounds.hi[a]
                        })
                    {
                        return false;
                    }
                }
            }
        }
        cursor == count
    }

    pub fn pack(&self) -> Vec<u8> {
        let mut data = Vec::new();
        for node in &self.nodes {
            for axis in 0..3 {
                data.extend(node.bounds.lo[axis].to_le_bytes());
                data.extend(node.bounds.hi[axis].to_le_bytes());
            }
            data.extend(node.bounds.radius.to_le_bytes());
            for word in [node.skip, node.first, node.count] {
                data.extend(word.to_le_bytes());
            }
        }
        data
    }
}
