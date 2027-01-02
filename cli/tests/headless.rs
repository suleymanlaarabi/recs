#![cfg(target_os = "linux")]
//! Scripted input, state dumps and screenshots of `recs run --ticks`.
mod png;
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
enum ModeState { Idle, Active }
resource Mode(state: ModeState = Idle)
resource Var(activated: u32 = 0)
probe { Seen: {} Marked }
prefab Extra { Marked }
for i in 0..30 { Extra {} }
screen : Window {
    size: {320, 200} clear: #ff0000
    camera : Camera3d {}
    Root {
        background: #00000000
        Button { label: "Go" position: Absolute left: 0 top: 0 width: 100 height: 50
                 on Activate(e) { Var.activated += 1; } }
    }
}
system Read {
    if let s = probe[Seen] {
        if key_pressed(Key.LeftShift) { s.presses += 1; transition Mode.state -> Active; }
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
            "Mode.state,Seen,Marked,Var.activated",
        ],
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.starts_with("Mode.state = Active\nSeen:\n  #"), "{text}");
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

const MOTION: &str = r#"
use std;
struct Hue(h: f32 = 0)
struct Lamp(power: f32 = 0, n: i32 = 0, hue: Hue = Hue {}, size: f32 = 0)
fn lerp(a: Hue, b: Hue, t: f32) -> Hue { return Hue {a.h + (b.h - a.h) * t}; }
track Pop -> f32 { 0ms: 1, 40ms: 3, 80ms: 1 }
resource Var(calls: i32 = 0)
fn next() -> f32 { Var.calls += 1; return 8; }
lamp { Lamp }
struct Dial(n: u32 = 10, wait: duration = 1s)
dial { Dial }
system Go in Startup {
    dial.add(Tween<Dial.n>, {to: 0, over: 80ms, ease: Ease.Elastic});
    dial.add(Tween<Dial.wait>, {to: 2s, over: 80ms, ease: Ease.Elastic});
    lamp.add(Tween<Lamp.power>, {to: next(), over: 40ms, ease: Ease.In, delay: 20ms});
    lamp.add(Tween<Lamp.n>, {to: 10, over: 20ms, repeat: 2, back: true});
    lamp.add(Tween<Lamp.hue>, {to: {8}, over: 80ms});
    lamp.add(Play<Lamp.size, Pop>);
}
system Turn every 40ms { if time.elapsed < 50ms { lamp.add(Tween<Lamp.hue>, {to: {0}, over: 40ms}); } }
on Settled<Lamp.n>(e) { print("back "); }
on Settled<Lamp.hue>(e) { print("hue "); }
on Settled<Dial.wait>(e) { if let d = dial[Dial] { let seconds: f64 = d.wait / 1s; print("{d.n} {seconds} "); } }
system Show after Animation {
    if let l = lamp[Lamp] { println("{l.power} {l.n} {l.hue.h} {l.size} {Var.calls}"); }
}
"#;

#[test]
fn a_motion_of_std_moves_any_field_and_the_newest_wins() {
    let fixture = fixture("motion");
    fs::write(fixture.0.join("game.ecs"), MOTION).unwrap();
    let result = run(&fixture, &["--ticks", "10", "--tick-period", "10ms"]);
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "0 0 0 1 1\n0 5 1 1.5 1\n0.5 10 2 2 1\n2 5 2 2.5 1\n4.5 0 1.5 3 1\n\
         8 5 1 2.5 1\n8 10 0.5 2 1\n8 5 0 1.5 1\nhue 8 0 0 1 1\nback 0 2 8 0 0 1 1\n"
    );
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

/// What a small window shows of `body`, or `None` without a GPU.
fn shot(name: &str, body: &str) -> Option<Vec<u8>> {
    let fixture = fixture(name);
    fs::write(
        fixture.0.join("game.ecs"),
        format!(
            "use engine;\nscreen : Window {{ size: {{160, 100}} clear: #102030 camera : Camera3d {{}} }}\n{body}"
        ),
    )
    .unwrap();
    let result = run(&fixture, &["--ticks", "3", "--screenshot", "shot.png"]);
    let errors = String::from_utf8_lossy(&result.stderr).into_owned();
    if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
        eprintln!("skipped without a GPU or SDL 3.4: {errors}");
        return None;
    }
    assert!(result.status.success(), "{errors}");
    Some(fs::read(fixture.0.join("shot.png")).unwrap())
}

#[test]
fn a_surface_paints_every_kind_of_shape_and_follows_its_fields() {
    let light = "sun : DirectionalLight { rotation: {-50deg, 30deg, 0} ambient: 0.4 }\n\
        surface Flat(tint: Color = #ffffff) { return Material {color: tint}; }\n\
        fn sheet(m: &mut MeshData) { m.points.push(Vec3 {-1, -1, 0}); m.points.push(Vec3 {1, -1, 0}); m.points.push(Vec3 {0, 1, 0}); m.faces.push([0, 1, 2]); }\n";
    let shapes = [
        (
            "cube",
            "a : Cube { rotation: {30deg, 40deg, 0} position: {0, 0, -4} @ }",
            "",
        ),
        ("sphere", "a : Sphere { position: {0, 0, -4} @ }", ""),
        (
            "text",
            "a : Text3d { value: \"RECS\" position: {0, 0, -4} @ }",
            "",
        ),
        (
            "child",
            "Spatial { position: {0, 0, -4} rotation: {0, 20deg, 0} a : Cube { @ } }",
            "",
        ),
        (
            "dynamic",
            "a : DynamicMesh { position: {0, 0, -4} @ }",
            "system build in Startup { if let &mut m = a[MeshData] { sheet(&mut m); } }",
        ),
        (
            "spawned",
            "prefab Late { Sphere { position: {0, 0, -4} @ } }",
            "system build in Startup { spawn Late {}; }",
        ),
        (
            "part",
            "mesh Ball() { Sphere { @ } }\nBall() { position: {0, 0, -4} }",
            "",
        ),
    ];
    std::thread::scope(|threads| {
        for (name, shape, system) in shapes {
            threads.spawn(move || {
                // Both programs run the same shader.
                let look = |look: &str| {
                    let shape = shape.replace('@', look);
                    let scene = format!(
                        "{light}{shape}\n{system}\nCube {{ position: {{0, 0, 9}} Flat: {{}} }}"
                    );
                    shot(&format!("surface-{name}"), &scene)
                };
                let Some(painted) = look("color: #ffffff") else {
                    return;
                };
                assert!(look("Flat: {}").unwrap() == painted, "{name}");
                assert!(look("Flat: {tint: #d02020}").unwrap() != painted, "{name}");
            });
        }
    });
    // A field that a system writes reaches the screen.
    let moved = "a : Sphere { position: {0, 0, -4} Flat: {tint: #000000} }\n";
    let write = "system Paint { if let &mut flat = a[Flat] { flat.tint = #ffffff; } }";
    let steady = "a : Sphere { position: {0, 0, -4} Flat: {} }\n";
    assert!(
        shot("surface-written", &format!("{light}{moved}{write}"))
            == shot("surface-steady", &format!("{light}{steady}"))
    );
}

#[test]
fn the_gpu_and_the_cpu_answer_the_same_noise() {
    // Green where both agree. The point is far from the origin, on both sides.
    let scene = |ok: &str, bad: &str| {
        format!(
            "const P: SurfacePoint = SurfacePoint {{position: Vec3 {{-41.3, 7.62, 118.9}}}};
surface Same(n: f32 = 0, f: f32 = 0, c: f32 = 0) {{
    let far = abs(noise(Vec3 {{-41.3, 7.62, 118.9}}) - n) + abs(fbm(P, 3) - f) + abs(cells(P, 1.7) - c);
    return Material {{color: if far < 0.0005 {{ {ok} }} else {{ {bad} }}}};
}}
Cube {{ position: {{0, 0, -3}} Same: {{n: noise(Vec3 {{-41.3, 7.62, 118.9}}), f: fbm(P, 3), c: cells(P, 1.7)}} }}"
        )
    };
    let Some(same) = shot("noise-same", &scene("#00ff00", "#ff0000")) else {
        return;
    };
    assert!(same == shot("noise-green", &scene("#00ff00", "#00ff00")).unwrap());
    assert!(same != shot("noise-red", &scene("#ff0000", "#ff0000")).unwrap());
}

const INSPECTED: &str = r#"
use engine;
enum Team { Red, Blue }
struct Health(value: i32, max: u8 = 200)
struct Unit(name: string, team: Team = Team.Red, wait: duration = 2s)
struct Bag(items: Buffer<u32> = [])
tag Marked()
struct Seen(clicks: u32 = 0, keys: u32 = 0)
hero : Spatial { position: {12, 0, 0} Health: {10} Unit: {name: "Bob"} }
other { Health: {25} Seen: {} }
screen : Window { size: {900, 520} camera : Camera3d {} }
system Read {
    if let s = other[Seen] {
        if key_pressed(Key.Digit5) || key_pressed(Key.Backspace) { s.keys += 1; }
        if mouse_pressed(screen, MouseButton.Left) { s.clicks += 1; }
    }
}
system Bring { if key_pressed(Key.B) { hero.add(Marked); hero.add(Bag, {}); } }
"#;

/// The state after a script. Its first clicks select `Health`, then its first
/// or second entity.
fn inspect(name: &str, row: u32, script: &str) -> String {
    let fixture = fixture(name);
    fs::write(fixture.0.join("game.ecs"), INSPECTED).unwrap();
    let script = format!("10:MouseLeft@80,177 20:MouseLeft@80,{row} {script}");
    let state = "Health,Unit,Marked,Seen,Transform3d";
    let result = run(
        &fixture,
        &[
            "--inspect",
            "--ticks",
            "120",
            "--state",
            state,
            "--input",
            &script,
        ],
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    String::from_utf8(result.stdout).unwrap()
}

const HERO: u32 = 337;
/// The game sees neither the clicks nor the typing.
const IDLE: &str = "{clicks: 0, keys: 0}";

#[test]
fn the_inspector_edits_fields() {
    let edited = inspect(
        "inspect-edit",
        HERO,
        "30:MouseLeft@600,152 34:Backspace 42:Enter",
    );
    assert!(
        edited.contains("{value: 1, max: 200}") && edited.contains(IDLE),
        "{edited}"
    );
    // Escape gives the edit up, and an empty number is refused.
    let script = "30:MouseLeft@600,152 34:Backspace 42:Escape";
    let kept = inspect("inspect-escape", HERO, script);
    assert!(kept.contains("{value: 10, max: 200}"), "{kept}");
    let script = "30:MouseLeft@600,152 34:Backspace 37:Backspace 42:Enter";
    let kept = inspect("inspect-empty", HERO, script);
    assert!(kept.contains("{value: 10, max: 200}"), "{kept}");
    // A number follows its name, and stops at the bounds of its type.
    let script = "30:Move@300,184 34-60:MouseLeft@300,184 40:Move@700,184";
    let dragged = inspect("inspect-value", HERO, script);
    assert!(dragged.contains("{value: 10, max: 255}"), "{dragged}");
    // The divider of the panes moves and does not hold the next drag.
    let script = "24:Move@253,420 28-40:MouseLeft@253,420 32:Move@270,420 \
        50:Move@300,184 54-70:MouseLeft@300,184 60:Move@700,184";
    let dragged = inspect("inspect-bar", HERO, script);
    assert!(dragged.contains("{value: 10, max: 255}"), "{dragged}");
    // With `Unit` folded, the position and the rotation of the same entity.
    let script = "30:MouseLeft@400,216 40:MouseLeft@490,280 44:Backspace 50:Enter \
        60:Move@453,312 64-80:MouseLeft@453,312 70:Move@553,324";
    let placed = inspect("inspect-place", HERO, script);
    assert!(
        placed.contains("position: {x: 1, y: 0, z: 0}, rotation: {x: 0.4226"),
        "{placed}"
    );
}

/// `other` shows a sphere through a child without a component of the program.
/// The components are private to the file, which the panel is not part of.
const DRAWN: &str = r#"
use engine;
private struct Slot(id: u32, at: Vec2 = Vec2 {1, 2})
private struct Bag(items: Buffer<u32> = [], slots: Buffer<Slot> = [], owner: entity = hero, cells: [f32; 20] = [1.5; 20])
private tag Boat()
hero : Cube { position: {3, 0, -6} Bag: {} }
other : Spatial { position: {3, 1.5, -6} Boat Sphere { } }
Cube { position: {-2, -2, -8} }
SCREEN { size: {1100, 620} (View, eye) }
eye : Camera3d {}
system Fill in Startup {
    if let &mut b = hero[Bag] { b.items.push(4); b.items.push(7); b.slots.push(Slot {5}); b.slots.push(Slot {6}); }
}
system Print in Shutdown {
    if let &b = hero[Bag] {
        mut text = "";
        mut i = 0u32;
        while i < b.items.count { text = "{text}{b.items[i]} "; i += 1u32; }
        i = 0u32;
        while i < b.slots.count { text = "{text}{b.slots[i].id}:{b.slots[i].at.x} "; i += 1u32; }
        println("{text}{b.cells[0]} {b.owner == other}");
    }
    if let boat = hero[Boat] { println("hero"); }
    if let boat = other[Boat] { println("other"); }
}
"#;

fn drawn(name: &str, screen: &str, script: &str) -> String {
    let fixture = fixture(name);
    fs::write(fixture.0.join("game.ecs"), DRAWN.replace("SCREEN", screen)).unwrap();
    let result = run(
        &fixture,
        &["--inspect", "--ticks", "110", "--input", script],
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    String::from_utf8(result.stdout).unwrap()
}

const SELECT_HERO: &str = "10:MouseLeft@681,37 20:MouseLeft@870,310";

#[test]
fn the_inspector_selects_what_the_game_draws() {
    // Through its child, in a window with and without a name. Its only listed
    // component is then removed.
    let script =
        "10:MouseLeft@681,37 20:MouseLeft@865,175 35:MouseLeft@740,120 50:MouseLeft@715,120";
    for (name, screen) in [
        ("inspect-named", "screen : Window"),
        ("inspect-unnamed", "Window"),
        ("inspect-blank", "_ : Window"),
    ] {
        assert_eq!(drawn(name, screen, script), "4 7 5:1 6:1 1.5 false\n");
    }
    // Nothing is selected beside it, and Escape gives up.
    for (name, script) in [
        ("inspect-miss", script.replace("865,175", "1000,450")),
        ("inspect-stop", script.replace(" 20:", " 15:Escape 20:")),
    ] {
        assert!(drawn(name, "Window", &script).ends_with("other\n"));
    }
    // The owner of the bag becomes the entity under the pointer.
    let script = format!("{SELECT_HERO} 35:MouseLeft@739,216 50:MouseLeft@865,175");
    assert!(drawn("inspect-target", "Window", &script).contains("1.5 true"));
}

#[test]
fn slider_fields_and_choices_answer() {
    let fixture = fixture("fields");
    let game = r#"
use ui;
resource Var(level: f32 = 0, answers: u32 = 0, pick: u32 = 0, color: u32 = 0)
prefab Pick(const n: u32) : Button { label: "Pick" width: 60 selected: bind Var.pick == n on Activate { Var.pick = n; } }
prefab Dye(const n: u32) : Swatch { accessible_name: "Color" background: [#ff0000, #0000ff][n] selected: bind Var.color == n on Activate { Var.color = n; } }
prefab Amount : SliderField { min: 0 max: 1 step: 0.25 }
app : Window {
    size: {320, 200}
    Root {
        theme: UiLight
        Amount { label: "Amount" text: bind "{Var.level}" value: bind Var.level on SliderRequested(e) { Var.level = e.value; Var.answers += 1; } }
        Row { position: Absolute top: 60 left: 0 for n in 0..2 { Pick(n: n) {} } }
        Row { position: Absolute top: 120 left: 0 for n in 0..2 { Dye(n: n) {} } }
    }
}
"#;
    fs::write(fixture.0.join("game.ecs"), game).unwrap();
    // The track to its end, then twice the button that goes past it.
    let script = "5:MouseLeft@305,46 8:MouseLeft@308,16 11:MouseLeft@308,16 14:MouseLeft@90,80 17:MouseLeft@42,134 20:Move@5,190";
    let result = run(
        &fixture,
        &[
            "--ticks",
            "30",
            "--input",
            script,
            "--state",
            "Var.level,Var.answers,Var.pick,Var.color",
            "--screenshot",
            "fields.png",
        ],
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    // The press and the release each ask, as for a plain slider.
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "Var.level = 1.5\nVar.answers = 4\nVar.pick = 1\nVar.color = 1\n"
    );
    // The chosen button takes the accent of the theme, the other one does not.
    let pixels = png::pixels(&fs::read(fixture.0.join("fields.png")).unwrap());
    let at = |x: usize, y: usize| &pixels[(y * 320 + x) * 3..][..3];
    assert_eq!(at(66, 80), [0x19, 0x64, 0x4f]);
    assert_eq!(at(6, 80), [0xe5, 0xeb, 0xf0]);
}

#[test]
fn tabs_show_one_page_and_never_cut_a_label() {
    let fixture = fixture("tabs");
    let game = r#"
use ui;
enum Page { First, Second, Third }
resource Var(page: Page = Page.First, row: u32 = 0, asked: u32 = 0)
prefab Fill(const color: Color) : Node { height: 20 background: color }
app : Window {
    size: {320, 240}
    Root {
        theme: UiLight
        Tabs(bind: Var.page) {
            fitted: true
            Tab { label: "First" icon: Shirt Fill(color: #ff0000) {} }
            Tab { label: "Second" Fill(color: #00ff00) {} }
            Tab { label: "Third" Fill(color: #0000ff) {} }
            on TabRequested { Var.asked += 1; }
        }
        // Too narrow for its tabs: the last one goes to a second line.
        Tabs(bind: Var.row) {
            variant: Segmented width: 170 position: Absolute top: 100 left: 0
            Tab { label: "First" }
            Tab { label: "Second" }
            Tab { label: "Third" }
        }
    }
}
"#;
    fs::write(fixture.0.join("game.ecs"), game).unwrap();
    // The last tab reaches the right side. Then the keyboard goes back one tab.
    let script = "5:MouseLeft@315,20 10:Left 15:Enter 20:MouseLeft@30,154 25:Move@310,230";
    let result = run(
        &fixture,
        &[
            "--ticks",
            "30",
            "--input",
            script,
            "--state",
            "Var.page,Var.row,Var.asked",
            "--screenshot",
            "tabs.png",
        ],
    );
    let errors = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{errors}");
    assert_eq!(
        String::from_utf8(result.stdout).unwrap(),
        "Var.page = Second\nVar.row = 2\nVar.asked = 2\n"
    );
    let pixels = png::pixels(&fs::read(fixture.0.join("tabs.png")).unwrap());
    let at = |x: usize, y: usize| &pixels[(y * 320 + x) * 3..][..3];
    // The page of the chosen tab, its accent, and the line under the others.
    assert_eq!(at(160, 58), [0, 0xff, 0]);
    assert_eq!(at(160, 39), [0x19, 0x64, 0x4f]);
    assert_eq!(at(315, 39), [0x67, 0x77, 0x86]);
    // The track, then the chosen tab on its second line.
    assert_eq!(at(120, 154), [0xe5, 0xeb, 0xf0]);
    assert_eq!(at(8, 154), [0xff, 0xff, 0xff]);
}

/// `bind:` writes any place a program can write: a field, an element, a record
/// of an array or the component of an entity that can change or go away.
#[test]
fn controls_edit_the_place_they_are_bound_to() {
    let game = Fixture(std::env::temp_dir().join(format!("recs-place-{}", std::process::id())));
    fs::create_dir_all(&game.0).unwrap();
    fs::write(game.0.join("game.ecs"), PLACES).unwrap();
    let out = run(&game, &["--ticks", "8"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "too 8.25
8.25mm 1.5 7 200 10 11 12 10 11 12 
8.25 false Checks chain
1.5 7 200 10 12
0 off 4
"
    );
}
const PLACES: &str = r#"
use ui;
enum Kind { Plain, Dots, Checks }
struct Line(thick: f32 = 4, kind: Kind = Kind.Plain)
struct Cord(size: f32 = 3, both: bool = true, line: Line = Line {}, name: string = "rope", bends: Buffer<Vec2>)
struct Top(cover: f32 = 0.5)
cordA { Cord: {} }
resource Var(picked: entity = cordA, top: Top = Top {}, count: u32 = 4, color: Color = #102030, t: u32 = 0)
resource Art(figure: [f32; 3] = [1, 2, 3])
prefab Setting : SliderField { min: 0 max: 2 }
prefab Trait(const n: u32) : Column { s : SliderField(bind: Art.figure[n]) { label: "t" } }
app : Window { root : Root {
  a : SliderField(bind: Var.picked[Cord].size) { label: "size" unit: "mm" on SliderRequested(e) { if e.value > 4 { println("too {e.value}"); } } }
  b : Switch(bind: Var.picked[Cord].both) { label: "both" }
  k : Select(bind: Var.picked[Cord].line.kind) {}
  s : TextInput(bind: Var.picked[Cord].name) {}
  c : Setting(bind: Var.top.cover) { label: "cover" }
  i : SliderField(bind: Var.count) { label: "count" min: 0 max: 9 step: 1 }
  r : SliderField(bind: Var.color.r) { label: "red" min: 0 max: 255 step: 1 }
  for n in 0..3 { SliderField(bind: Art.figure[n]) { label: "f{n}" } }
  for n in 0..3 { Trait(n: n) {} }
} }
system Go {
    Var.t += 1;
    if Var.t == 2 {
        emit SliderRequested {app.root.a, 8.25};
        emit ToggleRequested {app.root.b, false};
        emit OptionRequested {app.root.k, 2};
        emit EditRequested {app.root.s, "chain"};
        emit SliderRequested {app.root.c, 1.5};
        emit SliderRequested {app.root.i, 6.7};
        emit SliderRequested {app.root.r, 200};
        for id: entity, p: __UiPlace { emit SliderRequested {id, p.first as f32 + 10}; }
    }
    if Var.t == 5 {
        mut shown = "";
        for r: __UiRange, u: __UiUnit { shown = "{shown}{r.value}{u.unit} "; }
        println(shown);
        if let c = cordA[Cord] { println("{c.size} {c.both} {c.line.kind} {c.name}"); }
        println("{Var.top.cover} {Var.count} {Var.color.r} {Art.figure[0]} {Art.figure[2]}");
        cordA.despawn();
    }
    if Var.t == 7 {
        mut off: u32 = 0;
        for c: UiControl { if c.disabled { off += 1; } }
        println("0 off {off}");
        emit SliderRequested {app.root.a, 3};
    }
}
"#;
