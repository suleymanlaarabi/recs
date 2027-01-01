//! One refusal per rule, on the smallest game that breaks it.
use forge::rules::{fresh, keys, numbers, violations};
use forge::world::World;

fn world(name: &str, files: &[(&str, &str)]) -> World {
    let path = crate::common::place(&format!("rules-{name}"));
    std::fs::create_dir_all(&path).unwrap();
    for (file, text) in files {
        std::fs::write(path.join(file), text).unwrap();
    }
    let world = World::load(&path);
    assert!(world.ok(), "{name}: {:?}", world.errors);
    world
}

const LINKS: &str = "use \"./game.ecs\";\nuse \"./coins.ecs\";\nuse \"./hud.ecs\";\n";
const GAME: &str = "use ui;\nenum GameState { Playing, Over }
resource Game(state: GameState = Playing)\ntag Round()\nfn again() { transition Game.state -> Playing; }\n";
const COINS: &str =
    "resource Coins(score: u32 = 0)\nevent Lost()\nfn gain() { Coins.score += 1; }\n";
const HUD: &str = "resource Hud(label: string = bind \"{Coins.score}\")\n";

fn rules(name: &str, main: &str, coins: &str, hud: &str) -> Vec<String> {
    let world = world(
        name,
        &[
            ("main.ecs", &format!("{LINKS}{main}")),
            ("game.ecs", GAME),
            ("coins.ecs", &format!("{COINS}{coins}")),
            ("hud.ecs", &format!("{HUD}{hud}")),
        ],
    );
    violations(&world)
        .into_iter()
        .map(|found| found.key)
        .collect()
}

#[test]
fn a_clean_game_breaks_nothing_and_each_rule_refuses_its_case() {
    let long = format!("fn long() {{ {} }}\n", "Coins.score += 1;\n".repeat(70));
    std::thread::scope(|scope| {
        for (name, main, coins, hud, expected) in [
            ("clean", "", "", "system Beep { emit Lost; }\n", None),
            ("long", "", &*long, "", Some("R1 coins.long")),
            (
                "phase",
                "phase Late after Update\n",
                "system Tick in Late { Coins.score += 1; }\n",
                "",
                None,
            ),
            (
                "hud",
                "",
                "",
                "system Cheat { Coins.score += 1; }\n",
                Some("R4 hud.Cheat coins.Coins"),
            ),
            (
                "hudcall",
                "",
                "",
                "system Cheat { gain(); }\n",
                Some("R4 hud.Cheat coins.gain"),
            ),
            (
                "hudstate",
                "",
                "",
                "system Cheat { transition Game.state -> Over; }\n",
                Some("R4 hud.Cheat game.Game"),
            ),
            (
                "reset",
                "",
                "",
                "on enter Game.state.Over as Wipe { Coins.score = 0; }\n",
                Some("R3 hud.Wipe coins.Coins"),
            ),
            (
                "main",
                "resource Main(speed: u32 = 0)\n",
                "",
                "",
                Some("R6 main.Main"),
            ),
            (
                "depends",
                "const TOP: u32 = 9;\n",
                "fn top() -> u32 { return TOP; }\n",
                "",
                Some("R6 coins.top main.TOP"),
            ),
            ("cycle", "", "", "", None),
            (
                "order",
                "",
                "system A { Coins.score += 1; }\nsystem B { let x = Coins.score; }\n",
                "",
                Some("R9 coins.A coins.B"),
            ),
            (
                "ordered",
                "",
                "system A { Coins.score += 1; }\nsystem B after A { let x = Coins.score; }\n",
                "",
                None,
            ),
            (
                "list",
                "",
                "resource Bag(bag: Buffer<entity> = [])\n",
                "",
                Some("R11 coins.Bag"),
            ),
            (
                "helper",
                "",
                "fn total(list: &Buffer<u32>) -> u32 { return list.count; }\n",
                "",
                Some("R11 coins.total"),
            ),
            (
                "cells",
                "",
                "resource Cells(cells: Buffer<u32> = [])\nsystem Fill in Startup { Cells.cells.push(1); }\n",
                "",
                None,
            ),
            (
                "unnamed",
                "",
                "on enter Game.state.Over { Coins.score = 1; }\n",
                "",
                Some("R10 coins.on enter Game.state.Over"),
            ),
        ] {
            scope.spawn(move || {
                let found = rules(name, main, coins, hud);
                match expected {
                    None => assert!(found.is_empty(), "{name}: {found:?}"),
                    Some(key) => assert!(found.iter().any(|f| f == key), "{name}: {found:?}"),
                }
            });
        }
    });
}

#[test]
fn a_module_that_writes_the_data_of_another_is_refused_only_once_it_is_new() {
    let files = |extra: &str| {
        [
            (
                "main.ecs",
                "use \"./a.ecs\";\nuse \"./b.ecs\";\n".to_owned(),
            ),
            (
                "a.ecs",
                "use \"./b.ecs\";\nresource Gold(gold: u32 = 0)\n".to_owned(),
            ),
            (
                "b.ecs",
                format!("use \"./a.ecs\";\nsystem Steal {{ Gold.gold += 37; }}\n{extra}"),
            ),
        ]
    };
    let load = |name: &str, extra: &str| {
        let files = files(extra);
        world(name, &files.each_ref().map(|(name, text)| (*name, &**text)))
    };
    let old = load("old", "");
    let before = keys(&old);
    assert!(
        before.contains("R2 b.Steal a.Gold") && before.contains("R7 a+b"),
        "{before:?}"
    );
    assert_eq!(numbers(&old, "b.Steal"), ["37"]);
    assert!(fresh(&old, &before).is_empty());
    let new = load("new", "system Again after Steal { Gold.gold += 1; }\n");
    let found: Vec<_> = fresh(&new, &before).into_iter().map(|f| f.text).collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("R2: `b.Again` writes `a.Gold`, which belongs to `a`"),
        "{found:?}"
    );
}

#[test]
fn a_game_that_does_not_compile_still_shows_what_breaks_the_architecture() {
    let path = crate::common::place("rules-broken");
    std::fs::create_dir_all(&path).unwrap();
    let coins = format!("{COINS}system Wrong {{ scroe += 1; }}\n");
    for (file, text) in [
        ("main.ecs", LINKS),
        ("game.ecs", GAME),
        ("coins.ecs", &coins),
        ("hud.ecs", "system Cheat { Coins.score += 1; }\n"),
    ] {
        std::fs::write(path.join(file), text).unwrap();
    }
    let world = World::load(&path);
    let found: Vec<_> = violations(&world)
        .into_iter()
        .map(|found| found.key)
        .collect();
    assert!(!world.ok() && world.errors.len() == 1, "{:?}", world.errors);
    assert_eq!(found, ["R4 hud.Cheat coins.Coins"]);
}
