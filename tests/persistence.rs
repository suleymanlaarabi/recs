#![cfg(all(feature = "native", target_os = "linux"))]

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
            .env("XDG_CACHE_HOME", self.0.join("cache"))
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
