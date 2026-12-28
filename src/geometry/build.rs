//! Triangles of one part, sampled for an allowed error.
use super::curve::{self, Knot};
use super::polygon;
use super::vector::*;
use super::{Fault, Part, Section, Shape};
use crate::hash::HashMap;
use std::f64::consts::{PI, TAU};

#[derive(Default)]
pub(super) struct Raw {
    pub points: Vec<V3>,
    pub normals: Vec<V3>,
    pub triangles: Vec<[u32; 3]>,
    /// One color per vertex, or none.
    pub colors: Vec<[u8; 3]>,
    /// The surface has an inside and an outside.
    pub closed: bool,
}

impl Raw {
    fn vertex(&mut self, point: V3, normal: V3) -> u32 {
        self.points.push(point);
        self.normals.push(normal);
        self.points.len() as u32 - 1
    }

    fn quad(&mut self, [a, b, c, d]: [u32; 4]) {
        self.triangles.extend([[a, b, c], [a, c, d]]);
    }

    /// Add a triangle of a convex shape around the origin.
    fn outside(&mut self, mut t: [u32; 3]) {
        let [a, b, c] = t.map(|i| self.points[i as usize]);
        let n = t.map(|i| self.normals[i as usize]);
        if dot(cross(sub(b, a), sub(c, a)), add(add(n[0], n[1]), n[2])) < 0. {
            t.swap(1, 2);
        }
        self.triangles.push(t);
    }

    /// Show the back of an open surface too.
    fn two_sided(&mut self) {
        let shift = self.points.len() as u32;
        self.points.extend_from_within(..);
        self.colors.extend_from_within(..);
        let back: Vec<_> = self.normals.iter().map(|&n| mul(n, -1.)).collect();
        self.normals.extend(back);
        let back: Vec<_> = self
            .triangles
            .iter()
            .map(|&[a, b, c]| [a + shift, c + shift, b + shift])
            .collect();
        self.triangles.extend(back);
    }
}

/// Sides of a circle whose silhouette stays within `error`.
pub(super) fn segments(radius: f64, error: f64) -> usize {
    if error >= radius {
        return 4;
    }
    let n = (PI / (1. - error / radius).acos() - 1e-6).ceil().max(4.) as usize;
    if n <= 6 {
        n.next_multiple_of(2)
    } else {
        n.next_multiple_of(4)
    }
}

fn fault<T>(element: impl Into<Option<usize>>, message: impl Into<String>) -> Result<T, Fault> {
    Err(Fault {
        element: element.into(),
        message: message.into(),
    })
}

/// Identical points share one index. Points closer than `tolerance` are
/// identical.
pub(super) fn weld(points: &[V3], tolerance: f64) -> Vec<u32> {
    let cell = tolerance.max(f64::MIN_POSITIVE) * 4.;
    // The first and last point of each cell. `next` chains the others in order.
    let mut cells: HashMap<[i64; 3], (u32, u32)> =
        HashMap::with_capacity_and_hasher(points.len(), Default::default());
    let mut next = vec![u32::MAX; points.len()];
    let mut out: Vec<u32> = Vec::with_capacity(points.len());
    for (i, &p) in points.iter().enumerate() {
        let low = p.map(|v| ((v - tolerance) / cell).floor() as i64);
        let high = p.map(|v| ((v + tolerance) / cell).floor() as i64);
        let mut found = None;
        'search: for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    let mut at = cells.get(&[x, y, z]).map_or(u32::MAX, |c| c.0);
                    while at != u32::MAX {
                        if length(sub(points[at as usize], p)) <= tolerance {
                            found = Some(at);
                            break 'search;
                        }
                        at = next[at as usize];
                    }
                }
            }
        }
        out.push(found.unwrap_or_else(|| {
            let i = i as u32;
            cells
                .entry(p.map(|v| (v / cell).floor() as i64))
                .and_modify(|c| {
                    next[c.1 as usize] = i;
                    c.1 = i;
                })
                .or_insert((i, i));
            i
        }));
    }
    out
}

/// Whether every edge has exactly one neighbor on its other side.
pub(super) fn watertight(triangles: impl Iterator<Item = [u32; 3]>) -> bool {
    let mut edges: HashMap<(u32, u32), i32> = HashMap::default();
    for t in triangles {
        if t[0] == t[1] || t[1] == t[2] || t[2] == t[0] {
            continue;
        }
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
        }
    }
    edges.values().all(|&n| n == 0)
}

fn volume(points: &[V3], triangles: &[[u32; 3]]) -> f64 {
    let o = points.first().copied().unwrap_or_default();
    triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| sub(points[i as usize], o));
            dot(a, cross(b, c))
        })
        .sum()
}

/// Sample a planar outline as the transform stretches it, and return it in
/// its own space with outward normals.
fn contour(
    points: &[V2],
    [x, y]: [f64; 2],
    closed: bool,
    curve: bool,
    smooth: f64,
    error: f64,
) -> Vec<Knot> {
    let scaled: Vec<V3> = points.iter().map(|p| [p[0] * x, p[1] * y, 0.]).collect();
    let mut knots = curve::normals(curve::sample(&scaled, closed, curve, smooth, error, 0.));
    for knot in &mut knots {
        knot.at = [knot.at[0] / x, knot.at[1] / y, 0.];
        // One smooth normal stays identical on both sides.
        knot.into = unit([knot.into[0] * x, knot.into[1] * y, 0.]);
        knot.out = unit([knot.out[0] * x, knot.out[1] * y, 0.]);
    }
    knots
}

/// Turn an outline of radius and height around Y.
fn revolve(section: &[Knot], ring: bool, sides: usize, flat: bool) -> Raw {
    let mut raw = Raw {
        closed: true,
        ..Raw::default()
    };
    let bearing = |step: f64| {
        let (z, x) = (TAU * step / sides as f64).sin_cos();
        [x, z]
    };
    let round: Vec<_> = (0..sides).map(|i| bearing(i as f64)).collect();
    let place = |knot: &Knot, [x, z]: V2| [knot.at[0] * x, knot.at[1], knot.at[0] * z];
    let aim = |n: V3, [x, z]: V2| [n[0] * x, n[1], n[0] * z];
    let row = |raw: &mut Raw, knot: &Knot, normal: V3| -> Vec<u32> {
        round
            .iter()
            .map(|&b| raw.vertex(place(knot, b), aim(normal, b)))
            .collect()
    };
    let count = section.len();
    for i in 0..if ring { count } else { count - 1 } {
        let (a, b) = (&section[i], &section[(i + 1) % count]);
        let (na, nb) = (a.out, b.into);
        let poles = [a.at[0] <= 0., b.at[0] <= 0.];
        if poles == [true, true] || a.at == b.at {
            continue;
        }
        if (poles[0] || poles[1]) && a.at[1] == b.at[1] && na[0].abs() < 1e-9 {
            // A flat end is one polygon.
            let points = row(&mut raw, if poles[0] { b } else { a }, na);
            for k in 1..sides - 1 {
                let t = [points[0], points[k], points[k + 1]];
                raw.triangles
                    .push(if poles[0] { t } else { [t[0], t[2], t[1]] });
            }
            continue;
        }
        if flat {
            for k in 0..sides {
                let (here, next) = (round[k], round[(k + 1) % sides]);
                let middle = bearing(k as f64 + 0.5);
                let v = [(a, here, na), (b, here, nb), (b, next, nb), (a, next, na)]
                    .map(|(knot, at, n)| raw.vertex(place(knot, at), aim(n, middle)));
                if !poles[0] {
                    raw.triangles.push([v[0], v[1], v[3]]);
                }
                if !poles[1] {
                    raw.triangles.push([v[3], v[1], v[2]]);
                }
            }
            continue;
        }
        let tip = |raw: &mut Raw, knot: &Knot, normal: V3| -> Vec<u32> {
            (0..sides)
                .map(|k| raw.vertex(place(knot, [0.; 2]), aim(normal, bearing(k as f64 + 0.5))))
                .collect()
        };
        let lower = if poles[0] {
            tip(&mut raw, a, na)
        } else {
            row(&mut raw, a, na)
        };
        let upper = if poles[1] {
            tip(&mut raw, b, nb)
        } else {
            row(&mut raw, b, nb)
        };
        for k in 0..sides {
            let next = (k + 1) % sides;
            if poles[0] {
                raw.triangles.push([lower[k], upper[k], upper[next]]);
            } else if poles[1] {
                raw.triangles.push([lower[k], upper[k], lower[next]]);
            } else {
                raw.triangles.push([lower[k], upper[k], lower[next]]);
                raw.triangles.push([lower[next], upper[k], upper[next]]);
            }
        }
    }
    raw
}

/// A circle or a half circle as a section, with exact normals.
fn arc(center: V2, radius: f64, from: f64, to: f64, steps: usize, ring: bool) -> Vec<Knot> {
    (0..steps + usize::from(!ring))
        .map(|i| {
            let (y, x) = if !ring && i == 0 {
                (-1., 0.)
            } else if !ring && i == steps {
                (1., 0.)
            } else {
                (from + (to - from) * i as f64 / steps as f64).sin_cos()
            };
            Knot {
                at: [center[0] + radius * x, center[1] + radius * y, 0.],
                into: [x, y, 0.],
                out: [x, y, 0.],
            }
        })
        .collect()
}

fn lathe(
    profile: &[V2],
    curve: bool,
    part: &Part,
    [radial, height]: [f64; 2],
    error: f64,
) -> Result<Vec<Knot>, Fault> {
    if profile.len() < 2 {
        return fault(None, "a profile needs at least two points");
    }
    if let Some(i) = profile.iter().position(|p| p[0] < 0.) {
        return fault(i, "a profile radius cannot be negative");
    }
    let ring = is_ring(profile);
    let mut points = profile.to_vec();
    let mut outline = points.clone();
    if !ring {
        outline.insert(0, [0., points[0][1]]);
        outline.push([0., points[points.len() - 1][1]]);
    }
    let area = polygon::area(&outline);
    let span = outline
        .iter()
        .flat_map(|p| [p[0].abs(), (p[1] - outline[0][1]).abs()])
        .fold(0., f64::max);
    if area.abs() <= 1e-9 * span * span {
        return fault(None, "the profile encloses no volume");
    }
    if area < 0. {
        points.reverse();
    }
    let mut knots = contour(&points, [radial, height], ring, curve, part.smooth, error);
    for knot in &mut knots {
        knot.at[0] = knot.at[0].max(0.);
    }
    if !ring {
        for (first, normal) in [(true, [0., -1., 0.]), (false, [0., 1., 0.])] {
            let edge = if first {
                &mut knots[0]
            } else {
                knots.last_mut().unwrap()
            };
            if edge.at[0] > 0. {
                if first {
                    edge.into = normal;
                } else {
                    edge.out = normal;
                }
                let at = [0., edge.at[1], 0.];
                knots.insert(
                    if first { 0 } else { knots.len() },
                    Knot {
                        at,
                        into: normal,
                        out: normal,
                    },
                );
            }
        }
    }
    Ok(knots)
}

pub(super) fn is_ring(points: &[V2]) -> bool {
    points.len() > 3 && points.first() == points.last()
}

/// A counterclockwise outline without crossings.
fn outline(points: &[V2]) -> Result<Vec<V2>, Fault> {
    let flat: Vec<V3> = points.iter().map(|p| [p[0], p[1], 0.]).collect();
    let mut clean: Vec<V2> = curve::distinct(&flat, true)
        .iter()
        .map(|p| [p[0], p[1]])
        .collect();
    if clean.len() < 3 {
        return fault(None, "an outline needs at least three points");
    }
    if let Some((a, b)) = polygon::crossing(&clean) {
        return fault(
            b,
            format!(
                "the outline crosses itself: the edge from point {b} meets the edge from point {a}"
            ),
        );
    }
    if polygon::area(&clean) < 0. {
        clean.reverse();
    }
    Ok(clean)
}

fn extrude(
    points: &[V2],
    depth: f64,
    bevel: f64,
    curve: bool,
    part: &Part,
    stretch: [f64; 2],
    error: f64,
) -> Result<Raw, Fault> {
    let clean = outline(points)?;
    if depth <= 0. {
        return fault(None, "depth must be positive");
    }
    if bevel < 0. || 2. * bevel > depth * (1. + 1e-9) {
        return fault(None, "a bevel must be between zero and half the depth");
    }
    let clean = if curve {
        // Repeated points mark corners, so the curve needs them.
        let mut all = points.to_vec();
        if polygon::area(&all) < 0. {
            all.reverse();
        }
        all
    } else {
        clean
    };
    let knots = contour(&clean, stretch, true, curve, part.smooth, error);
    let ring: Vec<V2> = knots.iter().map(|k| [k.at[0], k.at[1]]).collect();
    let scale = stretch[0].max(stretch[1]);
    let bevel = if bevel * scale > error { bevel } else { 0. };
    let steps = (segments(bevel * scale, error) / 4).max(1);
    // Offset, height, then the share of the side and face normals.
    let mut rows = Vec::new();
    for i in 0..=if bevel > 0. { steps } else { 0 } {
        let (s, c) = (PI * 0.5 * i as f64 / steps as f64).sin_cos();
        rows.push((bevel * (1. - c), depth * 0.5 - bevel * (1. - s), c, s));
    }
    if bevel > 0. {
        let inner = polygon::inset(&ring, bevel);
        let turned = (0..ring.len()).any(|i| {
            let next = (i + 1) % ring.len();
            let (a, b) = (sub2(ring[next], ring[i]), sub2(inner[next], inner[i]));
            a[0] * b[0] + a[1] * b[1] <= 0.
        });
        if turned || polygon::crossing(&inner).is_some() {
            return fault(None, "the bevel is too large for the outline");
        }
    }
    let rows: Vec<_> = rows
        .iter()
        .rev()
        .map(|&(d, z, c, s)| (d, -z, c, -s))
        .chain(rows.iter().copied())
        .collect();
    let mut raw = Raw {
        closed: true,
        ..Raw::default()
    };
    let count = ring.len();
    let mut previous: Option<Vec<[u32; 2]>> = None;
    let mut ends = Vec::new();
    for &(offset, z, side, face) in &rows {
        let at = polygon::inset(&ring, offset);
        let row: Vec<[u32; 2]> = (0..count)
            .map(|i| {
                [knots[i].into, knots[i].out]
                    .map(|n| raw.vertex([at[i][0], at[i][1], z], [n[0] * side, n[1] * side, face]))
            })
            .collect();
        if let Some(before) = previous {
            for i in 0..count {
                let next = (i + 1) % count;
                raw.quad([before[i][1], before[next][0], row[next][0], row[i][1]]);
            }
        }
        previous = Some(row);
        ends.push((at, z));
    }
    for (at, z) in [ends.first().unwrap(), ends.last().unwrap()] {
        let normal = [0., 0., z.signum()];
        let start = raw.points.len() as u32;
        for p in at {
            raw.vertex([p[0], p[1], *z], normal);
        }
        for [a, b, c] in polygon::triangulate(at) {
            raw.triangles.push(if *z > 0. {
                [start + a, start + b, start + c]
            } else {
                [start + a, start + c, start + b]
            });
        }
    }
    Ok(raw)
}

/// A box with round edges and corners.
fn rounded_box(half: V3, bevel: f64, steps: usize) -> Raw {
    let mut raw = Raw {
        closed: true,
        ..Raw::default()
    };
    let at = |raw: &mut Raw, sign: V3, dir: V3| {
        raw.vertex(
            std::array::from_fn(|i| sign[i] * (half[i] - bevel + bevel * dir[i])),
            std::array::from_fn(|i| sign[i] * dir[i]),
        )
    };
    let quarter = |i: usize| {
        if i == steps {
            [0., 1.]
        } else {
            let (s, c) = (PI * 0.5 * i as f64 / steps as f64).sin_cos();
            [c, s]
        }
    };
    let signs = [-1., 1.];
    for axis in 0..3 {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut dir = [0.; 3];
        dir[axis] = 1.;
        for side in signs {
            let corners = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(a, b)| {
                let mut sign = [0.; 3];
                sign[axis] = side;
                sign[u] = a;
                sign[v] = b;
                at(&mut raw, sign, dir)
            });
            raw.outside([corners[0], corners[1], corners[2]]);
            raw.outside([corners[0], corners[2], corners[3]]);
        }
        // The four edges along this axis.
        for (a, b) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            let rows: Vec<[u32; 2]> = (0..=steps)
                .map(|i| {
                    let [c, s] = quarter(i);
                    signs.map(|end| {
                        let mut sign = [0.; 3];
                        sign[axis] = end;
                        sign[u] = a;
                        sign[v] = b;
                        let mut dir = [0.; 3];
                        dir[u] = c;
                        dir[v] = s;
                        at(&mut raw, sign, dir)
                    })
                })
                .collect();
            for pair in rows.windows(2) {
                raw.outside([pair[0][0], pair[0][1], pair[1][1]]);
                raw.outside([pair[0][0], pair[1][1], pair[1][0]]);
            }
        }
    }
    for corner in 0..8 {
        let sign = std::array::from_fn(|i| signs[corner >> i & 1]);
        let rows: Vec<Vec<u32>> = (0..=steps)
            .map(|i| {
                (0..=steps - i)
                    .map(|j| {
                        let share = [i, j, steps - i - j];
                        let dir = unit(share.map(|k| quarter(k)[1]));
                        at(&mut raw, sign, dir)
                    })
                    .collect()
            })
            .collect();
        for i in 0..steps {
            for j in 0..steps - i {
                raw.outside([rows[i][j], rows[i][j + 1], rows[i + 1][j]]);
                if j + 1 < steps - i {
                    raw.outside([rows[i][j + 1], rows[i + 1][j + 1], rows[i + 1][j]]);
                }
            }
        }
    }
    raw
}

fn sweep(
    path: &[V3],
    section: &Section,
    closed: bool,
    curve: bool,
    part: &Part,
    stretch: f64,
    error: f64,
) -> Result<Raw, Fault> {
    let error = error / stretch;
    if curve::distinct(path, closed).len() < if closed { 3 } else { 2 } {
        return fault(
            None,
            if closed {
                "a closed path needs at least three points"
            } else {
                "a path needs at least two points"
            },
        );
    }
    let rim = match section {
        Section::Radius(radius) => {
            if *radius <= 0. {
                return fault(None, "radius must be positive");
            }
            let sides = part
                .facets
                .map_or_else(|| segments(*radius, error), |n| n as usize);
            let flat = part.flat(sides);
            let round = arc([0.; 2], *radius, 0., TAU, sides, true);
            if flat {
                (0..sides)
                    .map(|i| {
                        let middle = |k: f64| {
                            let (y, x) = (TAU * k / sides as f64).sin_cos();
                            [x, y, 0.]
                        };
                        Knot {
                            at: round[i].at,
                            into: middle(i as f64 - 0.5),
                            out: middle(i as f64 + 0.5),
                        }
                    })
                    .collect()
            } else {
                round
            }
        }
        Section::Outline(points) => {
            contour(&outline(points)?, [1.; 2], true, false, part.smooth, error)
        }
    };
    let thickness = rim.iter().map(|k| length(k.at)).fold(0., f64::max);
    let knots = curve::sample(path, closed, curve, part.smooth, error, thickness);
    if let Some(i) = knots.iter().position(|k| dot(k.into, k.out) < -0.999) {
        return fault(
            path.iter().position(|&p| p == knots[i].at),
            "the path folds back on itself",
        );
    }
    let n = knots.len();
    // Turn a frame by the smallest rotation between two tangents.
    let turn =
        |r: V3, from: V3, to: V3| sub(r, mul(add(from, to), dot(r, to) / (1. + dot(from, to))));
    let first = knots[0].out;
    let up = if first[1].abs() < 0.99 {
        [0., 1., 0.]
    } else {
        [0., 0., 1.]
    };
    let start = unit(sub(up, mul(first, dot(up, first))));
    let mut frames = vec![[start; 2]];
    if closed {
        frames[0][0] = turn(start, knots[0].out, knots[0].into);
    }
    let mut lengths = vec![0.];
    for i in 0..if closed { n } else { n - 1 } {
        let (a, b) = (&knots[i], &knots[(i + 1) % n]);
        let step = sub(b.at, a.at);
        let square = dot(step, step).max(f64::MIN_POSITIVE);
        let mirror = |v: V3| sub(v, mul(step, 2. * dot(step, v) / square));
        let (r, t) = (mirror(frames[i][1]), mirror(a.out));
        let gap = sub(b.into, t);
        let square = dot(gap, gap);
        let into = if square > 1e-18 {
            unit(sub(r, mul(gap, 2. * dot(gap, r) / square)))
        } else {
            r
        };
        frames.push([into, unit(turn(into, b.into, b.out))]);
        lengths.push(lengths[i] + length(step));
    }
    let mut twist = 0.;
    if closed {
        let end = frames.pop().unwrap()[0];
        let begin = frames[0][0];
        twist = dot(cross(end, begin), knots[0].into).atan2(dot(end, begin));
    }
    let total = lengths.last().unwrap().max(f64::MIN_POSITIVE);
    let mut raw = Raw {
        closed: true,
        ..Raw::default()
    };
    // Vertices of a station, by side of the station and of the section.
    let mut rows: Vec<[Vec<[u32; 2]>; 2]> = Vec::with_capacity(n);
    let station = |raw: &mut Raw, i: usize, side: usize, share: f64| -> Vec<[u32; 2]> {
        let knot = &knots[i];
        let t = if side == 0 { knot.into } else { knot.out };
        let v = frames[i][side];
        let u = cross(v, t);
        let (s, c) = (twist * share).sin_cos();
        // The turn goes from `end` toward `begin` around the tangent.
        let (u, v) = (add(mul(u, c), mul(v, s)), sub(mul(v, c), mul(u, s)));
        let plane = unit(add(knot.into, knot.out));
        let slope = dot(t, plane).max(0.25);
        rim.iter()
            .map(|k| {
                let offset = add(mul(u, k.at[0]), mul(v, k.at[1]));
                let offset = sub(offset, mul(t, dot(offset, plane) / slope));
                let at = add(knot.at, offset);
                [k.into, k.out].map(|m| raw.vertex(at, add(mul(u, m[0]), mul(v, m[1]))))
            })
            .collect()
    };
    for i in 0..n {
        let share = lengths[i] / total;
        let before = station(&mut raw, i, 0, share);
        let after = if knots[i].smooth() {
            before.clone()
        } else {
            station(&mut raw, i, 1, share)
        };
        rows.push([before, after]);
    }
    if closed {
        // The whole twist turns the last frame into the first.
        rows.push([rows[0][0].clone(), Vec::new()]);
    }
    let count = rim.len();
    for (knot, [before, after]) in knots.iter().zip(&rows) {
        // A cut miter leaves a gap between its sides.
        if knot.smooth() || dot(knot.into, unit(add(knot.into, knot.out))) >= 0.25 {
            continue;
        }
        for j in 0..count {
            let next = (j + 1) % count;
            raw.quad([before[j][1], before[next][0], after[next][0], after[j][1]]);
        }
    }
    for i in 0..rows.len() - 1 {
        for j in 0..count {
            let next = (j + 1) % count;
            let (a, b) = (&rows[i][1], &rows[i + 1][0]);
            raw.quad([a[j][1], a[next][0], b[next][0], b[j][1]]);
        }
    }
    if !closed {
        let flat: Vec<V2> = rim.iter().map(|k| [k.at[0], k.at[1]]).collect();
        let faces = polygon::triangulate(&flat);
        for (i, normal) in [(0, mul(knots[0].out, -1.)), (n - 1, knots[n - 1].into)] {
            let points: Vec<_> = rows[i][0]
                .iter()
                .map(|v| raw.points[v[0] as usize])
                .collect();
            let start = raw.points.len() as u32;
            for p in points {
                raw.vertex(p, normal);
            }
            for &[a, b, c] in &faces {
                raw.triangles.push(if i == 0 {
                    [start + a, start + c, start + b]
                } else {
                    [start + a, start + b, start + c]
                });
            }
        }
    }
    Ok(raw)
}

/// Positions on a regular grid of a `Surface`, `u` first.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Grid {
    pub steps: [usize; 2],
    pub points: Vec<V3>,
}

impl Grid {
    /// Half the diagonal of the box around the surface, after a transform.
    pub fn radius(&self, matrix: &Matrix) -> f64 {
        let (low, high) = super::bounds(self.points.iter().map(|&p| matrix.point(p)));
        length(sub(high, low)) * 0.5
    }

    pub fn at(&self, u: usize, v: usize) -> V3 {
        self.points[u * (self.steps[1] + 1) + v]
    }

    /// The largest distance to the chords of every `stride` steps along one
    /// axis, after a transform.
    pub fn deviation(&self, axis: usize, stride: usize, matrix: &Matrix) -> f64 {
        let other = 1 - axis;
        let get = |along: usize, across: usize| {
            matrix.point(if axis == 0 {
                self.at(along, across)
            } else {
                self.at(across, along)
            })
        };
        let mut worst = 0f64;
        for across in 0..=self.steps[other] {
            for start in (0..self.steps[axis]).step_by(stride) {
                let (a, b) = (get(start, across), get(start + stride, across));
                for k in 1..stride {
                    let t = k as f64 / stride as f64;
                    let chord = add(mul(a, 1. - t), mul(b, t));
                    worst = worst.max(length(sub(get(start + k, across), chord)));
                }
            }
        }
        worst
    }
}

fn surface(grid: &Grid, matrix: &Matrix, error: f64) -> Result<Raw, Fault> {
    let size = grid
        .points
        .iter()
        .map(|&p| length(sub(p, grid.points[0])))
        .fold(0., f64::max);
    let ids = weld(&grid.points, size * 1e-7);
    let row = grid.steps[1] + 1;
    let faces = |stride: [usize; 2]| {
        let mut out = Vec::new();
        for u in (0..grid.steps[0]).step_by(stride[0]) {
            for v in (0..grid.steps[1]).step_by(stride[1]) {
                let at =
                    |i: usize, j: usize| ((u + i * stride[0]) * row + v + j * stride[1]) as u32;
                let (a, b, c, d) = (at(0, 0), at(1, 0), at(1, 1), at(0, 1));
                // The shorter diagonal follows the surface better.
                let l = |i: u32, j: u32| {
                    length(sub(
                        matrix.point(grid.points[i as usize]),
                        matrix.point(grid.points[j as usize]),
                    ))
                };
                if l(a, c) <= l(b, d) {
                    out.extend([[a, b, c], [a, c, d]]);
                } else {
                    out.extend([[a, b, d], [b, c, d]]);
                }
            }
        }
        out.retain(|t: &[u32; 3]| {
            let [a, b, c] = t.map(|i| ids[i as usize]);
            a != b && b != c && c != a
        });
        out
    };
    let fine = faces([1, 1]);
    let mut sums = vec![[0.; 3]; grid.points.len()];
    for t in &fine {
        let [a, b, c] = t.map(|i| grid.points[i as usize]);
        let n = cross(sub(b, a), sub(c, a));
        for &i in t {
            let at = &mut sums[ids[i as usize] as usize];
            *at = add(*at, n);
        }
    }
    if size == 0. || fine.is_empty() {
        return fault(None, "the surface has no area");
    }
    let mut stride = [1, 1];
    for (axis, stride) in stride.iter_mut().enumerate() {
        while *stride * 2 <= grid.steps[axis]
            && grid.steps[axis].is_multiple_of(*stride * 2)
            && grid.deviation(axis, *stride * 2, matrix) <= error
        {
            *stride *= 2;
        }
    }
    let welded = |t: &[u32; 3]| t.map(|i| ids[i as usize]);
    let closed = watertight(fine.iter().map(welded));
    let mut raw = Raw {
        normals: (0..grid.points.len())
            .map(|i| unit(sums[ids[i] as usize]))
            .collect(),
        points: ids.iter().map(|&i| grid.points[i as usize]).collect(),
        triangles: faces(stride),
        closed,
        ..Raw::default()
    };
    // A closed surface must not collapse at a coarse level.
    if closed && !watertight(raw.triangles.iter().map(welded)) {
        raw.triangles = fine.clone();
    }
    if !closed {
        raw.two_sided();
    } else if volume(&grid.points, &fine) < 0. {
        raw.normals.iter_mut().for_each(|n| *n = mul(*n, -1.));
        raw.triangles.iter_mut().for_each(|t| t.swap(1, 2));
    }
    Ok(raw)
}

fn polygons(
    points: &[V3],
    faces: &[i32],
    colors: &[[u8; 3]],
    smooth: f64,
) -> Result<Raw, Fault> {
    if !colors.is_empty() && colors.len() != points.len() {
        return fault(
            None,
            format!(
                "the shape has {} points and {} colors",
                points.len(),
                colors.len()
            ),
        );
    }
    let mut rings: Vec<(usize, Vec<u32>)> = Vec::new();
    let mut ring = Vec::new();
    let mut start = 0;
    for (i, &index) in faces.iter().chain([&-1]).enumerate() {
        if index == -1 {
            if !ring.is_empty() {
                if ring.len() < 3 {
                    return fault(start, "a face needs at least three points");
                }
                rings.push((start, std::mem::take(&mut ring)));
            }
            start = i + 1;
        } else if index < 0 || index as usize >= points.len() {
            return fault(
                i,
                format!(
                    "face index {index} is out of range: the shape has {} points",
                    points.len()
                ),
            );
        } else if ring.contains(&(index as u32)) {
            return fault(i, format!("a face uses point {index} twice"));
        } else {
            ring.push(index as u32);
        }
    }
    if rings.is_empty() {
        return fault(None, "the shape has no face");
    }
    let mut edges: HashMap<(u32, u32), usize> = HashMap::default();
    let mut triangles: Vec<([u32; 3], usize)> = Vec::new();
    let mut planes = Vec::new();
    for (number, (start, ring)) in rings.iter().enumerate() {
        for i in 0..ring.len() {
            let edge = (ring[i], ring[(i + 1) % ring.len()]);
            if edges.insert(edge, number).is_some() {
                return fault(
                    *start,
                    format!(
                        "face {number} winds against its neighbor along points {} and {}: reverse its indices",
                        edge.0, edge.1
                    ),
                );
            }
        }
        let at = |i: usize| points[ring[i % ring.len()] as usize];
        let center = mul(
            (0..ring.len()).map(at).fold([0.; 3], add),
            1. / ring.len() as f64,
        );
        let sum = (0..ring.len())
            .map(|i| cross(sub(at(i), center), sub(at(i + 1), center)))
            .fold([0.; 3], add);
        let normal = unit(sum);
        let size = (0..ring.len())
            .map(|i| length(sub(at(i), center)))
            .fold(0., f64::max);
        if length(sum) <= 1e-9 * size * size {
            return fault(*start, format!("face {number} has no area"));
        }
        if let Some(i) =
            (0..ring.len()).find(|&i| dot(sub(at(i), center), normal).abs() > 1e-3 * size)
        {
            return fault(
                *start + i,
                format!(
                    "face {number} is not flat: point {} leaves its plane. Split the face into triangles",
                    ring[i]
                ),
            );
        }
        let side = unit(cross(
            if normal[0].abs() < 0.8 {
                [1., 0., 0.]
            } else {
                [0., 1., 0.]
            },
            normal,
        ));
        let other = cross(normal, side);
        let flat: Vec<V2> = (0..ring.len())
            .map(|i| {
                let d = sub(at(i), center);
                [dot(d, side), dot(d, other)]
            })
            .collect();
        if polygon::crossing(&flat).is_some() {
            return fault(
                *start,
                format!("the outline of face {number} crosses itself"),
            );
        }
        for t in polygon::triangulate(&flat) {
            triangles.push((t.map(|i| ring[i as usize]), number));
        }
        planes.push(normal);
    }
    let closed = edges.keys().all(|&(a, b)| edges.contains_key(&(b, a)));
    let plain: Vec<_> = triangles.iter().map(|t| t.0).collect();
    let flip = closed && volume(points, &plain) < 0.;
    let mut around: Vec<Vec<(usize, f64)>> = vec![Vec::new(); points.len()];
    for (t, face) in &triangles {
        for k in 0..3 {
            let [p, a, b] = [0, 1, 2].map(|i| points[t[(k + i) % 3] as usize]);
            let angle = dot(unit(sub(a, p)), unit(sub(b, p))).clamp(-1., 1.).acos();
            around[t[k] as usize].push((*face, angle));
        }
    }
    let mut raw = Raw {
        closed,
        ..Raw::default()
    };
    let limit = smooth.cos() - 1e-9;
    for (t, face) in &triangles {
        let own = planes[*face];
        let v = t.map(|i| {
            let mut sum = [0.; 3];
            for &(other, weight) in &around[i as usize] {
                if other == *face || smooth > 0. && dot(planes[other], own) >= limit {
                    sum = add(sum, mul(planes[other], weight));
                }
            }
            raw.colors.extend(colors.get(i as usize));
            raw.vertex(
                points[i as usize],
                mul(unit(sum), if flip { -1. } else { 1. }),
            )
        });
        raw.triangles
            .push(if flip { [v[0], v[2], v[1]] } else { v });
    }
    if !closed {
        raw.two_sided();
    }
    Ok(raw)
}

/// Triangles in the space of the part, within `error` in mesh space.
pub(super) fn build(part: &Part, error: f64) -> Result<Raw, Fault> {
    let columns: [f64; 3] =
        std::array::from_fn(|j| length(std::array::from_fn(|i| part.matrix.0[i][j])));
    let radial = columns[0].max(columns[2]);
    let sides = |radius: f64| {
        part.facets
            .map_or_else(|| segments(radius * radial, error), |n| n as usize)
    };
    let sides_flat = |n: usize| part.flat(n);
    let stacks = |n: usize| (n / 2).max(2);
    Ok(match &part.shape {
        Shape::Cube { half, bevel } => {
            if *bevel < 0. || half.iter().any(|h| *bevel > h * (1. + 1e-9)) {
                return fault(
                    None,
                    "a bevel must be between zero and half the smallest side",
                );
            }
            let scale = part.matrix.stretch();
            if bevel * scale * (1. - std::f64::consts::FRAC_1_SQRT_2) <= error * 0.25 {
                extrude(
                    &[
                        [-half[0], -half[1]],
                        [half[0], -half[1]],
                        [half[0], half[1]],
                        [-half[0], half[1]],
                    ],
                    2. * half[2],
                    0.,
                    false,
                    &Part {
                        smooth: 0.,
                        ..part.clone()
                    },
                    [1., 1.],
                    0.,
                )?
            } else {
                rounded_box(*half, *bevel, (segments(bevel * scale, error) / 4).max(1))
            }
        }
        Shape::Cylinder => {
            let n = sides(0.5);
            let section = lathe(
                &[[0.5, -0.5], [0.5, 0.5]],
                false,
                part,
                [radial, columns[1]],
                error,
            )?;
            revolve(&section, false, n, sides_flat(n))
        }
        Shape::Cone => {
            let n = sides(0.5);
            let section = lathe(
                &[[0.5, -0.5], [0., 0.5]],
                false,
                part,
                [radial, columns[1]],
                error,
            )?;
            revolve(&section, false, n, sides_flat(n))
        }
        Shape::Sphere => {
            let stretch = part.matrix.stretch();
            let n = part
                .facets
                .map_or_else(|| segments(0.5 * stretch, error), |n| n as usize);
            let mut section = arc([0.; 2], 0.5, -PI * 0.5, PI * 0.5, stacks(n), false);
            let flat = sides_flat(n);
            if flat {
                facet(&mut section, false);
            }
            revolve(&section, false, n, flat)
        }
        Shape::Torus => {
            let n = sides(0.5);
            let tube = part.facets.map_or_else(
                || segments(0.125 * part.matrix.stretch(), error),
                |n| (n as usize / 2).max(3),
            );
            let mut section = arc([0.375, 0.], 0.125, 0., TAU, tube, true);
            let flat = sides_flat(n);
            if flat {
                facet(&mut section, true);
            }
            revolve(&section, true, n, flat)
        }
        Shape::Prism => {
            // The outline lies in XZ and rises along Y.
            let mut raw = extrude(
                &[[-0.5, 0.5], [0.5, 0.5], [0., -0.5]],
                1.,
                0.,
                false,
                part,
                [1., 1.],
                0.,
            )?;
            for v in raw.points.iter_mut().chain(&mut raw.normals) {
                *v = [v[0], v[2], -v[1]];
            }
            raw
        }
        Shape::Lathe { profile, curve } => {
            let widest = profile.iter().map(|p| p[0]).fold(0., f64::max);
            let n = sides(widest);
            let section = lathe(profile, *curve, part, [radial, columns[1]], error)?;
            revolve(&section, is_ring(profile), n, sides_flat(n))
        }
        Shape::Extrude {
            outline,
            depth,
            bevel,
            curve,
        } => extrude(
            outline,
            *depth,
            *bevel,
            *curve,
            part,
            [columns[0], columns[1]],
            error,
        )?,
        Shape::Sweep {
            path,
            section,
            closed,
            curve,
        } => sweep(
            path,
            section,
            *closed,
            *curve,
            part,
            part.matrix.stretch(),
            error,
        )?,
        Shape::Surface(grid) => surface(grid, &part.matrix, error)?,
        Shape::Polygons {
            points,
            faces,
            colors,
        } => polygons(points, faces, colors, part.smooth)?,
    })
}

/// Give every segment of a section its own normal.
fn facet(section: &mut [Knot], ring: bool) {
    let n = section.len();
    for i in 0..if ring { n } else { n - 1 } {
        let next = (i + 1) % n;
        let d = unit(sub(section[next].at, section[i].at));
        let normal = [d[1], -d[0], 0.];
        section[i].out = normal;
        section[next].into = normal;
    }
}
