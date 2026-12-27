//! Compile-time meshes: parts in, indexed triangles for every level out.
//! This module knows neither the language nor the backend.
mod build;
mod curve;
mod polygon;
#[cfg(feature = "native")]
mod primitives;
mod shade;
#[cfg(test)]
mod tests;
mod vector;

pub(crate) use build::Grid;
#[cfg(feature = "native")]
pub(crate) use primitives::{glyphs, primitive};
pub(crate) use vector::{Matrix, V2, V3};

use build::{Raw, weld};
use std::collections::HashMap;
use vector::*;

/// Sides of a full circle at each level of detail. The runtime's `ENG_LODS`
/// and switching sizes follow from them.
pub(crate) const LEVELS: [usize; 5] = [64, 32, 16, 8, 6];
/// Largest projected radius, in pixels, that uses each level: the silhouette
/// stays within half a pixel. Matches `eng_level_limits` in the runtime.
pub(crate) const SWITCH: [f64; 5] = [f64::INFINITY, 104., 26., 6.56, 3.73];
/// Triangles allowed at each level.
pub(crate) const TRIANGLES: [usize; 5] = [4096, 2048, 512, 128, 48];
pub(crate) const MAX_PARTS: usize = 1024;
pub(crate) const MAX_MESHES: usize = 256;
pub(crate) const MAX_BYTES: usize = 32 << 20;
pub(crate) const VERTEX_BYTES: usize = 16;

/// The silhouette error of a level, as a share of the bounding radius.
pub(crate) fn tolerance(level: usize) -> f64 {
    1. - (std::f64::consts::PI / LEVELS[level] as f64).cos()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Section {
    Radius(f64),
    Outline(Vec<V2>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shape {
    /// Half sizes and the radius of the edges.
    Cube {
        half: V3,
        bevel: f64,
    },
    Cylinder,
    Sphere,
    Cone,
    Torus,
    Prism,
    Lathe {
        profile: Vec<V2>,
        curve: bool,
    },
    Extrude {
        outline: Vec<V2>,
        depth: f64,
        bevel: f64,
        curve: bool,
    },
    Sweep {
        path: Vec<V3>,
        section: Section,
        closed: bool,
        curve: bool,
    },
    Surface(Grid),
    Polygons {
        points: Vec<V3>,
        faces: Vec<i32>,
        /// One color per point, or none.
        colors: Vec<[u8; 3]>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    pub shape: Shape,
    pub matrix: Matrix,
    pub color: Option<[u8; 3]>,
    /// The row of its surface in the table of materials, or zero.
    pub material: u8,
    /// How much of the light that the mesh hides its color loses.
    pub occlusion: f64,
    /// A number of sides that every level keeps.
    pub facets: Option<u32>,
    /// The sharpest angle that still looks round, in radians.
    pub smooth: f64,
}

impl Part {
    /// Whether some of its vertices have their own color.
    #[cfg_attr(not(feature = "native"), allow(dead_code, reason = "native output"))]
    pub fn painted(&self) -> bool {
        self.color.is_some() || self.graded()
    }

    fn graded(&self) -> bool {
        matches!(&self.shape, Shape::Polygons { colors, .. } if !colors.is_empty())
    }

    /// Whether the sides of a round shape show as flat faces.
    fn flat(&self, sides: usize) -> bool {
        self.smooth <= 0.
            || self.facets.is_some() && std::f64::consts::TAU / sides as f64 > self.smooth
    }
}

/// A mistake in one part, with the point or index that causes it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fault {
    pub element: Option<usize>,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// The entity's color when absent.
    pub color: Option<[u8; 3]>,
    pub material: u8,
}

impl Vertex {
    /// Three signed 19-bit fractions of a shared power of two, an octahedral
    /// normal, then a color. The high bit of its alpha tells whether the part has
    /// one, the others name its material, with 0 and 127 for none.
    #[cfg_attr(not(feature = "native"), allow(dead_code, reason = "native output"))]
    pub fn encode(&self) -> [u8; VERTEX_BYTES] {
        let mut out = [0; VERTEX_BYTES];
        out[..8].copy_from_slice(&pack_position(self.position).to_le_bytes());
        for (i, v) in pack_normal(self.normal).into_iter().enumerate() {
            out[8 + 2 * i..10 + 2 * i].copy_from_slice(&v.to_le_bytes());
        }
        if let Some([r, g, b]) = self.color {
            out[12..].copy_from_slice(&[r, g, b, 255]);
        }
        if self.material != 0 {
            out[15] = out[15] & 128 | self.material;
        }
        out
    }
}

const POSITION_BITS: i32 = 18;

fn exponent(p: [f32; 3]) -> i32 {
    let largest = p.iter().fold(0f32, |m, v| m.max(v.abs()));
    if largest == 0. {
        return -64;
    }
    // The next power of two, unless rounding reaches it.
    let mut e = (f64::from(largest).log2().floor() as i32 + 1).clamp(-64, 63);
    let step = |e: i32| 2f64.powi(e - POSITION_BITS);
    if (f64::from(largest) / step(e)).round() >= f64::from(1 << POSITION_BITS) {
        e += 1;
    }
    e.clamp(-64, 63)
}

fn pack_position(p: [f32; 3]) -> u64 {
    let e = exponent(p);
    let step = 2f64.powi(e - POSITION_BITS);
    let mut bits = ((e + 64) as u64) << 57;
    for (i, v) in p.into_iter().enumerate() {
        let whole = (f64::from(v) / step).round() as i64;
        bits |= (whole as u64 & 0x7ffff) << (19 * i);
    }
    bits
}

/// What the GPU reads back.
fn unpack_position(bits: u64) -> [f32; 3] {
    let step = 2f64.powi((bits >> 57) as i32 - 64 - POSITION_BITS);
    std::array::from_fn(|i| {
        ((bits << (45 - 19 * i) as u32) as i64 >> 45) as f64 as f32 * step as f32
    })
}

fn pack_normal(n: [f32; 3]) -> [i16; 2] {
    let sum = n
        .iter()
        .map(|v| v.abs())
        .sum::<f32>()
        .max(f32::MIN_POSITIVE);
    let [x, y, z] = n.map(|v| v / sum);
    let sign = |v: f32| if v >= 0. { 1. } else { -1. };
    let flat = if z < 0. {
        [(1. - y.abs()) * sign(x), (1. - x.abs()) * sign(y)]
    } else {
        [x, y]
    };
    flat.map(|v| (v.clamp(-1., 1.) * 32767.).round() as i16)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u16>,
}

impl Mesh {
    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn bytes(&self) -> usize {
        self.vertices.len() * VERTEX_BYTES + self.indices.len() * 2
    }
}

/// The finest level of a mesh with its bounds.
#[derive(Clone, Debug)]
pub(crate) struct Fine {
    pub mesh: Mesh,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub center: [f32; 3],
    /// Covers every level.
    pub radius: f32,
    /// Triangles of each part that remain visible.
    pub share: Vec<usize>,
    /// Pairs of parts that share a plane with different colors.
    pub overlaps: Vec<Overlap>,
    /// The mesh is one plain unit box.
    pub cube: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Overlap {
    pub parts: [usize; 2],
    /// Moves the second part clear of the first, in mesh space.
    pub offset: [f32; 3],
}

#[derive(Debug)]
pub(crate) enum Failure {
    Part(usize, Fault),
    /// Triangles of each part at the finest level.
    Triangles(Vec<usize>),
    Empty,
}

/// Triangles of a whole mesh before simplification. `V` indexes `points`.
struct Soup {
    points: Vec<V3>,
    corners: Vec<Corner>,
    triangles: Vec<([u32; 3], u32)>,
}

#[derive(Clone, Copy)]
struct Corner {
    point: u32,
    normal: V3,
    color: Option<[u8; 3]>,
    material: u8,
    /// The part whose points have colors of their own. They blend.
    graded: Option<u32>,
}

fn bounds(points: impl IntoIterator<Item = V3>) -> (V3, V3) {
    let mut low = [f64::INFINITY; 3];
    let mut high = [f64::NEG_INFINITY; 3];
    for p in points {
        for i in 0..3 {
            low[i] = low[i].min(p[i]);
            high[i] = high[i].max(p[i]);
        }
    }
    (low, high)
}

fn sphere(points: impl IntoIterator<Item = V3> + Clone) -> (V3, f64) {
    let (low, high) = bounds(points.clone());
    let center = mul(add(low, high), 0.5);
    let radius = points
        .into_iter()
        .map(|p| length(sub(p, center)))
        .fold(0., f64::max);
    (center, radius)
}

/// The bounding radius of all parts, from a coarse version of each.
fn extent(parts: &[Part]) -> Result<f64, Failure> {
    let mut all = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let columns: V3 =
            std::array::from_fn(|j| length(std::array::from_fn(|i| part.matrix.0[i][j])));
        let fail = |message: &str| {
            Failure::Part(
                i,
                Fault {
                    element: None,
                    message: message.into(),
                },
            )
        };
        if part.matrix.0.iter().flatten().any(|v| !v.is_finite()) {
            return Err(fail("the transform of this part is not finite"));
        }
        if columns.contains(&0.) || part.matrix.determinant() == 0. {
            return Err(fail("this part has a zero size"));
        }
        if let Some(element) = part.shape.unusable() {
            return Err(Failure::Part(
                i,
                Fault {
                    element,
                    message: "this value must be a finite number of reasonable size".into(),
                },
            ));
        }
        let low = matches!(part.shape, Shape::Polygons { .. } | Shape::Surface(_));
        let rough = if low {
            0.
        } else {
            columns.into_iter().fold(0., f64::max) * 0.01
        };
        let raw = build::build(part, rough).map_err(|fault| Failure::Part(i, fault))?;
        if raw.triangles.is_empty() {
            return Err(fail("this part has no triangle"));
        }
        let (low, high) = bounds(raw.points.iter().map(|&p| part.matrix.point(p)));
        all.extend([low, high]);
        all.extend(raw.points.iter().map(|&p| part.matrix.point(p)));
    }
    if all.is_empty() {
        return Err(Failure::Empty);
    }
    let (_, radius) = sphere(all.iter().copied());
    if radius <= 0. || !radius.is_finite() || !(1e-6..1e12).contains(&radius) {
        return Err(Failure::Empty);
    }
    Ok(radius)
}

impl Shape {
    /// The first number that is not usable, as its element.
    fn unusable(&self) -> Option<Option<usize>> {
        let bad = |v: f64| !v.is_finite() || v.abs() > 1e12;
        let list2 = |p: &[V2]| p.iter().position(|p| p.iter().any(|&v| bad(v))).map(Some);
        let list3 = |p: &[V3]| p.iter().position(|p| p.iter().any(|&v| bad(v))).map(Some);
        match self {
            Self::Cube { half, bevel } => {
                (half.iter().any(|&v| bad(v)) || bad(*bevel)).then_some(None)
            }
            Self::Lathe { profile, .. } => list2(profile),
            Self::Extrude {
                outline,
                depth,
                bevel,
                ..
            } => list2(outline).or((bad(*depth) || bad(*bevel)).then_some(None)),
            Self::Sweep { path, section, .. } => list3(path).or(match section {
                Section::Radius(r) => bad(*r).then_some(None),
                Section::Outline(points) => list2(points),
            }),
            Self::Surface(grid) => list3(&grid.points).map(|_| None),
            Self::Polygons { points, .. } => list3(points),
            _ => None,
        }
    }
}

/// Build every part within `error`, in the units of the mesh, except those
/// smaller than `visible`.
fn assemble(parts: &[Part], radius: f64, error: f64, visible: f64) -> Result<Soup, Failure> {
    let mut soup = Soup {
        points: Vec::new(),
        corners: Vec::new(),
        triangles: Vec::new(),
    };
    let mut built: Vec<(usize, Raw, (V3, V3))> = Vec::new();
    let mut sizes = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let mut raw = build::build(part, error).map_err(|fault| Failure::Part(i, fault))?;
        for p in &mut raw.points {
            *p = part.matrix.point(*p);
        }
        for n in &mut raw.normals {
            *n = part.matrix.normal(*n);
        }
        if part.matrix.determinant() < 0. {
            raw.triangles.iter_mut().for_each(|t| t.swap(1, 2));
        }
        let (_, size) = sphere(raw.points.iter().copied());
        let limits = bounds(raw.points.iter().copied());
        built.push((i, raw, limits));
        sizes.push(size);
    }
    // Drop what is too small to see, unless nothing would remain.
    if sizes.iter().any(|&size| size >= visible) {
        for ((_, raw, _), size) in built.iter_mut().zip(sizes) {
            if size < visible {
                raw.closed = false;
                raw.triangles.clear();
            }
        }
    }
    let hulls = hulls(&built, radius);
    for (at, (part, raw, _)) in built.iter().enumerate() {
        let buried = |t: &[u32; 3]| {
            let points = t.map(|i| raw.points[i as usize]);
            hulls.iter().any(|hull| {
                hull.owner != at
                    && points.iter().all(|p| {
                        (0..3).all(|i| p[i] > hull.low[i] && p[i] < hull.high[i])
                            && hull
                                .planes
                                .iter()
                                .all(|(n, d)| dot(*n, *p) < d - radius * 1e-5)
                    })
            })
        };
        let start = soup.corners.len() as u32;
        let color = parts[*part].color;
        let graded = (!raw.colors.is_empty()).then_some(*part as u32);
        for (i, (&p, &normal)) in raw.points.iter().zip(&raw.normals).enumerate() {
            soup.corners.push(Corner {
                point: soup.points.len() as u32,
                normal,
                color: raw.colors.get(i).copied().or(color),
                material: parts[*part].material,
                graded,
            });
            soup.points.push(p);
        }
        soup.triangles.extend(
            raw.triangles
                .iter()
                .filter(|t| !buried(t))
                .map(|t| (t.map(|i| i + start), *part as u32)),
        );
    }
    let ids = weld(&soup.points, radius * 1e-7);
    for corner in &mut soup.corners {
        corner.point = ids[corner.point as usize];
    }
    soup.clean(radius);
    Ok(soup)
}

/// A closed convex part. Whatever is strictly inside cannot be seen.
struct Hull {
    owner: usize,
    low: V3,
    high: V3,
    planes: Vec<(V3, f64)>,
}

fn hulls(built: &[(usize, Raw, (V3, V3))], radius: f64) -> Vec<Hull> {
    let touches = |a: &(V3, V3), b: &(V3, V3)| (0..3).all(|i| a.0[i] < b.1[i] && b.0[i] < a.1[i]);
    built
        .iter()
        .enumerate()
        .filter(|(at, (_, raw, limits))| {
            raw.closed
                && !raw.triangles.is_empty()
                && built
                    .iter()
                    .enumerate()
                    .any(|(other, (_, _, l))| other != *at && touches(l, limits))
        })
        .filter_map(|(owner, (_, raw, (low, high)))| {
            let mut planes: Vec<(V3, f64)> = Vec::new();
            for t in &raw.triangles {
                let [a, b, c] = t.map(|i| raw.points[i as usize]);
                let n = cross(sub(b, a), sub(c, a));
                if length(n) <= radius * radius * 1e-14 {
                    continue;
                }
                let n = unit(n);
                let d = dot(n, a);
                if !planes
                    .iter()
                    .any(|(m, e)| dot(*m, n) > 1. - 1e-10 && (d - e).abs() < radius * 1e-7)
                {
                    planes.push((n, d));
                }
                // Large curved parts would cost more than they hide.
                if planes.len() > 512 {
                    return None;
                }
            }
            raw.points
                .iter()
                .all(|p| planes.iter().all(|(n, d)| dot(*n, *p) <= d + radius * 1e-7))
                .then_some(Hull {
                    owner,
                    low: *low,
                    high: *high,
                    planes,
                })
        })
        .collect()
}

impl Soup {
    /// Remove triangles without area.
    fn clean(&mut self, radius: f64) {
        let (points, corners) = (&self.points, &self.corners);
        self.triangles.retain(|(t, _)| {
            let ids = t.map(|i| corners[i as usize].point);
            let [a, b, c] = ids.map(|i| points[i as usize]);
            ids[0] != ids[1]
                && ids[1] != ids[2]
                && ids[2] != ids[0]
                && length(cross(sub(b, a), sub(c, a))) > radius * radius * 1e-14
        });
    }

    /// Merge the vertices of each cell. A position stays shared by all its
    /// normals and colors, so the surface keeps its seams closed.
    fn cluster(&mut self, radius: f64, error: f64) {
        let size = error / 3f64.sqrt();
        let mut used = vec![false; self.points.len()];
        for (t, _) in &self.triangles {
            for &i in t {
                used[self.corners[i as usize].point as usize] = true;
            }
        }
        let key = |p: V3| p.map(|v| (v / size).floor() as i64);
        let mut cells: HashMap<[i64; 3], (V3, f64)> = HashMap::new();
        let live = |used: &[bool]| (0..used.len()).filter(|&i| used[i]).collect::<Vec<_>>();
        let live = live(&used);
        for &i in &live {
            let cell = cells.entry(key(self.points[i])).or_insert(([0.; 3], 0.));
            cell.0 = add(cell.0, self.points[i]);
            cell.1 += 1.;
        }
        // The vertex nearest to the middle stands for its cell.
        let mut best: HashMap<[i64; 3], (f64, u32)> = HashMap::new();
        for &i in &live {
            let k = key(self.points[i]);
            let (sum, count) = cells[&k];
            let d = length(sub(self.points[i], mul(sum, 1. / count)));
            let at = best.entry(k).or_insert((d, i as u32));
            if d < at.0 {
                *at = (d, i as u32);
            }
        }
        for corner in &mut self.corners {
            if used[corner.point as usize] {
                corner.point = best[&key(self.points[corner.point as usize])].1;
            }
        }
        self.clean(radius);
        let mut seen = std::collections::HashSet::new();
        let corners = &self.corners;
        self.triangles.retain(|(t, _)| {
            let mut ids = t.map(|i| corners[i as usize].point);
            let first = (0..3).min_by_key(|&k| ids[k]).unwrap();
            ids.rotate_left(first);
            seen.insert(ids)
        });
        // Vertices with one position, color and side share a mean normal.
        let side = |n: V3| {
            let axis = (0..3)
                .max_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()))
                .unwrap();
            (axis, n[axis] < 0.)
        };
        let mut sums: HashMap<_, (V3, V3, f64)> = HashMap::new();
        let mut live = vec![false; self.corners.len()];
        for (t, _) in &self.triangles {
            for &i in t {
                live[i as usize] = true;
            }
        }
        let group = |c: &Corner| {
            let color = if c.graded.is_some() { None } else { c.color };
            (c.point, c.graded, color, c.material, side(c.normal))
        };
        for (corner, _) in self.corners.iter().zip(&live).filter(|(_, l)| **l) {
            let sum = sums
                .entry(group(corner))
                .or_insert(([0.; 3], [0.; 3], 0.));
            sum.0 = add(sum.0, corner.normal);
            sum.1 = add(sum.1, corner.color.unwrap_or_default().map(f64::from));
            sum.2 += 1.;
        }
        for (corner, _) in self.corners.iter_mut().zip(&live).filter(|(_, l)| **l) {
            let (normal, color, count) = sums[&group(corner)];
            corner.normal = unit(normal);
            if corner.graded.is_some() {
                corner.color = Some(color.map(|v| (v / count).round() as u8));
            }
        }
    }

    /// Weld, order and round.
    fn finish(&self, parts: &[Part], radius: f64) -> Mesh {
        let shade = parts
            .iter()
            .any(|part| part.occlusion > 0.)
            .then(|| shade::Shade::new(self, radius));
        let mut colors: Vec<_> = self.corners.iter().map(|c| c.color).collect();
        if let Some(shade) = &shade {
            let mut done = vec![false; colors.len()];
            for (t, part) in &self.triangles {
                let occlusion = parts[*part as usize].occlusion;
                for i in t.map(|i| i as usize) {
                    if occlusion > 0. && !std::mem::replace(&mut done[i], true) {
                        let corner = &self.corners[i];
                        let light = shade.light(self.points[corner.point as usize], corner.normal);
                        let light = 1. - occlusion * (1. - light);
                        colors[i] = colors[i].map(|color| shade::darken(color, light));
                    }
                }
            }
        }
        type Key = (u64, [i16; 2], Option<[u8; 3]>, u8);
        let mut ids: HashMap<Key, u32> = HashMap::new();
        let mut vertices = Vec::new();
        let mut indices: Vec<[u32; 3]> = Vec::with_capacity(self.triangles.len());
        for (t, _) in &self.triangles {
            let t = t.map(|i| {
                let corner = &self.corners[i as usize];
                let color = colors[i as usize];
                let position = self.points[corner.point as usize].map(|v| v as f32);
                let normal = corner.normal.map(|v| v as f32);
                let packed = pack_position(position);
                *ids.entry((packed, pack_normal(normal), color, corner.material))
                    .or_insert_with(|| {
                        vertices.push(Vertex {
                            position: unpack_position(packed),
                            normal,
                            color,
                            material: corner.material,
                        });
                        vertices.len() as u32 - 1
                    })
            });
            if t[0] != t[1] && t[1] != t[2] && t[2] != t[0] {
                indices.push(t);
            }
        }
        order(vertices, &indices)
    }
}

/// Order triangles for a small vertex cache, then vertices by first use.
fn order(vertices: Vec<Vertex>, triangles: &[[u32; 3]]) -> Mesh {
    const CACHE: u32 = 16;
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); vertices.len()];
    for (i, t) in triangles.iter().enumerate() {
        for &v in t {
            around[v as usize].push(i as u32);
        }
    }
    let mut left: Vec<u32> = around.iter().map(|t| t.len() as u32).collect();
    let mut stamp = vec![0u32; vertices.len()];
    let mut time = CACHE + 1;
    let mut done = vec![false; triangles.len()];
    let mut recent: Vec<u32> = Vec::new();
    let mut out: Vec<u32> = Vec::with_capacity(triangles.len() * 3);
    let mut cursor = 0;
    let mut next = (!triangles.is_empty()).then(|| triangles[0][0]);
    while let Some(fan) = next {
        let mut ring = Vec::new();
        for &t in &around[fan as usize] {
            if std::mem::replace(&mut done[t as usize], true) {
                continue;
            }
            for v in triangles[t as usize] {
                out.push(v);
                recent.push(v);
                ring.push(v);
                left[v as usize] -= 1;
                if time - stamp[v as usize] > CACHE {
                    stamp[v as usize] = time;
                    time += 1;
                }
            }
        }
        // Prefer the oldest vertex that stays cached for its whole fan.
        next = ring
            .into_iter()
            .filter(|&v| left[v as usize] > 0)
            .map(|v| {
                let age = time - stamp[v as usize];
                let score = if age + 2 * left[v as usize] <= CACHE {
                    age
                } else {
                    0
                };
                (score, v)
            })
            .fold(None, |best: Option<(u32, u32)>, c| match best {
                Some(b) if b.0 >= c.0 => Some(b),
                _ => Some(c),
            })
            .map(|(_, v)| v);
        while next.is_none() {
            match recent.pop() {
                Some(v) if left[v as usize] > 0 => next = Some(v),
                Some(_) => {}
                None => break,
            }
        }
        while next.is_none() && cursor < left.len() {
            if left[cursor] > 0 {
                next = Some(cursor as u32);
            }
            cursor += 1;
        }
    }
    let mut place = vec![u32::MAX; vertices.len()];
    let mut mesh = Mesh::default();
    for v in out {
        if place[v as usize] == u32::MAX {
            place[v as usize] = mesh.vertices.len() as u32;
            mesh.vertices.push(vertices[v as usize]);
        }
        mesh.indices
            .push(u16::try_from(place[v as usize]).expect("levels stay small"));
    }
    mesh
}

/// Build the finest level and measure the mesh.
pub(crate) fn fine(parts: &[Part]) -> Result<Fine, Failure> {
    let radius = extent(parts)?;
    // Curves get the most segments that fit the limit, down to twice the error
    // of the next level. More than that is up to the author.
    let mut error = tolerance(0);
    let last = 2. * tolerance(1);
    let soup = loop {
        let soup = assemble(parts, radius, radius * error, radius * tolerance(0))?;
        if soup.triangles.len() <= TRIANGLES[0] || error >= last {
            break soup;
        }
        error = (error * std::f64::consts::SQRT_2).min(last);
    };
    let mut share = vec![0; parts.len()];
    for (_, part) in &soup.triangles {
        share[*part as usize] += 1;
    }
    if soup.triangles.len() > TRIANGLES[0] {
        return Err(Failure::Triangles(share));
    }
    let mesh = soup.finish(parts, radius);
    if mesh.indices.is_empty() {
        return Err(Failure::Empty);
    }
    let points = || mesh.vertices.iter().map(|v| v.position.map(f64::from));
    // Sizes read by programs do not carry the rounding of stored vertices.
    let (min, max) = bounds(soup.triangles.iter().flat_map(|(t, _)| {
        t.map(|corner| soup.points[soup.corners[corner as usize].point as usize])
    }));
    let (center, sharp) = sphere(points());
    // Coarser levels cut round shapes at other places of the same circle.
    let radius = (sharp + radius * error) * (1. + 1e-6);
    let cube = matches!(parts, [Part { shape: Shape::Cube { half, bevel: 0. }, matrix, color: None, material: 0, .. }]
        if *half == [0.5; 3] && *matrix == Matrix::IDENTITY);
    Ok(Fine {
        overlaps: overlaps(parts, &soup, radius),
        mesh,
        min: min.map(|v| v as f32),
        max: max.map(|v| v as f32),
        center: center.map(|v| v as f32),
        radius: radius as f32,
        share,
        cube,
    })
}

/// One level within its triangle limit. Many small parts can need more than its
/// error: curves and cells then grow up to twice, one pixel, and the smallest
/// result wins. The parts it shows stay the same.
fn reduce(parts: &[Part], radius: f64, level: usize) -> Option<Soup> {
    let mut best: Option<Soup> = None;
    let visible = radius * tolerance(level);
    for step in 0..3 {
        let error = visible * std::f64::consts::SQRT_2.powi(step);
        let mut soup = assemble(parts, radius, error, visible).ok()?;
        if soup.triangles.len() > TRIANGLES[level] {
            soup.cluster(radius, error);
        }
        let count = soup.triangles.len();
        if count > 0 && best.as_ref().is_none_or(|b| count < b.triangles.len()) {
            best = Some(soup);
        }
        if best
            .as_ref()
            .is_some_and(|b| b.triangles.len() <= TRIANGLES[level])
        {
            break;
        }
    }
    best
}

/// The coarser levels. An absent level repeats the finer one.
#[cfg_attr(not(feature = "native"), allow(dead_code, reason = "native output"))]
pub(crate) fn coarse(parts: &[Part], fine: &Mesh) -> [Option<Mesh>; LEVELS.len() - 1] {
    let Ok(radius) = extent(parts) else {
        unreachable!("the finest level was built");
    };
    let mut previous = fine.triangles();
    std::array::from_fn(|i| {
        let level = i + 1;
        let soup = reduce(parts, radius, level)?;
        let count = soup.triangles.len();
        if count == 0 || count * 4 > previous * 3 {
            return None;
        }
        let mesh = soup.finish(parts, radius);
        previous = mesh.triangles();
        Some(mesh)
    })
}

/// A distinct mesh of the program.
#[derive(Clone, Debug)]
pub(crate) struct Custom {
    /// The first declaration with this shape.
    pub name: String,
    /// Its most expensive parts: name, place in the source and triangles.
    pub costs: Vec<(String, u32, usize)>,
    /// Constant steps spent on its parts.
    pub steps: u64,
    pub parts: Vec<Part>,
    pub fine: Fine,
}

/// The coarser levels of many meshes, in the order of the meshes.
#[cfg_attr(not(feature = "native"), allow(dead_code, reason = "native output"))]
pub(crate) fn coarse_all(meshes: &[std::rc::Rc<Custom>]) -> Vec<[Option<Mesh>; LEVELS.len() - 1]> {
    let meshes: Vec<&Custom> = meshes.iter().map(|m| &**m).collect();
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(meshes.len());
    if threads < 2 {
        return meshes
            .iter()
            .map(|m| coarse(&m.parts, &m.fine.mesh))
            .collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<(usize, _)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(m) = meshes.get(i) else { break done };
                        done.push((i, coarse(&m.parts, &m.fine.mesh)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("mesh levels build"))
            .collect()
    });
    out.sort_unstable_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, levels)| levels).collect()
}

/// Find visible faces of two parts that share a plane and show different
/// colors: which one wins would change from pixel to pixel.
fn overlaps(parts: &[Part], soup: &Soup, radius: f64) -> Vec<Overlap> {
    type Flat = (usize, [V2; 3], V3, f64);
    let mut planes: HashMap<([i32; 3], i64), Vec<Flat>> = HashMap::new();
    for (t, part) in &soup.triangles {
        let [a, b, c] = t.map(|i| soup.points[soup.corners[i as usize].point as usize]);
        let n = unit(cross(sub(b, a), sub(c, a)));
        let d = dot(n, a);
        let axis = (0..3)
            .max_by(|&i, &j| n[i].abs().total_cmp(&n[j].abs()))
            .unwrap();
        let flat = [a, b, c].map(|p| [p[(axis + 1) % 3], p[(axis + 2) % 3]]);
        let key = n.map(|v| (v * 1e4).round() as i32);
        planes
            .entry((key, (d / (radius * 1e-5)).round() as i64))
            .or_default()
            .push((*part as usize, flat, n, d));
    }
    // Parts can share planes in several directions, as two boxes in a row.
    let mut found: Vec<([usize; 2], Vec<V3>)> = Vec::new();
    let mut planes: Vec<_> = planes.into_iter().collect();
    planes.sort_unstable_by_key(|(key, _)| *key);
    for (_, faces) in &planes {
        for (i, (a, s, n, _)) in faces.iter().enumerate() {
            for (b, t, ..) in &faces[..i] {
                let pair = [*a.min(b), *a.max(b)];
                let known = found.iter().position(|(parts, _)| *parts == pair);
                if a == b
                    || parts[*a].color == parts[*b].color
                        && parts[*a].material == parts[*b].material
                        && !parts[*a].graded()
                        && !parts[*b].graded()
                    || known.is_some_and(|i| found[i].1.iter().any(|m| dot(*m, *n).abs() > 0.99))
                    || !overlap(s, t, radius * 1e-4)
                {
                    continue;
                }
                match known {
                    Some(i) => found[i].1.push(*n),
                    None => found.push((pair, vec![*n])),
                }
            }
        }
    }
    found.sort_by_key(|(parts, _)| *parts);
    found
        .into_iter()
        .map(|(parts, normals)| Overlap {
            parts,
            offset: normals
                .into_iter()
                .fold([0.; 3], |sum, n| add(sum, mul(n, radius * 2e-3)))
                .map(|v| v as f32),
        })
        .collect()
}

/// Whether two triangles share more than a border.
fn overlap(a: &[V2; 3], b: &[V2; 3], margin: f64) -> bool {
    [a, b].into_iter().all(|t| {
        (0..3).all(|i| {
            let d = unit2(sub2(t[(i + 1) % 3], t[i]));
            let axis = [d[1], -d[0]];
            let range = |t: &[V2; 3]| {
                t.iter()
                    .map(|p| p[0] * axis[0] + p[1] * axis[1])
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
                        (l.min(v), h.max(v))
                    })
            };
            let ((al, ah), (bl, bh)) = (range(a), range(b));
            al + margin < bh && bl + margin < ah
        })
    })
}
