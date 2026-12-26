//! Planar polygons: orientation, crossings and triangulation.
use super::vector::*;

pub(super) fn area(points: &[V2]) -> f64 {
    let n = points.len();
    let origin = points[0];
    (0..n)
        .map(|i| cross2(sub2(points[i], origin), sub2(points[(i + 1) % n], origin)))
        .sum::<f64>()
        * 0.5
}

/// The first pair of edges that touch without being neighbors.
pub(super) fn crossing(points: &[V2]) -> Option<(usize, usize)> {
    let n = points.len();
    let side = |a: V2, b: V2, c: V2| cross2(sub2(b, a), sub2(c, a));
    let within =
        |a: V2, b: V2, c: V2| (0..2).all(|i| a[i].min(b[i]) <= c[i] && c[i] <= a[i].max(b[i]));
    for i in 0..n {
        let (a, b) = (points[i], points[(i + 1) % n]);
        // Neighbors that fold back onto each other also cross.
        let next = points[(i + 2) % n];
        if side(a, b, next) == 0. {
            let (u, v) = (sub2(b, a), sub2(next, b));
            if u[0] * v[0] + u[1] * v[1] < 0. {
                return Some((i, (i + 1) % n));
            }
        }
        for j in i + 2..n {
            if (j + 1) % n == i {
                continue;
            }
            let (c, d) = (points[j], points[(j + 1) % n]);
            let (p, q) = (side(a, b, c), side(a, b, d));
            let (r, s) = (side(c, d, a), side(c, d, b));
            if p * q < 0. && r * s < 0.
                || p == 0. && within(a, b, c)
                || q == 0. && within(a, b, d)
                || r == 0. && within(c, d, a)
                || s == 0. && within(c, d, b)
            {
                return Some((i, j));
            }
        }
    }
    None
}

/// Cut a counterclockwise simple polygon into triangles. Prefers the ear
/// with the shortest new edge, which avoids slivers.
pub(super) fn triangulate(points: &[V2]) -> Vec<[u32; 3]> {
    let mut ring: Vec<usize> = (0..points.len()).collect();
    let mut out = Vec::with_capacity(points.len().saturating_sub(2));
    let turn = |a: usize, b: usize, c: usize| {
        cross2(sub2(points[b], points[a]), sub2(points[c], points[a]))
    };
    let cost = |ring: &[usize], i: usize| -> Option<f64> {
        let n = ring.len();
        let (a, b, c) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
        if turn(a, b, c) <= 0. {
            return None;
        }
        let blocked = ring.iter().any(|&p| {
            p != a
                && p != b
                && p != c
                && points[p] != points[a]
                && points[p] != points[b]
                && points[p] != points[c]
                && turn(a, b, p) >= 0.
                && turn(b, c, p) >= 0.
                && turn(c, a, p) >= 0.
        });
        let d = sub2(points[c], points[a]);
        (!blocked).then(|| d[0] * d[0] + d[1] * d[1])
    };
    let mut costs: Vec<_> = (0..ring.len()).map(|i| cost(&ring, i)).collect();
    while ring.len() > 3 {
        let best = (0..ring.len())
            .filter_map(|i| costs[i].map(|c| (c, i)))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        // Only rounding leaves no ear. A flat corner adds nothing.
        let n = ring.len();
        let i = best.map_or_else(
            || {
                (0..n)
                    .min_by(|&i, &j| {
                        let flat = |i: usize| {
                            turn(ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]).abs()
                        };
                        flat(i).total_cmp(&flat(j))
                    })
                    .unwrap()
            },
            |(_, i)| i,
        );
        out.push([ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]].map(|v| v as u32));
        ring.remove(i);
        costs.remove(i);
        let n = ring.len();
        for at in [(i + n - 1) % n, i % n] {
            costs[at] = cost(&ring, at);
        }
        // A removed corner can free a blocked ear.
        if best.is_none() || costs.iter().all(Option::is_none) {
            costs = (0..n).map(|i| cost(&ring, i)).collect();
        }
    }
    if ring.len() == 3 {
        out.push([ring[0], ring[1], ring[2]].map(|v| v as u32));
    }
    out
}

/// Move every edge of a counterclockwise polygon inside by `distance`.
pub(super) fn inset(points: &[V2], distance: f64) -> Vec<V2> {
    let n = points.len();
    (0..n)
        .map(|i| {
            let a = unit2(sub2(points[i], points[(i + n - 1) % n]));
            let b = unit2(sub2(points[(i + 1) % n], points[i]));
            // Left normals point inside.
            let (p, q) = ([-a[1], a[0]], [-b[1], b[0]]);
            let k = distance / (1. + p[0] * q[0] + p[1] * q[1]).max(1e-6);
            [
                points[i][0] + (p[0] + q[0]) * k,
                points[i][1] + (p[1] + q[1]) * k,
            ]
        })
        .collect()
}
