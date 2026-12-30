//! The game only changes when a task is accepted, and nothing is ever lost.
use forge::draft::{Draft, History, Merge, Note, prepare};
use std::path::{Path, PathBuf};

fn game(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("forge-draft-{}-{name}/game", std::process::id()));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    std::fs::create_dir_all(path.join("assets")).unwrap();
    std::fs::create_dir_all(path.join("../libs")).unwrap();
    std::fs::write(path.join("../libs/l.ecs"), "tag Lib()\n").unwrap();
    std::fs::write(path.join("assets/a.bin"), [1, 2]).unwrap();
    std::fs::write(path.join(".gitignore"), "main").unwrap();
    std::fs::write(
        path.join("main.ecs"),
        "use \"../libs/l.ecs\";\nmut a: u32 = 1;\nmut b: u32 = 1;\nmut c: u32 = 1;\n",
    )
    .unwrap();
    prepare(&path).unwrap();
    path
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path.join("main.ecs")).unwrap()
}

fn set(path: &Path, from: &str, to: &str) {
    let text = read(path);
    assert!(text.contains(from), "{text}");
    std::fs::write(path.join("main.ecs"), text.replace(from, to)).unwrap();
}

fn note(summary: &str) -> Note {
    Note {
        summary: summary.into(),
        decision: Some(summary.into()),
        ..Note::default()
    }
}

#[test]
fn an_accepted_draft_can_be_undone_and_redone_after_a_restart() {
    let game = game("undo");
    assert_eq!(
        std::fs::read_to_string(game.join(".gitignore")).unwrap(),
        "main\n.forge/\n"
    );
    for value in ["2", "3"] {
        let draft = Draft::start(&game).unwrap();
        // Its libraries and assets work from the draft.
        assert!(forge::world::World::load(&draft.root).ok());
        assert!(draft.root.join("assets/a.bin").exists());
        let old = read(&draft.root);
        draft
            .write(
                "main.ecs",
                Some(&old.replace("mut a: u32 = ", &format!("mut a: u32 = {value}"))),
            )
            .unwrap();
        assert_eq!(read(&game), old);
        draft.accept(note(value)).unwrap().unwrap();
        draft.close().unwrap();
    }
    assert!(
        read(&game).contains("= 321")
            && std::fs::read_to_string(game.join("decisions.md")).unwrap() == "- 2\n- 3\n"
    );
    assert!(History::open(&game).step(false).unwrap().is_some());
    assert!(read(&game).contains("a: u32 = 21"));
    // A change by hand is kept before anything moves.
    set(&game, "b: u32 = 1", "b: u32 = 9");
    let mut history = History::open(&game);
    history.step(false).unwrap();
    assert!(read(&game).contains("a: u32 = 21") && read(&game).contains("b: u32 = 1"));
    history.step(true).unwrap();
    assert!(read(&game).contains("b: u32 = 9") && !history.can(true));
    history.step(false).unwrap();
    History::open(&game).step(false).unwrap();
    assert!(read(&game).contains("a: u32 = 1;") && !game.join("decisions.md").exists());
    assert!(game.join("assets/a.bin").exists());
}

#[test]
fn the_work_of_the_user_wins() {
    let game = game("merge");
    let mut draft = Draft::start(&game).unwrap();
    assert_eq!(draft.merge().unwrap(), Merge::Clean);
    set(&draft.root, "mut a: u32 = 1", "mut a: u32 = 2");
    set(&game, "mut c: u32 = 1;", "mut c: u32 = 5;\nmut d: u32 = 7;");
    let mut draft = Draft::resume(&game).unwrap().unwrap();
    assert_eq!(draft.merge().unwrap(), Merge::Merged);
    let text = read(&draft.root);
    assert!(
        text.contains("a: u32 = 2") && text.contains("c: u32 = 5;\n\nmut d: u32 = 7;"),
        "{text}"
    );
    assert_eq!(draft.merge().unwrap(), Merge::Clean);
    set(&game, "mut a: u32 = 1", "mut a: u32 = 4");
    assert_eq!(
        draft.merge().unwrap(),
        Merge::Conflict(vec!["main.a".into()])
    );
}

#[test]
fn an_interrupted_copy_ends_at_the_next_start() {
    let game = game("crash");
    let draft = Draft::start(&game).unwrap();
    set(&draft.root, "mut a: u32 = 1", "mut a: u32 = 2");
    let id = draft.accept(note("x")).unwrap().unwrap();
    // The power was cut after the first files.
    set(&game, "mut a: u32 = 2", "mut a: u32 = 0");
    std::fs::write(game.join(".forge/pending"), id.to_string()).unwrap();
    prepare(&game).unwrap();
    assert!(read(&game).contains("a: u32 = 2") && !game.join(".forge/pending").exists());
}
