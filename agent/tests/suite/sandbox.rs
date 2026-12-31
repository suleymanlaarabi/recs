//! Hostile games stay in the sandbox. Needs `recs` on the path.
use forge::sandbox::Sandbox;
use forge::tools::run::{play, shrink};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

static GO: AtomicBool = AtomicBool::new(false);

fn game(name: &str, code: &str, scenario: &str) -> PathBuf {
    let path = crate::common::place(&format!("box-{name}"));
    std::fs::create_dir_all(path.join("tests")).unwrap();
    std::fs::write(path.join("main.ecs"), code).unwrap();
    std::fs::write(path.join("tests/t.play"), scenario).unwrap();
    path
}

const WINDOW: &str = "use ui;\nscreen : Window { cam : Camera3d { position: {0, 0, 9} } hud : Root {} }\nball : Sphere { color: #ff0000 }\n";

#[test]
fn a_game_plays_with_images_and_reports_what_failed() {
    let sandbox = Sandbox::new().unwrap();
    let root = game(
        "good",
        &format!(
            "{WINDOW}resource Coins(score: u32 = 0)\nsystem Up {{ if key_pressed(Key.Space) {{ Coins.score += 1; }} }}\n"
        ),
        "scenario \"s\"\nrequirement \"r\"\ninput 5:Space\nat 10 expect Coins.score == 1\nat 10 expect Coins.score == 7\nat 10 image \"A red ball\"\n",
    );
    let played = play(&sandbox, &root, "t", &["Coins.score".into()], &GO).unwrap();
    assert!(
        !played.passed() && played.passing() == 1,
        "{}",
        played.report
    );
    assert!(
        played
            .text()
            .contains("FAIL at 10 expect Coins.score == 7   it was 1"),
        "{}",
        played.text()
    );
    assert_eq!(played.images.len(), 1);
    assert!(shrink(&played.images[0].1, 100).unwrap().len() < played.images[0].1.len());
    assert!(
        play(&sandbox, &root, "../t", &[], &GO)
            .err()
            .unwrap()
            .contains("Scenarios: t")
    );
}

#[test]
fn a_game_that_never_ends_or_fills_the_memory_is_stopped() {
    // Enough to compile, and small for the computer that runs the tests.
    let sandbox = Sandbox {
        memory: 1024,
        ..Sandbox::new().unwrap()
    };
    let scenario = "scenario \"s\"\nrequirement \"r\"\nat 10 expect Var.n == 1\n";
    let games = [
        (
            "memory",
            "resource Fill(list: Buffer<[u64; 64]> = [])\nsystem Grow { while true { Fill.list.push([1u64; 64]); Var.n = 1; } }\n",
        ),
        (
            "endless",
            "system Turn { while true { Var.n = 1 - Var.n; } }\n",
        ),
    ];
    // Each one waits for its own limit.
    std::thread::scope(|scope| {
        for (name, code) in games {
            let sandbox = &sandbox;
            scope.spawn(move || {
                let root = game(
                    name,
                    &format!("{WINDOW}resource Var(n: u32 = 0)\n{code}"),
                    scenario,
                );
                let world = forge::world::World::load(&root);
                assert!(world.ok(), "{:?}", world.errors);
                let start = Instant::now();
                let text = match play(sandbox, &root, "t", &[], &GO) {
                    Ok(played) => {
                        assert!(!played.passed(), "{}", played.report);
                        played.text()
                    }
                    Err(why) => why,
                };
                assert!(start.elapsed() < forge::sandbox::TEST * 3 / 2, "{name}");
                println!("{name} {} s: {text}", start.elapsed().as_secs());
            });
        }
    });
}

/// What a game could do with system calls, tried with a shell in its place.
#[test]
fn the_sandbox_hides_the_network_and_the_home_folder() {
    let sandbox = Sandbox::new().unwrap();
    let root = game("escape", WINDOW, "");
    let shell = Sandbox {
        memory: 512,
        recs: "/usr/bin/bash".into(),
    };
    let home = std::env::var("HOME").unwrap();
    let state = forge::auth::state_folder();
    let run = forge::sandbox::Run {
        root: &root,
        out: None,
        window: None,
    };
    let script = format!(
        "ls -A {home} 2>&1; cat {0}/auth.json 2>&1; ls {0} 2>&1; (exec 3<>/dev/tcp/1.1.1.1/53) 2>&1 && echo OPEN; \
         touch {1}/main.ecs 2>&1 && echo WROTE; echo pid $$; echo $HOME; ls /run 2>&1; env",
        state.display(),
        root.display()
    );
    let out = shell
        .output(&run, &["-c", &script], forge::sandbox::TEST, &GO)
        .unwrap();
    println!("{}{}", out.stdout, out.stderr);
    for leak in ["OPEN", "WROTE", ".ssh", "refresh_token", "DBUS", "SSH_"] {
        assert!(!out.stdout.contains(leak), "{leak}: {}", out.stdout);
    }
    assert!(out.stdout.contains("/tmp/home"));
    // A compiler that panics is not a mistake of the game.
    let run = forge::sandbox::Run {
        root: &root,
        out: None,
        window: None,
    };
    let panic = "echo \"thread 'main' panicked at src/x.rs:1:2:\" >&2; echo boom >&2; exit 101";
    let why = shell
        .output(&run, &["-c", panic], forge::sandbox::TEST, &GO)
        .err()
        .unwrap();
    assert_eq!(
        forge::model::Failure::halt(&why),
        Some(forge::model::Failure::Compiler(
            "panicked at src/x.rs:1:2: boom".into()
        ))
    );
    drop(sandbox);
}
