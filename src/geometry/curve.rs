//! Sampled outlines and paths, with the normals or tangents of both sides of
//! every point.
use super::vector::*;

/// A point with the direction that arrives and the one that leaves.
#[derive(Clone, Copy, Debug)]
pub(super) struct Knot {
    pub at: V3,
    pub into: V3,
    pub out: V3,
}

impl Knot {
    /// Whether both sides share one normal.
    pub fn smooth(&self) -> bool {
        self.into == self.out
    }
}

/// Centripetal Catmull-Rom position between `p[1]` and `p[2]`.
fn spline(p: &[V3; 4], t: f64) -> V3 {
    let step = |a: V3, b: V3| length(sub(b, a)).sqrt().max(1e-12);
    let k = [0., step(p[0], p[1]), step(p[1], p[2]), step(p[2], p[3])];
    let k = [0., k[1], k[1] + k[2], k[1] + k[2] + k[3]];
    let x = k[1] + (k[2] - k[1]) * t;
    let mix = |a: V3, b: V3, from: f64, to: f64| {
        add(
            mul(a, (to - x) / (to - from)),
            mul(b, (x - from) / (to - from)),
        )
    };
    let a = [
        mix(p[0], p[1], k[0], k[1]),
        mix(p[1], p[2], k[1], k[2]),
        mix(p[2], p[3], k[2], k[3]),
    ];
    let b = [mix(a[0], a[1], k[0], k[2]), mix(a[1], a[2], k[1], k[3])];
    mix(b[0], b[1], k[1], k[2])
}

fn tangent(p: &[V3; 4], t: f64) -> V3 {
    const H: f64 = 1e-5;
    unit(sub(spline(p, t + H), spline(p, t - H)))
}

/// Remove points that repeat their neighbor.
pub(super) fn distinct(points: &[V3], closed: bool) -> Vec<V3> {
    let mut out: Vec<V3> = Vec::with_capacity(points.len());
    for &p in points {
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    while closed && out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    out
}

/// Keep the points that a chord would miss by more than `error`.
fn reduce(points: &[V3], error: f64, keep: &mut [bool]) {
    let mut pending = vec![(0, points.len() - 1)];
    while let Some((lo, hi)) = pending.pop() {
        if hi <= lo + 1 {
            continue;
        }
        let axis = sub(points[hi], points[lo]);
        let span = dot(axis, axis);
        let far = |i: usize| {
            let d = sub(points[i], points[lo]);
            let t = if span > 0. {
                (dot(d, axis) / span).clamp(0., 1.)
            } else {
                0.
            };
            length(sub(d, mul(axis, t)))
        };
        let (at, distance) = (lo + 1..hi)
            .map(|i| (i, far(i)))
            .fold((lo, -1.), |a, b| if b.1 > a.1 { b } else { a });
        if distance > error {
            keep[at] = true;
            pending.extend([(lo, at), (at, hi)]);
        }
    }
}

/// Sample a polyline or a curve. Directions are unit tangents. Corners
/// sharper than `crease` keep both of theirs, others share one. `thickness`
/// is what surrounds a path and widens in its bends.
pub(super) fn sample(
    points: &[V3],
    closed: bool,
    curve: bool,
    crease: f64,
    error: f64,
    thickness: f64,
) -> Vec<Knot> {
    let join = |into: V3, out: V3, at: V3| {
        let sum = add(into, out);
        if dot(into, out) >= crease.cos() - 1e-9 && length(sum) > 1e-9 && crease > 0. {
            let shared = unit(sum);
            Knot {
                at,
                into: shared,
                out: shared,
            }
        } else {
            Knot { at, into, out }
        }
    };
    if !curve {
        let points = distinct(points, closed);
        let n = points.len();
        let mut keep = vec![false; n + usize::from(closed)];
        let ring: Vec<_> = points
            .iter()
            .copied()
            .chain(closed.then(|| points[0]))
            .collect();
        let last = ring.len() - 1;
        keep[0] = true;
        keep[last] = true;
        if closed {
            // A closed outline needs a second anchor.
            let far = (0..n)
                .max_by(|&a, &b| {
                    length(sub(points[a], points[0]))
                        .total_cmp(&length(sub(points[b], points[0])))
                        .then(b.cmp(&a))
                })
                .unwrap();
            keep[far] = true;
            reduce(&ring[..=far], error, &mut keep[..=far]);
            reduce(&ring[far..], error, &mut keep[far..]);
        } else {
            reduce(&ring, error, &mut keep);
        }
        if closed && keep[..n].iter().filter(|&&k| k).count() < 3 {
            keep[..n].fill(true);
        }
        let at = |i: usize| points[i % n];
        return (0..n)
            .filter(|&i| keep[i])
            .map(|i| {
                let into = (i > 0 || closed).then(|| unit(sub(points[i], at(i + n - 1))));
                let out = (i + 1 < n || closed).then(|| unit(sub(at(i + 1), points[i])));
                match (into, out) {
                    (Some(into), Some(out)) => join(into, out, points[i]),
                    (one, two) => {
                        let d = one.or(two).unwrap_or([0.; 3]);
                        Knot {
                            at: points[i],
                            into: d,
                            out: d,
                        }
                    }
                }
            })
            .collect();
    }
    // A repeated point is a corner between two curves.
    let mut pieces: Vec<Vec<V3>> = vec![Vec::new()];
    for &p in points {
        let piece = pieces.last_mut().unwrap();
        if piece.last() == Some(&p) {
            pieces.push(vec![p]);
        } else {
            piece.push(p);
        }
    }
    let ring = closed && pieces.len() == 1;
    if closed {
        let first = pieces[0][0];
        let last = pieces.last_mut().unwrap();
        if last.last() != Some(&first) {
            last.push(first);
        }
    }
    pieces.retain(|piece| piece.len() > 1);
    let mut out: Vec<Knot> = Vec::new();
    for piece in &pieces {
        let n = piece.len();
        let get = |i: isize| -> V3 {
            if ring {
                return piece[i.rem_euclid(n as isize - 1) as usize];
            }
            if i < 0 {
                sub(mul(piece[0], 2.), piece[1])
            } else if i as usize >= n {
                sub(mul(piece[n - 1], 2.), piece[n - 2])
            } else {
                piece[i as usize]
            }
        };
        for i in 0..n as isize - 1 {
            let p = [get(i - 1), get(i), get(i + 1), get(i + 2)];
            let mut stack = vec![(0., 1., 0)];
            let mut stops = vec![0.];
            while let Some((a, b, depth)) = stack.pop() {
                let (from, to) = (spline(&p, a), spline(&p, b));
                // Two probes also see an inflection in the middle.
                let miss = [0.3, 0.5, 0.7]
                    .map(|t| {
                        let d = sub(spline(&p, a + (b - a) * t), from);
                        let axis = unit(sub(to, from));
                        length(sub(d, mul(axis, dot(d, axis))))
                    })
                    .into_iter()
                    .fold(0., f64::max);
                let bend = dot(tangent(&p, a), tangent(&p, b)).clamp(-1., 1.);
                let wide = thickness * (1. - ((1. + bend) * 0.5).sqrt());
                if miss + wide > error && depth < 6 || bend < 0.3 && depth < 3 {
                    let mid = (a + b) * 0.5;
                    stack.push((mid, b, depth + 1));
                    stack.push((a, mid, depth + 1));
                } else {
                    stops.push(b);
                }
            }
            for (k, &t) in stops.iter().enumerate() {
                let (at, d) = (spline(&p, t), tangent(&p, t));
                let at = match t {
                    0. => p[1],
                    1. => p[2],
                    _ => at,
                };
                if k == 0 {
                    match out.last_mut() {
                        // Spans of one curve share the point and tangent.
                        Some(last) if i > 0 => last.out = last.into,
                        Some(last) => *last = join(last.into, d, at),
                        None => out.push(Knot {
                            at,
                            into: d,
                            out: d,
                        }),
                    }
                } else {
                    out.push(Knot {
                        at,
                        into: d,
                        out: d,
                    });
                }
            }
        }
    }
    if closed && out.len() > 1 {
        let last = out.pop().unwrap();
        out[0] = if ring {
            Knot {
                into: out[0].out,
                ..out[0]
            }
        } else {
            join(last.into, out[0].out, out[0].at)
        };
    }
    out
}

/// Outward normals of an outline whose inside is on its left.
pub(super) fn normals(knots: Vec<Knot>) -> Vec<Knot> {
    let right = |[x, y, _]: V3| [y, -x, 0.];
    knots
        .into_iter()
        .map(|k| Knot {
            at: k.at,
            into: right(k.into),
            out: right(k.out),
        })
        .collect()
}
