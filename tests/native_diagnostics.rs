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
