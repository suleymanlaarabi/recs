//! The editor on every declaration of every scene, and each of its refusals.
use forge::items::Kind;
use forge::tools::edit::apply;
use forge::world::World;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned()
}

fn game(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("forge-edit-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    for (file, text) in files {
        std::fs::write(path.join(file), text).unwrap();
    }
    path
}

#[test]
fn putting_back_every_declaration_changes_no_byte() {
    std::thread::scope(|scope| {
        for entry in std::fs::read_dir(root().join("scenes")).unwrap() {
            let scene = entry.unwrap().path();
            if !scene.join("main.ecs").exists() {
                continue;
            }
            scope.spawn(move || {
                let world = World::load(&scene);
                for (index, module) in world.own() {
                    let all: Vec<_> = module.items.clone().filter(|&id| world.decls[id].item.kind != Kind::Import).collect();
                    if all.is_empty() {
                        continue;
                    }
                    let once = |ids: &[usize]| {
                        let code: String = ids.iter().map(|&id| format!("{}\n", world.code(id))).collect();
                        let change = apply(&world, &[json!({"op": "put", "module": module.name, "code": code})], &BTreeSet::new());
                        let change = change.unwrap_or_else(|e| panic!("{}: {e}", world.modules[index].path.display()));
                        assert!(change.files.is_empty(), "{:?}", change.put);
                    };
                    once(&all);
                    for &id in &all {
                        let plain = world.decls[id].item.name.split('#').next().unwrap();
                        let copies = all.iter().filter(|&&o| world.decls[o].item.name.split('#').next() == Some(plain));
                        if copies.count() == 1 {
                            once(&[id]);
                        }
                    }
                }
            });
        }
    });
}

const MAIN: &str = "use engine;\nuse \"./a.ecs\";\n\n// The state\nstate Game { Playing, Over }\n\nlamp : Cube {}\nCube {}\nCube { scale: 2 }\n";
const A: &str = "// Coins and score\nconst GAIN: u32 = 1;\nprivate mut hidden: u32 = 0;\nmut score: u32 = 0; // points\n\nsystem Count { score += GAIN; }\n";

fn small(name: &str) -> World {
    World::load(&game(name, &[("main.ecs", MAIN), ("a.ecs", A)]))
}

fn put(module: &str, code: &str) -> Value {
    json!({"op": "put", "module": module, "code": code})
}

#[test]
fn declarations_find_their_place() {
    let world = small("place");
    assert!(world.ok(), "{:?}", world.errors);
    let new = BTreeSet::from(["b".to_owned()]);
    let change = apply(
        &world,
        &[
            put("a", "const MORE: u32 = 2;\nfn more() -> u32 { return score + MORE; }"),
            put("b", "system Peek { let x = hidden; }"),
        ],
        &new,
    )
    .unwrap();
    assert_eq!(
        change.files["a"].as_deref().unwrap(),
        "// Coins and score\nconst GAIN: u32 = 1;\n\nconst MORE: u32 = 2;\n\nfn more() -> u32 { return score + MORE; }\n\n\
         mut hidden: u32 = 0;\nmut score: u32 = 0; // points\n\nsystem Count { score += GAIN; }\n"
    );
    assert_eq!(change.files["b"].as_deref(), Some("system Peek { let x = hidden; }\n"));
    assert!(change.files["main"].as_deref().unwrap().starts_with("use engine;\nuse \"./a.ecs\";\nuse \"./b.ecs\";\n\n// The state"));

    let change = apply(&world, &[json!({"op": "delete", "address": "a.Count"}), put("main", "system Count { score += 2; }")], &new).unwrap();
    assert!(!change.files["a"].as_deref().unwrap().contains("Count"));
    assert!(change.files["main"].as_deref().unwrap().ends_with("Cube { scale: 2 }\n\nsystem Count { score += 2; }\n"));
    let all = ["GAIN", "hidden", "score", "Count"].map(|name| json!({"op": "delete", "address": format!("a.{name}")}));
    let change = apply(&world, &all, &new).unwrap();
    assert_eq!(change.files["a"], None);
    assert!(change.files["main"].as_deref().unwrap().starts_with("use engine;\n\n// The state"));
}

#[test]
fn a_library_is_linked_when_one_of_its_names_is_used() {
    let libs = root().join("scenes/libs/input/input.ecs");
    let toml = format!("[dependencies]\ninput = \"{}\"\n", libs.display());
    let world = World::load(&game("library", &[("main.ecs", MAIN), ("a.ecs", A), ("recs.toml", &toml)]));
    let change = apply(&world, &[put("a", "system Jump { if pressed(Action {Key.Space}) { score += 1; } }")], &BTreeSet::new()).unwrap();
    assert!(change.files["a"].as_deref().unwrap().starts_with("// Coins and score\nuse input;\n"));
}

#[test]
fn every_refusal_says_what_to_do() {
    let world = small("refusals");
    for (operation, expected) in [
        (put("a", "system X {"), "does not end at line 1"),
        (put("a", "// nothing"), "no declaration"),
        (put("zone", "tag T()"), "the plan does not create it"),
        (put("../x", "tag T()"), "is not a module name"),
        (put("a", "state Game { One, Two }"), "exists as `main.Game`"),
        (put("a", "on enter Game.Over { score = 0; }"), "R10: name the handler"),
        (put("a", "Sphere { scale: 3 }"), "give this entity a name"),
        (put("main", "Cube { scale: 3 }"), "ambiguous"),
        (json!({"op": "delete", "address": "main.Cube"}), "ambiguous"),
        (json!({"op": "delete", "address": "a.Cuont"}), "close names: a.Count"),
        (json!({"op": "replace_in", "address": "a.Count", "old": "nope", "new": ""}), "is not in"),
        (json!({"op": "replace_in", "address": "a.Count", "old": "o", "new": ""}), "times in"),
        (json!({"op": "replace_in", "address": "a.Count", "old": "}", "new": ""}), "does not end"),
        (json!({"op": "replace_in", "address": "a.Count", "old": "}", "new": "} tag T()"}), "would split"),
        (json!({"op": "move"}), "unknown op"),
        (json!({"op": "put", "module": "a"}), "needs `code`"),
    ] {
        let error = apply(&world, &[operation.clone()], &BTreeSet::new()).unwrap_err();
        assert!(error.contains(expected), "{operation}: {error}");
    }
}

#[test]
fn a_module_that_draws_a_hud_links_the_ui() {
    let world = small("ui");
    let hud = "prefab Hud : Root { Heading { value: bind \"{score}\" } }";
    let change = apply(&world, &[put("hud", hud)], &BTreeSet::from(["hud".to_owned()])).unwrap();
    let text = change.files["hud"].clone().unwrap();
    assert!(text.starts_with("use ui;"), "{text}");
    let main = change.files["main"].clone().unwrap() + "\nscreen : Window { cam : Camera3d {} hud : Hud {} }\n";
    let world = World::load(&game("ui-done", &[("main.ecs", &main), ("a.ecs", A), ("hud.ecs", &text)]));
    assert!(world.ok(), "{:?}", world.errors);
}
