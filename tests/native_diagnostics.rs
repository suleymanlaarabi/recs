#![cfg(all(feature = "native", target_os = "linux"))]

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
system Scan {
    for number: Number { println("{number.value}"); break; }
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
        assert!(explain.contains("\"decision\":\"separate\""), "{explain}");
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
fn profiles_fused_and_sparse_scans() {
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
    fs::write(fixture.0.join("fused.ecs"), scene).unwrap();
    let run = fixture.run(&[
        "run",
        "fused.ecs",
        "-O3",
        "--ticks",
        "2",
        "--profile",
        "fused.json",
    ]);
    assert_eq!(stdout(run), b"448\n");
    let fused = fixture.read("fused.json");
    let kernel = fused.split_once("\"kernel\":\"recs_fused_").unwrap().1;
    let counts = kernel.split_once("\"counts\":").unwrap().1;
    let counts = counts.split_once('}').unwrap().0;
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
        concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use physique;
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
        "70",
        "--tick-period",
        "16ms",
    ]));
    assert_eq!(
        output,
        b"all 1\nall 1\nstart 1\nend 5\nfast 90\nend 100\nall 110\nstart 110\nend 120\nstays 78\n"
    );
}
