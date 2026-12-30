//! `recs surfaces`: faces of different colors that share a plane, face the same
//! way and overlap where no other solid covers them. They fight for the same
//! pixels. A generated `Shutdown` system prints the world pose of every solid,
//! and the geometry of each `mesh` comes from `triangles`.
//!
//! Boxes, cylinders, cone bases and `mesh` shapes are covered. Spheres, tori,
//! prisms and `Text3d` are not.
use crate::source::Program;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

const MESHES: [(&str, &str); 3] = [
    ("BoxMesh", "Cube"),
    ("CylinderMesh", "Cylinder"),
    ("ConeMesh", "Cone"),
];
const CELL: f64 = 4.;
const SIDES: usize = 24;

type Vec3 = [f64; 3];
type Point = [f64; 2];

const PROBE: &str = r#"
// The outermost hidden ancestor, or the mesh itself when it is on screen.
private fn auditHidden(id: entity) -> entity {
    mut node = id;
    mut hidden = id;
    while true {
        if let v = node[Visible] { if !v.shown { hidden = node; } }
        let up = pose_parent(node);
        if up == node { return hidden; }
        node = up;
    }
    return hidden;
}
system __AuditSurfaces in Shutdown {
"#;
const LOOP: &str = r#"    for id: entity, t: Transform3d, @TERM@, c: ?Color {
        let w = world_pose(id);
        mut k = Color {};
        if let s = c { k = copy(s); }
        let root = auditHidden(id);
        let r = world_pose(root).position;
        mut shown = root != id;
        if let v = root[Visible] { shown = v.shown; } else { shown = true; }
        println("@surface @LABEL@ {shown} {w.position.x} {w.position.y} {w.position.z} {w.rotation.x} {w.rotation.y} {w.rotation.z} {w.rotation.w} {w.scale.x} {w.scale.y} {w.scale.z} {t.position.x} {t.position.y} {t.position.z} {t.scale.x} {t.scale.y} {t.scale.z} {k.r} {k.g} {k.b} {r.x} {r.y} {r.z}");
    }
"#;

/// Link the system that prints the solids when the run ends.
pub fn probe(program: &mut Program) -> Result<(), String> {
    let mut text = String::from("use engine;\n");
    text.push_str(PROBE);
    for (tag, _) in MESHES {
        text.push_str(&LOOP.replace("@TERM@", tag).replace("@LABEL@", tag));
    }
    text.push_str(
        &LOOP
            .replace("@TERM@", "shape: __Shape")
            .replace("@LABEL@", "{shape.id}"),
    );
    text.push_str("}\n");
    program.link_generated("surfaces", &text)
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// A `mesh` of the program, in half units like the other solids.
struct Shape {
    name: String,
    triangles: Vec<([Vec3; 3], Option<String>)>,
    reach: Vec3,
}

impl Shape {
    /// Count the triangles above a point. An open surface hides nothing.
    fn contains(&self, p: Vec3) -> bool {
        let mut above = 0;
        for (corners, _) in &self.triangles {
            let [u, v, w] = corners.map(|q| [q[0] - p[0], q[2] - p[2]]);
            let s = [
                u[0] * v[1] - u[1] * v[0],
                v[0] * w[1] - v[1] * w[0],
                w[0] * u[1] - w[1] * u[0],
            ];
            let total: f64 = s.iter().sum();
            if total != 0. && (s.iter().all(|&x| x >= 0.) || s.iter().all(|&x| x <= 0.)) {
                let [a, b, c] = corners;
                let height = (s[1] * a[1] + s[2] * b[1] + s[0] * c[1]) / total;
                if height > p[1] {
                    above += if total > 0. { 1 } else { -1 };
                }
            }
        }
        above != 0
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Cube,
    Cylinder,
    Cone,
    Mesh(usize),
}

struct Solid {
    form: Form,
    shown: bool,
    at: Vec3,
    axes: [Vec3; 3],
    half: Vec3,
    local: Vec3,
    size: Vec3,
    color: String,
    reach: Vec3,
    root: [String; 3],
}

impl Solid {
    fn new(fields: &[&str], shapes: &[Shape], numbers: &HashMap<&str, usize>) -> Option<Self> {
        let form = match fields[0] {
            "BoxMesh" => Form::Cube,
            "CylinderMesh" => Form::Cylinder,
            "ConeMesh" => Form::Cone,
            number => Form::Mesh(*numbers.get(number)?),
        };
        let mut v = [0.; 16];
        for (value, field) in v.iter_mut().zip(&fields[2..18]) {
            *value = field.parse().ok()?;
        }
        let [x, y, z, w] = [v[3], v[4], v[5], v[6]];
        let axes = [
            [
                1. - 2. * (y * y + z * z),
                2. * (x * y + z * w),
                2. * (x * z - y * w),
            ],
            [
                2. * (x * y - z * w),
                1. - 2. * (x * x + z * z),
                2. * (y * z + x * w),
            ],
            [
                2. * (x * z + y * w),
                2. * (y * z - x * w),
                1. - 2. * (x * x + y * y),
            ],
        ];
        let shape = match form {
            Form::Mesh(index) => Some(&shapes[index]),
            _ => None,
        };
        let half = [v[7], v[8], v[9]].map(|s: f64| {
            if shape.is_some() {
                s / 2.
            } else {
                s.abs() / 2.
            }
        });
        let size: Vec3 = std::array::from_fn(|k| half[k].abs() * shape.map_or(1., |s| s.reach[k]));
        let mut color = String::from("#");
        for channel in &fields[18..21] {
            write!(color, "{:02x}", channel.parse::<u8>().ok()?).unwrap();
        }
        Some(Self {
            form,
            shown: fields[1] == "true",
            at: [v[0], v[1], v[2]],
            axes,
            half,
            local: [v[10], v[11], v[12]],
            size: [v[13], v[14], v[15]],
            color,
            reach: std::array::from_fn(|i| (0..3).map(|k| axes[k][i].abs() * size[k]).sum()),
            root: std::array::from_fn(|i| fields[21 + i].to_owned()),
        })
    }

    fn point(&self, [a, b, c]: Vec3) -> Vec3 {
        let n = [a * self.half[0], b * self.half[1], c * self.half[2]];
        std::array::from_fn(|i| self.at[i] + (0..3).map(|k| self.axes[k][i] * n[k]).sum::<f64>())
    }

    fn contains(&self, p: Vec3, shapes: &[Shape]) -> bool {
        let d: Vec3 = std::array::from_fn(|i| p[i] - self.at[i]);
        if (0..3).any(|i| d[i].abs() > self.reach[i]) {
            return false;
        }
        let q: Vec3 = std::array::from_fn(|k| dot(d, self.axes[k]) / self.half[k]);
        if let Form::Mesh(index) = self.form {
            return shapes[index].contains(q);
        }
        if q[1].abs() > 1. {
            return false;
        }
        if self.form == Form::Cube {
            return q[0].abs() <= 1. && q[2].abs() <= 1.;
        }
        let limit = if self.form == Form::Cylinder {
            1.
        } else {
            (1. - q[1]) / 2.
        };
        q[0] * q[0] + q[2] * q[2] <= limit * limit
    }

    /// The outward normal, the polygon and the color of each flat face.
    fn faces<'a>(&'a self, shapes: &'a [Shape], mut face: impl FnMut(Vec3, Vec<Vec3>, &'a str)) {
        let turned = |k: usize, s: f64| self.axes[k].map(|x| s * x);
        match self.form {
            Form::Mesh(index) => {
                for (triangle, color) in &shapes[index].triangles {
                    let polygon = triangle.map(|p| self.point(p));
                    let [a, b, c] = polygon;
                    let n = cross(
                        std::array::from_fn(|i| b[i] - a[i]),
                        std::array::from_fn(|i| c[i] - a[i]),
                    );
                    let size = dot(n, n).sqrt();
                    if size > 1e-12 {
                        // A mirrored entity turns its triangles around.
                        let size = size.copysign(self.half[0] * self.half[1] * self.half[2]);
                        face(
                            n.map(|x| x / size),
                            polygon.to_vec(),
                            color.as_deref().unwrap_or(&self.color),
                        );
                    }
                }
            }
            Form::Cube => {
                for k in 0..3 {
                    for s in [-1., 1.] {
                        let corners = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(a, b)| {
                            let mut c = [0.; 3];
                            (c[k], c[(k + 1) % 3], c[(k + 2) % 3]) = (s, a, b);
                            self.point(c)
                        });
                        face(turned(k, s), corners.to_vec(), &self.color);
                    }
                }
            }
            Form::Cylinder | Form::Cone => {
                let ends: &[f64] = if self.form == Form::Cylinder {
                    &[-1., 1.]
                } else {
                    &[-1.]
                };
                for &s in ends {
                    let ring = (0..SIDES).map(|i| {
                        let turn = i as f64 * std::f64::consts::TAU / SIDES as f64;
                        self.point([turn.cos(), s, turn.sin()])
                    });
                    face(turned(1, s), ring.collect(), &self.color);
                }
            }
        }
    }

    fn label(&self, shapes: &[Shape]) -> String {
        let name = match self.form {
            Form::Mesh(index) => &shapes[index].name,
            Form::Cube => MESHES[0].1,
            Form::Cylinder => MESHES[1].1,
            Form::Cone => MESHES[2].1,
        };
        format!(
            "{name} position: {} scale: {} color: {}",
            triple(self.local),
            triple(self.size),
            self.color
        )
    }
}

/// Four significant digits, as a source would write them.
fn triple(v: Vec3) -> String {
    let short = |x: f64| {
        if x == 0. {
            return "0".into();
        }
        let places = (3 - x.abs().log10().floor() as i32).clamp(0, 9) as usize;
        let text = format!("{x:.places$}");
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    format!("{{{}}}", v.map(short).join(","))
}

fn basis(n: Vec3) -> (Vec3, Vec3) {
    let helper = if n[1].abs() < 0.9 {
        [0., 1., 0.]
    } else {
        [1., 0., 0.]
    };
    let u = cross(helper, n);
    let size = dot(u, u).sqrt();
    let u = u.map(|x| x / size);
    (u, cross(n, u))
}

fn edges(poly: &[Point]) -> impl Iterator<Item = (Point, Point)> {
    (0..poly.len()).map(|i| (poly[i], poly[(i + 1) % poly.len()]))
}

fn area(poly: &[Point]) -> f64 {
    edges(poly)
        .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
        .sum::<f64>()
        / 2.
}

fn clip(subject: &[Point], window: &[Point]) -> Vec<Point> {
    let mut subject = subject.to_vec();
    for (a, b) in edges(window) {
        let side = |p: Point| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let mut out = Vec::new();
        for (p, q) in edges(&subject) {
            let (sp, sq) = (side(p), side(q));
            if sp >= 0. {
                out.push(p);
            }
            if sp * sq < 0. {
                let t = sp / (sp - sq);
                out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
            }
        }
        subject = out;
        if subject.len() < 3 {
            return Vec::new();
        }
    }
    subject
}

/// Answers whether a point lies inside a solid other than a given pair.
struct Cover<'a> {
    solids: &'a [Solid],
    shapes: &'a [Shape],
    cells: HashMap<[i64; 3], Vec<usize>>,
    large: Vec<usize>,
}

impl<'a> Cover<'a> {
    fn new(solids: &'a [Solid], shapes: &'a [Shape], all: bool) -> Self {
        let mut out = Self {
            solids,
            shapes,
            cells: HashMap::new(),
            large: Vec::new(),
        };
        for (index, s) in solids.iter().enumerate().filter(|(_, s)| all || s.shown) {
            if s.reach.iter().any(|&r| r > 8. * CELL) {
                out.large.push(index);
                continue;
            }
            let end = |d: f64| -> [i64; 3] {
                std::array::from_fn(|i| ((s.at[i] + d * s.reach[i]) / CELL).floor() as i64)
            };
            let (lo, hi) = (end(-1.), end(1.));
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        out.cells.entry([x, y, z]).or_default().push(index);
                    }
                }
            }
        }
        out
    }

    fn hides(&self, p: Vec3, a: usize, b: usize) -> bool {
        let near = self.cells.get(&p.map(|x| (x / CELL).floor() as i64));
        (self.large.iter().chain(near.into_iter().flatten()))
            .any(|&s| s != a && s != b && self.solids[s].contains(p, self.shapes))
    }
}

/// Two parts that conflict. Copies of one prefab share their local poses, so
/// each pattern is reported once.
pub struct Conflict {
    pub parts: [String; 2],
    pub count: usize,
    pub at: Vec3,
    pub facing: Vec3,
    /// Square metres of one overlap, and metres between the planes.
    pub area: f64,
    pub gap: f64,
}

pub struct Conflicts {
    pub solids: usize,
    pub visible: Vec<Conflict>,
    /// They only show if the game displays both parts together.
    pub hidden: Vec<Conflict>,
}

struct Face<'a> {
    depth: f64,
    bounds: [f64; 4],
    flat: Vec<Point>,
    solid: usize,
    color: &'a str,
}

/// `shapes` is the text of `triangles`, `run` the output of the probe. Planes
/// closer than `gap` metres conflict. `near` keeps the conflicts around X,Z.
pub fn conflicts(shapes: &str, run: &str, gap: f64, near: Option<([f64; 2], f64)>) -> Conflicts {
    let mut list: Vec<Shape> = Vec::new();
    let mut numbers = HashMap::new();
    for line in shapes.lines() {
        if let Some((number, name)) = line
            .strip_prefix("mesh ")
            .and_then(|rest| rest.split_once(' '))
        {
            numbers.insert(number, list.len());
            list.push(Shape {
                name: name.into(),
                triangles: Vec::new(),
                reach: [0.; 3],
            });
        } else if let Some(shape) = list.last_mut() {
            let fields: Vec<_> = line.split_whitespace().collect();
            let v = |i: usize| 2. * fields[i].parse::<f64>().unwrap_or(0.);
            if fields.len() < 10 {
                continue;
            }
            let corners: [Vec3; 3] = std::array::from_fn(|c| std::array::from_fn(|i| v(3 * c + i)));
            for corner in corners {
                (0..3).for_each(|i| shape.reach[i] = shape.reach[i].max(corner[i].abs()));
            }
            shape
                .triangles
                .push((corners, (fields[9] != "-").then(|| fields[9].into())));
        }
    }
    let solids: Vec<Solid> = run
        .lines()
        .filter_map(|line| line.strip_prefix("@surface "))
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|fields| fields.len() >= 24)
        .filter_map(|fields| Solid::new(&fields, &list, &numbers))
        // A zero axis hides a mesh. Engine tools use it for parked parts.
        .filter(|s| s.half.iter().all(|h| h.abs() > 1e-5))
        .collect();
    let mut groups: [BTreeMap<[String; 2], Conflict>; 2] = Default::default();
    pairs(&solids, &list, gap, |a, b, at, area, apart, facing| {
        if near.is_some_and(|(c, radius)| (at[0] - c[0]).hypot(at[2] - c[1]) > radius) {
            return;
        }
        let mut parts = [solids[a].label(&list), solids[b].label(&list)];
        parts.sort();
        let group = &mut groups[usize::from(solids[a].shown && solids[b].shown)];
        group
            .entry(parts.clone())
            .or_insert(Conflict {
                parts,
                count: 0,
                at,
                facing,
                area,
                gap: apart,
            })
            .count += 1;
    });
    let [hidden, visible] = groups.map(|group| {
        let mut found: Vec<_> = group.into_values().collect();
        found.sort_by(|a, b| (b.count as f64 * b.area).total_cmp(&(a.count as f64 * a.area)));
        found
    });
    Conflicts {
        solids: solids.len(),
        visible,
        hidden,
    }
}

fn pairs(
    solids: &[Solid],
    shapes: &[Shape],
    gap: f64,
    mut found: impl FnMut(usize, usize, Vec3, f64, f64, Vec3),
) {
    // Group by quantized orientation and depth, then compare neighboring depths.
    let mut planes: BTreeMap<[i64; 3], (Vec3, Vec3, Vec3, Vec<Face<'_>>)> = BTreeMap::new();
    for (index, solid) in solids.iter().enumerate() {
        solid.faces(shapes, |normal, polygon, color| {
            let key = normal.map(|x| (x * 500.).round() as i64);
            let (_, u, v, faces) = planes.entry(key).or_insert_with(|| {
                let (u, v) = basis(normal);
                (normal, u, v, Vec::new())
            });
            let mut flat: Vec<Point> = polygon.iter().map(|&p| [dot(p, *u), dot(p, *v)]).collect();
            if area(&flat) < 0. {
                flat.reverse();
            }
            let mut bounds = [f64::MAX, f64::MIN, f64::MAX, f64::MIN];
            for p in &flat {
                bounds = [
                    bounds[0].min(p[0]),
                    bounds[1].max(p[0]),
                    bounds[2].min(p[1]),
                    bounds[3].max(p[1]),
                ];
            }
            faces.push(Face {
                depth: dot(polygon[0], normal),
                bounds,
                flat,
                solid: index,
                color,
            });
        });
    }
    let (everything, shown) = (
        Cover::new(solids, shapes, true),
        Cover::new(solids, shapes, false),
    );
    for (n, u, v, mut faces) in planes.into_values() {
        faces.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        // Slabs of faces within the gap, swept along u.
        for slab in faces.chunk_by_mut(|a, b| b.depth - a.depth <= gap) {
            slab.sort_by(|a, b| a.bounds[0].total_cmp(&b.bounds[0]));
            let mut active: Vec<&Face<'_>> = Vec::new();
            for face in slab.iter() {
                active.retain(|other| other.bounds[1] > face.bounds[0]);
                for other in &active {
                    let (a, b) = (&solids[other.solid], &solids[face.solid]);
                    // Parts parked on one spot take turns: lids, looks, idle actors.
                    if !a.shown && !b.shown && a.root == b.root && a.local == b.local
                        || other.solid == face.solid
                        || other.color == face.color
                        || (other.depth - face.depth).abs() > gap
                        || other.bounds[2] >= face.bounds[3]
                        || face.bounds[2] >= other.bounds[3]
                    {
                        continue;
                    }
                    let shared = clip(&other.flat, &face.flat);
                    if shared.is_empty() {
                        continue;
                    }
                    let size = area(&shared);
                    let span = (shared.iter())
                        .flat_map(|p| shared.iter().map(move |q| (p[0] - q[0]).hypot(p[1] - q[1])))
                        .fold(0., f64::max);
                    if size < 1e-4 || size / span < 2e-3 {
                        continue;
                    }
                    let count = shared.len() as f64;
                    let centre = [0, 1].map(|i| shared.iter().map(|p| p[i]).sum::<f64>() / count);
                    let cover = if a.shown && b.shown {
                        &shown
                    } else {
                        &everything
                    };
                    let level = other.depth.max(face.depth);
                    let samples = std::iter::once((0., shared[0]))
                        .chain(shared.iter().flat_map(|&p| [(0.5, p), (0.95, p)]));
                    for (t, p) in samples {
                        let [x, y] = [0, 1].map(|i| centre[i] + (p[i] - centre[i]) * t);
                        // A solid within 3 cm of the surface keeps it out of sight.
                        let [world, above] = [gap.max(2e-3), 0.03].map(|d| -> Vec3 {
                            std::array::from_fn(|i| u[i] * x + v[i] * y + n[i] * (level + d))
                        });
                        let (first, second) = (other.solid, face.solid);
                        if !cover.hides(world, first, second) && !cover.hides(above, first, second)
                        {
                            found(
                                first,
                                second,
                                world,
                                size,
                                (other.depth - face.depth).abs(),
                                n,
                            );
                            break;
                        }
                    }
                }
                active.push(face);
            }
        }
    }
}
