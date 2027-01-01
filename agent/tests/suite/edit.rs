//! The editor on every declaration of every scene, and each of its refusals.
use forge::items::Kind;
use forge::tools::edit::apply;
use forge::world::World;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned()
}

fn game(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let path = crate::common::place(&format!("edit-{name}"));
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
                    let all: Vec<_> = module
                        .items
                        .clone()
                        .filter(|&id| world.decls[id].item.kind != Kind::Import)
                        .collect();
                    if all.is_empty() {
                        continue;
                    }
                    let once = |ids: &[usize]| {
                        let code: String = ids
                            .iter()
                            .map(|&id| format!("{}\n", world.code(id)))
                            .collect();
                        let change = apply(
                            &world,
                            &[json!({"op": "put", "module": module.name, "code": code})],
                        );
                        let change = change.unwrap_or_else(|e| {
                            panic!("{}: {e}", world.modules[index].path.display())
                        });
                        assert!(change.files.is_empty(), "{:?}", change.put);
                    };
                    once(&all);
                    for &id in &all {
                        let plain = world.decls[id].item.name.split('#').next().unwrap();
                        let copies = all.iter().filter(|&&o| {
                            world.decls[o].item.name.split('#').next() == Some(plain)
                        });
                        if copies.count() == 1 {
                            once(&[id]);
                        }
                    }
                }
            });
        }
    });
}

const MAIN: &str = "use engine;\nuse \"./a.ecs\";\n\n// The state\nenum GameState { Playing, Over }
resource Game(state: GameState = Playing)\n\nlamp : Cube {}\nCube {}\nCube { scale: 2 }\n";
const A: &str = "// Coins and score\nconst GAIN: u32 = 1;\nprivate resource Hidden(hidden: u32 = 0)\nresource Score(score: u32 = 0) // points\n\nsystem Count { Score.score += GAIN; }\n";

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
    let change = apply(
        &world,
        &[
            put(
                "a",
                "const MORE: u32 = 2;\nfn more() -> u32 { return Score.score + MORE; }",
            ),
            put("b", "system Peek { let x = Hidden.hidden; }"),
        ],
    )
    .unwrap();
    assert_eq!(
        change.files["a"].as_deref().unwrap(),
        "// Coins and score\nconst GAIN: u32 = 1;\n\nconst MORE: u32 = 2;\n\nfn more() -> u32 { return Score.score + MORE; }\n\n\
         resource Hidden(hidden: u32 = 0)\nresource Score(score: u32 = 0) // points\n\nsystem Count { Score.score += GAIN; }\n"
    );
    assert_eq!(
        change.files["b"].as_deref(),
        Some("system Peek { let x = Hidden.hidden; }\n")
    );
    assert!(
        change.files["main"]
            .as_deref()
            .unwrap()
            .starts_with("use engine;\nuse \"./a.ecs\";\nuse \"./b.ecs\";\n\n// The state")
    );

    let change = apply(
        &world,
        &[
            json!({"op": "delete", "address": "a.Count"}),
            put("main", "system Count { Score.score += 2; }"),
        ],
    )
    .unwrap();
    assert!(!change.files["a"].as_deref().unwrap().contains("Count"));
    assert!(
        change.files["main"]
            .as_deref()
            .unwrap()
            .ends_with("Cube { scale: 2 }\n\nsystem Count { Score.score += 2; }\n")
    );
    let all = ["GAIN", "Hidden", "Score", "Count"]
        .map(|name| json!({"op": "delete", "address": format!("a.{name}")}));
    let change = apply(&world, &all).unwrap();
    assert_eq!(change.files["a"], None);
    assert!(
        change.files["main"]
            .as_deref()
            .unwrap()
            .starts_with("use engine;\n\n// The state")
    );
}

/// The model never has to link a library, and what it links is never dropped.
#[test]
fn libraries_are_linked() {
    let world = small("links");
    let save = "save Career { best: u32 = 0 }\nfn store() { if save.active { save.commit(); } }\non SaveLoaded as Ready { score = Career.best; }";
    let change = apply(
        &world,
        &[
            put("records", save),
            put("b", "system Open in Startup { save.create(\"main\"); }"),
        ],
    )
    .unwrap();
    for module in ["records", "b"] {
        assert!(
            change.files[module]
                .as_deref()
                .unwrap()
                .starts_with("use persist;\n"),
            "{change:?}"
        );
    }
    let change = apply(&world, &[put("a", "use persist;")]).unwrap();
    assert!(
        change.files["a"]
            .as_deref()
            .unwrap()
            .contains("use persist;"),
        "{change:?}"
    );
    assert!(
        apply(&world, &[put("a", "use nowhere;\ntag T()")])
            .unwrap()
            .refused[0]
            .contains("no library `nowhere`")
    );
}

#[test]
fn every_refusal_says_what_to_do() {
    let world = small("refusals");
    for (operation, expected) in [
        (put("a", "system X {"), "does not end at line 1"),
        (put("a", "// nothing"), "no declaration"),
        (put("../x", "tag T()"), "is not a module name"),
        (
            put("a", "enum GameState { One, Two }
resource Game(state: GameState = One)"),
            "exists as `main.Game`",
        ),
        (
            put("a", "on enter Game.state.Over { score = 0; }"),
            "R10: name the handler",
        ),
        (put("a", "Sphere { scale: 3 }"), "give this entity a name"),
        (put("main", "Cube { scale: 3 }"), "ambiguous"),
        (json!({"op": "delete", "address": "main.Cube"}), "ambiguous"),
        (
            json!({"op": "delete", "address": "a.Cuont"}),
            "close names: a.Count",
        ),
        (
            json!({"op": "replace_in", "address": "a.Count", "old": "nope", "new": ""}),
            "is not in",
        ),
        (
            json!({"op": "replace_in", "address": "a.Count", "old": "o", "new": ""}),
            "times in",
        ),
        (
            json!({"op": "replace_in", "address": "a.Count", "old": "}", "new": ""}),
            "does not end",
        ),
        (json!({"op": "move"}), "unknown op"),
        (json!({"op": "put", "module": "a"}), "needs `code`"),
    ] {
        let error = apply(&world, &[operation.clone()]).unwrap_err();
        assert!(error.contains(expected), "{operation}: {error}");
    }
}
