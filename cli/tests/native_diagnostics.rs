#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn run(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_recs"))
            .args(arguments)
            .current_dir(&self.0)
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .output()
            .unwrap()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
}

fn stdout(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn diagnostic_runs_preserve_output_and_count_only_visited_rows() {
    let path = std::env::temp_dir().join(format!("recs-diagnostics-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(
        fixture.0.join("game.ecs"),
        r#"
struct Number(value: u32)
tag Missing()
first { Number: {5} }
second { Number: {5} }
event Burst(value: u32)
fn show(n: u32) { println("{n}"); }
system Scan {
    for number: Number { show(number.value); break; }
    for Missing { println("unexpected"); }
    emit Burst(1);
    emit Burst(2);
}
on Burst(e) as First after Scan { println("first {e.value}"); }
on Burst(e) as Second after First { println("second {e.value}"); }
"#,
    )
    .unwrap();
    let base = ["run", "game.ecs", "-O3", "--ticks", "1"];
    let normal = stdout(fixture.run(&base));
    assert_eq!(normal, b"5\nfirst 1\nfirst 2\nsecond 1\nsecond 2\n");
    for destination in ["profile.json", "again.json"] {
        let mut arguments = base.to_vec();
        arguments.extend(["--profile", destination]);
        assert_eq!(stdout(fixture.run(&arguments)), normal);
        assert_eq!(stdout(fixture.run(&base)), normal);
        let report = fixture.read(destination);
        assert!(report.contains(r#""kind":"function","source":"#));
        assert!(report.contains(r#""caller":{"file":"game.ecs""#));
        assert!(report.contains(r#""declaration":"show"},"call_site":"#));
        let warmup = report.split_once("\"warmup\":").unwrap().1;
        let counts = warmup.split_once(",\"series\":").unwrap().0;
        assert!(counts.contains("\"candidate_rows\":1"), "{counts}");
        assert!(counts.contains("\"yielded_rows\":1"), "{counts}");
        assert!(counts.contains("\"published_events\":2"), "{counts}");
        assert!(counts.contains("\"event_deliveries\":4"), "{counts}");
    }
    for destination in ["explain.json", "explained-again.json"] {
        stdout(fixture.run(&[
            "build",
            "game.ecs",
            "-O3",
            "--explain",
            destination,
            "-o",
            "game",
        ]));
        let explain = fixture.read(destination);
        assert!(explain.contains("\"declaration\":\"Scan\""), "{explain}");
        assert!(explain.contains("\"parallel\":["), "{explain}");
    }
    stdout(fixture.run(&["build", "game.ecs", "--emit=llvm-ir", "-o", "game.ll"]));
    assert!(!fixture.read("game.ll").contains("recs_profile_"));
    assert_eq!(
        fixture
            .run(&["build", "game.ecs", "--profile", "wrong.json"])
            .status
            .code(),
        Some(2)
    );
    assert!(
        !fixture
            .run(&["run", "game.ecs", "--ticks", "1", "--profile", "game.ecs",])
            .status
            .success()
    );
}

#[test]
fn profiles_name_library_systems() {
    let path = std::env::temp_dir().join(format!("recs-profile-names-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(
        fixture.0.join("game.ecs"),
        r#"use engine;
ball { Transform3d {} }
"#,
    )
    .unwrap();
    let run = ["run", "game.ecs", "--ticks", "3", "--profile", "profile.json"];
    stdout(fixture.run(&run));
    let report = fixture.read("profile.json");
    assert!(report.contains(r#""declaration":"__engine_billboards""#), "{report}");
}

#[test]
fn profiles_dense_and_sparse_scans() {
    use std::fmt::Write;

    let path = std::env::temp_dir().join(format!("recs-profile-scans-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);

    let mut scene = r#"
struct Number(value: f64)
struct Delta(value: f64)
prefab Row { Number: {5.0} Delta: {1.0} }
system Increment { for n: Number { n.value += 1.0; } }
system Inspect after Increment { for n: Number, d: Delta { d.value = n.value; } }
system Report in Shutdown {
    mut sum: f64 = 0.0;
    for d: Delta { sum += d.value; }
    println(sum);
}
"#
    .to_owned();
    for row in 0..64 {
        writeln!(scene, "row{row}: Row {{}}").unwrap();
    }
    fs::write(fixture.0.join("dense.ecs"), scene).unwrap();
    let run = fixture.run(&[
        "run",
        "dense.ecs",
        "-O3",
        "--ticks",
        "2",
        "--profile",
        "dense.json",
    ]);
    assert_eq!(stdout(run), b"448\n");
    let report = fixture.read("dense.json");
    let warmup = report.split_once("\"warmup\":").unwrap().1;
    let counts = warmup.split_once(",\"series\":").unwrap().0;
    assert!(counts.contains("\"candidate_rows\":256"), "{counts}");
    assert!(counts.contains("\"yielded_rows\":256"), "{counts}");

    let mut scene = r#"
struct Number(value: u32 = 0)
prefab Row { Number: {} }
mut sum: u32 = 0;
system Scan { for n: changed Number { sum += n.value; } }
system Touch after Scan { if let n = row0[Number] { n.value += 1; } }
system Report in Shutdown { println(sum); }
"#
    .to_owned();
    for row in 0..64 {
        writeln!(scene, "row{row}: Row {{}}").unwrap();
    }
    fs::write(fixture.0.join("sparse.ecs"), scene).unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "sparse.ecs",
            "-O3",
            "--ticks",
            "2",
            "--profile",
            "sparse.json",
        ])),
        b"1\n"
    );
    let report = fixture.read("sparse.json");
    let warmup = report.split_once("\"warmup\":").unwrap().1;
    let counts = warmup.split_once(",\"series\":").unwrap().0;
    assert!(counts.contains("\"candidate_rows\":65"), "{counts}");
    assert!(counts.contains("\"yielded_rows\":65"), "{counts}");
    assert!(counts.contains("\"published_row_changes\":2"), "{counts}");
}

#[test]
fn persistent_contacts_survive_sleep_and_row_changes_until_separation() {
    let path = std::env::temp_dir().join(format!("recs-contacts-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
tag Charge()
sensor { RigidBody: {kind: BodyType.Static, position: {10,0,0}} Collider: {half: {1,1,1}, sensor: true} }
probe { RigidBody: {kind: BodyType.Kinematic, position: {9.9,0,0}} Collider: sphere(0.5) }
ground { RigidBody: {kind: BodyType.Static, position: {0,-0.5,0}} Collider: {half: {5,0.5,5}} }
ball { Charge RigidBody: {position: {0,0.499,0}} Collider: sphere(0.5) }
mut step: u32 = 0;
mut stays: u32 = 0;
system Drive in Physics before StepPhysics {
    step += 1;
    if step == 2 { if let b = probe[RigidBody] { b.position.x = 10.1; } }
    if step == 5 { despawn sensor; }
    if step == 90 { if let b = ball[RigidBody] { b.velocity.y = -5; } }
    if step == 100 { if let b = ball[RigidBody] { b.position.y = 3; } }
    if step == 110 { if let b = ball[RigidBody] { b.position.y = 0.499; } }
    if step == 120 { despawn ball; }
}
on CollisionStarted(hit) as AllStarts in Physics after SyncPhysics { println("all {step}"); }
on CollisionStarted(charge: Charge, other: RigidBody) as Start in Physics after AllStarts {
    if charge == ball && other == ground { println("start {step}"); }
}
on CollisionStayed(hit, charge: Charge, other: RigidBody) as Stay in Physics after Start {
    stays += 1;
    if hit.speed > 3 { println("fast {step}"); }
    if step >= 70 && step < 90 { println("asleep"); }
}
on CollisionEnded(hit) as EndContact in Physics after Stay { println("end {step}"); }
system Report in Shutdown { println("stays {stays}"); }
"#,
    )
    .unwrap();
    let output = stdout(fixture.run(&[
        "run",
        "game/main.ecs",
        "--ticks",
        "120",
        "--tick-period",
        "16666667ns",
    ]));
    assert_eq!(
        output,
        b"all 1\nall 1\nstart 1\nend 5\nfast 90\nend 100\nall 110\nstart 110\nend 120\nstays 78\n"
    );
}

#[test]
fn pyramid_inlines_math_in_linked_code() {
    let path = std::env::temp_dir().join(format!("recs-inlining-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/pyramid/main.ecs");
    for level in ["-O0", "-O1", "-O3"] {
        stdout(fixture.run(&[
            "build",
            source,
            level,
            "--explain",
            "plan.json",
            "-o",
            "game",
        ]));
        let report = fixture.read("plan.json");
        let (plan, machine) = report.split_once(r#","machine":["#).unwrap();
        if std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            assert!(!plan.ends_with(r#""partitions":1"#), "{level}");
        }
        let pair = plan
            .split_once(r#""declaration":"phySweep"},"symbol":""#)
            .unwrap()
            .1
            .split('}')
            .next()
            .unwrap();
        assert!(pair.contains(r#""parallel_claims":0"#), "{pair}");
        // LLVM can inline phySolve into phyRun, its only caller. Inspect the
        // surviving solver code.
        let code = machine.split_once("],\"llvm\"").unwrap().0;
        assert!(
            ["phySolve", "phyRun"].iter().any(|name| {
                let key = format!(r#""declaration":"{name}"}},"symbol":""#);
                let symbol = plan.split_once(&key).unwrap().1.split('"').next().unwrap();
                code.contains(&format!(r#""symbol":"{symbol}""#))
            }),
            "{level}"
        );
        for entry in code.split("},{") {
            assert!(
                entry.contains(r#""decoded":true,"direct_inline_calls":0,"#),
                "{level} {entry}"
            );
        }
    }
}

#[test]
fn independent_rows_cover_vector_tails_and_join_before_publication() {
    let path = std::env::temp_dir().join(format!("recs-rows-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(
        fixture.0.join("rows.ecs"),
        r#"
struct Number(value: f64)
struct Delta(value: f64)
prefab Row { Number: {5.0} Delta: {1.0} }
for i in 0..65539 { Row {} }
system Increment { for n: Number { n.value += 1.0; } }
system Inspect after Increment { for n: Number, d: Delta { d.value = n.value; } }
system Scale after Inspect { for d: Delta { d.value *= 2.0; } }
system Report in Shutdown {
    mut sum: f64 = 0.0;
    for d: Delta { sum += d.value; }
    println(sum);
}
"#,
    )
    .unwrap();
    stdout(fixture.run(&[
        "build",
        "rows.ecs",
        "-O3",
        "--explain",
        "plan.json",
        "-o",
        "game",
    ]));
    let plan = fixture.read("plan.json");
    assert_eq!(
        plan.matches(r#""reason":"independent row ranges""#).count(),
        3
    );
    assert!(plan.contains(r#""symbol":"recs_rows_"#));
    assert!(
        plan.split(r#""packed_fp_arithmetic":"#)
            .skip(1)
            .any(|s| !s.starts_with('0'))
    );
    let result = Command::new(fixture.0.join("game"))
        .args(["--ticks", "12"])
        .output()
        .unwrap();
    assert_eq!(stdout(result), b"2228326\n");
}

#[test]
fn buffer_range_and_pair_proofs_preserve_faults() {
    let path = std::env::temp_dir().join(format!("recs-ranges-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    for (body, expected) in [
        ("exchange(&mut xs[0], &mut xs[1]);", ""),
        ("exchange(&mut xs[i], &mut xs[j]);", ""),
        ("exchange(&mut xs[i], &mut xs[i]);", "N105"),
        ("exchange(&mut xs[1], &mut xs[1]);", "E320"),
        ("let end = xs.checked_end(3);", "N111"),
        ("xs[i].x = shrink_rhs();", "N111"),
        (
            "let end = xs.checked_end(2); shrink(); while k < end { xs[k].x += 1; k += 1; }",
            "N111",
        ),
        (
            "let end = xs.checked_end(2); xs.truncate(1); while k < end { xs[k].x += 1; k += 1; }",
            "N111",
        ),
        (
            "let end = xs.checked_end(2); while k < end { k += 2; xs[k].x += 1; }",
            "N111",
        ),
        (
            "let end = xs.checked_end(2); while k < end { xs[k].x += 1; k += 1; }",
            "",
        ),
    ] {
        let scene = r#"
struct X(x: u32)
mut xs: Buffer<X> = [];
fn shrink() { xs.clear(); }
fn shrink_rhs() -> u32 { xs.clear(); return 4; }
inline fn exchange(a: &mut X, b: &mut X) { a.x += 1; b.x += 1; }
system Test {
    xs.push(X {1});
    xs.push(X {2});
    let i = xs.count - 2;
    let j = xs.count - 1;
    mut k: u32 = 0;
    BODY
    println("{xs[0].x} {xs[1].x}");
}
"#
        .replace("BODY", body);
        fs::write(fixture.0.join("buffer.ecs"), scene).unwrap();
        let result = fixture.run(&["run", "buffer.ecs", "-O3", "--ticks", "1"]);
        if expected.is_empty() {
            assert_eq!(stdout(result), b"2 3\n");
        } else {
            let error = String::from_utf8_lossy(&result.stderr);
            assert!(
                !result.status.success() && error.contains(expected),
                "{body} {error}"
            );
        }
    }
}

#[test]
fn sliding_box_refreshes_corner_offsets_and_depth() {
    let path = std::env::temp_dir().join(format!("recs-slide-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fs::write(fixture.0.join("game/main.ecs"), r#"
use "../libs/physique/physique.ecs";
floorBody { RigidBody: {kind: BodyType.Static, position: {0,-0.5,0}} Collider: {half: {5,0.5,5}, sensor: true} }
slider { RigidBody: {kind: BodyType.Kinematic, position: {0,0.499,0}, velocity: {0.5,-0.25,0}} Collider: {half: {0.5,0.5,0.5}} }
mut frames: u32 = 0;
system CheckContacts in Physics after PublishPhysics {
    let m = phyManifolds[0];
    let dt = frames as f32 * time.step.seconds() as f32;
    if m.count == 4 && abs(m.points[0].depth - (0.001 + dt * 0.25)) < 0.00001
        && abs(m.points[0].p.x - (-0.5 + dt * 0.5)) < 0.00001 { println("ok"); }
    frames += 1;
}
"#).unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "--ticks",
            "3",
            "--tick-period",
            "16666667ns",
            "--profile",
            "profile.json"
        ])),
        b"ok\nok\nok\n"
    );
    assert!(
        fixture
            .read("profile.json")
            .contains(r#""declaration":"phyRefreshFace""#)
    );
}

#[test]
fn pivoting_box_reclips_before_the_opposite_corners_sink() {
    let path = std::env::temp_dir().join(format!("recs-pivot-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
floorBody : PhysicsBox(at: {0,-0.5,0}, size: {240,1,240}, kind: BodyType.Static) {}
box { RigidBody: {position: {0,2,0}, rotation: rotation_euler(0,0,0.3)}
      Collider: {half: {0.52,0.5,0.575}} }
mut tick: u32 = 0;
system Check in Physics after SyncPhysics {
    tick += 1;
    if let b = box[RigidBody] {
        if tick >= 70 && tick < 180 && b.position.y < 0.48 { println("sank"); }
        if tick == 180 {
            if abs(b.position.y-0.5) < 0.002 && length(b.angular) == 0 { println("rest"); }
            despawn floorBody;
        }
        if tick == 190 && b.position.y < 0.4 { println("fell"); }
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "--ticks",
            "190",
            "--tick-period",
            "16666667ns"
        ])),
        b"rest\nfell\n"
    );
}

fn physics_fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("recs-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fixture
}

#[test]
fn overflow_colors_reuse_the_same_destination_row() {
    let fixture = physics_fixture("overflow-colors");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
hub { RigidBody: {velocity: {0,0,0.2}, gravity_scale: 0} Collider: {half: {40,0.5,0.5}} }
for i in 0..70 {
    PhysicsBox(at: {i as f32 - 35, -1, 0}, size: {0.5,1,1}, kind: BodyType.Static) {}
}
system Check in Physics after SyncPhysics {
    println("{phyConstraints} {phyColors.count} {phyRows.count} {phyBatches.count}");
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "3",
            "--tick-period",
            "16666667ns",
        ])),
        b"70 70 70 70\n".repeat(3)
    );
}

#[test]
fn candidate_survives_tight_separation_and_recycled_rows() {
    let fixture = physics_fixture("candidate");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
prefab Probe {
    RigidBody: {kind: BodyType.Kinematic, position: {0.99,0,0}}
    Collider: sphere(0.5)
}
probe: Probe {}
sensor { RigidBody: {kind: BodyType.Static} Collider: {half: {0.5,0.5,0.5}, sensor: true} }
mut step: u32 = 0;
system Drive in Physics before StepPhysics {
    step += 1;
    if step == 2 { if let b = probe[RigidBody] { b.position.x = 1.01; } }
    if step == 3 { if let b = probe[RigidBody] { b.position.x = 0.99; } }
    if step == 4 { despawn probe; spawn Probe {}; }
}
system Inspect in Physics after SyncPhysics {
    if phyManifolds.count != 1 || phyUnused.count != 0 { println("bad slot"); }
    if (step == 2 || step == 3) && phyUpdates.count != 0 { println("unexpected search"); }
}
on CollisionStarted(hit) as Start in Physics after Inspect { println("start {step}"); }
on CollisionStayed(hit) as Stay in Physics after Start { println("stay {step}"); }
on CollisionEnded(hit) as EndContact in Physics after Stay { println("end {step}"); }
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "5",
            "--tick-period",
            "16666667ns",
        ])),
        b"start 1\nend 2\nstart 3\nstart 4\nend 4\nstay 5\n"
    );
}

#[test]
fn off_center_load_uses_compressive_support_until_removal() {
    let fixture = physics_fixture("corner-load");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
base : PhysicsBox(at: {0,-0.5,0}, size: {2,1,2}, kind: BodyType.Static) {}
plate : PhysicsBox(at: {0,0.5,0}, size: {2,1,2}) {}
weight : PhysicsBox(at: {0.75,1.625,0.75}, size: {0.25,1.25,0.25}, mass: 10) {}
other : PhysicsBox(at: {5,-0.5,0}, size: {1,1,1}, kind: BodyType.Static) {}
independent : PhysicsBox(at: {5,0.5,0}, size: {1,1,1}) {}
mut step: u32 = 0;
system Check in Physics after SyncPhysics {
    step += 1;
    if step == 1 {
        println("rest {phyAwake.count}");
        despawn base;
    }
    if step == 2 {
        if let a = plate[RigidBody] {
            if let b = weight[RigidBody] {
                if a.velocity.y < -0.15 && b.velocity.y < -0.15 { println("fall {phyAwake.count}"); }
            }
        }
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "--ticks",
            "2",
            "--tick-period",
            "16666667ns"
        ])),
        b"rest 0\nfall 2\n"
    );
}

#[test]
fn picking_shares_physics_leaves_and_tracks_removals() {
    let fixture = physics_fixture("test-picking");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
use "../libs/picking/picking.ecs";
ball : PhysicsBall(at: {0,0,-6}, radius: 1, kind: BodyType.Static) { Pickable }
nearBox : Cube { Pickable position: {0,0,-2} RenderLayers: {2} }
for i in 0..30 { Cube { Pickable position: {i as f32 + 3,0,-2} } }
mut frame: u32 = 0;
system Check {
    frame += 1;
    let h = raycast(Vec3 {},Vec3 {0,0,-2},20);
    let far = raycastLayers(Vec3 {},Vec3 {0,0,-1},0,20,1);
    println("{frame} {pickLeaves.count} {phyLeaves.count} {h.target == nearBox} {h.distance} {far.target == ball} {far.distance} {h.normal.z}");
    if frame == 1 { nearBox.remove(Pickable); }
    if frame == 2 { nearBox.add(Pickable); }
    if frame == 3 {
        if let t = nearBox[Transform3d] { t.position.x = 9; }
        ball.remove(RigidBody);
    }
    if frame == 4 { despawn ball; }
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "5",
            "--tick-period",
            "17ms",
        ])),
        b"1 32 0 true 1.5 true 5 1\n2 30 1 false 5 true 5 1\n3 31 1 true 1.5 true 5 1\n4 32 0 false 5 true 5 1\n5 31 0 false 20 false 20 0\n"
    );
}

#[test]
fn picking_viewport_click_drag_and_focus_loss() {
    let fixture = physics_fixture("pointertest-picking");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/picking/picking.ecs";
targetBox : Cube {
    Pickable
    position: {0,0,-5}
    on PointerClick(e) { println("clicked {e.distance}"); }
}
mut entered: u32 = 0;
mut left: u32 = 0;
mut downs: u32 = 0;
mut ups: u32 = 0;
mut starts: u32 = 0;
mut drags: u32 = 0;
mut ends: u32 = 0;
mut cancels: u32 = 0;
on PointerEnter(e) { entered += 1; }
on PointerLeave(e) { left += 1; }
on PointerDown(e) { downs += 1; }
on PointerUp(e) { ups += 1; }
on PointerDragStart(e) { starts += 1; }
on PointerDrag(e) { drags += 1; }
on PointerDragEnd(e) { ends += 1; }
on PointerCancel(e) { cancels += 1; }
system Check in Picking after IndexPicks {
    let center = Vec2 {600,200};
    let size = WindowSize {400,200,800,400};
    let view = View {x: 0.5,width: 0.5};
    let h = pointerRay(center,size,view,Transform3d {},Camera3d {});
    let miss = pointerRay(Vec2 {100,200},size,view,Transform3d {},Camera3d {});
    mut s = PointerState {RayHit {noPick,0},noPick,RayHit {noPick,0},noPick};
    pointerStep(noPick,noPick,h,center,false,true,1,true,&mut s);
    pointerStep(noPick,noPick,h,center,false,true,1,false,&mut s);
    pointerStep(noPick,noPick,miss,Vec2 {},true,true,0,true,&mut s);
    pointerStep(noPick,noPick,h,center,false,true,1,false,&mut s);
    pointerStep(noPick,noPick,miss,center,false,false,0,false,&mut s);
}
system Report in Shutdown {
    println("{entered} {left} {downs} {ups} {starts} {drags} {ends} {cancels}");
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "1",
            "--tick-period",
            "17ms",
        ])),
        b"clicked 4.5\n2 2 3 2 1 1 1 1\n"
    );
}

#[test]
fn picking_tracks_fast_interpolated_bodies_outside_simulation_bounds() {
    let fixture = physics_fixture("interpolated-picking");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/picking/picking.ecs";
use "../libs/physique/physique.ecs";
ball : PhysicsBall(at: {0,0,-6}, radius: 0.25, velocity: {120,0,0}) {
    Pickable
    gravity_scale: 0
}
// Force traversal through a branch. A lone root bypasses the slab test.
for i in 0..15 {
    PhysicsBox(at: {i as f32 * 3,30,-6},size: {1,1,1},kind: BodyType.Static) {}
}
system Check {
    if let t = ball[Transform3d] {
        let h = raycast(Vec3 {t.position.x,0,0},Vec3 {0,0,-1},10);
        println("{h.target == ball} {h.distance}");
    }
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "6",
            "--tick-period",
            "17ms",
        ])),
        b"true 5.75\n".repeat(6)
    );
}

#[test]
fn prefab_pointer_handlers_restore_each_instances_paint() {
    let fixture = physics_fixture("prefab-paint");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/picking/picking.ecs";
prefab Brick(at: Vec3, paint: Color = #110000) : Cube {
    Pickable
    position: at
    color: paint
    on PointerClick(e) { println("{self} {e.target}"); }
    on PointerEnter(e) {
        if let color = e.target[Color] { color = Color {255,255,255}; }
    }
    on PointerLeave(e) {
        if let color = e.target[Color] { color = paint; }
    }
}
first : Brick(at: {}) {}
mut second: entity = noPick;
mut frame: u32 = 0;
system Create in Startup {
    let tint = Color {34,0,0};
    second = spawn Brick(at: {1,0,0}, paint: tint) {};
}
system Check in Picking {
    if frame == 0 {
        emit PointerClick(first,noPick,noPick,Vec2 {},1,Vec3 {},Vec3 {},0);
        emit PointerEnter(first,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0);
        emit PointerEnter(second,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0);
    } else {
        if let a = first[Color] { println("{a.r}"); }
        if let b = second[Color] { println("{b.r}"); }
        emit PointerLeave(second,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0);
        emit PointerLeave(first,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0);
    }
    frame += 1;
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "3",
            "--tick-period",
            "17ms",
        ])),
        b"4294967296 4294967296\n255\n255\n17\n34\n"
    );
}

#[test]
fn row_kernels_defer_render_changes() {
    let path = std::env::temp_dir().join(format!("recs-row-kernels-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(
        fixture.0.join("main.ecs"),
        r#"
use engine;
struct Spin(rate: f32)
struct Drift(rate: f32)
struct Expiring(ticks: u32)
prefab Mover(x: f32) { Transform3d: {position: {x, 0, 0}} Spin: {1} }
prefab Slider { Transform3d: {} Drift: {2} }
window : Window { title: "kernels" }
for i in 0..600 { Mover(x: 0) { Cube {} } Slider {} }
expiring { Expiring: {1} }
system Turn { for t: Transform3d, s: Spin, !Drift { if s.rate > 0 { t.position.x += s.rate; } } }
system Slide { for t: Transform3d, d: Drift, !Spin { t.position.y += d.rate; } }
system Expire { for id: entity, Expiring { despawn id; } }
system Show in Shutdown {
    mut sum: f32 = 0;
    for t: Transform3d { sum += t.position.x + t.position.y; }
    println(sum);
}
"#,
    )
    .unwrap();
    let ir = fixture.run(&[
        "build",
        "main.ecs",
        "-O0",
        "--emit=llvm-ir",
        "-o",
        "main.ll",
    ]);
    assert!(
        ir.status.success(),
        "{}",
        String::from_utf8_lossy(&ir.stderr)
    );
    let ir = fixture.read("main.ll");
    assert!(ir.contains("@recs_rows_"));
    for level in ["-O0", "-O3"] {
        assert_eq!(
            stdout(fixture.run(&["run", "main.ecs", level, "--ticks", "3"])),
            b"5400\n"
        );
    }
}

#[test]
fn builds_are_reproducible_and_keep_no_cache() {
    let path = std::env::temp_dir().join(format!("recs-rebuild-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    // Mono 16-bit PCM at 48 kHz.
    let clip = |sample: i16| {
        let mut wav = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(48_000u32.to_le_bytes());
        wav.extend(96_000u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0data\x08\0\0\0");
        wav.extend([sample; 4].iter().flat_map(|s| s.to_le_bytes()));
        fs::write(fixture.0.join("tone.wav"), wav).unwrap();
    };
    fs::write(
        fixture.0.join("game.ecs"),
        "use engine;\nsystem Start in Startup { emit PlaySound(\"tone.wav\"); }\n",
    )
    .unwrap();
    let build = || {
        stdout(fixture.run(&["build", "game.ecs", "-o", "game"]));
        fs::read(fixture.0.join("game")).unwrap()
    };
    clip(1);
    let first = build();
    assert!(first == build());
    clip(2);
    assert!(first != build());
    stdout(fixture.run(&["run", "game.ecs", "--ticks", "1"]));
    assert!(!fixture.0.join("cache").exists());
}

/// The smallest character the checker accepts: one triangle per level of detail.
fn tiny_character() -> Vec<u8> {
    let mut words = vec![0u32; 396];
    words[0] = u32::from_le_bytes(*b"RCHR");
    // Version, atlas side, mip levels, vertices, indices, texture bytes.
    words[1..7].copy_from_slice(&[6, 4, 1, 12, 12, 16]);
    words[12..15].fill(1f32.to_bits());
    words[288] = 27f32.to_bits();
    words[289] = 1f32.to_bits();
    words[292..368].fill(0.1f32.to_bits());
    for level in 0..4 {
        let first = 3 * level as u32;
        words[376 + 4 * level..380 + 4 * level].copy_from_slice(&[first, first, 3, 0]);
        words[392 + level] = 3;
    }
    let mut bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    // Skin with a contour, bound to the first bone.
    let mut vertex = [0u8; 28];
    vertex[6] = 4;
    vertex[20] = 255;
    bytes.extend(vertex.repeat(12));
    bytes.extend([0u32, 1, 2].repeat(4).iter().flat_map(|i| i.to_le_bytes()));
    bytes.extend([0; 16]);
    bytes
}

#[test]
fn avatars_build_at_every_optimization_level() {
    let path = std::env::temp_dir().join(format!("recs-avatar-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(fixture.0.join("hero.rchar"), tiny_character()).unwrap();
    fs::write(
        fixture.0.join("game.ecs"),
        "use engine;\nwindow : Window { size: {64, 64} (View, camera) }\ncamera : Camera3d { position: {0, 1, 3} }\n\
         sun : DirectionalLight { shadows: true }\nhero : Spatial { Avatar: {\"hero.rchar\"} }\n",
    )
    .unwrap();
    std::thread::scope(|scope| {
        for level in ["-O0", "-O1", "-O3"] {
            let fixture = &fixture;
            scope.spawn(move || {
                let output = format!("game{level}");
                stdout(fixture.run(&["build", "game.ecs", level, "-o", &output]));
            });
        }
    });
}
