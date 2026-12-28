#![cfg(target_os = "linux")]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};
struct Game(PathBuf);
impl Game {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "recs-persist-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("recs.toml"), "[game]\nid=\"test.example\"").unwrap();
        Self(root)
    }
    fn run(&self, source: &str) -> String {
        self.ticks(source, "10")
    }
    fn ticks(&self, source: &str, ticks: &str) -> String {
        fs::write(self.0.join("game.ecs"), format!("use persist;\n{source}")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_recs"))
            .current_dir(&self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_DATA_HOME", self.0.join("data"))
            .args([
                "run",
                "game.ecs",
                "-O3",
                "--ticks",
                ticks,
                "--tick-period",
                "16ms",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}
impl Drop for Game {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn settings_and_profile_restart() {
    let game = Game::new();
    let code = r#"
enum Mode { Low, High }
settings Audio { music: f32 = 0.75 range(0,1), muted: bool = false }
settings Video { quality: Mode = Mode.Low, name: string = "abc" }
profile Player { name: string = "Lua", score: u64 = 0 }
fn adjust(x: &mut f32) { x = 1.5; }
system Init in Startup {
    println(Audio.music);
    println(Video.name);
    println(Player.name);
    println(Player.score);
    settings.begin();
    Audio.music = 0.5;
    Video.name = "discard";
    settings.cancel();
    println(Audio.music);
    adjust(&mut Audio.music);
    Video.quality = Mode.High;
    Video.name = "星";
    Player.name = "Ada";
    Player.score += 2;
}
"#;
    assert_eq!(game.run(code), "0.75\nabc\nLua\n0\n0.75\n");
    let path = game.0.join("config/test.example/settings.toml");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("quality = \"High\""));
    assert_eq!(game.run(code), "1\n星\nAda\n2\n1\n");
    fs::write(path, "[Audio]\nmusic = 2.0\n[Video]\nname = \"OK\"").unwrap();
    assert_eq!(game.run(code), "0.75\nOK\nAda\n4\n0.75\n");
}

const INVENTORY: &str = r#"
enum Kind { Empty, Wood }
struct Item(kind: Kind, quantity: u32)
save Bag { items: Buffer<Item> = [], slots: [u32; 4] = [0; 4], owner: string = "" }
on SaveFailed(e) { println(e.message); }
"#;
#[test]
fn inventory_roundtrip_and_recovery() {
    let game = Game::new();
    assert_eq!(
        game.run(&format!(
            r#"{INVENTORY}
system Init in Startup {{ save.create("a"); }}
on SaveCreated {{
    Bag.items.push(Item {{ Kind.Wood, 3 }});
    Bag.slots[2] = 9;
    Bag.owner = "Élodie";
    save.commit();
}}"#
        )),
        ""
    );
    let load = format!(
        r#"{INVENTORY}
system Init in Startup {{ save.load("a"); }}
on SaveLoaded {{
    println(Bag.owner);
    println(Bag.slots[2]);
    println(Bag.items[0].kind);
    println(Bag.items[0].quantity);
    Bag.items[0].quantity += 1;
    save.commit();
}}"#
    );
    assert_eq!(game.run(&load), "Élodie\n9\nWood\n3\n");
    assert_eq!(game.run(&load), "Élodie\n9\nWood\n4\n");
    fs::write(
        game.0
            .join("data/test.example/profiles/default/saves/a.recs"),
        "torn",
    )
    .unwrap();
    assert_eq!(game.run(&load), "Élodie\n9\nWood\n4\n");
}
#[test]
fn reject_invalid_declarations() {
    use recs::source::{FileId, Source};
    for text in [
        "settings Audio { music: f32 = 0.5 }",
        "use persist; settings Audio { music: f32 = 2 range(0,1) }",
        "use persist; save Game { value: u32 = 0, value: u32 = 1 }",
        "use persist; settings Audio { list: Buffer<u32> = [] }",
        "use persist; object {} save Game { owner: entity = object }",
        "use persist; struct A(x: i32 = 0) prefab P { A } save Game { persist P; }",
        "use persist; struct A(x: i32 = 0) prefab P { A } save Game { persist A.x; persist P; }",
        "use persist; struct A(x: string = \"\") prefab P { A } save Game { persist A; persist P; }",
        "use persist; struct A(x: i32 = 0) prefab P { A } save Game { persist A; persist P; } p : P {}",
    ] {
        let source = Source::new(FileId(0), "invalid.ecs", text).unwrap();
        assert!(recs::lower(&source).is_err(), "{text}");
    }
}
#[test]
fn profiles_are_isolated() {
    let game = Game::new();
    let code = r#"profile Player { score: u32 = 0 }
system Init in Startup { println(Player.score); Player.score = 7; profile.create("Other"); }
on ProfileChanged { println(Player.score); Player.score = 12; }"#;
    assert_eq!(game.run(code), "0\n0\n");
    assert_eq!(
        game.run(
            r#"profile Player { score: u32 = 0 }
system Init in Startup { println(Player.score); profile.select("default"); }
on ProfileChanged { println(Player.score); }"#
        ),
        "12\n7\n"
    );
}

#[test]
fn snapshot_survives_writes_and_reallocation() {
    let game = Game::new();
    let code = r#"
save Bag { items: Buffer<u64> = [] }
system Init in Startup { save.create("a"); }
mut stage: u32 = 0;
mut committed: duration = 0s;
on SaveCreated {
    Bag.items.reserve(2200000);
    mut i: u64 = 0; while i < 2200000 { Bag.items.push(i); i += 1; }
    save.commit();
    stage = 1;
    committed = time.elapsed;
}
system During when stage == 1 {
    if time.elapsed > committed {
        Bag.items[2199999] = 100;
        Bag.items.reserve(4400000);
        Bag.items.push(17);
        stage = 2;
    }
}
on SaveFailed(e) { println(e.message); }
system End in Shutdown { println(stage); }
"#;
    assert_eq!(game.run(code), "2\n");
    assert_eq!(
        game.run(
            r#"
save Bag { items: Buffer<u64> = [] }
system Init in Startup { save.load("a"); }
on SaveLoaded { println(Bag.items.count); println(Bag.items[2199999]); }
on SaveFailed(e) { println(e.message); }
"#
        ),
        "2200000\n2199999\n"
    );
}

#[test]
fn world_selects_fields_by_stable_identity() {
    let game = Game::new();
    let code = r#"
struct Chest(opened: bool = false, coins: u32 = 3)
save World { persist Chest.opened; }
chest { Persistent: {id: "chest-a"} Chest: {} }
system Init in Startup { save.create("a"); }
on SaveCreated {
    if let &mut c = chest[Chest] { c.opened = true; c.coins = 0; }
    save.commit();
}
on SaveLoaded {
    if let c = chest[Chest] { println(c.opened); println(c.coins); }
}
on SaveFailed(e) {println(e.message);}
"#;
    assert_eq!(game.run(code), "");
    let load = code.replace("save.create", "save.load").replace(
        "chest {",
        "other { Persistent: {id: \"other\"} Chest: {} }\nchest {",
    );
    assert_eq!(game.run(&load), "true\n3\n");
}
#[test]
fn world_fields_follow_rows_moved_by_commands() {
    let game = Game::new();
    let save = r#"
struct Chest(coins: i32 = 1, name: string = "none")
struct Mood(v: i32 = 0)
tag Extra()
save World { persist Chest; persist Mood.v; }
a { Persistent: {id: "a"} Chest: {} Mood }
b { Persistent: {id: "b"} Chest: {} }
c { Persistent: {id: "c"} Chest: {} Mood }
d { Persistent: {id: "d"} Chest: {} }
mut n = 0;
system Init in Startup { save.create("s"); }
system Churn {
    n += 1;
    spawn { Chest: {n, "x{n}"} };
    for id: entity, c: Chest, !Persistent { if c.coins < n-3 { despawn id; } }
    if n == 3 { a.add(Extra); c.add(Mood, {99}); despawn d; b.add(Chest, {500, "swapped"}); }
    if n > 4 {
        if let &mut c = a[Chest] { c.coins += 1; }
        if let &mut c = c[Chest] { c.name = "c{n}"; }
    }
    if n == 7 { save.commit(); }
}
"#;
    assert_eq!(game.run(save), "");
    let load = r#"
struct Chest(coins: i32 = 1, name: string = "none")
struct Mood(v: i32 = 0)
save World { persist Chest; persist Mood.v; }
a { Persistent: {id: "a"} Chest: {} Mood }
b { Persistent: {id: "b"} Chest: {} }
c { Persistent: {id: "c"} Chest: {} Mood }
d { Persistent: {id: "d"} Chest: {} }
system Init in Startup { save.load("s"); }
on SaveLoaded { for Persistent, c: Chest { println("{c.coins} {c.name}"); } if let m = c[Mood] { println(m.v); } }
"#;
    let mut lines: Vec<_> = game.run(&load).lines().map(str::to_owned).collect();
    lines.sort_unstable();
    assert_eq!(lines, ["1 c7", "1 none", "4 none", "500 swapped", "99"]);
}
#[test]
fn spawned_instances_come_back_with_their_children() {
    let game = Game::new();
    let code = r#"
use engine;
enum Job { Cook, Waiter }
struct Hire(face: i32 = 0, tray: [i32; 2] = [0,0])
struct Work(job: Job = Job.Cook)
save Career { persist Hire; persist Work; persist Employee; }
prefab Base : Spatial { Work: {Job.Waiter} }
prefab Employee(size: f32 = 1.0) : Base { Hire Cube { scale: size } }
mut n = 0;
fn show(label: string) {
    mut hires = 0; mut parts = 0;
    for h: Hire, w: Work { hires += h.face*10+h.tray[1]+w.job as i32; }
    for Transform3d { parts += 1; }
    println("{label} {hires} {parts}");
}
system Init in Startup { if save.exists("s") { save.load("s"); } else { save.create("s"); } }
on SaveCreated { spawn Employee { Hire: {face: 1} }; }
on SaveLoaded { show("loaded"); }
on SaveClosed { show("closed"); }
on SaveFailed(e) { println(e.message); }
system Go {
    n += 1;
    if n == 3 && save.count == 1 {
        for &mut h: Hire { h.tray[1] = 5; }
        spawn Employee { Hire: {face: 20} Work: {Job.Cook} };
    }
    if n == 5 { save.commit(); }
    if n == 8 { save.close(); }
}
"#;
    assert_eq!(game.ticks(code, "12"), "closed 0 0\n");
    let again = code.replace("save.count == 1", "false");
    assert_eq!(game.ticks(&again, "7"), "loaded 216 4\n");
}
#[test]
fn scalar_migration_preserves_enum_names_and_keys() {
    let game = Game::new();
    game.run(
        r#"
enum Item { Axe, Sword }
profile Inventory { item: Item = Item.Axe, gold: u16 = 0 }
system Start in Startup { Inventory.item = Item.Sword; Inventory.gold = 77; }
"#,
    );
    assert_eq!(game.run(r#"
enum Item { Sword, Hat, Axe }
profile Inventory { coins: u64 = 0 renamed("gold"), item: Item = Item.Axe, food: u32 = 3 }
system Start in Startup { println(Inventory.item); println(Inventory.coins); println(Inventory.food); }
"#),"Sword\n77\n3\n");
}

#[test]
fn generated_controls_and_custom_bindings() {
    let game = Game::new();
    assert_eq!(
        game.run(
            r#"
use ui;
enum Quality { Low, High }
settings Preferences {
    volume: f32 = 0.75 range(0.0, 1.0) step(0.05) label("Volume"),
    name: string = "A",
    light: bool = false,
    quality: Quality = Quality.Low,
}
app : Window {
    root : Root {
        SettingsPanel(Preferences) {}
        level : Slider(bind: Preferences.volume) {}
        toggle : Switch(bind: Preferences.light) {}
        pick : Select(bind: Preferences.quality) {}
    }
}
system Start in Startup {
    emit SliderRequested(app.root.level, 0.5);
    emit ToggleRequested(app.root.toggle,true);
    emit OptionRequested(app.root.pick,1);
}
system End in Shutdown {
    println(Preferences.volume);
    println(Preferences.light);
    println(Preferences.quality);
}
"#
        ),
        "0.5\ntrue\nHigh\n"
    );
}
#[test]
fn catalog_lists_slots_and_profiles() {
    let game = Game::new();
    assert_eq!(game.run(r#"
save Adventure { coins: u32 = 0 }
system Init in Startup { println(profile.at(0)); save.create("a"); }
on SaveCreated { println(save.count); println(save.at(0)); println(save.exists("a")); save.commit(); }
"#),"default\n1\na\ntrue\n");
    for args in [
        vec!["persist", "inspect", "game.ecs"],
        vec!["persist", "freeze", "game.ecs"],
        vec!["persist", "validate", "game.ecs"],
        vec!["save", "list"],
        vec!["save", "validate", "a"],
        vec!["save", "inspect", "a"],
        vec!["save", "export", "a"],
        vec!["save", "diff", "a", "a"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_recs"))
            .current_dir(&game.0)
            .env("XDG_DATA_HOME", game.0.join("data"))
            .args(&args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
#[test]
fn second_checkpoint_only_appends_modified_inventory_page() {
    let game = Game::new();
    let code = r#"
save Bag { items: Buffer<u32> = [] }
system Start in Startup { save.create("a"); }
on SaveCreated {
    mut i: u32 = 0;
    while i < 50000 { Bag.items.push(i); i += 1; }
    save.commit();
}
mut checkpoints: u32 = 0;
on SaveCompleted {
    checkpoints += 1;
    if checkpoints == 1 { Bag.items[25000] = 123; save.commit(); }
    else { println("done"); stop; }
}
"#;
    let out = game.ticks(code, "10000000");
    assert_eq!(out, "done\n");
    let file = game
        .0
        .join("data/test.example/profiles/default/saves/a.recs.pages");
    assert_eq!(fs::metadata(&file).unwrap().len(), 204096);
    assert_eq!(
        game.run(
            r#"
save Bag { items: Buffer<u32> = [] }
system Start in Startup { save.load("a"); }
on SaveLoaded { println(Bag.items[25000]); println(Bag.items[49999]); Bag.items[1] = 77; save.commit(); }
"#
        ),
        "123\n49999\n"
    );
    assert_eq!(fs::metadata(file).unwrap().len(), 208192);
}

#[test]
fn reset_only_selected_group() {
    let game = Game::new();
    assert_eq!(
        game.run(
            r#"
settings Audio { enabled: bool = true }
settings Video { enabled: bool = true }
system Init in Startup {
    Audio.enabled = false;
    Video.enabled = false;
    settings.reset(Audio);
    println(Audio.enabled);
    println(Video.enabled);
}"#
        ),
        "true\nfalse\n"
    );
}

#[test]
fn autosave_uses_the_active_profile_and_discard_preserves_checkpoint() {
    let game = Game::new();
    let code = r#"
save Adventure { gems: u32 = 0 }
system Init in Startup { profile.create("other"); }
on ProfileChanged { save.create("a"); }
on SaveCreated { Adventure.gems = 17; save.autosave(1ns); }
on SaveCompleted { save.autosave(0s); Adventure.gems = 18; save.discard(); }
on SaveClosed { println(Adventure.gems); stop; }
on SaveFailed(e) { println(e.message); stop; }
"#;
    assert_eq!(game.ticks(code, "10000000"), "0\n");
    assert_eq!(
        game.run(
            r#"
save Adventure { gems: u32 = 0 }
system Init in Startup { println(profile.current); save.load("a"); }
on SaveLoaded { println(Adventure.gems); profile.select("default"); }
on ProfileChanged { println(save.count); }
"#
        ),
        "other\n17\n0\n"
    );
}

/// Records of a save hold buffers and text. A step gives back exactly what was there.
#[test]
fn undo_restores_nested_buffers() {
    let game = Game::new();
    let code = r#"
struct Dot(x: f32, y: f32)
struct Line(dots: Buffer<Dot>, closed: bool = false)
struct Piece(name: string = "none", size: u32 = 1, upper: Line = Line {}, lower: Line = Line {})
save G { top: Piece = Piece {}, bottom: Piece = Piece {}, n: u32 = 0, }
mut tick: u32 = 0;
mut restored: u32 = 0;
fn put(c: &mut Line, x: f32) { c.dots.push(Dot {x, x}); }
fn show() {
    print("{G.top.name} {G.top.size} [");
    for d in G.top.upper.dots { print("{d.x} "); } print("] [");
    for d in G.bottom.lower.dots { print("{d.x} "); }
    println("] {G.n} {save.undo_count} {save.redo_count}");
}
system Play {
    tick += 1;
    if tick == 1 { if save.exists("a") { save.load("a"); } else { save.create("a"); } }
    if tick == 3 { show(); }
    if FIRST {
        if tick == 3 { put(&mut G.top.upper, 1); G.top.name = "one"; save.mark(); }
        // A mark without a change adds nothing.
        if tick == 4 { save.mark(); put(&mut G.top.upper, 2); G.top.size = 5; put(&mut G.bottom.lower, 7); save.mark(); }
        if tick == 5 { G.top.upper.dots.insert(0, Dot {9, 9}); G.top.upper.dots[1].x = 4; G.n = 3; save.mark(); }
        if tick == 6 || tick == 7 || tick == 8 { show(); save.undo(); }
        if tick == 9 || tick == 10 { show(); save.redo(); }
        if tick == 11 { show(); G.n = 8; save.mark(); }
        if tick == 12 { show(); save.commit(); }
        if tick == 4000 { save.copy("b"); }
        if tick == 4001 { G.top.name = "in b"; save.commit(); }
        if tick == 7990 { println("{save.count} {save.current} {restored}"); }
    }
}
on SaveRestored { restored += 1; }
on SaveCopied { println("copied"); }
on SaveFailed(e) { println("failed {e.message}"); }
"#;
    let first = game.ticks(&code.replace("FIRST", "true"), "8000");
    assert_eq!(
        first,
        "none 1 [] [] 0 0 0
one 5 [9 4 2 ] [7 ] 3 3 0
one 5 [1 2 ] [7 ] 0 2 1
one 1 [1 ] [] 0 1 2
none 1 [] [] 0 0 3
one 1 [1 ] [] 0 1 2
one 5 [1 2 ] [7 ] 0 2 1
one 5 [1 2 ] [7 ] 8 3 0
copied
2 b 5
"
    );
    let second = game.ticks(&code.replace("FIRST", "false"), "10");
    assert_eq!(second, "one 5 [1 2 ] [7 ] 8 0 0\n");
}

/// Steps go back over spawned instances. Those that stay keep their handle,
/// those that return find their buffers and what they name.
#[test]
fn undo_covers_spawned_instances() {
    let game = Game::new();
    let code = r#"
struct Spot(x: f32, y: f32)
struct Tie(to: entity = nowhere, at: Spot = Spot {0, 0})
struct Cord(size: f32 = 1, start: Tie = Tie {}, bends: Buffer<Spot>)
struct Pin(size: f32 = 2)
nowhere {}
prefab CordItem { Cord: {} }
prefab PinItem { Pin: {} }
save Design { width: u32 = 0, persist Cord; persist Pin; persist CordItem; persist PinItem; }
mut tick: u32 = 0;
mut picked: entity = nowhere;
fn show() {
    print("{tick}:");
    for c: Cord {
        print(" cord {c.size} [");
        for b in c.bends { print("{b.x} "); }
        print("]");
        if let p = c.start.to[Pin] { print(" on {p.size}"); }
    }
    mut pins: f32 = 0;
    for p: Pin { pins += p.size; }
    println(" pins {pins} {save.undo_count} {save.redo_count}");
}
fn cord(size: f32, to: entity) -> Cord {
    mut c = Cord {size: size, start: Tie {to, Spot {1, 2}}};
    c.bends.push(Spot {size, 0});
    return c;
}
system Play {
    tick += 1;
    if tick == 1 { if save.exists("a") { save.load("a"); } else { save.create("a"); } }
    if tick == 3 { show(); }
    if FIRST {
        if tick == 3 {
            let pin = spawn PinItem { Pin: {5} };
            picked = spawn CordItem { Cord: cord(3, pin) };
            spawn CordItem { Cord: cord(4, picked) };
            save.mark();
        }
        if tick == 5 {
            if let &mut c = picked[Cord] { c.size = 9; c.bends.push(Spot {7, 7}); }
            save.mark();
        }
        if tick == 7 { for id: entity, Pin { despawn id; } save.mark(); }
        if tick == 9 { show(); save.undo(); }
        if tick == 12 { show(); save.undo(); }
        if tick == 15 { show(); if let c = picked[Cord] { println("same {c.size}"); } save.undo(); }
        if tick == 18 { show(); save.redo(); }
        if tick == 21 { show(); save.redo(); }
        if tick == 24 { show(); save.commit(); }
    }
}
on SaveFailed(e) { println("failed {e.message}"); }
"#;
    let first = game.ticks(&code.replace("FIRST", "true"), "40");
    assert_eq!(
        first,
        "3: pins 0 0 0
9: cord 9 [3 7 ] cord 4 [4 ] pins 0 3 0
12: cord 9 [3 7 ] on 5 cord 4 [4 ] pins 5 2 1
15: cord 3 [3 ] on 5 cord 4 [4 ] pins 5 1 2
same 3
18: pins 0 0 3
21: cord 3 [3 ] on 5 cord 4 [4 ] pins 5 1 2
24: cord 9 [3 7 ] on 5 cord 4 [4 ] pins 5 2 1
"
    );
    let second = game.ticks(&code.replace("FIRST", "false"), "10");
    assert_eq!(second, "3: cord 9 [3 7 ] on 5 cord 4 [4 ] pins 5 0 0\n");
}
