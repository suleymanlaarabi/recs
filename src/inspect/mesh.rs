//! `recs mesh`: the cost of each mesh at each level, and a scene that shows
//! the meshes from four sides and at the sizes where levels change.
use crate::geometry::{self, Custom, SWITCH};
use crate::source::{Program, Source, render_diagnostics};
use crate::syntax::ast::{Ast, Decl};
use std::fmt::Write;
use std::path::Path;

/// Each mesh takes one row of the sheet.
const ROW: f64 = 250.;
const WIDTH: f64 = 1360.;
const ROWS: usize = 8;
/// Radius of the large views, above the switch to the second level.
const VIEW: f64 = 112.;
/// Yaw and pitch of the large views, in degrees.
const VIEWS: [(f64, f64); 4] = [(0., 0.), (90., 0.), (-35., 25.), (145., -35.)];

/// The report, and the source of the sheet.
pub fn meshes(
    program: &Program,
    path: &Path,
    wanted: Option<&str>,
    sheet: bool,
) -> Result<(String, Option<Program>), String> {
    let source = program.source(crate::source::FileId(0));
    let ast = parse(&source)?;
    // Only what a mesh can use, so the rest of the program stays out.
    let mut library = String::from("use engine;\n");
    let mut names = Vec::new();
    let mut candidates = Vec::new();
    let mut skipped = Vec::new();
    for (_, node) in ast.declarations() {
        let Some(text) = source.text().get(node.span.range()) else {
            continue;
        };
        let starts = |words: &[&str]| words.iter().any(|word| text.starts_with(word));
        if node.span.file != source.id() || !starts(&["const ", "struct ", "enum ", "mesh "]) {
            continue;
        }
        let name =
            words(text).find(|word| !["const", "fn", "struct", "enum", "mesh"].contains(word));
        candidates.push((name.unwrap_or(""), text));
        if let Decl::Prefab { name, .. } = node.kind {
            let name = ast.spelling(&source, name.symbol).unwrap_or("");
            if text.contains('(')
                && !ast
                    .built
                    .keys()
                    .any(|key| ast.spelling(&source, *key) == Some(name))
            {
                skipped.push(name);
            } else {
                names.push(name);
            }
        }
    }
    // Meshes and the names in `wanted`, then what they read, in source order.
    let mut kept: Vec<bool> = candidates
        .iter()
        .map(|(name, text)| {
            text.starts_with("mesh ") || wanted.is_some_and(|w| words(w).any(|word| word == *name))
        })
        .collect();
    let mut pending: Vec<usize> = (0..kept.len()).filter(|&i| kept[i]).collect();
    while let Some(i) = pending.pop() {
        for word in words(candidates[i].1) {
            for (j, (name, _)) in candidates.iter().enumerate() {
                if *name == word && !std::mem::replace(&mut kept[j], true) {
                    pending.push(j);
                }
            }
        }
    }
    // Where each copied declaration starts here and in the program.
    let mut origins = Vec::new();
    for ((_, text), _) in candidates.iter().zip(kept).filter(|(_, kept)| *kept) {
        origins.push((
            library.len(),
            text.as_ptr() as usize - source.text().as_ptr() as usize,
        ));
        writeln!(library, "{text}").unwrap();
    }
    let shown: Vec<&str> = match wanted {
        Some(wanted) => {
            let name = wanted.split('(').next().unwrap_or("").trim();
            if !names.contains(&name) && !skipped.contains(&name) {
                return Err(format!(
                    "recs: no mesh is named `{name}`; the file declares {}",
                    if names.is_empty() {
                        "none".into()
                    } else {
                        names.join(", ")
                    }
                ));
            }
            if skipped.contains(&name) && !wanted.contains('(') {
                return Err(format!(
                    "recs: write the arguments of {name}, as in \"{name}(name: value)\""
                ));
            }
            vec![wanted.trim()]
        }
        None => names,
    };
    let mut text = library;
    for name in &shown {
        writeln!(text, "{name} {{}}").unwrap();
    }
    let stage = Program::generated(path, text.clone())?;
    let staged = stage.source(crate::source::FileId(0));
    let ast = parse(&staged)?;
    let built = |shown: &str| -> &Custom {
        let name = shown.split('(').next().unwrap_or("").trim();
        let (_, custom) = ast
            .built
            .iter()
            .find(|(key, _)| ast.spelling(&staged, **key) == Some(name))
            .expect("the scene places every mesh");
        custom
    };
    let place = |at: u32| {
        let index = origins.partition_point(|&(start, _)| start <= at as usize);
        let (start, origin) = origins[index - 1];
        let offset = at as usize - start + origin;
        let line = source.text()[..offset].matches('\n').count();
        let (file, line) = source.location(offset, line);
        let file = Path::new(file).file_name().unwrap_or_default();
        format!("{}:{line}", file.to_string_lossy())
    };
    let mut report = String::new();
    for name in &shown {
        describe(&mut report, name, built(name), &place);
    }
    if wanted.is_none() {
        for name in skipped {
            writeln!(
                report,
                "{name}: needs arguments, as in \"{name}(name: value)\""
            )
            .unwrap();
        }
    }
    if report.is_empty() {
        report.push_str("no mesh\n");
    }
    if !sheet {
        return Ok((report, None));
    }
    if shown.is_empty() || shown.len() > ROWS {
        return Err(format!(
            "{report}recs: a sheet shows 1 to {ROWS} meshes, name one"
        ));
    }
    let height = ROW * shown.len() as f64;
    // World units of one pixel at the origin. The longer side spans 12
    // degrees, so every view is close to a flat projection.
    let pixel = 100. * 6f64.to_radians().tan() / (WIDTH.max(height) / 2.);
    let fov = 2. * (pixel * height / 200.).atan().to_degrees();
    let mut scene =
        text[..text.len() - shown.iter().map(|n| n.len() + 4).sum::<usize>()].to_owned();
    writeln!(
        scene,
        "sheet : Window {{ size: {{{WIDTH}, {height}}} clear: #39404a \
         Camera3d {{ position: {{0, 0, 100}} fov_y_degrees: {fov:.6} near: 1 far: 200 }} }}\n\
         DirectionalLight {{ rotation: {{-40deg, 25deg, 0}} }}"
    )
    .unwrap();
    for (row, name) in shown.iter().enumerate() {
        let fine = &built(name).fine;
        let y = height / 2. - ROW * (row as f64 + 0.5);
        let mut place = |x: f64, radius: f64, (yaw, pitch): (f64, f64)| {
            let scale = radius * pixel / f64::from(fine.radius);
            let (a, b) = (yaw.to_radians() / 2., pitch.to_radians() / 2.);
            // The pitch turns the mesh toward the viewer after the yaw.
            let q = [
                b.sin() * a.cos(),
                b.cos() * a.sin(),
                b.sin() * a.sin(),
                b.cos() * a.cos(),
            ];
            let pose = geometry::Matrix::pose([0.; 3], q, [scale; 3]);
            let [cx, cy, cz] = pose.point(fine.center.map(f64::from));
            writeln!(
                scene,
                "{name} {{ position: {{{:.6}, {:.6}, {:.6}}} \
                 rotation: Quat {{{:.8}, {:.8}, {:.8}, {:.8}}} scale: {scale:.8} }}",
                x * pixel - cx,
                y * pixel - cy,
                -cz,
                q[0],
                q[1],
                q[2],
                q[3],
            )
            .unwrap();
        };
        let mut x = -WIDTH / 2.;
        for view in VIEWS {
            x += VIEW + 8.;
            place(x, VIEW, view);
            x += VIEW + 8.;
        }
        for limit in &SWITCH[1..] {
            let radius = limit * 0.97;
            x += radius + 10.;
            place(x, radius, VIEWS[2]);
            x += radius + 10.;
        }
    }
    Program::generated(path, scene).map(|program| (report, Some(program)))
}

/// The triangles of each placed mesh at the finest level, for tools: one line
/// per mesh with its number and name, then nine coordinates and a color
/// (`-` for the color of the entity) per triangle.
pub fn triangles(source: &Source<'_>) -> Result<String, String> {
    let ast = parse(source)?;
    let mut out = String::new();
    for (index, shape) in ast.meshes.iter().enumerate() {
        let number = crate::ir::Engine::PRIMITIVES.len() + index;
        writeln!(out, "mesh {number} {}", shape.name).unwrap();
        let mesh = &shape.fine.mesh;
        for corners in mesh.indices.chunks_exact(3) {
            let corners = [0, 1, 2].map(|i| &mesh.vertices[usize::from(corners[i])]);
            for value in corners.iter().flat_map(|v| v.position) {
                write!(out, "{value} ").unwrap();
            }
            match corners[0].color {
                Some([r, g, b]) => writeln!(out, "#{r:02x}{g:02x}{b:02x}"),
                None => writeln!(out, "-"),
            }
            .unwrap();
        }
    }
    Ok(out)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
}

fn parse<'a>(source: &Source<'a>) -> Result<Ast<'a>, String> {
    crate::parse_compact(source).map_err(|diagnostics| {
        let mut out = String::new();
        render_diagnostics(&mut out, source, &diagnostics).unwrap();
        out
    })
}

fn describe(out: &mut String, name: &str, mesh: &Custom, place: &dyn Fn(u32) -> String) {
    let fine = &mesh.fine;
    let [x, y, z]: [f32; 3] = std::array::from_fn(|i| fine.max[i] - fine.min[i]);
    writeln!(out, "{name}: size {x:.3} x {y:.3} x {z:.3}").unwrap();
    if fine.cube {
        writeln!(out, "  one box, drawn like Cube").unwrap();
        return;
    }
    let coarse = geometry::coarse(&mesh.parts, &fine.mesh);
    writeln!(
        out,
        "  level   radius on screen   triangles   vertices     bytes"
    )
    .unwrap();
    for level in 0..SWITCH.len() {
        let radius = match level {
            0 => format!("over {} px", SWITCH[1]),
            _ => format!("up to {} px", SWITCH[level]),
        };
        let own = if level == 0 {
            Some(&fine.mesh)
        } else {
            coarse[level - 1].as_ref()
        };
        match own {
            Some(own) => writeln!(
                out,
                "  {level:<7} {radius:<18} {:>9}  {:>9}  {:>8}",
                own.triangles(),
                own.vertices.len(),
                own.bytes(),
            ),
            None => writeln!(out, "  {level:<7} {radius:<18}   same as the level above"),
        }
        .unwrap();
    }
    let total = fine.mesh.triangles().max(1);
    let parts: Vec<_> = mesh
        .costs
        .iter()
        .map(|&(ref part, at, count)| format!("{part} {}% ({})", count * 100 / total, place(at)))
        .collect();
    writeln!(out, "  most expensive parts: {}", parts.join(", ")).unwrap();
}
