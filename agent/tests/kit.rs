//! The library `kit` does what its card says, and a film tells a run.
use forge::sandbox::{Folder, Sandbox};
use forge::tools::film::{film, numbers};
use forge::world::World;
use std::sync::atomic::AtomicBool;

fn game(code: &str) -> Folder {
    let folder = Folder::new().unwrap();
    let game = folder.0.join("game");
    forge::game::create(&game, "empty", "Kit").unwrap();
    for name in ["game.ecs", "player.ecs", "tests/move.play"] {
        std::fs::remove_file(game.join(name)).unwrap();
    }
    std::fs::write(game.join("main.ecs"), code).unwrap();
    folder
}

#[test]
fn motion_contact_life_routes_and_boards_work_together() {
    let folder = game(include_str!("games/kit.ecs"));
    let root = folder.0.join("game");
    let world = World::load(&root);
    assert!(world.ok(), "{:?}", world.errors);
    let run = film(&Sandbox::new().unwrap(), &root, &world, "", 400, &AtomicBool::new(false)).unwrap();
    for line in ["touches: 0 1 1", "parted: 0 1 1", "wounds: 1 2 2 3", "caught: 0 0 0 1 1", "kills: 0 0 0 1 1", "reached: 0 1 1", "ended: 0 0 1 1", "steps: always 7", "joined: always 3", "linked: always 34", "gap: always 2", "arrivals: 1 1 2 3"] {
        assert!(run.text.contains(line), "{line} is not in\n{}", run.text);
    }
    assert_eq!(run.pictures.len(), 6);
    assert!(numbers(&world).contains("const STRENGTH: f32 = 1;"));
}
