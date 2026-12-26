#![cfg(target_os = "linux")]
//! Buffers inside components, and the meshes a program writes with them.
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
