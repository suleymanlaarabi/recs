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
