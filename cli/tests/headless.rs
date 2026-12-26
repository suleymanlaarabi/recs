#![cfg(target_os = "linux")]
//! Scripted input, state dumps and screenshots of `recs run --ticks`.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GAME: &str = r#"
use ui;
struct Inner(lit: bool = true, label: string = "a")
struct Seen(presses: u32 = 0, held: u32 = 0, clicks: u32 = 0, turn: f32 = 0, inner: Inner = Inner {}, list: [u32; 2] = [1, 2])
tag Marked()
state Mode { Idle, Active }
mut activated: u32 = 0;
probe { Seen: {} Marked }
prefab Extra { Marked }
for i in 0..30 { Extra {} }
screen : Window {
    size: {320, 200} clear: #ff0000
    camera : Camera3d {}
    Root {
        background: #00000000
        Button { label: "Go" position: Absolute left: 0 top: 0 width: 100 height: 50
                 on Activate(e) { activated += 1; } }
    }
}
system Read {
    if let s = probe[Seen] {
        if key_pressed(Key.LeftShift) { s.presses += 1; transition Mode.Active; }
        if key_down(Key.LeftShift) { s.held += 1; }
        if mouse_pressed(screen, MouseButton.Left) { s.clicks += 1; }
        if let w = screen[WindowInput] { if w.x > 200 { s.turn += w.dx; } }
    }
}
"#;

fn fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("recs-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    fs::write(path.join("game.ecs"), GAME).unwrap();
    Fixture(path)
}

fn run(fixture: &Fixture, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recs"))
        .args(["run", "game.ecs", "-O1"])
        .args(arguments)
        .current_dir(&fixture.0)
        .output()
        .unwrap()
}

#[test]
fn scripted_input_reaches_gameplay_and_ui_and_state_is_printed() {
    let fixture = fixture("input");
    let script =
        "2-4:LeftShift 5-6:LeftShift 9:LeftShift 12:MouseLeft@50,25 15:Move@250,150 16-17:Look@3,0";
    let result = run(
        &fixture,
        &[
            "--ticks",
            "20",
            "--input",
            script,
            "--state",
            "Mode,Seen,Marked,activated",
        ],
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.starts_with("Mode = Active\nSeen:\n  #"), "{text}");
    let seen =
        r#"{presses: 2, held: 6, clicks: 1, turn: 206, inner: {lit: true, label: "a"}, list: …}"#;
    assert!(text.contains(seen), "{text}");
    assert!(
        text.contains("Marked:\n") && text.contains("  total 31\n"),
        "{text}"
    );
    assert_eq!(text.matches("  #").count(), 21, "{text}");
    assert!(text.ends_with("activated = 1\n"), "{text}");
}

#[test]
fn invalid_requests_are_explained() {
    let fixture = fixture("requests");
    for (arguments, expected) in [
        (&["--ticks", "2", "--input", "1:Nope"][..], "unknown key"),
        (&["--ticks", "2", "--input", "0:Space"], "ticks start at 1"),
        (&["--ticks", "2", "--input", "1:Move"], "expected @"),
        (&["--ticks", "2", "--state", "Sen"], "did you mean `Seen`?"),
        (&["--screenshot", "x.png"], "Usage:"),
    ] {
        let result = run(&fixture, arguments);
        let errors = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && errors.contains(expected),
            "{errors}"
        );
    }
}

#[test]
fn a_screenshot_has_the_size_of_the_window() {
    let fixture = fixture("screenshot");
    let result = run(&fixture, &["--ticks", "3", "--screenshot", "shot.png"]);
    let errors = String::from_utf8_lossy(&result.stderr);
    if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
        eprintln!("skipped without a GPU or SDL 3.4: {errors}");
        return;
    }
    assert!(result.status.success(), "{errors}");
    let png = fs::read(fixture.0.join("shot.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(png[16..24], [0, 0, 1, 64, 0, 0, 0, 200]);
}
