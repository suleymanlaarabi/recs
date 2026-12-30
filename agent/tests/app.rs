//! The app without a window: clicks and keys go in, elements come out. With
//! `FORGE_SHOTS=folder`, each step also leaves a picture, drawn by the graphics card.
mod common;
use Step::*;
use common::*;
use forge::app::{App, Assets, Lang};
use forge::model::{Failure, Live, Model};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, Entity, ExternalPaths, FileDropEvent, HeadlessAppContext, MouseButton, Pixels,
    PlatformInput, Point, point, px,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Screen {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    app: Entity<App>,
}

fn shots() -> Option<PathBuf> {
    std::env::var_os("FORGE_SHOTS").map(PathBuf::from)
}

impl Screen {
    fn new(state: &Path, lang: Lang, steps: Vec<Step>) -> (Self, Script) {
        let script: Script = Arc::new(Mutex::new(steps.into()));
        let actor = script.clone();
        let source = Box::new(move || {
            let actor = actor.clone();
            Box::new(move |_: &_, ear| Ok(Box::new(Actor(actor.clone(), ear)) as Box<dyn Model>))
                as forge::session::Connect
        });
        let text = gpui_kit::platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(Assets), || match shots() {
            Some(_) => gpui_kit::platform::current_headless_renderer(),
            None => Ok(None),
        });
        cx.allow_parking();
        let opened: Arc<Mutex<Option<(AnyWindowHandle, Entity<App>)>>> = Arc::default();
        let place = opened.clone();
        let state = state.to_owned();
        cx.update(|cx| {
            gpui_kit::init(cx);
            forge::app::init(cx);
            let window = forge::app::window(None, lang, state, source, cx);
            cx.spawn(async move |_| *place.lock().unwrap() = Some(window.await.unwrap()))
                .detach();
        });
        cx.run_until_parked();
        let (window, app) = opened.lock().unwrap().take().unwrap();
        cx.simulate_window_scale_factor_change(window, 2.0);
        (Self { cx, window, app }, script)
    }

    fn open(&mut self, game: &Path) {
        let app = self.app.clone();
        self.cx
            .update(|cx| app.update(cx, |app, cx| app.open(game, cx)));
    }

    fn frame(&mut self) {
        self.cx.advance_clock(Duration::from_millis(20));
        self.cx.run_until_parked();
        self.with(|window, cx| window.render_frame(cx));
    }

    fn with<R>(&mut self, work: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| work(window, cx))
            .unwrap()
    }

    /// The names of what is on the screen, with their centers.
    fn all(&mut self) -> Vec<(String, Point<Pixels>)> {
        self.with(|window, _| {
            let named = |element: &gpui_kit::test::ElementSnapshot| {
                element
                    .label()
                    .map(|label| (label.to_owned(), element.bounds().center()))
            };
            window
                .elements()
                .iter()
                .filter(|element| element.visible())
                .filter_map(named)
                .collect()
        })
    }

    fn find(&mut self, text: &str) -> Option<Point<Pixels>> {
        self.frame();
        let all = self.all();
        all.iter()
            .rev()
            .find(|(shown, _)| shown == text)
            .or_else(|| all.iter().rev().find(|(shown, _)| shown.contains(text)))
            .map(|(_, at)| *at)
    }

    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(self) {
            assert!(Instant::now() < end, "{what}:\n{:#?}", self.all());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn see(&mut self, text: &str) {
        self.wait(&format!("`{text}` is not on the screen"), |screen| {
            screen.find(text).is_some()
        });
    }

    fn click(&mut self, text: &str) {
        self.see(text);
        // Let the layout rest before the pointer goes there.
        let at = self.find(text).unwrap();
        self.with(|window, cx| {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
        self.frame();
    }

    fn key(&mut self, key: &str) {
        self.with(|window, cx| window.press(key, cx));
        self.frame();
    }

    fn write(&mut self, text: &str) {
        self.with(|window, cx| window.input(text, cx));
        self.frame();
    }

    fn drop(&mut self, files: &[&Path]) {
        let paths = ExternalPaths(files.iter().map(|path| path.to_path_buf()).collect());
        let position = point(px(700.0), px(300.0));
        self.with(|window, cx| {
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Entered { position, paths }),
                cx,
            );
            window.render_frame(cx);
            window.dispatch_event(
                PlatformInput::FileDrop(FileDropEvent::Submit { position }),
                cx,
            );
        });
    }

    fn shot(&mut self, name: &str) {
        let Some(folder) = shots() else { return };
        // Images and entrances take a few frames.
        for _ in 0..30 {
            self.frame();
            std::thread::sleep(Duration::from_millis(10));
        }
        self.cx
            .capture_screenshot(self.window)
            .unwrap()
            .save(folder.join(format!("{name}.png")))
            .unwrap();
    }
}

fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("forge-app-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The accounts of this computer stay out of the tests, and so does the network.
fn no_account() -> PathBuf {
    let codex =
        std::env::temp_dir().join(format!("forge-app-{}-accounts/.codex", std::process::id()));
    // SAFETY: the tests of this file set the same values.
    unsafe {
        std::env::set_var("CODEX_HOME", &codex);
        std::env::set_var("HTTPS_PROXY", "http://127.0.0.1:9");
    }
    codex
}

/// Two sessions of Codex, the second one over.
fn accounts(codex: &Path) {
    use base64::Engine as _;
    let token = |claims: serde_json::Value| {
        format!(
            "h.{}.s",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    };
    for (home, email, plan, exp) in [
        (
            codex.to_owned(),
            "lea@example.com",
            "plus",
            99_999_999_999_u64,
        ),
        (
            codex.with_file_name(".codex-work"),
            "sam@example.com",
            "pro",
            1,
        ),
    ] {
        std::fs::create_dir_all(&home).unwrap();
        let id = json!({"email": email, "sub": email, "https://api.openai.com/auth": {"chatgpt_plan_type": plan}});
        let tokens = json!({"access_token": token(json!({"exp": exp})), "id_token": token(id), "refresh_token": "r", "account_id": email});
        std::fs::write(
            home.join("auth.json"),
            json!({"tokens": tokens}).to_string(),
        )
        .unwrap();
    }
}

#[test]
fn a_user_builds_plays_and_tunes_a_game() {
    // SAFETY: the tests of this file set the same value and only read it.
    unsafe { std::env::set_var("SDL_VIDEO_DRIVER", "offscreen") };
    let home = folder("home");
    let codex = no_account();
    let game = game("app");
    // A table of settings, with a name for each row and each field.
    let coins = game.join("coins.ecs");
    let code = std::fs::read_to_string(&coins).unwrap();
    std::fs::write(&coins, code + "struct Tool(\n    cost: u32 = 5, // Prix\n    reach: f32 = 4, // Portée\n)\nenum Kind {\n    Needle, // Aiguille\n    Mortar, // Mortier\n}\n// Outils\nconst TOOLS: [Tool; Kind] = [Tool {cost: 5, reach: 3.8}, Tool {cost: 7, reach: 4.6}];\n").unwrap();
    let gates: [Arc<AtomicBool>; 4] = Default::default();
    let think = |text: &str| Hear(Live::Thought(text.into()));
    let steps = vec![
        Hear(Live::Wait(Duration::from_secs(15))),
        Hold(gates[0].clone()),
        think("**Placing the red coins**\n\nThe score comes from `coins`. "),
        think("A red coin can carry its own worth."),
        Hold(gates[1].clone()),
        Hear(Live::Text(
            r#"{"kind":"work","tasks":[{"title":"Pièces ro"#.into(),
        )),
        Hold(gates[2].clone()),
        Say(good()),
        Call("view", json!({"names": ["coins"]})),
        edit("on Collected(e) as Score { score += missing; }"),
        think(
            "**Correcting the name**\n\nThe component does not exist yet, so I declare it first.",
        ),
        done(),
        Call("play", json!({"scenario": "red_coin", "state": []})),
        Hear(Live::Text("{\"operations\": \"a\\nb\\nc\"".into())),
        Hold(gates[3].clone()),
        Call(
            "finish",
            json!({"summary": "Les pièces rouges valent trois points."}),
        ),
        Say(good()),
        Fail(Failure::PlanLimit),
    ];
    let (mut screen, script) = Screen::new(&home, Lang::Fr, steps);
    screen.see("Se connecter");
    screen.see("Ton idée");
    screen.shot("home-empty");
    accounts(&codex);
    screen.with(|window, cx| window.dispatch_action(Box::new(forge::app::Accounts), cx));
    screen.see("Compte lea@example.com, Codex");
    screen.see("Se connecter avec ChatGPT");
    screen.shot("accounts");
    screen.click("sam@example.com, Codex work");
    screen.see("Compte sam@example.com, Codex work");
    screen.shot("accounts-other");
    screen.key("escape");
    screen.wait("the accounts are still open", |screen| {
        screen.find("Se connecter avec ChatGPT").is_none()
    });
    assert!(
        std::fs::read_to_string(home.join("account"))
            .unwrap()
            .ends_with(".codex-work")
    );
    screen.open(&game);
    screen.see("Demande");
    screen.shot("game-empty");
    // The model and its effort, kept for the next start.
    screen.click("Modèle GPT-6.1 Terra, Auto");
    screen.click("GPT-6.1 Sol");
    screen.click("Élevé");
    screen.see("Modèle GPT-6.1 Sol, Élevé");
    screen.shot("picker");
    screen.key("escape");
    screen.wait("the choices are still open", |screen| {
        screen.find("Moyen").is_none()
    });
    screen.click("Demande");
    screen.write("des pièces rouges");
    screen.key("enter");
    screen.see("Stop");
    // What the agent does is on the screen while it does it.
    let open = |gate: usize| gates[gate].store(true, Ordering::Relaxed);
    screen.see("OpenAI ne répond pas, nouvel essai dans");
    screen.shot("waiting");
    open(0);
    screen.see("Je réfléchis · Placing the red coins");
    open(1);
    screen.see("J'écris le plan, Pièces ro");
    screen.shot("thinking");
    open(2);
    screen.see("J'écris le code 2 lignes");
    screen.see("Lu coins");
    screen.see("Joué red_coin");
    screen.shot("working");
    let ring = screen
        .find("Contexte ")
        .expect("the size of the conversation is on the screen");
    screen.with(|window, cx| window.pointer_move(ring, None, cx));
    screen.wait("the detail of the tokens is not on the screen", |screen| {
        screen.frame();
        screen.find("Tokens de cette demande").is_some()
    });
    screen.shot("meter");
    screen.click("Modifié coins, ne compile pas encore");
    screen.shot("working-open");
    open(3);
    screen.see("Les pièces rouges valent trois points.");
    screen.see("Envoyer");
    assert!(screen.find("Joué red_coin").is_none(), "good work folds");
    screen.shot("accepted");
    assert!(
        screen.find("Plan").is_none(),
        "the plan leaves the conversation"
    );
    screen.click("Red coins");
    screen.see("Tout vérifié");
    screen.click("Red coins");
    screen.click("Voir le code");
    screen.see("Cacher le code");
    screen.shot("code");
    screen.click("Cacher le code");

    // Play, hold, step, and point at an object.
    screen.key("f5");
    screen.see("Pause");
    screen.key("f6");
    screen.see("Continuer");
    screen.shot("playing");
    screen.key("f6");
    screen.see("Pause");
    screen.key("f8");
    screen.key("f8");

    // A constant goes to the source, over the end of its slider.
    screen.key("ctrl-2");
    screen.click("Outils");
    screen.see("Portée");
    screen.shot("tuning");
    screen.with(|window, cx| window.click("coins.REACH.0", cx));
    screen.key("ctrl-a");
    screen.write("7.25");
    screen.key("enter");
    let source = game.join("coins.ecs");
    let has = |text: &str| std::fs::read_to_string(&source).unwrap().contains(text);
    screen.wait("the constant is not written", |screen| {
        screen.frame();
        has("REACH: f32 = 7.25")
    });
    // The running game starts again with the value.
    screen.wait("the game did not start again", |screen| {
        screen.find("Pause").is_none()
    });
    screen.click("Fermer le jeu");
    screen.see("Jouer");

    // A dropped file, then a wrong one.
    let (good_file, bad_file) = (home.join("My Coin.png"), home.join("x.mp3"));
    let mut encoder = png::Encoder::new(std::fs::File::create(&good_file).unwrap(), 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[1, 2, 3])
        .unwrap();
    std::fs::write(&bad_file, "x").unwrap();
    screen.drop(&[&good_file, &bad_file]);
    screen.see("Importé : assets/my_coin.png");
    screen.see("RECS reads sounds in WAV");
    screen.key("ctrl-4");
    screen.see("image, 1x1");
    screen.shot("assets");

    // The plan limit pauses the next request, undo returns.
    screen.click("Demande");
    screen.write("encore");
    screen.click("Envoyer");
    screen.see("la limite de ton abonnement");
    screen.shot("paused");
    screen.click("Abandonner");
    screen.key("ctrl-3");
    screen.see("REACH 7.25");
    screen.shot("history");
    screen.see("Envoyer");
    screen.key("ctrl-alt-z");
    screen.see("Le jeu est revenu à");
    screen.see("Envoyer");
    // The imported file is undone first, then the constant.
    screen.key("ctrl-alt-z");
    screen.wait("the constant did not return", |screen| {
        screen.frame();
        !has("7.25")
    });
    assert!(script.lock().unwrap().is_empty());

    // The conversation is still there after a restart.
    drop(screen);
    let (mut screen, _) = Screen::new(&home, Lang::En, vec![]);
    let name = game.file_name().unwrap().to_string_lossy().into_owned();
    screen.see("Model GPT-6.1 Sol, High");
    screen.see(&name);
    screen.shot("home");
    screen.click(&name);
    screen.see("Les pièces rouges valent trois points.");
    screen.see("Send");

    // A game goes to the trash and comes back whole.
    unsafe { std::env::set_var("XDG_DATA_HOME", home.join("data")) };
    screen.key("ctrl-h");
    let actions = format!("Actions for {name}");
    screen.click(&actions);
    screen.see("Move to the trash");
    screen.shot("game-menu");
    screen.click("Move to the trash");
    screen.click("Undo");
    screen.see(&actions);
    assert!(
        game.join("main.ecs").is_file()
            && std::fs::read_dir(home.join("data/Trash/files"))
                .unwrap()
                .next()
                .is_none()
    );
    screen.click(&actions);
    screen.click("Move to the trash");
    screen.see("Undo");
    screen.shot("game-trashed");
    assert!(!game.exists() && screen.find(&actions).is_none());
}

#[test]
fn a_crash_becomes_a_request_and_a_long_plan_waits() {
    unsafe { std::env::set_var("SDL_VIDEO_DRIVER", "offscreen") };
    let home = folder("crash");
    no_account();
    let game = game("app-crash");
    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    std::fs::write(
        game.join("coins.ecs"),
        code + "system Bad when score == 0 { score -= 1; }\n",
    )
    .unwrap();
    let mut long = good();
    long["questions"] = json!([{"question": "How many points?", "default": "three"}]);
    for title in ["Second task", "Fourth task", "Fifth task", "Third task"] {
        let mut task = long["tasks"][0].clone();
        task["title"] = json!(title);
        task["goal"] = json!(format!("{title} in detail"));
        long["tasks"].as_array_mut().unwrap().push(task);
    }
    let (mut screen, _) = Screen::new(&home, Lang::En, vec![Say(long), Fail(Failure::Cancelled)]);
    screen.open(&game);
    screen.see("Send");
    screen.click("Play");
    screen.see("coins.ecs");
    screen.shot("crash");
    screen.click("Fix");
    screen.see("Fix this error of the running game:");
    screen.see("How many points?");
    screen.shot("question");
    screen.click("Answer");
    screen.see("Third task");
    screen.shot("plan");
    assert!(screen.find("Details of the task").is_none());
    screen.click("Third task");
    screen.see("Details of the task");
    screen.shot("plan-open");
    screen.click("Start");
    screen.see("stopped");
}

/// The time of a frame with a long conversation. Run it with `--ignored`.
#[test]
#[ignore = "a measurement"]
fn a_frame_is_short() {
    let home = folder("speed");
    let game = game("speed");
    let (mut screen, _) = Screen::new(&home, Lang::En, vec![]);
    let time = |screen: &mut Screen, name: &str| {
        for _ in 0..20 {
            screen.frame();
        }
        let mut times: Vec<_> = (0..200)
            .map(|_| {
                let start = Instant::now();
                screen.with(|window, cx| window.render_frame(cx));
                start.elapsed()
            })
            .collect();
        times.sort();
        println!(
            "{name}: median {:?}, slowest of 100 {:?}",
            times[100], times[198]
        );
    };
    time(&mut screen, "home");
    screen.open(&game);
    screen.see("Send");
    time(&mut screen, "tasks");
    screen.key("ctrl-2");
    time(&mut screen, "tuning");
}
