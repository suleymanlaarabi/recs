//! Light that the parts of a mesh hide from its vertices.
use super::Soup;
use super::vector::*;

const RAYS: usize = 48;
const LEAF: usize = 4;

/// A box over `count` triangles from `first`, or over the next node and `first`
/// when there are none.
struct Node {
    low: V3,
    high: V3,
    first: u32,
    count: u32,
}

pub(super) struct Shade {
    triangles: Vec<[V3; 3]>,
    nodes: Vec<Node>,
    rays: Vec<V3>,
    range: f64,
    start: f64,
}

impl Shade {
    /// Solids farther than half the radius of the mesh hide nothing.
    pub fn new(soup: &Soup, radius: f64) -> Self {
        let corner = |i: u32| soup.points[soup.corners[i as usize].point as usize];
        let triangles: Vec<_> = soup.triangles.iter().map(|(t, _)| t.map(corner)).collect();
        // A cosine distribution: the mean of its rays weights light by angle.
        let rays = (0..RAYS).map(|i| {
            let r2 = (i as f64 + 0.5) / RAYS as f64;
            let (sin, cos) = (i as f64 * 2.399_963_229_728_653).sin_cos();
            [r2.sqrt() * cos, r2.sqrt() * sin, (1. - r2).sqrt()]
        });
        let mut shade = Self {
            nodes: Vec::with_capacity(triangles.len()),
            rays: rays.collect(),
            range: radius * 0.5,
            start: radius * 1e-3,
            triangles,
        };
        if !shade.triangles.is_empty() {
            shade.split(0, shade.triangles.len());
        }
        shade
    }

    fn split(&mut self, from: usize, to: usize) {
        let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in self.triangles[from..to].iter().flatten() {
            for i in 0..3 {
                low[i] = low[i].min(p[i]);
                high[i] = high[i].max(p[i]);
            }
        }
        let at = self.nodes.len();
        let count = to - from;
        self.nodes.push(Node {
            low,
            high,
            first: from as u32,
            count: count as u32,
        });
        if count <= LEAF {
            return;
        }
        let size = sub(high, low);
        let axis = (0..3).max_by(|&a, &b| size[a].total_cmp(&size[b])).unwrap();
        let middle = count / 2;
        let center = |t: &[V3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
        self.triangles[from..to]
            .select_nth_unstable_by(middle, |a, b| center(a).total_cmp(&center(b)));
        self.split(from, from + middle);
        self.nodes[at].first = self.nodes.len() as u32;
        self.nodes[at].count = 0;
        self.split(from + middle, to);
    }

    /// Distance to the nearest triangle on a ray, within the range.
    fn cast(&self, from: V3, ray: V3) -> Option<f64> {
        let inverse = ray.map(|v| 1. / v);
        let mut near = self.range;
        let mut stack = vec![0u32];
        while let Some(at) = stack.pop() {
            let node = &self.nodes[at as usize];
            let (mut enter, mut leave) = (0f64, near);
            for i in 0..3 {
                let a = (node.low[i] - from[i]) * inverse[i];
                let b = (node.high[i] - from[i]) * inverse[i];
                enter = enter.max(a.min(b));
                leave = leave.min(a.max(b));
            }
            // Flat boxes have no depth along their axis.
            if enter > leave + 1e-9 * self.range {
                continue;
            }
            if node.count == 0 {
                stack.push(node.first);
                stack.push(at + 1);
                continue;
            }
            let first = node.first as usize;
            for t in &self.triangles[first..first + node.count as usize] {
                let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
                let p = cross(ray, e2);
                let det = dot(e1, p);
                if det.abs() < 1e-18 {
                    continue;
                }
                let s = sub(from, t[0]);
                let u = dot(s, p) / det;
                let q = cross(s, e1);
                let v = dot(ray, q) / det;
                let distance = dot(e2, q) / det;
                if u >= 0. && v >= 0. && u + v <= 1. && distance > 0. {
                    near = near.min(distance);
                }
            }
        }
        (near < self.range).then_some(near)
    }

    /// The share of light that reaches a point, from zero to one.
    pub fn light(&self, point: V3, normal: V3) -> f64 {
        let side = if normal[0].abs() < 0.6 {
            [1., 0., 0.]
        } else {
            [0., 1., 0.]
        };
        let x = unit(cross(side, normal));
        let y = cross(normal, x);
        let from = std::array::from_fn(|i| point[i] + normal[i] * self.start);
        let hidden: f64 = self
            .rays
            .iter()
            .map(|r| std::array::from_fn(|i| x[i] * r[0] + y[i] * r[1] + normal[i] * r[2]))
            .filter_map(|ray| self.cast(from, ray))
            .map(|distance| 1. - distance / self.range)
            .sum();
        1. - hidden / RAYS as f64
    }
}

/// A color that receives this share of light, which adds up in linear space.
pub(super) fn darken(color: [u8; 3], light: f64) -> [u8; 3] {
    color.map(|v| {
        let c = f64::from(v) / 255.;
        let linear = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        let v = linear * light;
        let c = if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        };
        (c * 255.).round() as u8
    })
}
