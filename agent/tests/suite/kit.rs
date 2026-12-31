//! The library `kit` does what its card says, and a film tells a run.
use forge::sandbox::{Folder, Sandbox};
use forge::tools::film::{SMALL, Size, Start, film, numbers};
use forge::world::World;
use std::sync::atomic::AtomicBool;

fn game(code: &str) -> Folder {
    let folder = Folder::new().unwrap();
    let game = folder.0.join("game");
    forge::game::create(&game, "Kit").unwrap();
    std::fs::remove_file(game.join("game.ecs")).unwrap();
    std::fs::write(game.join("main.ecs"), code).unwrap();
    folder
}

#[test]
fn motion_contact_life_routes_and_boards_work_together() {
    let folder = game(include_str!("games/kit.ecs"));
    let root = folder.0.join("game");
    let world = World::load(&root);
    assert!(world.ok(), "{:?}", world.errors);
    let run = film(
        &Sandbox::new().unwrap(),
        &root,
        &world,
        Start::default(),
        400,
        Size {
            pictures: 6,
            width: SMALL,
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    for line in [
        "Tally.touches: 0 1 1",
        "Tally.parted: 0 1 1",
        "Tally.wounds: 1 2 2 3",
        "Tally.caught: 0 0 0 1 1",
        "Tally.kills: 0 0 0 1 1",
        "Tally.reached: 0 1 1",
        "Tally.ended: 0 0 1 1",
        "Tally.steps: always 7",
        "Tally.joined: always 3",
        "Tally.linked: always 34",
        "Tally.gap: always 2",
        "Tally.arrivals: 1 1 2 3",
    ] {
        assert!(run.text.contains(line), "{line} is not in\n{}", run.text);
    }
    assert_eq!(run.pictures.len(), 6);
    assert!(numbers(&world).contains("const STRENGTH: f32 = 1;"));
}
