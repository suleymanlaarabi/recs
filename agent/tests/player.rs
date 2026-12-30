//! The running game, its constants and its export. No window opens: SDL draws
//! offscreen.
mod common;
use forge::player::{Player, Said};
use forge::sandbox::Sandbox;
use forge::tuning::{self, Part};
use forge::world::World;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn game(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("forge-player-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    common::coins(&path);
    path
}

fn wait(player: &mut Player) -> Said {
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        if let Some(said) = player.poll() {
            return said;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the game is silent");
}

#[test]
fn a_clicked_object_says_where_it_comes_from() {
    // SAFETY: the tests of this file only read this variable.
    unsafe { std::env::set_var("SDL_VIDEO_DRIVER", "offscreen") };
    let game = game("pick");
    std::fs::write(
        game.join("tests/far.play"),
        "scenario \"far\"\ngiven score = 7;\nat 1 expect score == 7\n",
    )
    .unwrap();
    let sandbox = Sandbox::new().unwrap();
    let mut player = Player::start(&sandbox, &game, Some("far"), || {}).unwrap();
    assert!(matches!(wait(&mut player), Said::Ready));
    player.pause(true);
    player.step();
    player.pause(false);
    player.pick(true);
    std::thread::sleep(Duration::from_millis(400));
    player.click(480, 360);
    let Said::Picked(object) = wait(&mut player) else {
        panic!("nothing was picked")
    };
    assert!(
        object.text.contains("Player") || object.text.contains("arena"),
        "{}",
        object.text
    );
    assert!(object.image.is_some_and(|png| png.len() > 1000));
    player.quit();
    assert!(matches!(wait(&mut player), Said::Closed(None)));

    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    std::fs::write(
        game.join("coins.ecs"),
        code + "system Bad when score == 0 { score -= 1; }\n",
    )
    .unwrap();
    let mut player = Player::start(&sandbox, &game, None, || {}).unwrap();
    loop {
        match wait(&mut player) {
            Said::Closed(Some(error)) => break assert!(error.contains("coins.ecs"), "{error}"),
            Said::Closed(None) => panic!("the error is lost"),
            _ => {}
        }
    }
}

#[test]
fn a_constant_changes_in_the_source_and_a_wrong_value_does_not() {
    let game = game("tuning");
    let path = game.join("coins.ecs");
    let code = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, code + "const TINT: Color = #ffd166;\nconst SHIFT: Vec3 = Vec3 {0, -1.5, 2};\nconst WAIT: duration = 250ms;\nconst ON: bool = true;\nstruct Spec(\n    cost: u32 = 5, // Prix\n    reach: f32 = 4,\n)\nenum Tool {\n    Needle, // Aiguille\n    Mortar,\n}\n// Outils\nconst TOOLS: [Spec; Tool] = [Spec {5, 3.8}, Spec {reach: 4.6, cost: 7}];\n").unwrap();
    let all = tuning::list(&World::load(&game));
    let get = |name: &str| {
        all.iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name}: {all:?}"))
            .clone()
    };
    assert_eq!(
        get("REACH").comment,
        "Distance between the player and a coin that is taken"
    );
    assert_eq!(
        get("SHIFT")
            .parts
            .iter()
            .map(|value| value.part.code())
            .collect::<Vec<_>>(),
        ["0", "-1.5", "2"]
    );
    assert_eq!(get("WAIT").parts[0].part.code(), "250ms");
    assert_eq!(get("ON").parts[0].part, Part::Switch(true));
    let tools = get("TOOLS");
    assert_eq!(tools.label(), "Outils");
    assert_eq!(
        tools
            .parts
            .iter()
            .map(|value| format!("{} {}", value.path.join("."), value.part.code()))
            .collect::<Vec<_>>(),
        [
            "Aiguille.Prix 5",
            "Aiguille.Reach 3.8",
            "Mortar.Reach 4.6",
            "Mortar.Prix 7"
        ]
    );
    assert_eq!(get("SHIFT").parts[1].path, ["Y"]);
    let number = |value: f64| Part::Number {
        value,
        whole: false,
        suffix: String::new(),
    };
    tuning::set(&game, "coins", "SHIFT", 1, &number(0.00001)).unwrap();
    tuning::set(&game, "coins", "TINT", 0, &Part::Color([1, 2, 255])).unwrap();
    tuning::set(&game, "coins", "REACH", 0, &number(5000.25)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("{0, 0.00001, 2}")
            && text.contains("#0102ff")
            && text.contains("REACH: f32 = 5000.25"),
        "{text}"
    );
    assert!(tuning::set(&game, "coins", "GOAL", 0, &number(1.5)).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn an_export_runs_alone() {
    let game = game("export");
    let out = game.with_extension("out");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let stop = AtomicBool::new(false);
    let sandbox = Sandbox::new().unwrap();
    let folder =
        forge::export::export(&sandbox, &game, &out, forge::export::Target::Linux, &stop).unwrap();
    let launcher = folder.join(game.file_name().unwrap());
    let run = std::process::Command::new(launcher)
        .args(["--ticks", "3"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    std::fs::write(
        game.join("tests/bad.play"),
        "scenario \"x\"\nat 1 expect score == 5\n",
    )
    .unwrap();
    let error = forge::export::export(&sandbox, &game, &out, forge::export::Target::Linux, &stop)
        .unwrap_err();
    assert!(error.contains("`bad` fails"), "{error}");
}

#[test]
fn a_new_game_is_clean() {
    let path = std::env::temp_dir().join(format!("forge-new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    forge::game::create(&path, "Clean \"1\"").unwrap();
    let world = World::load(&path);
    assert!(world.ok(), "{:?}", world.errors);
    let broken = forge::rules::violations(&world);
    assert!(broken.is_empty(), "{broken:?}");
    assert!(forge::game::create(&path, "Clean").is_err());
}
