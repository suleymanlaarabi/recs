//! The view of a game, on every scene of the repository.
use forge::items::{Kind, scan};
use forge::world::World;
use std::path::{Path, PathBuf};

fn scenes() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("scenes");
    let mut out: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.join("main.ecs").exists())
        .collect();
    out.sort();
    assert!(out.len() > 5);
    out
}

#[test]
fn every_scene_is_split_into_the_declarations_of_the_parser() {
    std::thread::scope(|scope| {
        for scene in scenes() {
            scope.spawn(move || {
                let world = World::load(&scene);
                assert!(
                    world.ok(),
                    "{}: {:?}",
                    scene.display(),
                    world.errors.first()
                );
                for module in &world.modules {
                    assert!(
                        module.broken.is_none(),
                        "{}: {:?}",
                        module.path.display(),
                        module.broken
                    );
                    // Outside of declarations there are only spaces and comments.
                    let mut end = 0;
                    for decl in &world.decls[module.items.clone()] {
                        let gap = &module.text[end..decl.item.span.start];
                        assert!(
                            scan(gap).is_ok_and(|items| items.is_empty()),
                            "{}: {gap}",
                            module.path.display()
                        );
                        end = decl.item.span.end;
                        // Each one is a whole declaration on its own.
                        let alone = scan(&module.text[decl.item.span.clone()]).unwrap();
                        assert_eq!(alone.len(), 1, "{}", decl.item.name);
                        assert_eq!(alone[0].kind, decl.item.kind);
                    }
                }
            });
        }
    });
}

#[test]
fn effects_name_their_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("scenes/tower-defense");
    let world = World::load(&root);
    let gold: Vec<_> = (world
        .decls
        .iter()
        .filter(|d| d.effects.writes.contains("main.Match")))
    .map(|d| &*world.modules[d.module].name)
    .collect();
    for module in ["main", "waves", "combat", "board"] {
        assert!(gold.contains(&module), "{gold:?}");
    }
    let controls = &world.decls[world.resolve("Controls").unwrap()];
    assert_eq!(controls.item.kind, Kind::System);
    assert!(
        controls.effects.transitions.contains("main.Game"),
        "{:?}",
        controls.effects
    );
    assert!(
        world
            .resolve("main.Matc")
            .unwrap_err()
            .contains("main.Match")
    );
}

#[test]
fn the_map_of_a_large_game_fits_its_budget() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("scenes");
    let world = World::load(&root.join("pizza"));
    let map = forge::context::map(&world, &["service".to_owned()].into(), forge::context::MAP);
    assert!(forge::context::estimate(&map) <= forge::context::MAP);
    for (_, module) in world.own() {
        assert!(
            map.lines()
                .any(|line| line.split("  ").next() == Some(&*module.name)),
            "{}
{map}",
            module.name
        );
    }
    println!("{map}");
    let world = World::load(&root.join("tower-defense"));
    println!(
        "{}",
        forge::context::map(&world, &Default::default(), forge::context::MAP)
    );
    println!(
        "{}",
        forge::tools::read::view(
            &world,
            &[
                "combat.Hit".into(),
                "Match".into(),
                "Transform3d".into(),
                "Nothing".into()
            ]
        )
        .unwrap_or_else(|e| e)
    );
    println!("{}", forge::tools::read::uses(&world, "Match").unwrap());
    assert!(forge::context::api().len() > 100);
}
