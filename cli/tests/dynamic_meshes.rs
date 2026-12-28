#![cfg(target_os = "linux")]
//! Buffers inside components, and the meshes a program writes with them.
mod png;
use png::pixels;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("recs-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    Fixture(path)
}

fn recs(folder: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recs"))
        .args(arguments)
        .current_dir(folder)
        .output()
        .unwrap()
}

/// The last frame of a program, or nothing on machines that cannot render.
fn shot(folder: &Path, name: &str, source: &str, ticks: &str) -> Option<Vec<u8>> {
    let (file, image) = (format!("{name}.ecs"), format!("{name}.png"));
    fs::write(folder.join(&file), source).unwrap();
    let output = recs(
        folder,
        &[
            "run",
            &file,
            "-O1",
            "--ticks",
            ticks,
            "--screenshot",
            &image,
        ],
    );
    let errors = String::from_utf8_lossy(&output.stderr);
    if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
        eprintln!("skipped without a GPU or SDL 3.4: {errors}");
        return None;
    }
    assert!(output.status.success(), "{name}: {errors}");
    Some(fs::read(folder.join(&image)).unwrap())
}

#[test]
fn a_component_owns_its_buffers() {
    let fixture = fixture("component-buffers");
    fs::write(
        fixture.0.join("bag.ecs"),
        r#"
struct P(x: f32 = 0, y: f32 = 0)
struct Bag(items: Buffer<u32> = [], points: Buffer<P>, name: string = "bag")
tag Extra()
a { Bag: {} }
b { Bag: {name: "b"} }
fn fill(bag: &mut Bag, n: u32) {
    mut i: u32 = 0;
    while i < n { bag.items.push(i); bag.points.push(P {i as f32, 1}); i += 1; }
}
fn nudge(p: &mut P) { p.x += 0.5; }
fn total(bag: &Bag) -> u32 {
    mut sum: u32 = 0;
    mut i: u32 = 0;
    while i < bag.items.count { sum += bag.items[i]; i += 1; }
    return sum;
}
system start in Startup {
    if let &mut m = a[Bag] { fill(&mut m, 100); m.items[3] = 1000; nudge(&mut m.points[4]); }
}
system go {
    if let &mut m = b[Bag] {
        m.items.push(7);
        if m.items.count == 2 { a.add(Extra); }
        if m.items.count == 3 { a.remove(Bag); }
    }
    for &mut m: Bag {
        m.items.reserve(200);
        parallel for i in 0..m.points.count { m.points[i].y = m.points[i].x * 2; }
    }
    // The copy has its own elements: a later write leaves the source alone.
    if let m = a[Bag] {
        mut c = copy(m);
        c.items[0] = 5;
        println("{total(&m)} {m.points[4].y} {total(&c)}");
        spawn { Bag: c };
    }
}
system finish in Shutdown { for m: Bag { println("{m.name} {total(&m)} {m.points.count}"); } }
"#,
    )
    .unwrap();
    for level in ["-O0", "-O3"] {
        let output = recs(&fixture.0, &["run", "bag.ecs", level, "--ticks", "4"]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        let line = "5947 9 5952\n";
        let copy = "bag 5952 100\n";
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("{}{copy}b 28 0\n{}", line.repeat(3), copy.repeat(2)),
            "{level}"
        );
    }
}

#[test]
fn component_buffers_are_released() {
    let fixture = fixture("buffer-release");
    fs::write(
        fixture.0.join("leak.ecs"),
        r#"
struct Bag(items: Buffer<u32>)
tag Old()
system make { spawn { Bag: {} }; }
system fill after make {
    for id: entity, m: Bag, !Old {
        mut i: u32 = 0;
        while i < 100000 { m.items.push(i); i += 1; }
        id.add(Old);
    }
}
system drop after fill { for id: entity, Bag, Old { despawn id; } }
"#,
    )
    .unwrap();
    let built = recs(&fixture.0, &["build", "leak.ecs", "-O1", "-o", "leak"]);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    // 3,000 lists of 400 KB would need 1.2 GB.
    let output = Command::new("sh")
        .args(["-c", "ulimit -v 1000000; exec ./leak --ticks 3000"])
        .current_dir(&fixture.0)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Ranges, elements in place, buffers in locals and parameters, and the moves
/// of memory give the same result with and without optimization.
#[test]
fn loops_go_through_ranges_buffers_and_arrays() {
    let fixture = fixture("loops");
    fs::write(
        fixture.0.join("loops.ecs"),
        r#"
struct Item(at: u32, weight: f32 = 1)
struct Bag(items: Buffer<Item>, names: Buffer<u32>)
const TABLE: [u32; 3] = [5, 6, 7];
mut shared: Buffer<u32> = [];
mut table: [f32; 4] = [1, 2, 3, 4];
hold { Bag: {} }

fn show(label: string, from: &Buffer<u32>) {
    print("{label} {from.count}:");
    for v in from { print(" {v}"); }
    println("");
}
fn fill(out: &mut Buffer<u32>, n: u32) { out.clear(); for i in 0..n { out.push(i + 1); } }
fn first_above(items: &Buffer<u32>, limit: u32) -> u32 {
    for i, v in items { if v > limit { return i; } }
    return 99;
}
const fn power(base: u32, n: u32) -> u32 { mut r: u32 = 1; for i in 0..n { r *= base; } return r; }
const EIGHT: u32 = power(2, 3);

system start in Startup {
    mut near: Buffer<u32> = [];
    for i in 2..5 { near.push(i); }
    show("range", &near);
    fill(&mut shared, 5);
    show("fill", &shared);
    near.append(&shared);
    show("append", &near);
    near.append(&near);
    show("self", &near);
    near.truncate(4);
    near.insert(0, 9); near.insert(5, 8); near.insert(2, 7);
    show("insert", &near);
    near.remove(0); show("remove", &near);
    near.swap_remove(0); show("swap", &near);
    near.remove(near.count - 1); show("last", &near);
    for &mut v in near { v += 1; }
    show("write", &near);
    for v in shared { if v == 2 { continue; } if v == 4 { break; } println("v {v}"); }
    for t in TABLE { print("{t} "); }
    for &mut t in table { t *= 2; }
    for i, t in table { print("{i}:{t} "); }
    println("{EIGHT} {first_above(&shared, 3)} {first_above(&shared, 30)}");
    mut bag = Bag {};
    for i in 0..3 { bag.items.push(Item {at: i}); }
    for &mut item in bag.items { item.weight = item.at as f32 * 2; }
    for i, item in bag.items { bag.names.push(item.at + i); }
    show("bag", &bag.names);
    fill(&mut bag.names, 3);
    for a in bag.names { for b in bag.names { if a != b { shared.push(a * b); } } }
    show("nested", &shared);
    if let &mut b = hold[Bag] {
        for i in 0..4 { b.names.push(i); }
        b.names.append(&shared);
        b.names.remove(0);
        show("component", &b.names);
        for v in b.names { if v > 5 { break; } }
    }
    for i in 5..2 { println("never"); }
    mut count = near.count;
    for i in 0..count { count = 0; print("x"); }
}
system twice { mut local: Buffer<f32> = []; for i in 0..3 { mut deep: Buffer<f32> = []; deep.push(1); local.append(&deep); } for v in local { if v < 0 { break; } } println("local {local.count}"); }
"#,
    )
    .unwrap();
    for level in ["-O0", "-O3"] {
        let output = recs(&fixture.0, &["run", "loops.ecs", level, "--ticks", "1"]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "\
range 3: 2 3 4\n\
fill 5: 1 2 3 4 5\n\
append 8: 2 3 4 1 2 3 4 5\n\
self 16: 2 3 4 1 2 3 4 5 2 3 4 1 2 3 4 5\n\
insert 7: 9 2 7 3 4 1 8\n\
remove 6: 2 7 3 4 1 8\n\
swap 5: 8 7 3 4 1\n\
last 4: 8 7 3 4\n\
write 4: 9 8 4 5\n\
v 1\n\
v 3\n\
5 6 7 0:2 1:4 2:6 3:8 8 3 99\n\
bag 3: 0 2 4\n\
nested 11: 1 2 3 4 5 2 3 2 6 3 6\n\
component 14: 1 2 3 1 2 3 4 5 2 3 2 6 3 6\n\
xxxxlocal 3\n\
"
        );
    }
}

#[test]
fn a_buffer_index_out_of_range_stops_the_program() {
    let fixture = fixture("buffer-index");
    for text in [
        "mut b: Buffer<u32> = []; b.push(1); b.remove(1);",
        "mut b: Buffer<u32> = []; b.swap_remove(0);",
        "mut b: Buffer<u32> = []; b.insert(1, 4);",
        "g.push(1); g.push(2); for v in g { print(\"{v}\"); empty(); }",
        "h.push(1); h.push(2); for v in h { print(\"{v}\"); shorten_h(); }",
    ] {
        fs::write(
            fixture.0.join("index.ecs"),
            format!(
                "mut g: Buffer<u32> = [];\nmut h: Buffer<u32> = [];\nfn empty() {{ g.clear(); }}\nfn shorten(b: &mut Buffer<u32>) {{ b.clear(); }}\nfn shorten_h() {{ shorten(&mut h); }}\nsystem s in Startup {{ {text} }}\n"
            ),
        )
        .unwrap();
        for level in ["-O0", "-O3"] {
            let output = recs(&fixture.0, &["run", "index.ecs", level, "--ticks", "1"]);
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success() && errors.contains("N111"),
                "{text}\n{errors}"
            );
        }
    }
}

#[test]
fn component_buffer_rules_have_diagnostics() {
    let fixture = fixture("buffer-rules");
    for (code, text) in [
        (
            "E315",
            "system s { for &mut m: Bag { parallel for i in 0..4 { m.items[i + 1] = 1; } } }",
        ),
        (
            "E315",
            "system s { for &mut m: Bag { parallel for i in 0..4 { m.items[i] = m.items[i + 1]; } } }",
        ),
        (
            "E315",
            "fn f(m: &Bag) -> u32 { return m.items[0]; }
                  system s { for &mut m: Bag { parallel for i in 0..4 { m.items[i] = f(&m); } } }",
        ),
        (
            "E315",
            "system s { for &mut m: Bag { parallel for i in 0..4 { m.items.push(i); } } }",
        ),
        ("E306", "system s { for m: Bag { let other = m; } }"),
        ("E306", "system s { for m: Bag { let other = m.items; } }"),
        (
            "E305",
            "system s { for m: Bag { if m == Bag {} { stop; } } }",
        ),
        ("E347", "struct Names(list: Buffer<string>)"),
        ("E347", "struct Nested(list: Buffer<Bag>)"),
        (
            "E304",
            "struct Early(list: Buffer<Late>) struct Late(list: Buffer<u32>)",
        ),
        ("E304", "fn f(list: Buffer<u32>) {}"),
        ("E304", "system s { let b: Buffer<u32> = []; }"),
        ("E304", "system s { mut b: Buffer<u32> = [1]; }"),
        (
            "E320",
            "system s { for &mut m: Bag { for v in m.items { m.items.push(v); } } }",
        ),
        (
            "E320",
            "fn f(b: &mut Buffer<u32>) {} system s { for &mut m: Bag { for v in m.items { f(&mut m.items); } } }",
        ),
        (
            "E306",
            "system s { for &mut m: Bag { for v in m.items { v = 1; } } }",
        ),
        ("E306", "fn f(m: &Bag) { for &mut v in m.items { v = 1; } }"),
        ("E306", "system s { for i in 0..4 { i = 1; } }"),
        ("E305", "system s { let n = 4; for v in n {} }"),
        ("E207", "system s { for a, b in 0..4 {} }"),
        (
            "E306",
            "fn f() -> Bag { return Bag {}; } system s { println(\"{f().items.count}\"); }",
        ),
        (
            "E306",
            "fn f() -> Bag { return Bag {}; } system s { println(\"{f().items[0]}\"); }",
        ),
    ] {
        let source = format!(
            "struct Bag(items: Buffer<u32>, other: Buffer<u32>)\na {{ Bag: {{}} }}\n{text}\n"
        );
        fs::write(fixture.0.join("rule.ecs"), &source).unwrap();
        let output = recs(&fixture.0, &["check", "rule.ecs"]);
        let errors = String::from_utf8_lossy(&output.stderr).into_owned()
            + &String::from_utf8_lossy(&output.stdout);
        assert!(
            !output.status.success() && errors.contains(code),
            "{text}\n{errors}"
        );
    }
}

const SCENE: &str = "
use engine;
window : Window { size: {480, 270} clear: #202428 Camera3d { position: {0, 3, 8} look_at: {0, 0.6, 0} } }
Cube { position: {0, -0.05, 0} scale: {30, 0.1, 30} color: #607060 }
";
const SUN: &str = "DirectionalLight { rotation: {-50deg, 30deg, 0} shadows: true }\n";
const SPOT: &str = "SpotLight { position: {2, 5, 3} rotation: {-60deg, 30deg, 0} range: 20 shadows: true intensity: 60 }\n";

/// A program that writes flat boxes, and a height field with shared points.
const WRITER: &str = "
fn side(m: &mut MeshData, a: Vec3, b: Vec3, c: Vec3, d: Vec3) {
    let n = m.points.count;
    m.points.push(a); m.points.push(b); m.points.push(c); m.points.push(d);
    m.faces.push([n, n + 1, n + 2]);
    m.faces.push([n, n + 2, n + 3]);
}
fn cube(m: &mut MeshData, h: f32) {
    side(&mut m, Vec3 {-h, -h, h}, Vec3 {h, -h, h}, Vec3 {h, h, h}, Vec3 {-h, h, h});
    side(&mut m, Vec3 {h, -h, -h}, Vec3 {-h, -h, -h}, Vec3 {-h, h, -h}, Vec3 {h, h, -h});
    side(&mut m, Vec3 {h, -h, h}, Vec3 {h, -h, -h}, Vec3 {h, h, -h}, Vec3 {h, h, h});
    side(&mut m, Vec3 {-h, -h, -h}, Vec3 {-h, -h, h}, Vec3 {-h, h, h}, Vec3 {-h, h, -h});
    side(&mut m, Vec3 {-h, h, h}, Vec3 {h, h, h}, Vec3 {h, h, -h}, Vec3 {-h, h, -h});
    side(&mut m, Vec3 {-h, -h, -h}, Vec3 {h, -h, -h}, Vec3 {h, -h, h}, Vec3 {-h, -h, h});
}
const N: u32 = 80;
fn sheet(m: &mut MeshData) {
    mut z: u32 = 0;
    while z < N {
        mut x: u32 = 0;
        while x < N {
            m.points.push(Vec3 {x as f32 / 20 - 2, 0, z as f32 / 20 - 2});
            if x > 0 && z > 0 {
                let i = z * N + x;
                m.faces.push([i, i - N, i - N - 1]);
                m.faces.push([i, i - N - 1, i - 1]);
            }
            x += 1;
        }
        z += 1;
    }
}
fn bump(m: &mut MeshData, at: u32, height: f32) { m.points[at].y += height; }
";

#[test]
fn a_dynamic_mesh_renders_like_a_compiled_one() {
    let fixture = fixture("dynamic-look");
    let place = "position: {0.4, 0.9, 0} rotation: {0, 30deg, 10deg} color: #d8a080";
    for (name, light, extra) in [
        ("sun", SUN, ""),
        ("spot", SPOT, ""),
        (
            "both",
            "DirectionalLight { rotation: {-50deg, 30deg, 0} shadows: true }
                  PointLight { position: {-2, 2, 2} range: 9 intensity: 20 }\n",
            "",
        ),
        ("glow", SUN, "Bloom: {color: #ff8040, intensity: 2}"),
        ("still", SUN, "NoShadowCast"),
        ("flipped", SUN, "scale: {-1, 1.4, 1}"),
        ("layer", SUN, "RenderLayers: {mask: 2}"),
    ] {
        // The other mesh is the same box, with the same flat faces.
        let compiled = format!(
            "{SCENE}{light}
mesh Box {{ Polygons {{
    points: [{{-0.8, -0.8, 0.8}}, {{0.8, -0.8, 0.8}}, {{0.8, 0.8, 0.8}}, {{-0.8, 0.8, 0.8}},
             {{-0.8, -0.8, -0.8}}, {{0.8, -0.8, -0.8}}, {{0.8, 0.8, -0.8}}, {{-0.8, 0.8, -0.8}}]
    faces: [0, 1, 2, 3, -1, 5, 4, 7, 6, -1, 1, 5, 6, 2, -1, 4, 0, 3, 7, -1, 3, 2, 6, 7, -1, 4, 5, 1, 0]
}} }}
Box {{ {place} {extra} }}"
        );
        let written = format!(
            "{SCENE}{light}{WRITER}
clay : DynamicMesh {{ {place} {extra} }}
system build in Startup {{ if let &mut m = clay[MeshData] {{ cube(&mut m, 0.8); }} }}"
        );
        let Some(expected) = shot(&fixture.0, &format!("{name}-compiled"), &compiled, "2") else {
            return;
        };
        let actual = shot(&fixture.0, &format!("{name}-written"), &written, "2").unwrap();
        assert!(expected == actual, "{name}");
    }
}

#[test]
fn edits_reach_the_same_image_as_a_new_mesh() {
    let fixture = fixture("dynamic-edits");
    // With and without a hierarchy: the poses take different paths.
    for (tree, root) in [
        ("flat", ""),
        (
            "tree",
            "group { Transform3d: {position: {0, 0.1, 0}} Cube { position: {3, 1, 0} } }\n",
        ),
    ] {
        let base = format!(
            "{SCENE}{SUN}{WRITER}{root}
clay : DynamicMesh {{ position: {{0, 0.8, 1}} color: #4080c0 }}\n"
        );
        let new = format!("{base}
system build in Startup {{
    if let &mut m = clay[MeshData] {{ sheet(&mut m); bump(&mut m, 2000, 0.6); bump(&mut m, 4000, 0.4); bump(&mut m, 4001, 0.4); }}
}}");
        let Some(expected) = shot(&fixture.0, &format!("{tree}-new"), &new, "6") else {
            return;
        };
        let steps = [
            // Single points through a function, a reference and a path.
            ("points", "system edit { if let &mut m = clay[MeshData] {
                if tick == 1 { sheet(&mut m); }
                if tick == 2 { bump(&mut m, 2000, 0.6); }
                if tick == 3 { m.points[4000].y = 0.4; }
                if tick == 4 { raise(&mut m.points[4001]); } } }"),
            ("parallel", "system edit { if let &mut m = clay[MeshData] {
                if tick == 1 { sheet(&mut m); }
                if tick == 3 { parallel for i in 0..m.points.count {
                    if i == 2000 { m.points[i].y = 0.6; }
                    if i == 4000 || i == 4001 { m.points[i].y = 0.4; } } } } }"),
            // Faces come back, points come and go.
            ("faces", "system edit { if let &mut m = clay[MeshData] {
                if tick == 1 { cube(&mut m, 0.5); }
                if tick == 2 { m.faces.clear(); }
                if tick == 3 { m.points.clear(); sheet(&mut m); bump(&mut m, 2000, 0.6); }
                if tick == 4 { m.points.truncate(6400); m.points.push(Vec3 {0, 9, 0}); bump(&mut m, 4000, 0.4); bump(&mut m, 4001, 0.4); }
                if tick == 5 { m.points.truncate(6400); } } }"),
            // The copy replaces a mesh the renderer already knows.
            ("copy", "other { MeshData: {} }
              system edit {
                if let &mut m = other[MeshData] { if tick == 1 { sheet(&mut m); bump(&mut m, 2000, 0.6); bump(&mut m, 4000, 0.4); bump(&mut m, 4001, 0.4); } }
                if let &mut m = clay[MeshData] { if tick == 1 { sheet(&mut m); } }
                if tick == 3 { if let m = other[MeshData] { clay.add(MeshData, copy(m)); } } }"),
            // Given normals, then none again.
            ("normals", "system edit { if let &mut m = clay[MeshData] {
                if tick == 1 { sheet(&mut m); mut i: u32 = 0; while i < m.points.count { m.normals.push(Vec3 {1, 0, 0}); m.colors.push(#ff0000); i += 1; } }
                if tick == 2 { bump(&mut m, 2000, 0.6); }
                if tick == 3 { m.normals.clear(); }
                if tick == 4 { m.colors.clear(); bump(&mut m, 4000, 0.4); bump(&mut m, 4001, 0.4); } } }"),
            // The entity moves and changes its style.
            ("style", "system edit { if let &mut m = clay[MeshData] { if tick == 1 { sheet(&mut m); bump(&mut m, 2000, 0.6); bump(&mut m, 4000, 0.4); bump(&mut m, 4001, 0.4); } }
                if let &mut c = clay[Color] { if tick == 2 { c = #ff0000; } if tick == 4 { c = #4080c0; } }
                if let &mut p = clay[Transform3d] { if tick == 3 { p.position.y = 3; } if tick == 5 { p.position.y = 0.8; } } }"),
        ];
        for (name, step) in steps {
            let source = format!(
                "{base}
mut tick: u32 = 0;
fn raise(p: &mut Vec3) {{ p.y += 0.4; }}
system count {{ tick += 1; }}
{}",
                step.replacen("system edit", "system edit after count", 1)
            );
            let actual = shot(&fixture.0, &format!("{tree}-{name}"), &source, "6").unwrap();
            assert!(expected == actual, "{tree} {name}");
        }
    }
}

#[test]
fn a_dynamic_mesh_leaves_with_its_entity() {
    let fixture = fixture("dynamic-despawn");
    let empty = format!("{SCENE}{SUN}{WRITER}");
    let Some(expected) = shot(&fixture.0, "empty", &empty, "8") else {
        return;
    };
    // Slots are used again by other meshes, in another order.
    let source = format!("{empty}
mut tick: u32 = 0;
system go {{
    tick += 1;
    if tick < 6 {{
        for id: entity, MeshData {{ if (tick + id.index()) % 2 == 0 {{ despawn id; }} }}
        spawn DynamicMesh {{ position: {{tick as f32 - 3, 1, 0}} }};
        spawn DynamicMesh {{ position: {{tick as f32 - 3, 2, 0}} }};
    }}
    if tick == 6 {{ for id: entity, MeshData {{ despawn id; }} }}
}}
system fill after go {{ for &mut m: MeshData {{ if m.points.count == 0 {{ cube(&mut m, 0.4); }} }} }}
");
    let source = source.replace("(tick + id.index()) % 2 == 0", "hash(id) % 2 == 0");
    assert!(expected == shot(&fixture.0, "gone", &source, "8").unwrap());
}

#[test]
fn a_wrong_mesh_stops_with_a_message() {
    let fixture = fixture("dynamic-errors");
    for (name, text, message) in [
        ("face", "m.faces.push([0, 1, 3]);", "names point 3 of 3"),
        ("color", "m.colors.push(#ffffff);", "one color per point"),
        (
            "normal",
            "m.normals.push(Vec3 {0, 1, 0});",
            "one normal per point",
        ),
        (
            "number",
            "m.points[1].x = sqrt(0.0 - m.points[1].y - 1);",
            "points must be finite",
        ),
    ] {
        let source = format!("{SCENE}
clay : DynamicMesh {{}}
system build in Startup {{ if let &mut m = clay[MeshData] {{
    m.points.push(Vec3 {{0, 0, 0}}); m.points.push(Vec3 {{1, 0, 0}}); m.points.push(Vec3 {{0, 1, 0}});
    m.faces.push([0, 1, 2]);
    {text}
}} }}");
        let file = format!("{name}.ecs");
        fs::write(fixture.0.join(&file), source).unwrap();
        let output = recs(
            &fixture.0,
            &["run", &file, "-O1", "--ticks", "2", "--screenshot", "x.png"],
        );
        let errors = String::from_utf8_lossy(&output.stderr);
        if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
            return;
        }
        assert!(
            !output.status.success() && errors.contains(message),
            "{name}: {errors}"
        );
    }
}

/// Every answer against a walk over all faces and points: poses with uneven and
/// mirrored scales, faces in a scattered order, edits between two questions.
const QUESTIONS: &str = r#"
use engine;
const N: u32 = 60;
flat : DynamicMesh { position: {1, 2, -1} rotation: {20deg, 50deg, -10deg} scale: {1.5, 0.7, 2} }
mirror : DynamicMesh { position: {-2, 0, 1} rotation: {0, 30deg, 5deg} scale: {-1, 2, 1} }
mixed : DynamicMesh {}
empty : DynamicMesh {}
box : Cube {}
mut seed: u32 = 7;
fn random() -> f32 { seed = seed * 16807 % 65537; return seed as f32 / 65537; }
fn fill(m: &mut MeshData, step: u32) {
    mut z: u32 = 0;
    while z < N {
        mut x: u32 = 0;
        while x < N {
            let a = x as f32 * 0.1 - 3;
            let b = z as f32 * 0.1 - 3;
            m.points.push(Vec3 {a, 0.4 * sin(a * 2) * cos(b * 3), b});
            x += 1;
        }
        z += 1;
    }
    // A step that shares no factor with the count visits every cell once.
    let cells = (N - 1) * (N - 1);
    mut c: u32 = 0;
    while c < cells {
        let cell = c * step % cells;
        let i = (cell / (N - 1) + 1) * N + cell % (N - 1) + 1;
        m.faces.push([i, i - N, i - N - 1]);
        m.faces.push([i, i - N - 1, i - 1]);
        c += 1;
    }
}
system build in Startup {
    if let &mut m = flat[MeshData] { fill(&mut m, 1); }
    if let &mut m = mirror[MeshData] { fill(&mut m, 1); }
    if let &mut m = mixed[MeshData] { fill(&mut m, 1009); }
}
fn world(pose: Transform3d, p: Vec3) -> Vec3 {
    return pose.position + pose.rotation * Vec3 {p.x * pose.scale.x, p.y * pose.scale.y, p.z * pose.scale.z};
}
mut wrong: u32 = 0;
mut hits: u32 = 0;
mut nears: u32 = 0;
fn check_hit(id: entity, ray: Ray3d) {
    let found = mesh_hit(id, ray);
    mut best: f32 = 1000000;
    if let &m = id[MeshData] {
        let pose = world_pose(id);
        let flip: f32 = if pose.scale.x * pose.scale.y * pose.scale.z < 0 { -1 } else { 1 };
        mut i: u32 = 0;
        while i < m.faces.count {
            let a = world(copy(pose), m.points[m.faces[i][0]]);
            let u = world(copy(pose), m.points[m.faces[i][1]]) - a;
            let v = world(copy(pose), m.points[m.faces[i][2]]) - a;
            let n = cross(u, v) * flip;
            let down = dot(n, ray.direction);
            if down < 0 {
                let t = dot(a - ray.origin, n) / down;
                let p = ray.origin + ray.direction * t - a;
                let q = cross(u, v);
                let s = dot(cross(p, v), q) / dot(q, q);
                let r = dot(cross(u, p), q) / dot(q, q);
                if t >= 0 && s >= -0.00001 && r >= -0.00001 && s + r <= 1.00001 && t < best { best = t; }
            }
            i += 1;
        }
    }
    if found.hit { hits += 1; }
    if found.hit != (best < 1000000) || (found.hit && abs(found.distance - best) > 0.001) {
        wrong += 1;
        println("hit {found.hit} {found.distance} instead of {best}");
    }
    if found.hit {
        let pose = world_pose(id);
        if distance(world(copy(pose), found.local), found.position) > 0.001 { wrong += 1; println("local"); }
        if dot(found.normal, ray.direction) >= 0 || abs(length(found.normal) - 1) > 0.001 { wrong += 1; println("normal"); }
    }
}
fn check_near(id: entity, at: Vec3, radius: f32) {
    let near = mesh_near(id, at, radius);
    mut next: u32 = 0;
    if let &m = id[MeshData] {
        let pose = world_pose(id);
        mut i: u32 = 0;
        while i < m.points.count {
            let away = distance(world(copy(pose), m.points[i]), at);
            if next < near.points.count && near.points[next] == i {
                if away > radius + 0.0001 || abs(near.distances[next] - away) > 0.0001 { wrong += 1; println("near {i} {away}"); }
                next += 1;
            } else if away < radius - 0.0001 { wrong += 1; println("missed {i} {away}"); }
            i += 1;
        }
    }
    nears += next;
    if next != near.points.count || next != near.distances.count { wrong += 1; println("order"); }
}
fn check(id: entity) {
    let pose = world_pose(id);
    mut i: u32 = 0;
    while i < 25 {
        let target = pose.position + Vec3 {random() * 4 - 2, 0, random() * 4 - 2};
        let origin = target + Vec3 {random() * 6 - 3, 6, random() * 6 - 3};
        check_hit(id, Ray3d {origin, normalize(target - origin)});
        check_near(id, target, random());
        i += 1;
    }
}
fn span(id: entity) { let b = mesh_bounds(id); println("{b.min.x} {b.min.y} {b.min.z} {b.max.x} {b.max.y} {b.max.z}"); }
mut rays: Buffer<f32> = [];
system test {
    check(flat); check(mirror); check(mixed); check(empty); check(box);
    if let &mut m = mixed[MeshData] { m.points[1830].y += 3; }
    check(mixed);
    if let &mut m = flat[MeshData] { m.faces.truncate(3000); }
    check(flat);
    // Down through the shared edges and corners of the grid.
    mut x: u32 = 1;
    mut lost: u32 = 0;
    while x < 58 {
        if !mesh_hit(mirror, Ray3d {world(world_pose(mirror), Vec3 {x as f32 * 0.1 - 3, 9, x as f32 * 0.1 - 3}), world_pose(mirror).rotation * Vec3 {0, -1, 0}}).hit { lost += 1; }
        rays.push(0);
        x += 1;
    }
    if let &mut m = mirror[MeshData] { m.points[0].y = 1; }
    parallel for i in 0..rays.count {
        rays[i] = mesh_hit(mirror, Ray3d {Vec3 {i as f32 * 0.02 - 2, 9, 1}, Vec3 {0, -2, 0}}).distance;
    }
    mut i: u32 = 0;
    while i < rays.count {
        if rays[i] != mesh_hit(mirror, Ray3d {Vec3 {i as f32 * 0.02 - 2, 9, 1}, Vec3 {0, -1, 0}}).distance || rays[i] == 0 { wrong += 1; }
        i += 1;
    }
    println("wrong {wrong} lost {lost} some {hits > 80 && nears > 1000}");
    span(mixed); span(empty); span(box);
}
"#;

#[test]
fn questions_match_a_walk_over_the_mesh() {
    let fixture = fixture("mesh-questions");
    fs::write(fixture.0.join("ask.ecs"), QUESTIONS).unwrap();
    for level in ["-O1", "-O3"] {
        let output = recs(&fixture.0, &["run", "ask.ecs", level, "--ticks", "1"]);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "wrong 0 lost 0 some true\n-3 -0.39982945 -3 2.9 3 2.9\n0 0 0 0 0 0\n-0.5 -0.5 -0.5 0.5 0.5 0.5\n",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_question_checks_the_mesh() {
    let fixture = fixture("mesh-question-errors");
    for (text, message) in [
        ("m.faces.push([0, 1, 3]);", "names point 3 of 3"),
        (
            "m.points[1].x = sqrt(0.0 - m.points[1].y - 1);",
            "points must be finite",
        ),
    ] {
        let source = format!(
            "use engine;
clay : DynamicMesh {{}}
system build in Startup {{ if let &mut m = clay[MeshData] {{
    m.points.push(Vec3 {{0, 0, 0}}); m.points.push(Vec3 {{1, 0, 0}}); m.points.push(Vec3 {{0, 1, 0}});
    {text}
}} }}
system ask {{ let b = mesh_bounds(clay); println(\"{{b.max.x}}\"); }}"
        );
        fs::write(fixture.0.join("ask.ecs"), source).unwrap();
        let output = recs(&fixture.0, &["run", "ask.ecs", "-O1", "--ticks", "1"]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && errors.contains(message),
            "{errors}"
        );
    }
}

/// The renderer and the questions follow the same writes separately.
#[test]
fn questions_leave_the_image_alone() {
    let fixture = fixture("mesh-question-image");
    let mut images = Vec::new();
    for (name, ask) in [
        ("quiet", ""),
        (
            "asked",
            "let h = mesh_hit(clay, Ray3d {Vec3 {0, 5, 1}, Vec3 {0, -1, 0}}); let n = mesh_near(clay, h.position, 1); sum += n.points.count;",
        ),
    ] {
        let source = format!(
            "{SCENE}{SUN}{WRITER}
clay : DynamicMesh {{ position: {{0, 0.8, 1}} }}
mut sum: u32 = 0;
system build in Startup {{ if let &mut m = clay[MeshData] {{ sheet(&mut m); }} }}
system edit {{ {ask} if let &mut m = clay[MeshData] {{ bump(&mut m, 40, 0.1); }} }}
system again after edit {{ {ask} }}
"
        );
        let Some(image) = shot(&fixture.0, name, &source, "8") else {
            return;
        };
        images.push(image);
    }
    assert!(images[0] == images[1]);
}

#[test]
fn a_view_ray_reverses_a_projection() {
    let fixture = fixture("view-ray");
    let source = r#"
use engine;
a : Camera3d { position: {1, 4, 7} look_at: {0, 0.6, 0} }
b : Camera3d { fov_y_degrees: 40 position: {-5, 4, 2} look_at: {0, 0, 0} }
screen { Window: {width: 800, height: 500} (View, a): {width: 0.5} (View, b): {x: 0.5, width: 0.5} }
Cube {}
fn check(camera: entity, x: f32, y: f32) {
    let ray = view_ray(screen, camera, Vec2 {x, y});
    let seen = project_to_view(screen, camera, ray.origin + ray.direction * 5).position;
    println("{length(ray.direction) > 0.99} {distance(seen, Vec2 {x, y}) < 0.01}");
}
system s { check(a, 100, 50); check(a, 399, 499); check(a, 401, 10); check(b, 401, 10); check(b, 700.5, 333.25); }
"#;
    fs::write(fixture.0.join("ray.ecs"), source).unwrap();
    let output = recs(
        &fixture.0,
        &[
            "run",
            "ray.ecs",
            "-O1",
            "--ticks",
            "1",
            "--screenshot",
            "x.png",
        ],
    );
    let errors = String::from_utf8_lossy(&output.stderr);
    if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
        return;
    }
    // The third point is outside of its view.
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "true true\ntrue true\nfalse false\ntrue true\ntrue true\n",
        "{errors}"
    );
}

/// Instances draw exactly what copies of the mesh would.
#[test]
fn instances_render_like_copies() {
    let fixture = fixture("mesh-instances");
    for (name, light) in [("sun", SUN), ("spot", SPOT)] {
        let base = format!("{SCENE}{light}{WRITER}");
        let place = |i: usize| {
            [
                "position: {-2, 0.8, 0} color: #4080c0",
                "position: {0, 0.8, 1} rotation: {0, 40deg, 10deg} color: #c08040",
                "position: {2, 0.8, 0} scale: {-0.5, 0.7, 0.5} NoShadowCast",
                "position: {1, 2, -2} scale: {0.4, 0.4, 0.4} Bloom: {color: #ff8040, intensity: 2}",
                "position: {-3, 1, 2} RenderLayers: {mask: 2}",
                "position: {-1, 1.5, 2} scale: {0.3, 0.3, 0.3} Visible: {shown: false}",
            ][i]
        };
        let fill = "sheet(&mut m); bump(&mut m, 2000, 0.6); cube(&mut m, 0.6);";
        let copies = (0..6)
            .map(|i| format!("m{i} : DynamicMesh {{ {} }}\n", place(i)))
            .collect::<String>();
        let copies = format!(
            "{base}{copies}system build in Startup {{ for &mut m: MeshData {{ {fill} }} }}"
        );
        let Some(expected) = shot(&fixture.0, &format!("{name}-copies"), &copies, "5") else {
            return;
        };
        // The hidden source still gives its shape.
        let instances = (1..6)
            .map(|i| format!("m{i} : MeshInstance {{ (ShapeOf, m0) {} }}\n", place(i)))
            .collect::<String>();
        let instances = format!("{base}m0 : DynamicMesh {{ {} }}\n{instances}", place(0));
        let once = format!(
            "{instances}system build in Startup {{ if let &mut m = m0[MeshData] {{ {fill} }} }}"
        );
        assert!(
            expected == shot(&fixture.0, &format!("{name}-once"), &once, "5").unwrap(),
            "{name}"
        );
        // The shape changes while it is drawn, and an instance changes its shape.
        let edited = format!(
            "{instances}
other : DynamicMesh {{ Visible: {{shown: false}} }}
mut tick: u32 = 0;
system edit {{
    tick += 1;
    if let &mut m = other[MeshData] {{ if tick == 1 {{ cube(&mut m, 2); }} }}
    if let &mut m = m0[MeshData] {{
        if tick == 1 {{ sheet(&mut m); }}
        if tick == 3 {{ bump(&mut m, 2000, 0.6); cube(&mut m, 0.6); }}
    }}
    if tick == 2 {{ m1.add((ShapeOf, other)); m3.add((ShapeOf, other)); }}
    if tick == 4 {{ m1.add((ShapeOf, m0)); m3.add((ShapeOf, m0)); }}
}}"
        );
        assert!(
            expected == shot(&fixture.0, &format!("{name}-edited"), &edited, "5").unwrap(),
            "{name} edited"
        );
    }
}

/// Instances leave with their shape, and come back with another one.
#[test]
fn instances_follow_the_life_of_their_shape() {
    let fixture = fixture("mesh-instance-life");
    let base = format!("{SCENE}{SUN}{WRITER}");
    let empty = format!("{base}system go {{}}");
    let Some(expected) = shot(&fixture.0, "empty", &empty, "6") else {
        return;
    };
    let source = format!(
        "{base}
m0 : DynamicMesh {{ position: {{-2, 1, 0}} }}
m1 : MeshInstance {{ (ShapeOf, m0) position: {{0, 1, 0}} }}
mut tick: u32 = 0;
system go {{
    tick += 1;
    if let &mut m = m0[MeshData] {{ if tick == 1 {{ cube(&mut m, 0.5); }} }}
    if tick == 3 {{ despawn m0; }}
}}"
    );
    assert!(expected == shot(&fixture.0, "gone", &source, "6").unwrap());
}

/// Questions about an instance use its own pose.
#[test]
fn questions_follow_instances() {
    let fixture = fixture("mesh-instance-questions");
    let source = format!(
        "use engine;
{WRITER}
clay : DynamicMesh {{ position: {{9, 9, 9}} }}
twin : MeshInstance {{ (ShapeOf, clay) position: {{1, 2, 3}} scale: {{2, 2, 2}} }}
system build in Startup {{ if let &mut m = clay[MeshData] {{ cube(&mut m, 0.5); }} }}
system ask {{
    let hit = mesh_hit(twin, Ray3d {{Vec3 {{1, 9, 3}}, Vec3 {{0, -1, 0}}}});
    let near = mesh_near(twin, Vec3 {{2, 3, 4}}, 0.1);
    let box = mesh_bounds(twin);
    println(\"{{hit.hit}} {{hit.distance}} {{hit.position.y}} {{near.points.count}} {{box.max.x}}\");
}}"
    );
    fs::write(fixture.0.join("ask.ecs"), source).unwrap();
    let output = recs(&fixture.0, &["run", "ask.ecs", "-O1", "--ticks", "1"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "true 6 3 3 0.5\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A bar of two bones along x, and the same bar bent by the program.
const BAR: &str = "
const COLUMNS: u32 = 60;
fn weight(column: u32) -> f32 { return clamp((column as f32 - 24) / 12, 0, 1); }
fn bar(m: &mut MeshData, bend: bool, lift: f32, skin: bool) {
    let turn = rotation_euler(0, 0, 40deg);
    mut c: u32 = 0;
    while c < COLUMNS {
        mut k: u32 = 0;
        while k < 4 {
            let y: f32 = if k == 1 || k == 2 { 0.3 } else { -0.3 };
            let z: f32 = if k >= 2 { -0.3 } else { 0.3 };
            mut p = Vec3 {c as f32 / 15 - 2, y, z};
            let w = weight(c);
            if lift != 0 && c > 40 && y > 0 { p.y += lift; }
            if bend { p = p * (1 - w) + (turn * p + Vec3 {0, 0.2, 0}) * w; }
            m.points.push(p);
            if skin {
                m.joints.push([0, 1, 0, 0]);
                m.weights.push([1 - w, w, 0, 0]);
                if c > 40 && y > 0 { m.moves.push(SliderMove {2, c * 4 + k, Vec3 {0, 0.5, 0}}); }
            }
            if c > 0 {
                let a = c * 4 + k;
                let b = c * 4 + (k + 1) % 4;
                m.faces.push([a, a - 4, b]);
                m.faces.push([b, a - 4, b - 4]);
            }
            k += 1;
        }
        c += 1;
    }
    m.faces.push([0, 3, 2]); m.faces.push([0, 2, 1]);
    let e = (COLUMNS - 1) * 4;
    m.faces.push([e, e + 1, e + 2]); m.faces.push([e, e + 2, e + 3]);
    if skin {
        m.bones.push(MeshBone { rest: Transform3d {position: {0.5, 0, 0}} });
        m.bones.push(MeshBone { parent: 0, rest: Transform3d {position: {-0.5, 0, 0}} });
    }
}
";

/// The mean difference of a color between two images, out of 255.
fn difference(a: &[u8], b: &[u8]) -> f64 {
    let (a, b) = (pixels(a), pixels(b));
    assert_eq!(a.len(), b.len());
    let sum: u64 = a
        .iter()
        .zip(&b)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    sum as f64 / a.len() as f64
}

#[test]
fn a_posed_mesh_matches_one_bent_by_the_program() {
    let fixture = fixture("mesh-pose");
    let base = format!("{SCENE}{SUN}{WRITER}{BAR}");
    let place = "position: {0, 1.2, 1} color: #c08040";
    let written = |bend: bool, lift: &str| {
        format!(
            "{base}
clay : DynamicMesh {{ {place} }}
system build in Startup {{ if let &mut m = clay[MeshData] {{ bar(&mut m, {bend}, {lift}, false); }} }}"
        )
    };
    let posed = |entity: &str, system: &str| {
        format!(
            "{base}
{entity}
mut tick: u32 = 0;
system build in Startup {{ if let &mut m = clay[MeshData] {{ bar(&mut m, false, 0, true); }} }}
system pose {{ tick += 1; if let &mut p = actor[MeshPose] {{ {system} }} }}"
        )
    };
    let own = format!("clay : DynamicMesh {{ {place} MeshPose: {{}} }}");
    let own = |system: &str| posed(&own, system).replace("actor[", "clay[");
    let twin = |system: &str| {
        posed(
            &format!(
                "clay : DynamicMesh {{ Visible: {{shown: false}} }}
actor : MeshInstance {{ (ShapeOf, clay) {place} MeshPose: {{}} }}"
            ),
            system,
        )
    };
    let Some(rest) = shot(&fixture.0, "rest", &written(false, "0"), "4") else {
        return;
    };
    let bones = "p.bones.push(Transform3d {position: {0.5, 0, 0}});
                 p.bones.push(Transform3d {position: {-0.5, 0.2, 0}, rotation: rotation_euler(0, 0, 40deg)});";
    // Nothing to bend: exactly the shape as written.
    assert!(rest == shot(&fixture.0, "own-empty", &own(""), "4").unwrap());
    let still = "if tick == 1 { p.bones.push(Transform3d {position: {0.5, 0, 0}}); p.bones.push(Transform3d {position: {-0.5, 0, 0}}); p.sliders.push(0); }";
    let near = |name: &str, expected: &[u8], source: &str| {
        let actual = shot(&fixture.0, name, source, "4").unwrap();
        let away = difference(expected, &actual);
        assert!(away < 0.12, "{name}: {away}");
        actual
    };
    near("still", &rest, &own(still));
    let slid = shot(&fixture.0, "cpu-slid", &written(false, "0.4"), "4").unwrap();
    let bent = shot(&fixture.0, "cpu-bent", &written(true, "0"), "4").unwrap();
    let both = shot(&fixture.0, "cpu-both", &written(true, "0.4"), "4").unwrap();
    assert!(difference(&rest, &slid) > 0.3 && difference(&rest, &bent) > 1.0);
    let slide = "p.sliders.push(9); p.sliders.push(9); p.sliders.push(0.8);";
    let first = |text: &str| format!("if tick == 1 {{ {text} }}");
    near("slid", &slid, &own(&first(slide)));
    near("bent", &bent, &own(&first(bones)));
    let all = near("both", &both, &own(&first(&format!("{bones}{slide}"))));
    // `mesh_bake` follows the same formula on the CPU.
    let baked = format!(
        "{base}
clay : DynamicMesh {{ {place} }}
system build in Startup {{
    mut m = MeshData {{}}; bar(&mut m, false, 0, true);
    mut p = MeshPose {{}};
    {bones} {slide}
    if let &mut out = clay[MeshData] {{ out = mesh_bake(&m, &p); }}
}}"
    );
    let baked = shot(&fixture.0, "baked", &baked, "4").unwrap();
    assert!(
        difference(&all, &baked) < 0.05,
        "{}",
        difference(&all, &baked)
    );
    let twins = near("twin", &both, &twin(&first(&format!("{bones}{slide}"))));
    assert!(all == twins, "an instance bends like the mesh");
    // The pose comes later, changes in a parallel loop, or goes away.
    let late = format!(
        "if tick == 1 {{ {bones} {slide} p.sliders[2] = 0; }}
         if tick == 3 {{ parallel for i in 0..p.sliders.count {{ if i == 2 {{ p.sliders[i] = 0.8; }} }} }}"
    );
    assert!(all == near("late", &both, &own(&late)));
    let gone = format!(
        "if tick == 1 {{ {bones} {slide} }} if tick == 3 {{ p.bones.clear(); p.sliders.clear(); }}"
    );
    assert!(rest == shot(&fixture.0, "gone", &own(&gone), "4").unwrap());
}

/// Pieces too small to have blocks draw what one mesh in blocks does.
#[test]
fn blocks_render_like_separate_meshes() {
    let fixture = fixture("mesh-blocks");
    let program = |step: u32, place: &str| {
        format!(
            "{SCENE}{SPOT}{SUN}{WRITER}
const STEP: u32 = {step};
system build in Startup {{
    mut first: u32 = 0;
    while first < 12482 {{
        spawn DynamicMesh {{ {place} color: #c08040 }};
        first += STEP;
    }}
}}
mut next: u32 = 0;
system fill {{
    for &mut m: MeshData {{
        if m.points.count > 0 {{ continue; }}
        sheet(&mut m);
        mut i: u32 = 0;
        while i < m.points.count {{
            m.points[i].y = 0.3 * sin(m.points[i].x * 4) * cos(m.points[i].z * 3);
            m.normals.push(Vec3 {{0, 1, 0}});
            i += 1;
        }}
        mut k: u32 = 0;
        while k < STEP && next + k < m.faces.count {{ m.faces[k] = copy(m.faces[next + k]); k += 1; }}
        m.faces.truncate(k);
        next += STEP;
    }}
}}"
        )
    };
    for (name, place) in [
        ("inside", "position: {0, 1, 5} scale: {4, 1, 4}"),
        (
            "turned",
            "position: {3, 1, 4} rotation: {20deg, 50deg, 0} scale: {-3, 2, 5}",
        ),
        ("edge", "position: {-9, 0.5, 0} scale: {3, 3, 3}"),
    ] {
        let Some(expected) = shot(
            &fixture.0,
            &format!("{name}-pieces"),
            &program(1000, place),
            "3",
        ) else {
            return;
        };
        let actual = shot(
            &fixture.0,
            &format!("{name}-blocks"),
            &program(20000, place),
            "3",
        )
        .unwrap();
        assert!(expected == actual, "{name}");
    }
}

/// A mesh at rest gets fewer faces far away, and the same look.
#[test]
fn levels_and_blocks_keep_the_image() {
    let fixture = fixture("mesh-levels");
    let program = |edit: &str, position: &str, scale: &str| {
        format!(
            "{SCENE}{SUN}{WRITER}
clay : DynamicMesh {{ position: {position} scale: {scale} color: #c08040 }}
mut tick: u32 = 0;
system edit {{
    tick += 1;
    if let &mut m = clay[MeshData] {{
        if tick == 1 {{ sheet(&mut m); mut i: u32 = 0; while i < m.points.count {{
            m.points[i].y = 0.3 * sin(m.points[i].x * 4) * cos(m.points[i].z * 3); i += 1; }} }}
        {edit}
    }}
}}"
        )
    };
    // Writing on every tick keeps the mesh from its rest.
    let busy = "m.points[0].x = if tick % 2 == 0 { -2 } else { -2.01 };";
    for (name, position, scale, most) in [
        ("far", "{0, 1, -45}", "{2, 2, 2}", 0.03),
        ("near", "{0, 1, 4}", "{4, 1, 4}", 0.0),
    ] {
        let Some(expected) = shot(
            &fixture.0,
            &format!("{name}-busy"),
            &program(busy, position, scale),
            "90",
        ) else {
            return;
        };
        let actual = shot(
            &fixture.0,
            &format!("{name}-rest"),
            &program("", position, scale),
            "90",
        )
        .unwrap();
        let away = difference(&expected, &actual);
        // The far one is close to the same, and not the same: a level is in use.
        assert!(
            away <= most && (away > 0.0) == (most > 0.0),
            "{name}: {away}"
        );
        // An edit after the rest shows at once.
        let late = "if tick == 88 { parallel for i in 0..m.points.count { m.points[i].y = 0; } }
                    if tick == 89 { parallel for i in 0..m.points.count { m.points[i].y = 0.3 * sin(m.points[i].x * 4) * cos(m.points[i].z * 3); } }";
        assert!(
            expected
                == shot(
                    &fixture.0,
                    &format!("{name}-late"),
                    &program(late, position, scale),
                    "90"
                )
                .unwrap(),
            "{name} late"
        );
    }
}

#[test]
fn a_wrong_pose_stops_with_a_message() {
    let fixture = fixture("mesh-pose-errors");
    for (name, shape, pose, message) in [
        (
            "order",
            "m.bones[0].parent = 1;",
            "",
            "bone must come after its parent",
        ),
        (
            "joint",
            "m.joints[3] = [0, 7, 0, 0]; m.weights[3] = [0, 1, 0, 0];",
            "",
            "joint names a missing bone",
        ),
        (
            "weights",
            "m.weights.truncate(3);",
            "",
            "joints and weights for every point",
        ),
        (
            "weight",
            "m.weights[2] = [-1, 0, 0, 0];",
            "",
            "weights must be finite and positive",
        ),
        (
            "move",
            "m.moves.push(SliderMove {0, 9999, Vec3 {}});",
            "",
            "slider moves a missing point",
        ),
        (
            "flat",
            "m.bones[1].rest.scale = Vec3 {};",
            "p.bones.push(Transform3d {}); p.bones.push(Transform3d {});",
            "bone has no size at rest",
        ),
        (
            "count",
            "",
            "p.bones.push(Transform3d {});",
            "one transform per bone",
        ),
        (
            "slider",
            "",
            "p.sliders.push(sqrt(0.0 - 1 - tick as f32));",
            "sliders must be finite",
        ),
    ] {
        let source = format!(
            "{SCENE}{WRITER}{BAR}
mut tick: u32 = 0;
clay : DynamicMesh {{ MeshPose: {{}} }}
system build in Startup {{
    if let &mut m = clay[MeshData] {{ bar(&mut m, false, 0, true); {shape} }}
    if let &mut p = clay[MeshPose] {{ {pose} }}
}}"
        );
        let file = format!("{name}.ecs");
        fs::write(fixture.0.join(&file), source).unwrap();
        let output = recs(
            &fixture.0,
            &["run", &file, "-O1", "--ticks", "2", "--screenshot", "x.png"],
        );
        let errors = String::from_utf8_lossy(&output.stderr);
        if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
            return;
        }
        assert!(
            !output.status.success() && errors.contains(message),
            "{name}: {errors}"
        );
    }
}

/// A binary glTF: a square of two bones, with colors of a material, texture
/// coordinates and a slider. The skin lists the child before its parent.
fn square() -> Vec<u8> {
    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut add = |bytes: Vec<u8>, code: u32, count: usize, kind: &str| {
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#,
            bin.len(),
            bytes.len()
        ));
        accessors.push(format!(
            r#"{{"bufferView":{},"componentType":{code},"count":{count},"type":"{kind}"}}"#,
            views.len() - 1
        ));
        bin.extend(bytes);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
    };
    let floats = |v: &[f32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    add(
        floats(&[-1., 0., 0., 1., 0., 0., 1., 2., 0., -1., 2., 0.]),
        5126,
        4,
        "VEC3",
    );
    add(floats(&[0., 0., 1., 0., 1., 1., 0., 1.]), 5126, 4, "VEC2");
    add(
        vec![1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        5121,
        4,
        "VEC4",
    );
    add(floats(&[1., 0., 0., 0.].repeat(4)), 5126, 4, "VEC4");
    add(
        [0u16, 1, 2, 0, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
        5123,
        6,
        "SCALAR",
    );
    let bind = |y: f32| {
        let mut m = [0f32; 16];
        (m[0], m[5], m[10], m[15], m[13]) = (1., 1., 1., 1., -y);
        m
    };
    add(floats(&[bind(2.), bind(0.)].concat()), 5126, 2, "MAT4");
    add(
        floats(&[0., 0., 0., 0., 0., 0., 0., 0., 0.5, 0., 0., 0.]),
        5126,
        4,
        "VEC3",
    );
    let mut text = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,2]}}],
"nodes":[{{"name":"low","children":[1]}},{{"name":"high","translation":[0,2,0]}},{{"name":"skirt","mesh":0,"skin":0}}],
"skins":[{{"joints":[1,0],"inverseBindMatrices":5}}],
"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1,0,0,1]}}}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"TEXCOORD_0":1,"JOINTS_0":2,"WEIGHTS_0":3}},
"indices":4,"material":0,"targets":[{{"POSITION":6}}]}}]}}],
"accessors":[{}],"bufferViews":[{}],"buffers":[{{"byteLength":{}}}]}}"#,
        accessors.join(","),
        views.join(","),
        bin.len()
    );
    while text.len() % 4 != 0 {
        text.push(' ');
    }
    let mut file = b"glTF".to_vec();
    for word in [2, 28 + text.len() + bin.len(), text.len()] {
        file.extend((word as u32).to_le_bytes());
    }
    file.extend(b"JSON");
    file.extend(text.bytes());
    file.extend((bin.len() as u32).to_le_bytes());
    file.extend(b"BIN\0");
    file.extend(bin);
    file
}

#[test]
fn a_file_fills_a_mesh() {
    let fixture = fixture("mesh-file");
    fs::write(fixture.0.join("square.glb"), square()).unwrap();
    fs::write(
        fixture.0.join("load.ecs"),
        r#"
use engine;
shape { MeshData: {} Transform3d: {} }
system start in Startup {
    let file: MeshFile = "square.glb";
    if let &mut m = shape[MeshData] {
        m.normals.push(Vec3 {});
        load_mesh(&mut m, file);
        println("{m.points.count} {m.faces.count} {m.colors.count} {m.normals.count} {m.uvs.count} {m.moves.count}");
        println("{m.colors[0].r} {m.colors[0].g} {m.uvs[2].x} {m.moves[0].point} {m.moves[0].move.z}");
        println("{m.bones.count} {m.bones[1].parent} {m.bones[1].rest.position.y} {m.joints[0][0]} {m.joints[1][0]} {m.joints[2][0]}");
    }
    println("{mesh_bone(file, "low")} {mesh_bone(file, "high")} {mesh_bone(file, "hig") == NO_BONE}");
    let hit = mesh_hit(shape, Ray3d {Vec3 {0, 1, 5}, Vec3 {0, 0, -1}});
    println("{hit.hit} {hit.distance}");
}
"#,
    )
    .unwrap();
    let output = recs(&fixture.0, &["run", "load.ecs", "--ticks", "1"]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "4 2 4 0 4 1\n255 0 1 2 0.5\n2 0 2 0 0 1\n0 1 true\ntrue 5\n"
    );

    // The mesh has no name of its own: its node gives one.
    let named = |shape: &str| {
        let source = fs::read_to_string(fixture.0.join("load.ecs")).unwrap();
        let source = source.replace("square.glb", &format!("square.glb#{shape}"));
        fs::write(fixture.0.join("named.ecs"), source).unwrap();
        recs(&fixture.0, &["run", "named.ecs", "--ticks", "1"])
    };
    let one = named("skirt");
    assert_eq!(
        String::from_utf8_lossy(&one.stdout),
        String::from_utf8_lossy(&output.stdout)
    );
    let errors = String::from_utf8_lossy(&named("hat").stderr).into_owned();
    assert!(
        errors.contains("no shape is named `hat`, the file holds `skirt`"),
        "{errors}"
    );

    let mut broken = square();
    broken.truncate(broken.len() - 40);
    fs::write(fixture.0.join("square.glb"), broken).unwrap();
    let output = recs(&fixture.0, &["check", "load.ecs"]);
    assert!(!output.status.success());
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(errors.contains("damaged file"), "{errors}");
}

/// The pattern of a surface follows the points, the outline surrounds them.
#[test]
fn uvs_toon_and_outlines_draw() {
    let fixture = fixture("mesh-uvs");
    let source = |uvs: &str, outline: &str| {
        format!(
            r#"
use engine;
surface Halves() {{ return Material {{color: if p.uv.x > 0.5 {{ #00ff00 }} else {{ #ff0000 }}, toon: 1}}; }}
window : Window {{ size: {{200, 200}} clear: #000000
    camera : Camera3d {{ position: {{0, 0, 4}} look_at: {{0, 0, 0}} }} }}
DirectionalLight {{ ambient: 1 }}
plate : DynamicMesh {{ Halves: {{}} {outline} }}
system build in Startup {{
    if let &mut m = plate[MeshData] {{
        m.points.push(Vec3 {{-1, -1, 0}}); m.points.push(Vec3 {{1, -1, 0}});
        m.points.push(Vec3 {{1, 1, 0}}); m.points.push(Vec3 {{-1, 1, 0}});
        m.points.push(Vec3 {{0, 0, -0.5}});
        m.faces.push([0, 1, 2]); m.faces.push([0, 2, 3]);
        m.faces.push([1, 0, 4]); m.faces.push([2, 1, 4]); m.faces.push([3, 2, 4]); m.faces.push([0, 3, 4]);
        {uvs}
    }}
}}
"#
        )
    };
    // The halves are the lower and the upper one: the pattern reads only `uvs`.
    let uvs = "m.uvs.push(Vec2 {}); m.uvs.push(Vec2 {}); m.uvs.push(Vec2 {1, 0}); m.uvs.push(Vec2 {1, 0}); m.uvs.push(Vec2 {});";
    let count = |image: &[u8], test: fn(&[u8]) -> bool| {
        let pixels = pixels(image);
        // Three or four bytes for each of the 200 by 200 pixels.
        pixels
            .chunks_exact(pixels.len() / 40_000)
            .filter(|p| test(p))
            .count()
    };
    let red = |p: &[u8]| p[0] > 100 && p[1] < 60 && p[2] < 60;
    let green = |p: &[u8]| p[1] > 100 && p[0] < 60 && p[2] < 60;
    let blue = |p: &[u8]| p[2] > 100 && p[0] < 60 && p[1] < 60;
    let Some(plain) = shot(&fixture.0, "plain", &source("", ""), "3") else {
        return;
    };
    assert!(count(&plain, red) > 1000 && count(&plain, green) == 0);
    assert_eq!(count(&plain, blue), 0);
    let line = "Outline: {color: #0000ff, width: 0.1}";
    let mapped = shot(&fixture.0, "mapped", &source(uvs, line), "3").unwrap();
    let (low, high) = (count(&mapped, red), count(&mapped, green));
    assert!(
        low > 1000 && high > 1000 && low.abs_diff(high) < low / 5,
        "{low} {high}"
    );
    assert!(count(&mapped, blue) > 200, "{}", count(&mapped, blue));
}

/// The faces that stay are the same bytes: only the ones that left named the
/// points that left.
#[test]
fn a_mesh_can_shrink_inside_a_page() {
    let fixture = fixture("mesh-shrink");
    let source = r#"
use engine;
window : Window { size: {64, 64} camera : Camera3d { position: {0, 0, 4} look_at: {0, 0, 0} } }
plate : DynamicMesh {}
mut tick: u32 = 0;
system build {
    tick += 1;
    if let &mut m = plate[MeshData] {
        if tick == 1 {
            for x in [0, 1] {
                m.points.push(Vec3 {-1, -1, 0}); m.points.push(Vec3 {1, -1, 0}); m.points.push(Vec3 {1, 1, 0});
            }
            m.faces.push([0, 1, 2]); m.faces.push([3, 4, 5]);
        }
        if tick == 3 { m.faces.truncate(1); m.points.truncate(3); }
    }
}
"#
    .replace("for x in [0, 1] {", "mut x: u32 = 0; while x < 2 { x += 1;");
    shot(&fixture.0, "shrink", &source, "5");
}

/// Every tool fills the tables of the points it makes.
#[test]
fn mesh_tools_keep_every_table() {
    let fixture = fixture("mesh-tools");
    let source = r#"
use engine;
fn grid(n: u32) -> MeshData {
    mut m = MeshData {};
    for y in 0..n + 1 { for x in 0..n + 1 {
        m.points.push(Vec3 {x as f32 / n as f32, y as f32 / n as f32, 0});
        m.colors.push(Color {(x * 20) as u8, (y * 20) as u8, 0});
        m.uvs.push(Vec2 {x as f32, y as f32});
        m.joints.push([x as u16, 0, 0, 0]); m.weights.push([1, 0, 0, 0]);
    } }
    for y in 0..n { for x in 0..n {
        let a = y * (n + 1) + x;
        m.faces.push([a, a + 1, a + n + 2]); m.faces.push([a, a + n + 2, a + n + 1]);
    } }
    for i in 0..m.points.count { m.moves.push(SliderMove {0, i, Vec3 {0, 0, m.points[i].x}}); }
    return m;
}
fn area(m: &MeshData) -> f32 {
    mut sum: f32 = 0;
    for f in m.faces { sum += cross(m.points[f[1]] - m.points[f[0]], m.points[f[2]] - m.points[f[0]]).z * 0.5; }
    return sum;
}
fn whole(m: &MeshData) -> bool {
    let n = m.points.count;
    return m.colors.count == n && m.uvs.count == n && m.joints.count == n && m.weights.count == n;
}
system start in Startup {
    mut m = grid(10);
    let edge = mesh_rims(&m);
    println("{edge.points.count} {edge.ends.count}");
    // A square hole whose sides cross the faces.
    mut keep: Buffer<f32> = [];
    for p in m.points { keep.push(max(abs(p.x - 0.5), abs(p.y - 0.5)) - 0.25); }
    mesh_cut(&mut m, &keep);
    mut worst: f32 = 0;
    for i, u in m.uvs { worst = max(worst, abs(u.x - m.points[i].x * 10)); }
    let rims = mesh_rims(&m);
    println("{whole(&m)} {rims.ends.count} {area(&m) > 0.74 && area(&m) < 0.79} {worst < 0.0001}");
    let down = Vec3 {0, 0, -1}; let up = Vec3 {0, 0, 1};
    let at = Vec3 {0.12, 0.13, 2}; let under = Vec3 {0.12, 0.13, -2};
    let hit = shape_hit(&m, Ray3d {copy(at), copy(down)});
    let point = mesh_at(&m, &hit);
    println("{hit.hit} {hit.distance} {point.uv.x} {point.uv.y} {point.color.r}");
    println("{shape_hit(&m, Ray3d {Vec3 {0.5, 0.5, 2}, copy(down)}).hit} {shape_hit(&m, Ray3d {copy(under), copy(up)}).hit} {shape_hit(&m, Ray3d {copy(under), copy(up), true}).hit}");
    mut pose = MeshPose {}; pose.sliders.push(2);
    let baked = mesh_bake(&m, &pose);
    println("{baked.moves.count} {shape_bounds(&baked).max.z}");
    // Never below the floor.
    mut floor: Buffer<MeshFloor> = [];
    for p in m.points { floor.push(MeshFloor {copy(p), copy(up), if p.x < 0.05 { 0.5 } else { 0 }}); }
    mesh_relax(&mut m, &floor, 14);
    let tight = shape_bounds(&m);
    println("{whole(&m)} {tight.max.z} {tight.min.z >= 0}");
    // A tube takes the tables of its stops, and joins what is there.
    mut path: Buffer<TubeStop> = [];
    for i in 0..5 { path.push(TubeStop {MeshPoint {position: Vec3 {i as f32, 0, 0}, normal: Vec3 {0, 1, 0}, color: #102030}, 0.1, 0.1}); }
    mut tube = MeshData {};
    mesh_tube(&mut tube, &path, false);
    let open = mesh_rims(&tube);
    println("{open.ends.count} {tube.colors[3].b}");
    let old = m.points.count; let faces = m.faces.count;
    mesh_append(&mut m, &tube);
    println("{whole(&m)} {m.points.count == old + tube.points.count} {m.faces[faces][0] >= old}");
    // Smaller faces around one corner: the same shape, without a gap.
    mut fine = grid(2);
    mut near: Buffer<bool> = [];
    for p in fine.points { near.push(p.x == 0 && p.y == 0); }
    mesh_refine(&mut fine, &near);
    let round = mesh_rims(&fine);
    mut far: f32 = 0;
    for i, u in fine.uvs { far = max(far, abs(u.x - fine.points[i].x * 2)); }
    println("{whole(&fine)} {fine.points.count} {fine.faces.count} {fine.moves.count} {round.ends.count} {round.points.count} {abs(area(&fine) - 1) < 0.00001} {far < 0.0001}");
}
"#;
    fs::write(fixture.0.join("tools.ecs"), source).unwrap();
    for level in ["-O0", "-O3"] {
        let output = recs(&fixture.0, &["run", "tools.ecs", level, "--ticks", "1"]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "40 1\ntrue 2 true true\ntrue 2 1.2 1.3 24\nfalse false true\n0 2\ntrue 0.5 true\n0 48\ntrue true true\ntrue 12 12 15 1 10 true true\n",
            "{level}"
        );
    }
    for (name, call) in [
        ("keep", "mut k: Buffer<f32> = [1]; mesh_cut(&mut m, &k);"),
        (
            "near",
            "mut n: Buffer<bool> = []; n.push(true); mesh_refine(&mut m, &n);",
        ),
        (
            "floor",
            "mut f: Buffer<MeshFloor> = [MeshFloor {}]; mesh_relax(&mut m, &f, 1);",
        ),
    ] {
        let call = call.replace(" = [1];", " = []; k.push(1);");
        let call = call.replace(" = [MeshFloor {}];", " = []; f.push(MeshFloor {});");
        let start = source.find("system start").unwrap();
        let source = format!(
            "{}system start in Startup {{ mut m = grid(2); {call} }}",
            &source[..start]
        );
        fs::write(fixture.0.join("wrong.ecs"), source).unwrap();
        let output = recs(&fixture.0, &["run", "wrong.ecs", "--ticks", "1"]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && errors.contains("R030"),
            "{name}: {errors}"
        );
    }
}

/// An 8-bit PNG with four channels, without compression.
fn picture(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut rows = Vec::new();
    for y in 0..height {
        rows.push(0);
        (0..width).for_each(|x| rows.extend(color(x, y)));
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &rows {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    let size = u16::try_from(rows.len()).unwrap();
    let mut data = vec![0x78, 1, 1];
    data.extend(size.to_le_bytes());
    data.extend((!size).to_le_bytes());
    data.extend(rows);
    data.extend((b << 16 | a).to_be_bytes());
    let mut head = [width.to_be_bytes(), height.to_be_bytes()].concat();
    head.extend([8, 6, 0, 0, 0]);
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", head), (b"IDAT", data), (b"IEND", Vec::new())] {
        file.extend((data.len() as u32).to_be_bytes());
        let body = [kind.to_vec(), data].concat();
        let crc = body.iter().fold(!0u32, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |c, _| {
                c >> 1 ^ if c & 1 == 1 { 0xedb8_8320 } else { 0 }
            })
        });
        file.extend(body);
        file.extend((!crc).to_be_bytes());
    }
    file
}

/// A square of two meters seen from the front, in an image of 200 by 200.
const PLATE: &str = "
use engine;
window : Window { size: {200, 200} clear: #000000
    camera : Camera3d { position: {0, 0, 4} look_at: {0, 0, 0} } }
DirectionalLight { ambient: 1 intensity: 0 }
fn plate(m: &mut MeshData) {
    m.points.push(Vec3 {-1, -1, 0}); m.points.push(Vec3 {1, -1, 0});
    m.points.push(Vec3 {1, 1, 0}); m.points.push(Vec3 {-1, 1, 0});
    m.uvs.push(Vec2 {0, 1}); m.uvs.push(Vec2 {1, 1}); m.uvs.push(Vec2 {1, 0}); m.uvs.push(Vec2 {0, 0});
    m.faces.push([0, 1, 2]); m.faces.push([0, 2, 3]);
}
";

fn pixel(image: &[u8], x: usize, y: usize) -> [u8; 3] {
    let all = pixels(image);
    let size = all.len() / 40_000;
    std::array::from_fn(|k| all[(y * 200 + x) * size + k])
}

#[test]
fn surfaces_read_pictures() {
    let fixture = fixture("textures");
    // Blue in the top left corner, a hole in the top right one.
    let corners = picture(16, 16, |x, y| match (x < 8, y < 8) {
        (true, true) => [0, 0, 255, 255],
        (false, true) => [255, 255, 255, 0],
        _ => [255, 0, 0, 255],
    });
    fs::write(fixture.0.join("corners.png"), corners).unwrap();
    let green = picture(2, 2, |_, _| [0, 255, 0, 255]);
    fs::write(fixture.0.join("green.png"), green).unwrap();
    fs::write(
        fixture.0.join("cpu.ecs"),
        r#"
use engine;
surface Print(from: Texture = "corners.png") { return Material {color: sample(from, p.uv).color}; }
system start in Startup {
    let t: Texture = "corners.png";
    let a = sample(t, Vec2 {0.25, 0.25}); let b = sample(t, Vec2 {0.75, 0.25});
    let c = sample(t, Vec2 {-0.25, 1.75}); let d = sample(t, Vec2 {0.375, 0.125}, 2);
    println("{a.color.r} {a.color.b} {a.alpha} | {b.alpha} | {c.color.r} {c.color.b} | {d.alpha}");
}
"#,
    )
    .unwrap();
    let output = recs(&fixture.0, &["run", "cpu.ecs", "--ticks", "1"]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "0 255 1 | 0 | 255 0 | 0\n"
    );
    // A constant that a scene loop makes the compiler read early keeps the
    // folder of its file.
    fs::create_dir(fixture.0.join("inner")).unwrap();
    fs::copy(fixture.0.join("green.png"), fixture.0.join("inner/leaf.png")).unwrap();
    fs::write(
        fixture.0.join("inner/main.ecs"),
        r#"
use engine;
const LEAF: Texture = "leaf.png";
const COUNT: u32 = 2;
surface Print() { return Material {color: sample(LEAF, p.uv).color}; }
prefab Tile(const n: u32) : Cube { Print: {} position: {n as f32, 0, 0} }
tiles : Spatial { for n in 0..COUNT { Tile(n: n) {} } }
"#,
    )
    .unwrap();
    let output = recs(&fixture.0, &["check", "inner/main.ecs"]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");

    let source = |change: &str| {
        format!(
            r#"{PLATE}
surface Print(from: Texture = "corners.png", times: f32 = 1) {{
    let t = sample(from, p.uv, times);
    return Material {{color: t.color, alpha: t.alpha}};
}}
clay : DynamicMesh {{ Print: {{}} }}
mut tick: u32 = 0;
system build in Startup {{ if let &mut m = clay[MeshData] {{ plate(&mut m); }} }}
system change {{ tick += 1; if tick == 2 {{ if let &mut p = clay[Print] {{ {change} }} }} }}"#
        )
    };
    let Some(image) = shot(&fixture.0, "once", &source(""), "4") else {
        return;
    };
    let blue = |c: [u8; 3]| c[2] > 200 && c[0] < 40;
    let red = |c: [u8; 3]| c[0] > 200 && c[2] < 40;
    assert!(blue(pixel(&image, 75, 75)), "{:?}", pixel(&image, 75, 75));
    assert!(red(pixel(&image, 75, 125)) && red(pixel(&image, 125, 125)));
    // Nothing is drawn in the hole.
    assert_eq!(pixel(&image, 125, 75), [0; 3]);
    let twice = shot(&fixture.0, "twice", &source("p.times = 2;"), "4").unwrap();
    let four = [60, 115].map(|at| pixel(&twice, at, at));
    assert!(four.into_iter().all(blue), "{four:?}");
    let swap = source("p.from = \"green.png\";");
    let swapped = shot(&fixture.0, "swapped", &swap, "4").unwrap();
    assert!(pixel(&swapped, 75, 75)[1] > 200 && pixel(&swapped, 125, 75)[1] > 200);

    fs::write(fixture.0.join("green.png"), b"\x89PNG\r\n\x1a\nno").unwrap();
    let output = recs(&fixture.0, &["check", "swapped.ecs"]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && errors.contains("texture `green.png`"),
        "{errors}"
    );
}

/// What lets light through mixes with everything behind it, in any order.
#[test]
fn alpha_mixes_from_back_to_front() {
    let fixture = fixture("mesh-alpha");
    let entities = [
        "back : DynamicMesh { position: {0, 0, -0.5} Solid: {} }\n",
        "middle : DynamicMesh { Veil: {tint: #ff0000} }\n",
        "front : DynamicMesh { position: {0, 0, 0.5} Veil: {tint: #0000ff} }\n",
    ];
    let source = |order: [usize; 3], alpha: &str, extra: &str| {
        let entities: String = order.iter().map(|&i| entities[i]).collect();
        format!(
            "{PLATE}
surface Solid() {{ return Material {{color: #00ff00}}; }}
surface Veil(tint: Color = #ffffff) {{ mut m = Material {{color: tint}}; {alpha} return m; }}
{entities}{extra}
system build in Startup {{ for &mut m: MeshData {{ plate(&mut m); }} }}"
        )
    };
    let half = "m.alpha = 0.5;";
    let Some(image) = shot(&fixture.0, "sorted", &source([0, 1, 2], half, ""), "3") else {
        return;
    };
    let [r, g, b] = pixel(&image, 100, 100);
    assert!(r > 40 && g > 40 && b > 100 && b > r, "{r} {g} {b}");
    let other = shot(&fixture.0, "reversed", &source([2, 1, 0], half, ""), "3").unwrap();
    assert!(image == other, "the order of the entities shows");
    // Without `alpha`, the nearest hides the others.
    let solid = shot(&fixture.0, "solid", &source([2, 1, 0], "", ""), "3").unwrap();
    assert_eq!(pixel(&solid, 100, 100)[..2], [0, 0]);
    // The other path of the renderer.
    let glow = "Sphere { position: {0, 0, -0.2} scale: {0.3, 0.3, 0.3} Bloom: {color: #ffffff, intensity: 2} }";
    let bright = shot(&fixture.0, "glow", &source([1, 0, 2], half, glow), "3").unwrap();
    let [r, g, b] = pixel(&bright, 70, 70);
    assert!(r > 40 && g > 40 && b > 100, "{r} {g} {b}");
    assert!(pixel(&bright, 100, 100)[1] > g, "the glow shows through");
}

/// Far contours keep their width, the edge of a drawn shadow moves.
#[test]
fn contours_and_shadows_follow_the_drawing() {
    let fixture = fixture("mesh-drawing");
    let source = |outline: &str, limit: &str| {
        format!(
            "{PLATE}
surface Paper() {{ return Material {{color: #ffffff, toon: 1, limit: {limit}, shade: #000000}}; }}
clay : DynamicMesh {{ Paper: {{}} {outline} }}
system build in Startup {{ if let &mut m = clay[MeshData] {{
    plate(&mut m);
    m.uvs.clear(); m.points.push(Vec3 {{0, 0, -1}});
    m.faces.push([1, 0, 4]); m.faces.push([2, 1, 4]); m.faces.push([3, 2, 4]); m.faces.push([0, 3, 4]);
}} }}"
        )
        .replace("ambient: 1 intensity: 0", "ambient: 0 rotation: {0, 90deg, 0}")
    };
    let thin =
        |pixels: u32| format!("Outline: {{color: #ff0000, width: 0.0001, pixels: {pixels}}}");
    let red = |image: &[u8]| {
        let line = (0..100).map(|x| pixel(image, x, 100));
        line.filter(|c| c[0] > 200 && c[1] < 60).count()
    };
    let Some(none) = shot(&fixture.0, "none", &source(&thin(0), "0"), "3") else {
        return;
    };
    assert!(red(&none) <= 1);
    let six = shot(&fixture.0, "six", &source(&thin(6), "0"), "3").unwrap();
    // The normals lean at the corners, which narrows the line a little.
    assert!((3..=6).contains(&red(&six)), "{}", red(&six));
    let dark = pixel(&none, 100, 100)[0];
    let lit = shot(&fixture.0, "lit", &source(&thin(0), "1"), "3").unwrap();
    assert!(pixel(&lit, 100, 100)[0] > dark + 60, "{dark}");
}

/// The scene hears only what no control took, and handles follow the mouse.
#[test]
fn the_scene_and_the_controls_share_the_mouse() {
    let fixture = fixture("scene-input");
    let libs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scenes/libs");
    let libs = libs.canonicalize().unwrap();
    let mut manifest = String::from("[dependencies]\n");
    for name in ["curve", "orbit", "handles"] {
        let file = format!("{name}.ecs");
        fs::copy(libs.join(name).join(&file), fixture.0.join(&file)).unwrap();
        manifest += &format!(
            "{name} = \"./{file}\"
"
        );
    }
    fs::write(fixture.0.join("recs.toml"), manifest).unwrap();
    let source = r#"
use orbit;
use handles;
use curve;
use ui;
window : Window { size: {640, 480}
  camera : Camera3d { Orbit: {target: {0, 0, 0}, distance: 4, pitch: 0} }
  screen : Root { background: #00000000 Panel { position: Absolute left: 10 top: 10 width: 100 Button { label: "Hi" on Activate { println("button"); } } } }
}
knob : Sphere { Handle scale: 0.2
  on HandleMoved(e) { if e.ray.direction.x > 0.05 { moved = true; } }
  on HandleReleased { println("released {moved}"); }
  on HandleRemoved { println("removed"); }
}
mut moved = false;
system Lock after UseHandles before OrbitCamera { if let &mut o = window.camera[Orbit] { o.locked = handle_held; } }
system Tell {
    if scene_pressed(window, MouseButton.Left) { println("scene"); }
    if scene_wheel(window) != 0 { println("wheel"); }
}
system Curves in Startup {
    mut c = Curve {};
    for i in 0..3 { c.points.push(Vec2 {i as f32 * 10, if i == 1 { 5 } else { 0 }}); }
    println("{curve_at(&c, 10)} {curve_at(&c, 9) <= 5} {curve_insert(&mut c, Vec2 {5, 3})} {c.points.count}");
    curve_move(&mut c, 1, Vec2 {99, 1}, 1);
    println("{c.points[1].x}");
}
"#;
    fs::write(fixture.0.join("mouse.ecs"), source).unwrap();
    let script = "3:MouseLeft@50,35 8:Move@320,240 10-14:MouseLeft@320,240 12-14:Move@400,240 18:MouseLeft@600,460 22:Wheel@1 26:MouseRight@320,240";
    let output = recs(
        &fixture.0,
        &[
            "run",
            "mouse.ecs",
            "--ticks",
            "30",
            "--input",
            script,
            "--screenshot",
            "x.png",
        ],
    );
    let errors = String::from_utf8_lossy(&output.stderr);
    if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
        return;
    }
    assert!(output.status.success(), "{errors}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        text,
        "5 true 1 4\n9\nbutton\nscene\nreleased true\nscene\nwheel\nremoved\n"
    );
}

#[test]
fn a_parallel_body_checks_the_loans_of_its_function() {
    let fixture = fixture("parallel-loans");
    fs::write(
        fixture.0.join("bag.ecs"),
        r#"
struct Sculpt(k: f32 = 2)
struct Piece(points: Buffer<f32> = [])
mut out: Buffer<f32> = [];
mut piece: Piece = Piece {};
mut sculpt: Sculpt = Sculpt {};
fn one(s: &Sculpt, x: f32) -> f32 { return x * s.k; }
fn work(m: &mut Piece, s: &Sculpt) {
    let count = m.points.count;
    out.clear();
    for i in 0..count { out.push(0); }
    parallel for i in 0..count { out[i] = one(&s, m.points[i]); }
    for i in 0..count { m.points[i] = out[i]; }
}
system Go in Startup {
    for i in 0..1000 { piece.points.push(i as f32); }
    mut c = copy(piece);
    work(&mut c, &sculpt);
    work(&mut piece, &sculpt);
    println("{c.points[999]} {piece.points[500]}");
}
"#,
    )
    .unwrap();
    let output = recs(&fixture.0, &["run", "bag.ecs", "-O0", "--ticks", "1"]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "1998 1000\n");
}
