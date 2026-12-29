//! Web programs behave like Linux ones. Needs Emscripten and Node.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new(name: &str, source: &str) -> Self {
        let path = std::env::temp_dir().join(format!("recs-web-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("game.ecs"), source).unwrap();
        Self(path)
    }

    fn build(&self, arguments: &[&str]) -> Output {
        run(Command::new(env!("CARGO_BIN_EXE_recs"))
            .args(["build", "game.ecs"])
            .args(arguments), &self.0)
    }
}

fn run(command: &mut Command, path: &Path) -> Output {
    command.current_dir(path).output().unwrap()
}

fn matches_linux(name: &str, source: &str, code: i32, expected: &str) {
    let fixture = Fixture::new(name, source);
    let arguments = ["--ticks", "4", "--tick-period", "4ms"];
    for opt in ["-O1", "-O3"] {
        for flags in [&[opt, "-o", "game"][..], &[opt, "--target=web", "-o", "game.js"]] {
            let built = fixture.build(flags);
            assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        }
        let linux = run(Command::new(fixture.0.join("game")).args(arguments), &fixture.0);
        let web = run(Command::new("node").arg("game.js").args(arguments), &fixture.0);
        assert_eq!(web, linux, "{opt}");
        assert_eq!(web.status.code(), Some(code));
        let text = [web.stdout, web.stderr].concat();
        let text = String::from_utf8(text).unwrap();
        assert!(text.contains(expected), "{opt}: {text}");
    }
}

#[test]
fn simulation_text_and_simd_match_linux() {
    matches_linux(
        "simulation",
        r#"
struct Number(value: u32, weight: f32 = 0.1)
first { Number: {5} }
second { Number: {7, 2.5} }
mut lanes: Buffer<f32x8> = [];
mut total: u32 = 0;
system Fill in Startup {
    mut i: u32 = 0;
    while i < 256 { lanes.push(f32x8(i as f32)); i += 1; total += 1; }
    parallel for k in 0..256 { lanes[k] = fma(lanes[k], f32x8(3), f32x8(1)); }
}
system Grow every 8ms { for n: Number { n.value *= 3; n.weight = sqrt(n.weight); } }
system Show after Grow {
    for n: Number { println("{n.value} {n.weight}"); }
}
system End in Shutdown {
    let last = lanes[255];
    println("{total} lanes {last[7]}");
}
"#,
        0,
        "256 lanes 766",
    );
}

#[test]
fn runtime_errors_match_linux() {
    matches_linux(
        "error",
        "mut idx: u32 = 4;\nsystem Trap in Startup { let v = f32x4(1, 2, 3, 4); println(v[idx]); }\n",
        1,
        "error[N111]",
    );
}

#[test]
fn the_host_loop_waits_without_blocking_the_page() {
    let fixture = Fixture::new(
        "wait",
        "mut n: u32 = 0;\nsystem Beat every 50ms { n += 1; println(\"beat {n}\"); }\n",
    );
    assert!(fixture.build(&["-O1", "--target=web", "-o", "game.js"]).status.success());
    // The timer only fires if the program gives control back.
    let script = "setTimeout(() => process.exit(7), 1000); require('./game.js')";
    let output = run(Command::new("node").args(["-e", script]), &fixture.0);
    assert_eq!(output.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&output.stdout).contains("beat 3\n"));
}

#[test]
fn a_scene_builds_into_one_page() {
    let fixture = Fixture::new("scene", include_str!("../../examples/cube-demo.ecs"));
    for opt in ["-O1", "-O3"] {
        let built = fixture.build(&[opt, "--target=web"]);
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let page = fs::read_to_string(fixture.0.join("game.html")).unwrap();
        assert!(page.contains("<canvas id=canvas"));
        fs::remove_file(fixture.0.join("game.html")).unwrap();
        // Everything is inside the page.
        let files = fs::read_dir(&fixture.0).unwrap().count();
        assert_eq!(files, 1);
    }
}

#[test]
fn services_without_a_web_runtime_are_rejected() {
    let fixture = Fixture::new("engine", include_str!("../../examples/dodge.ecs"));
    let output = fixture.build(&["--target=web"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("N029"), "{error}");
}
