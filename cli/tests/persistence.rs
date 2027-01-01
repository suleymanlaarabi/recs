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
        "use persist; struct N(x: string = \"\") struct A(n: N = {}) prefab P { A } save Game { persist A; persist P; }",
        "use persist; struct A(x: Buffer<string>, y: u32 = 0) prefab P { A } save Game { persist A; persist P; }",
        "use persist; struct A(x: i32 = 0) prefab P { A } save Game { persist A; persist P; } p : P {}",
    ] {
        let source = Source::new(FileId(0), "invalid.ecs", text).unwrap();
        assert!(recs::lower(&source).is_err(), "{text}");
    }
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
resource Var(n: i32 = 0)
system Init in Startup { save.create("s"); }
system Churn {
    Var.n += 1;
    spawn { Chest: {Var.n, "x{Var.n}"} };
    for id: entity, c: Chest, !Persistent { if c.coins < Var.n-3 { id.despawn(); } }
    if Var.n == 3 { a.add(Extra); c.add(Mood, {99}); d.despawn(); b.add(Chest, {500, "swapped"}); }
    if Var.n > 4 {
        if let &mut c = a[Chest] { c.coins += 1; }
        if let &mut c = c[Chest] { c.name = "c{Var.n}"; }
    }
    if Var.n == 7 { save.commit(); }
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
resource Var(n: i32 = 0)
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
    Var.n += 1;
    if Var.n == 3 && save.count == 1 {
        for &mut h: Hire { h.tray[1] = 5; }
        spawn Employee { Hire: {face: 20} Work: {Job.Cook} };
    }
    if Var.n == 5 { save.commit(); }
    if Var.n == 8 { save.close(); }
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
resource Var(tick: u32 = 0, picked: entity = nowhere)
fn show() {
    print("{Var.tick}:");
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
    Var.tick += 1;
    if Var.tick == 1 { if save.exists("a") { save.load("a"); } else { save.create("a"); } }
    if Var.tick == 3 { show(); }
    if FIRST {
        if Var.tick == 3 {
            let pin = spawn PinItem { Pin: {5} };
            Var.picked = spawn CordItem { Cord: cord(3, pin) };
            spawn CordItem { Cord: cord(4, Var.picked) };
            save.mark();
        }
        if Var.tick == 5 {
            if let &mut c = Var.picked[Cord] { c.size = 9; c.bends.push(Spot {7, 7}); }
            save.mark();
        }
        if Var.tick == 7 { for id: entity, Pin { id.despawn(); } save.mark(); }
        if Var.tick == 9 { show(); save.undo(); }
        if Var.tick == 12 { show(); save.undo(); }
        if Var.tick == 15 { show(); if let c = Var.picked[Cord] { println("same {c.size}"); } save.undo(); }
        if Var.tick == 18 { show(); save.redo(); }
        if Var.tick == 21 { show(); save.redo(); }
        if Var.tick == 24 { show(); save.commit(); }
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
