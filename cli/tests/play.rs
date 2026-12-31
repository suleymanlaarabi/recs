#![cfg(target_os = "linux")]
//! Scenarios, surfaces, diagnostics as data and the control of a running game.
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GAME: &str = r#"
use engine;
struct Body(speed: f32 = 1)
private struct Hidden(left: f32 = 1)
private tag Secret()
resource Var(presses: u32 = 0)
mesh_a : Cube { position: {0, 0, 0} Body: {} Hidden Secret }
screen : Window {
    size: {320, 200} clear: #ff0000
    camera : Camera3d { position: {0, 0, 5} }
}
system Press { if key_pressed(Key.Space) { Var.presses += 1; } }
"#;

fn fixture(name: &str, game: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("recs-play-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    fs::write(path.join("game.ecs"), game).unwrap();
    Fixture(path)
}

fn recs(folder: &Fixture, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recs"))
        .current_dir(&folder.0)
        .args(args)
        .output()
        .unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_scenario_passes_fails_or_proves_nothing() {
    let folder = fixture("scenario", GAME);
    let play = |code: &str| {
        fs::write(folder.0.join("t.play"), code).unwrap();
        recs(&folder, &["play", "game.ecs", "t.play"])
    };
    let good = play(
        "scenario \"s\"\ngiven Var.presses = 4;\ninput 3:Space\nat 6 expect Var.presses == 5\nend 8\n",
    );
    assert!(good.status.success(), "{}", text(&good));
    let bad = play("scenario \"s\"\nat 6 expect Var.presses == 5\nend 8\n");
    assert_eq!(bad.status.code(), Some(1), "{}", text(&bad));
    // It would pass without the player.
    let idle = play("scenario \"s\"\ninput 3:Space\nat 6 expect Var.presses < 5\nend 8\n");
    assert_eq!(idle.status.code(), Some(1), "{}", text(&idle));
    let wrong = play("scenario \"s\"\nat 6 expect pressed == 5\nend 8\n");
    assert!(
        !wrong.status.success() && text(&wrong).contains("pressed"),
        "{}",
        text(&wrong)
    );
    // Together, each keeps its own preparation, checks and answer.
    for (name, code) in [
        (
            "four",
            "scenario \"s\"\ngiven Var.presses = 4;\nat 6 expect Var.presses == 4\n",
        ),
        ("stale", "scenario \"s\"\nat 6 expect pressed == 5\n"),
        (
            "nine",
            "scenario \"s\"\ngiven Var.presses = 9;\ninput 3:Space\nat 6 expect Var.presses == 10\nat 7 image \"red\"\n",
        ),
        ("false", "scenario \"s\"\nat 6 expect Var.presses == 1\n"),
    ] {
        fs::write(folder.0.join(format!("{name}.play")), code).unwrap();
    }
    let output = recs(
        &folder,
        &[
            "play",
            "game.ecs",
            "four.play",
            "stale.play",
            "nine.play",
            "false.play",
            "--json",
            "--images",
            ".",
        ],
    );
    let reports: Vec<serde_json::Value> = text(&output)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let report = |name: &str| {
        reports
            .iter()
            .find(|report| report["file"] == format!("{name}.play"))
            .unwrap_or_else(|| panic!("{}", text(&output)))
    };
    assert!(
        report("four")["ok"] == true && report("nine")["ok"] == true,
        "{reports:?}"
    );
    assert_eq!(report("stale")["errors"][0]["at"]["line"], 2, "{reports:?}");
    assert_eq!(
        report("false")["expectations"][0]["value"],
        "0",
        "{reports:?}"
    );
    assert!(folder.0.join("2-0.png").is_file(), "{reports:?}");
}

#[test]
fn surfaces_and_errors_are_data() {
    let folder = fixture(
        "data",
        &format!("{GAME}\nmesh_b : Cube {{ position: {{0.5, 0, 0}} color: #00ff00 }}\n"),
    );
    let output = recs(&folder, &["surfaces", "game.ecs", "--json"]);
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", text(&output)));
    assert_eq!(report["solids"], 2);
    assert!(
        !report["visible"].as_array().unwrap().is_empty(),
        "{report}"
    );

    fs::write(
        folder.0.join("bad.ecs"),
        "resource Var(n: u32 = 0)\nsystem S { m = 1; }\n",
    )
    .unwrap();
    let output = recs(&folder, &["check", "bad.ecs", "--json"]);
    assert!(!output.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", text(&output)));
    let shown = report.to_string();
    assert!(
        shown.contains("\"line\":2") && shown.contains("`m`"),
        "{shown}"
    );

    // The game goes before a library, which keeps its own. Generic declarations,
    // a resource, the time scale and the pairs of one source.
    fs::create_dir(folder.0.join("libs")).unwrap();
    fs::write(
        folder.0.join("libs/place.ecs"),
        "struct Room(size: f32 = 1, left: f32 = size)\nstruct Sum<K>(now: f32 = 0)\nsystem Fill<K> for (s: Sum<K>) { s.now += 1; }\nfn twice(r: &Room) -> f32 { return r.left * 2; }\n",
    )
    .unwrap();
    fs::write(
        folder.0.join("recs.toml"),
        "[game]\nid = \"t.t\"\n[dependencies]\nplace = \"libs/place.ecs\"\n",
    )
    .unwrap();
    fs::write(
        folder.0.join("names.ecs"),
        "use place;
tag Room()
tag Heat()
tag Run()
resource Match(score: u32 = 5)
relation Needs(count: u32 = 1)
resource Var(ticks: u32 = 0, beats: u32 = 0)
hall { Room place.Room: {4} Sum<Heat> }
nail {}
wood {}
desk { (Needs, nail): {3} (Needs, wood): {2} }
lamp { (Needs, wood): {9} }
system Beat every 100ms { Var.beats += 1; }
system Play after Beat {
    Var.ticks += 1;
    if Var.ticks == 1 { spawn { Run }; Match.score = 9; }
    if Var.ticks == 10 { time.scale = 0; }
    if Var.ticks == 20 { Match.reset(); for id: entity, Run { id.despawn(); } time.scale = 1; }
}
system End in Shutdown {
    mut need: u32 = 0;
    for n: (Needs, as kind) from desk { need += n.count; }
    mut size: f32 = 0;
    for r: place.Room { size += twice(&r); }
    println(\"{Match.score} {count for Run} {Var.beats} {need} {size} {hall[Sum<Heat>].now ?? 0} {desk[(Needs, nail)].count ?? 0u32} {lamp.has((Needs, nail))}\");
}
",
    )
    .unwrap();
    let output = recs(
        &folder,
        &["run", "names.ecs", "--ticks", "30", "--tick-period", "50ms"],
    );
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        text(&output).contains("5 0 10 5 8 30 3 false"),
        "{}",
        text(&output)
    );
}

#[test]
fn a_running_game_obeys_and_names_what_is_clicked() {
    let folder = fixture("control", GAME);
    let mut child = Command::new(env!("CARGO_BIN_EXE_recs"))
        .current_dir(&folder.0)
        .args(["run", "game.ecs", "-O1", "--control", "0"])
        .env("SDL_VIDEO_DRIVER", "offscreen")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok);
    let mut until = |mark: &str| {
        let mut seen = String::new();
        for line in lines.by_ref() {
            seen += &format!("{line}\n");
            if line.contains(mark) {
                return seen;
            }
        }
        panic!("no `{mark}` in:\n{seen}");
    };
    until("@control ready");
    writeln!(input, "pick\nclick 160,100").unwrap();
    let picked = until("@control picked");
    assert!(
        picked.contains("from mesh_a") && picked.contains("has Body") && !picked.contains("Hidden"),
        "{picked}"
    );
    writeln!(input, "pause\nstep\ncapture shot.png").unwrap();
    until("@control captured");
    assert!(folder.0.join("shot.png").metadata().unwrap().len() > 100);
    writeln!(input, "quit").unwrap();
    assert!(child.wait().unwrap().success());
}
