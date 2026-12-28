//! Models in the binary form of glTF 2.0, embedded as the tables of a `MeshData`.
//!
//! Every triangle of the scene joins one shape. Points of a skinned mesh are
//! where the skin binds them, the others follow their node. Materials give the
//! color of the points, morph targets the sliders. Pictures are left out.
//! `file.glb#Name` keeps the nodes or meshes of that name, and what is below
//! them. All shapes of a skin keep every bone, so that they share a pose.
use serde_json::Value;
use std::path::Path;

/// Tables of a `MeshData`, in the order of its fields.
const TABLES: usize = 9;
/// Words before the tables: a count and an offset in bytes for each, then the
/// same for the names of the bones.
const HEADER: usize = (TABLES + 1) * 2;

type Matrix = [[f64; 4]; 3];
const IDENTITY: Matrix = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            (0..3).map(|k| a[row][k] * b[k][column]).sum::<f64>()
                + if column == 3 { a[row][3] } else { 0. }
        })
    })
}

fn apply(m: &Matrix, p: [f64; 3], w: f64) -> [f64; 3] {
    std::array::from_fn(|row| (0..3).map(|k| m[row][k] * p[k]).sum::<f64>() + m[row][3] * w)
}

fn cofactors(m: &Matrix) -> Matrix {
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            if j == 3 {
                return 0.;
            }
            let (a, b, c, d) = ((i + 1) % 3, (i + 2) % 3, (j + 1) % 3, (j + 2) % 3);
            m[a][c] * m[b][d] - m[a][d] * m[b][c]
        })
    })
}

fn determinant(m: &Matrix) -> f64 {
    (0..3).map(|k| m[0][k] * cofactors(m)[0][k]).sum()
}

fn invert(m: &Matrix) -> Option<Matrix> {
    let (c, size) = (cofactors(m), determinant(m));
    if !size.is_normal() {
        return None;
    }
    let mut out = IDENTITY;
    for (i, row) in out.iter_mut().enumerate() {
        for j in 0..3 {
            row[j] = c[j][i] / size;
        }
        row[3] = -(0..3).map(|k| c[k][i] * m[k][3]).sum::<f64>() / size;
    }
    Some(out)
}

/// Position, rotation and scale. Shear, which a pose cannot hold, is lost.
fn pose(m: &Matrix) -> [f32; 10] {
    let mut s: [f64; 3] =
        std::array::from_fn(|k| (0..3).map(|row| m[row][k] * m[row][k]).sum::<f64>().sqrt());
    if determinant(m) < 0. {
        s[0] = -s[0];
    }
    let r = |row: usize, column: usize| m[row][column] / s[column];
    // The largest of the four numbers first, so that none divides by zero.
    let trace = [
        r(0, 0) - r(1, 1) - r(2, 2),
        r(1, 1) - r(0, 0) - r(2, 2),
        r(2, 2) - r(0, 0) - r(1, 1),
        r(0, 0) + r(1, 1) + r(2, 2),
    ];
    let most = (0..4)
        .max_by(|&a, &b| trace[a].total_cmp(&trace[b]))
        .unwrap();
    let mut q = [0.; 4];
    q[most] = (trace[most] + 1.).max(0.).sqrt() / 2.;
    let k = 0.25 / q[most];
    let (x, y, z) = (r(2, 1) - r(1, 2), r(0, 2) - r(2, 0), r(1, 0) - r(0, 1));
    let (xy, xz, yz) = (r(1, 0) + r(0, 1), r(0, 2) + r(2, 0), r(2, 1) + r(1, 2));
    match most {
        0 => (q[1], q[2], q[3]) = (xy * k, xz * k, x * k),
        1 => (q[0], q[2], q[3]) = (xy * k, yz * k, y * k),
        2 => (q[0], q[1], q[3]) = (xz * k, yz * k, z * k),
        _ => (q[0], q[1], q[2]) = (x * k, y * k, z * k),
    }
    [
        m[0][3], m[1][3], m[2][3], q[0], q[1], q[2], q[3], s[0], s[1], s[2],
    ]
    .map(|v| v as f32)
}

struct File<'a> {
    doc: Value,
    bin: &'a [u8],
}

fn number(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|v| usize::try_from(v).ok())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

impl File<'_> {
    /// The numbers of an accessor, `width` for each item.
    fn read(&self, accessor: &Value, width: usize) -> Result<Vec<f64>, String> {
        let damaged = || "damaged accessor".to_string();
        let accessor = &self.doc["accessors"][number(accessor).ok_or_else(damaged)?];
        if !accessor["sparse"].is_null() {
            return Err("sparse accessors are not supported".into());
        }
        let given = match accessor["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            _ => 0,
        };
        if given != width {
            return Err(damaged());
        }
        let count = number(&accessor["count"]).ok_or_else(damaged)?;
        let normalized = accessor["normalized"].as_bool().unwrap_or(false);
        let (size, most) = match accessor["componentType"].as_u64() {
            Some(5120) => (1, 127.),
            Some(5121) => (1, 255.),
            Some(5122) => (2, 32767.),
            Some(5123) => (2, 65535.),
            Some(5125) => (4, 1.),
            Some(5126) => (4, 1.),
            _ => return Err(damaged()),
        };
        let kind = accessor["componentType"].as_u64().unwrap();
        if accessor["bufferView"].is_null() {
            return match count.checked_mul(width) {
                Some(all) if all <= 1 << 26 => Ok(vec![0.; all]),
                _ => Err(damaged()),
            };
        }
        let view = &self.doc["bufferViews"][number(&accessor["bufferView"]).ok_or_else(damaged)?];
        if number(&view["buffer"]) != Some(0) || !view["extensions"].is_null() {
            return Err("only plain data inside the file is supported".into());
        }
        let start = number(&view["byteOffset"])
            .unwrap_or(0)
            .checked_add(number(&accessor["byteOffset"]).unwrap_or(0))
            .ok_or_else(damaged)?;
        let stride = number(&view["byteStride"]).unwrap_or(size * width);
        let end = count
            .checked_sub(1)
            .map_or(Some(0), |last| {
                last.checked_mul(stride)?.checked_add(size * width)
            })
            .and_then(|bytes| bytes.checked_add(start))
            .filter(|&end| end <= self.bin.len())
            .ok_or_else(damaged)?;
        let mut out = Vec::with_capacity(count * width);
        for item in 0..count {
            let at = start + item * stride;
            debug_assert!(at + size * width <= end);
            for bytes in self.bin[at..at + size * width].chunks_exact(size) {
                let raw = match kind {
                    5120 => f64::from(bytes[0] as i8),
                    5121 => f64::from(bytes[0]),
                    5122 => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])),
                    5123 => f64::from(u16::from_le_bytes([bytes[0], bytes[1]])),
                    5125 => f64::from(u32::from_le_bytes(bytes.try_into().unwrap())),
                    _ => f64::from(f32::from_le_bytes(bytes.try_into().unwrap())),
                };
                out.push(if normalized {
                    (raw / most).max(-1.)
                } else {
                    raw
                });
            }
        }
        if out.iter().any(|v| !v.is_finite() || v.abs() > 1e18) {
            return Err("a number is out of range".into());
        }
        Ok(out)
    }

    fn local(&self, node: &Value) -> Matrix {
        let get = |value: &Value, at: usize, other: f64| value[at].as_f64().unwrap_or(other);
        let m = &node["matrix"];
        if m.is_array() {
            return std::array::from_fn(|row| {
                std::array::from_fn(|column| get(m, column * 4 + row, 0.))
            });
        }
        let (t, r, s) = (&node["translation"], &node["rotation"], &node["scale"]);
        let [x, y, z] = [0, 1, 2].map(|k| get(r, k, 0.));
        let w = get(r, 3, 1.);
        let turn = [
            [
                1. - 2. * (y * y + z * z),
                2. * (x * y - z * w),
                2. * (x * z + y * w),
            ],
            [
                2. * (x * y + z * w),
                1. - 2. * (x * x + z * z),
                2. * (y * z - x * w),
            ],
            [
                2. * (x * z - y * w),
                2. * (y * z + x * w),
                1. - 2. * (x * x + y * y),
            ],
        ];
        std::array::from_fn(|row| {
            std::array::from_fn(|column| match column {
                3 => get(t, row, 0.),
                _ => turn[row][column] * get(s, column, 1.),
            })
        })
    }
}

/// A channel of a color, from linear light to the bytes of `Color`.
fn coded(v: f64) -> u8 {
    let v = v.clamp(0., 1.);
    let v = if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    };
    (v * 255.).round() as u8
}

#[derive(Default)]
struct Shape {
    points: Vec<[f32; 3]>,
    faces: Vec<[u32; 3]>,
    colors: Vec<[u8; 3]>,
    normals: Vec<[f32; 3]>,
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
    moves: Vec<(u32, u32, [f32; 3])>,
    uvs: Vec<[f32; 2]>,
    painted: bool,
    shaded: bool,
    mapped: bool,
}

pub(super) fn load(path: &Path, name: Option<&str>) -> Result<Vec<u8>, String> {
    if !path.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("expected a regular file".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let word = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
    };
    if !bytes.starts_with(b"glTF") || word(4) != Some(2) {
        return Err("expected a glTF 2.0 file in its binary form, `.glb`".into());
    }
    let damaged = || "damaged file".to_string();
    let length = word(12).ok_or_else(damaged)?;
    let text = 20usize
        .checked_add(length)
        .and_then(|end| bytes.get(20..end))
        .ok_or_else(damaged)?;
    let doc = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    let bin = match word(20 + length) {
        Some(size) => bytes
            .get(28 + length..)
            .and_then(|rest| rest.get(..size))
            .ok_or_else(damaged)?,
        None => &[],
    };
    build(&File { doc, bin }, name)
}

fn build(file: &File<'_>, name: Option<&str>) -> Result<Vec<u8>, String> {
    let nodes = list(&file.doc["nodes"]);
    let mut parents = vec![usize::MAX; nodes.len()];
    for (at, node) in nodes.iter().enumerate() {
        for child in list(&node["children"]) {
            let child = number(child)
                .filter(|&c| c < nodes.len() && parents[c] == usize::MAX && c != at)
                .ok_or("damaged tree of nodes")?;
            parents[child] = at;
        }
    }
    // Nodes from the roots of the scene, parents first.
    let scene = &file.doc["scenes"][number(&file.doc["scene"]).unwrap_or(0)];
    let mut order: Vec<usize> = if scene.is_object() {
        list(&scene["nodes"])
            .iter()
            .filter_map(number)
            .filter(|&n| n < nodes.len())
            .collect()
    } else {
        (0..nodes.len())
            .filter(|&n| parents[n] == usize::MAX)
            .collect()
    };
    let mut worlds = vec![IDENTITY; nodes.len()];
    let mut at = 0;
    while at < order.len() {
        let node = order[at];
        let local = file.local(&nodes[node]);
        worlds[node] = match parents[node] {
            usize::MAX => local,
            parent => multiply(&worlds[parent], &local),
        };
        order.extend(list(&nodes[node]["children"]).iter().filter_map(number));
        at += 1;
        if order.len() > nodes.len() {
            return Err("damaged tree of nodes".into());
        }
    }

    let mut shape = Shape::default();
    let mut skin = None;
    let mut sliders = 0;
    let mut wanted = vec![name.is_none(); nodes.len()];
    let mut names = Vec::new();
    for &node in &order {
        let mesh = number(&nodes[node]["mesh"]);
        let own = nodes[node]["name"].as_str();
        let inner = mesh.and_then(|mesh| file.doc["meshes"][mesh]["name"].as_str());
        wanted[node] |= parents[node] != usize::MAX && wanted[parents[node]];
        wanted[node] |= name.is_some() && (own == name || inner == name);
        let Some(mesh) = mesh else {
            continue;
        };
        names.extend(own.or(inner));
        if !wanted[node] {
            continue;
        }
        let own = number(&nodes[node]["skin"]);
        if own.is_some() && skin.is_some() && skin != own {
            return Err("only one skeleton is supported".into());
        }
        skin = skin.or(own);
        let mesh = &file.doc["meshes"][mesh];
        let mut most = 0;
        for part in list(&mesh["primitives"]) {
            if part["mode"].as_u64().unwrap_or(4) != 4 {
                continue;
            }
            let world = if own.is_some() {
                IDENTITY
            } else {
                worlds[node]
            };
            most = most.max(add(file, &mut shape, part, own.is_some(), &world, sliders)?);
        }
        sliders += most;
    }
    if let Some(name) = name
        && shape.faces.is_empty()
    {
        let names = names.join("`, `");
        return Err(format!(
            "no shape is named `{name}`, the file holds `{names}`"
        ));
    }
    if shape.faces.is_empty() {
        return Err("the scene holds no triangle".into());
    }
    if skin.is_none() {
        shape.joints.clear();
        shape.weights.clear();
    }
    let (bones, names) = match skin {
        Some(skin) => skeleton(file, &parents, &order, skin, &mut shape.joints)?,
        None => Default::default(),
    };
    if !shape.painted {
        shape.colors.clear();
    }
    if !shape.shaded {
        shape.normals.clear();
    }
    if !shape.mapped {
        shape.uvs.clear();
    }

    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let tables: [(usize, Vec<u8>); TABLES + 1] = [
        (shape.points.len(), floats(shape.points.as_flattened())),
        (
            shape.faces.len(),
            shape
                .faces
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        ),
        (shape.colors.len(), shape.colors.as_flattened().to_vec()),
        (shape.normals.len(), floats(shape.normals.as_flattened())),
        (
            bones.len(),
            bones
                .iter()
                .flat_map(|(parent, rest)| {
                    let mut row = parent.to_le_bytes().to_vec();
                    row.extend(floats(rest));
                    row
                })
                .collect(),
        ),
        (
            shape.joints.len(),
            shape
                .joints
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        ),
        (shape.weights.len(), floats(shape.weights.as_flattened())),
        (
            shape.moves.len(),
            shape
                .moves
                .iter()
                .flat_map(|(slider, point, by)| {
                    let mut row = slider.to_le_bytes().to_vec();
                    row.extend(point.to_le_bytes());
                    row.extend(floats(by));
                    row
                })
                .collect(),
        ),
        (shape.uvs.len(), floats(shape.uvs.as_flattened())),
        // Each name ends with a zero.
        (
            names.len(),
            names
                .iter()
                .flat_map(|n| n.bytes().filter(|&b| b != 0).chain([0]))
                .collect(),
        ),
    ];
    let mut header = Vec::new();
    let mut data = Vec::new();
    for (count, table) in tables {
        let start = u32::try_from(HEADER * 4 + data.len()).map_err(|_| "the model is too large")?;
        header.extend((count as u32).to_le_bytes());
        header.extend(start.to_le_bytes());
        data.extend(table);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    header.extend(data);
    Ok(header)
}

/// Joins a part to the shape and returns the number of its sliders.
fn add(
    file: &File<'_>,
    shape: &mut Shape,
    part: &Value,
    skinned: bool,
    world: &Matrix,
    sliders: u32,
) -> Result<u32, String> {
    let has = |name: &str| !part["attributes"][name].is_null();
    let read = |name: &str, width| {
        file.read(&part["attributes"][name], width)
            .map_err(|e| format!("{name}: {e}"))
    };
    let first = shape.points.len() as u32;
    let positions = read("POSITION", 3)?;
    let count = positions.len() / 3;
    let normals = if has("NORMAL") {
        read("NORMAL", 3)?
    } else {
        Vec::new()
    };
    // A shape gives every normal or none.
    shape.shaded = (first == 0 || shape.shaded) && !normals.is_empty();
    let turn = cofactors(world);
    for p in positions.as_chunks::<3>().0 {
        shape.points.push(apply(world, *p, 1.).map(|v| v as f32));
    }
    for n in normals.as_chunks::<3>().0 {
        let n = apply(&turn, *n, 0.);
        let size = n.iter().map(|v| v * v).sum::<f64>().sqrt();
        shape.normals.push(if size > 0. {
            n.map(|v| (v / size) as f32)
        } else {
            [0., 1., 0.]
        });
    }
    if has("TEXCOORD_0") {
        shape.mapped = true;
        shape.uvs.extend(
            read("TEXCOORD_0", 2)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|v| v.map(|v| v as f32)),
        );
    } else {
        shape.uvs.resize(shape.points.len(), [0.; 2]);
    }
    let material = number(&part["material"]).map_or(&Value::Null, |m| &file.doc["materials"][m]);
    let base = &material["pbrMetallicRoughness"]["baseColorFactor"];
    let base: [f64; 3] = std::array::from_fn(|k| base[k].as_f64().unwrap_or(1.));
    let width = if !has("COLOR_0") {
        0
    } else {
        let accessor = number(&part["attributes"]["COLOR_0"]).unwrap_or(usize::MAX);
        if file.doc["accessors"][accessor]["type"] == "VEC4" {
            4
        } else {
            3
        }
    };
    let colors = if width > 0 {
        read("COLOR_0", width)?
    } else {
        Vec::new()
    };
    shape.painted |= width > 0 || base != [1.; 3];
    for i in 0..count {
        shape.colors.push(std::array::from_fn(|k| {
            coded(base[k] * colors.get(i * width.max(1) + k).copied().unwrap_or(1.))
        }));
    }
    if skinned && has("JOINTS_0") && has("WEIGHTS_0") {
        shape.joints.extend(
            read("JOINTS_0", 4)?
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| v.map(|v| v as u16)),
        );
        shape.weights.extend(
            read("WEIGHTS_0", 4)?
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| v.map(|v| v.max(0.) as f32)),
        );
    }
    shape
        .joints
        .resize(shape.joints.len().max(shape.points.len()), [0; 4]);
    shape
        .weights
        .resize(shape.weights.len().max(shape.points.len()), [0.; 4]);
    let sizes = [
        shape.uvs.len(),
        shape.colors.len(),
        shape.joints.len(),
        shape.weights.len(),
    ];
    if sizes.iter().any(|&size| size != shape.points.len())
        || !(normals.is_empty() || normals.len() == positions.len())
    {
        return Err("the attributes of a mesh have different lengths".into());
    }

    let corners: Vec<u32> = if part["indices"].is_null() {
        (0..count as u32).collect()
    } else {
        file.read(&part["indices"], 1)?
            .into_iter()
            .map(|v| v as u32)
            .collect()
    };
    let mirrored = determinant(world) < 0.;
    for &[a, b, c] in corners.as_chunks::<3>().0 {
        if [a, b, c].iter().any(|&v| v as usize >= count) {
            return Err("a triangle names a missing point".into());
        }
        let [b, c] = if mirrored { [c, b] } else { [b, c] };
        shape.faces.push([a, b, c].map(|v| v + first));
    }
    let targets = list(&part["targets"]);
    for (slider, target) in targets.iter().enumerate() {
        if target["POSITION"].is_null() {
            continue;
        }
        let moves = file.read(&target["POSITION"], 3)?;
        for (i, by) in moves.as_chunks::<3>().0.iter().enumerate().take(count) {
            if by.iter().any(|v| v.abs() > 1e-7) {
                let by = apply(world, *by, 0.).map(|v| v as f32);
                shape
                    .moves
                    .push((sliders + slider as u32, first + i as u32, by));
            }
        }
    }
    Ok(targets.len() as u32)
}

type Bones = (Vec<(u32, [f32; 10])>, Vec<String>);

/// The joints of a skin, parents first, each from its parent.
fn skeleton(
    file: &File<'_>,
    parents: &[usize],
    order: &[usize],
    skin: usize,
    joints: &mut [[u16; 4]],
) -> Result<Bones, String> {
    let skin = &file.doc["skins"][skin];
    let nodes: Vec<usize> = list(&skin["joints"]).iter().filter_map(number).collect();
    if nodes.is_empty()
        || nodes.len() > usize::from(u16::MAX)
        || nodes.iter().any(|n| !order.contains(n))
    {
        return Err("damaged skeleton".into());
    }
    let mut binds = vec![IDENTITY; nodes.len()];
    if !skin["inverseBindMatrices"].is_null() {
        let inverse = file.read(&skin["inverseBindMatrices"], 16)?;
        if inverse.len() < nodes.len() * 16 {
            return Err("damaged skeleton".into());
        }
        for (bind, m) in binds.iter_mut().zip(inverse.as_chunks::<16>().0) {
            let m = std::array::from_fn(|row| std::array::from_fn(|column| m[column * 4 + row]));
            *bind = invert(&m).ok_or("a bone has no size")?;
        }
    }
    // Place of each joint of the file among the bones.
    let mut places = vec![0; nodes.len()];
    let mut sorted: Vec<usize> = (0..nodes.len()).collect();
    sorted.sort_by_key(|&joint| order.iter().position(|&n| n == nodes[joint]));
    for (place, &joint) in sorted.iter().enumerate() {
        places[joint] = place;
    }
    let mut bones = Vec::new();
    let mut names = Vec::new();
    for &joint in &sorted {
        let mut above = parents[nodes[joint]];
        let parent = loop {
            if above == usize::MAX {
                break None;
            }
            if let Some(found) = nodes.iter().position(|&n| n == above) {
                break Some(found);
            }
            above = parents[above];
        };
        let local = match parent {
            Some(parent) => multiply(
                &invert(&binds[parent]).ok_or("a bone has no size")?,
                &binds[joint],
            ),
            None => binds[joint],
        };
        bones.push((parent.map_or(u32::MAX, |p| places[p] as u32), pose(&local)));
        names.push(
            file.doc["nodes"][nodes[joint]]["name"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
        );
    }
    for joint in joints.iter_mut().flatten() {
        let place = places
            .get(usize::from(*joint))
            .ok_or("a point follows a missing bone")?;
        *joint = *place as u16;
    }
    Ok((bones, names))
}
