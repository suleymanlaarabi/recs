//! Errors, limits and sharing of `mesh` declarations.
use crate::source::{Diagnostic, FileId, Source};

const HEAD: &str = "use engine;\nwindow : Window { Camera3d { position: {0, 2, 6} } }\n";

fn check(body: &str) -> (String, Result<crate::ir::Hir, Vec<Diagnostic>>) {
    let text = format!("{HEAD}{body}\n");
    let source = Source::new(FileId(0), "mesh.ecs", &text).unwrap();
    let result = crate::lower_compact(&source);
    (text, result)
}

/// The first report of a program, and the source it points to.
fn fault(body: &str) -> (String, String, Option<&'static str>) {
    let (text, result) = check(body);
    let reports = result.err().unwrap_or_else(|| panic!("accepted: {body}"));
    let first = &reports[0];
    (
        first.message.to_string(),
        text[first.primary.range()].to_owned(),
        first.help,
    )
}

#[track_caller]
fn rejects(body: &str, message: &str, at: &str) {
    let (found, span, _) = fault(body);
    assert!(found.contains(message), "{body}\n{found}");
    assert_eq!(span, at, "{body}\n{found}");
}

fn accepted(body: &str) -> crate::ir::Hir {
    let (_, result) = check(body);
    result.unwrap_or_else(|reports| panic!("{body}\n{reports:?}"))
}

fn shapes(body: &str) -> usize {
    accepted(body).engine.unwrap().shapes.len()
}

#[test]
fn a_misused_part_is_reported_where_it_is_written() {
    for (body, message, at) in [
        ("mesh A { Cubee {} }\nA {}", "did you mean `Cube`", "Cubee"),
        (
            "mesh Arm { Cube {} }\nmesh A { Arn {} }",
            "did you mean `Arm`",
            "Arn",
        ),
        (
            "mesh A { Cube { bevell: 0.1 } }",
            "`Cube` has no property `bevell`, did you mean `bevel`?",
            "bevell: 0.1",
        ),
        (
            "mesh A { Cube { Bloom: {} } }",
            "cannot be on a part",
            "Bloom: {}",
        ),
        (
            "mesh A { PointLight {} }",
            "cannot be part of a mesh",
            "PointLight",
        ),
        (
            "prefab P : Cube {}\nmesh A { P {} }",
            "cannot be part of a mesh",
            "P",
        ),
        (
            "mesh A { system x {} }",
            "a mesh contains only parts",
            "system",
        ),
        (
            "mesh A { color: #fff000 Cube {} }",
            "no properties of its own",
            "color",
        ),
        (
            "mesh A { Cube { Cube {} } }",
            "a part has no children",
            "Cube",
        ),
        (
            "mesh A { Cube { on Click {} } }",
            "a part has no events",
            "Click",
        ),
        ("mesh A : Cube { Cube {} }", "a mesh has no base", ":"),
        ("mesh Lathe { Cube {} }", "belongs to a part", "Lathe"),
        ("mesh A(n: u32 = 3) { Cube {} }", "must be const", "n"),
        ("mesh A { Lathe {} }", "`Lathe` needs `profile`", "Lathe"),
        (
            "mesh A { Sweep { path: [{0, 0, 0}, {0, 1, 0}] } }",
            "either a radius or an outline",
            "Sweep",
        ),
        (
            "mesh A { Cube { position: {k, 0, 0} } }",
            "unknown name `k`",
            "k",
        ),
        ("mesh A { Cube { position: 3 } }", "expected Vec3", "3"),
    ] {
        rejects(body, message, at);
    }
}

#[test]
fn bad_geometry_is_reported_at_the_exact_element() {
    for (body, message, at) in [
        (
            "mesh A { Polygons { points: [{0,0,0}, {1,0,0}, {0,1,0}] faces: [0, 1, 7] } }",
            "face index 7 is out of range",
            "7",
        ),
        (
            "mesh A { Extrude { outline: [{0,0}, {1,1}, {1,0}, {0,1}] depth: 1 } }",
            "the outline crosses itself",
            "{1,0}",
        ),
        (
            "mesh A { Cube { position: {0.0 / 0.0, 0, 0} } }",
            "not finite",
            "Cube { position: {0.0 / 0.0, 0, 0} }",
        ),
        (
            "mesh A { Cube { scale: {1, 0, 1} } }",
            "zero size",
            "Cube { scale: {1, 0, 1} }",
        ),
        (
            "mesh A { Cube { bevel: 0.7 } }",
            "half the smallest side",
            "Cube { bevel: 0.7 }",
        ),
        (
            "mesh A { Sphere { facets: 2 } }",
            "between 3 and 64",
            "facets: 2",
        ),
        (
            "mesh A { Surface { at: {1 / (u - 0.5), v, 0} } }",
            "not finite at u = 0.5",
            "{1 / (u - 0.5), v, 0}",
        ),
        ("mesh A {}", "no visible part", "A"),
    ] {
        rejects(body, message, at);
    }
    let split = "mesh A { Polygons { points: [{0,0,0}, {1,0,0}, {1,1,0.5}, {0,1,0}] \
                 faces: [0, 1, 2, 3] } }";
    assert!(fault(split).0.contains("is not flat"));
}

#[test]
fn limits_name_the_part_to_change() {
    let (message, at, help) = fault(
        "mesh Track(const links: u32) { for i in 0..links { Torus { position: {i as f32, 0, 0} facets: 64 } } }\n\
         mesh Tank { Cube {} Track(links: 4) {} }\nTank {}",
    );
    assert!(message.contains("the limit is 4,096"), "{message}");
    assert!(
        message.contains("`Track(links: 4)` contributes"),
        "{message}"
    );
    assert_eq!(at, "Tank");
    assert!(help.unwrap().contains("child in a prefab"));
    rejects(
        "mesh A { for i in 0..1025 { Cube { position: {i as f32, 0, 0} } } }",
        "at most 1,024 parts",
        "i",
    );
    rejects(
        "mesh A(const n: u32) { Cone { scale: {1, n as f32 + 1, 1} } }\n\
         for i in 0..257 { A(n: i) { position: {i as f32, 0, 0} } }",
        "more than 256 distinct meshes",
        "A",
    );
    rejects(
        "const fn slow(u: f32, v: f32) -> Vec3 { mut x: f32 = 0; mut i: u32 = 0; \
         while i < 20000 { x += u; i += 1; } return Vec3 {u, x * 0, v}; }\n\
         mesh A { Surface { at: slow(u, v) } }",
        "more than 8,000,000 constant steps",
        "Surface",
    );
    let deep: String = (0..60)
        .map(|i| format!("mesh M{i} {{ M{} {{}} }}\n", i + 1))
        .collect();
    assert!(
        fault(&format!("{deep}mesh M60 {{ Cube {{}} }}"))
            .0
            .contains("nesting limit")
    );
    rejects(
        "mesh A { B {} }\nmesh B { A {} }",
        "cannot contain or measure itself",
        "B",
    );
    rejects(
        "mesh A { Cube { scale: A.size } }",
        "cannot contain or measure itself",
        "A",
    );
}

#[test]
fn a_mesh_never_depends_on_the_running_game() {
    let (message, at, help) = fault(
        "mesh A(const n: u32 = 3) { Cube { scale: {1, n as f32, 1} } }\n\
         mut k: u32 = 4;\nsystem s { spawn A(n: k) {}; }",
    );
    assert!(message.contains("`k` is not known"), "{message}");
    assert_eq!(at, "k");
    assert!(help.unwrap().contains("prefab"));
    rejects(
        "mesh A { Cube {} Cone {} }\nA {}\nquery q(id: entity, A)",
        "cannot be queried",
        "A",
    );
    // A local with the name of a constant is still a local.
    rejects(
        "const n: u32 = 2;\nmesh A(const n: u32) { Cube { scale: {1, n as f32, 1} } }\n\
         fn f(n: u32) -> f32 { return A(n: n).size.y; }\nsystem s { f(3); }",
        "constant arguments",
        "A(n: n).size",
    );
}

#[test]
fn risky_shapes_only_warn() {
    let warnings = |body: &str| accepted(body).warnings;
    let found = warnings(
        "mesh A { Cube { color: #ff0000 } Cube { position: {0.5, 0, 0} color: #00ff00 } }\nA {}",
    );
    assert_eq!(found.len(), 1);
    assert!(found[0].message.contains("flickers"), "{found:?}");
    let found = warnings("mesh A { Surface { at: {u, sin(u * 300), v} } }\nA {}");
    assert_eq!(found.len(), 1);
    assert!(found[0].message.contains("64 by 64"), "{found:?}");
    // Loops and variants repeat one mistake once.
    let found = warnings(
        "mesh A(const h: f32) { Cube { color: #ff0000 } \
         Cube { position: {0.5, 0, 0} scale: {1, 1, h} color: #00ff00 } }\n\
         A(h: 1) {} A(h: 0.5) { position: {3, 0, 0} }",
    );
    assert_eq!(found.len(), 1);
    assert!(warnings("mesh A { Cube { scale: {1, 0.2, 1} } Cube { position: {0, 0.5, 0} scale: 0.5 color: #00ff00 } }\nA {}").is_empty());
}

#[test]
fn identical_shapes_share_one_geometry() {
    let body = "mesh A(const n: u32 = 3) { Cylinder { scale: {1, n as f32, 1} } }\n\
                mesh B { Cylinder { scale: {1, 3, 1} } }\nmesh Unused { Sphere {} }\n";
    assert_eq!(shapes(body), 0);
    assert_eq!(shapes(&format!("{body}A {{}} A(n: 3) {{}} B {{}}")), 1);
    assert_eq!(
        shapes(&format!(
            "{body}for i in 0..40 {{ A(n: i % 4 + 1) {{ position: {{i as f32, 0, 0}} }} }}"
        )),
        4
    );
    // One plain box is drawn by the box path.
    assert_eq!(shapes("mesh Crate { Cube {} }\nCrate {}"), 0);
}

#[test]
fn sizes_are_constants_everywhere() {
    accepted(
        "mesh Post(const h: f32 = 2) { Cylinder { position: {0, h / 2, 0} scale: {0.2, h, 0.2} } }\n\
         mesh Roof { Cube { position: {0, Post.max.y, 0} scale: {2, 0.2, 2} } }\n\
         const TALL: f32 = Post(h: 3).size.y;\n\
         prefab House(const h: f32) : Spatial { Post(h: h) {} Roof { position: {0, Post(h: h).max.y, 0} } }\n\
         House(h: 2.5) {}\n\
         for i in 1..4 { Cube { position: {Post(h: i as f32).size.y, TALL, 0} } }\n\
         system s { let top = Post(h: 3).max; spawn House(h: 2) { position: {0, top.y, 0} }; }",
    );
}

#[test]
fn broken_sources_report_instead_of_panicking() {
    let whole = "mesh Lamp(const arms: u32 = 3) { Lathe { profile: [{0, 0}, {0.3, 0}, {0, 1}] } \
                 for i in 0..arms { Arm { rotation: {0, i as f32, 0} } } if arms > 2 { Cube {} } \
                 with color: #ff0000 { Sphere {} } }\nmesh Arm { Sweep { path: [{0, 0, 0}, {1, 0, 0}] \
                 radius: 0.1 } Surface { at: {u, v, 0} } }\nLamp(arms: 4) { position: Lamp(arms: 2).size }";
    accepted(whole);
    for end in (0..whole.len()).filter(|&end| whole.is_char_boundary(end)) {
        let text = format!("{HEAD}{}", &whole[..end]);
        let source = Source::new(FileId(0), "mesh.ecs", &text).unwrap();
        let _ = crate::lower_compact(&source);
        crate::parse_partial(&source);
    }
    // One token less anywhere.
    let words: Vec<&str> = whole.split(' ').collect();
    for skip in 0..words.len() {
        let mut words = words.clone();
        words.remove(skip);
        let text = format!("{HEAD}{}", words.join(" "));
        let source = Source::new(FileId(0), "mesh.ecs", &text).unwrap();
        let _ = crate::lower_compact(&source);
        crate::parse_partial(&source);
    }
}

#[test]
fn switch_sizes_match_the_runtime() {
    let runtime = include_str!("../runtime/engine.c");
    let line = runtime
        .split("eng_level_limits[ENG_LODS] = {INFINITY, ")
        .nth(1)
        .unwrap();
    let limits: Vec<f64> = line
        .split('}')
        .next()
        .unwrap()
        .split(',')
        .map(|limit| limit.trim().trim_end_matches('f').parse().unwrap())
        .collect();
    assert_eq!(limits, crate::geometry::SWITCH[1..]);
}

#[test]
fn long_lists_report_their_first_failing_item() {
    // Enough steps for several threads. Items 200 and up all fail.
    let (message, at, _) = fault(
        "const fn slow(i: u32) -> Vec2 { mut x: u32 = 0; mut n: u32 = 0; \
         while n < 400 { x = (x + i) % 1000; n += 1; } \
         return Vec2 {(1 / (200 - i)) as f32, x as f32}; }\n\
         mesh Long { Extrude { outline: [for i in 0..400 { slow(i) }] depth: 1 } }\nLong {}",
    );
    assert!(message.contains("invalid constant calculation"), "{message}");
    assert_eq!(at, "1 / (200 - i)");
}
