//! Whole sessions with a model that follows a script. No network.
use crate::common::{Step::*, *};
use forge::draft::History;
use forge::items::scan;
use forge::model::Failure;
use forge::plan::Plan;
use forge::session::{Command, Event, Session};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn open(game: &PathBuf, steps: Vec<Step>, alone: bool) -> (Session, Script) {
    let script: Script = Arc::new(Mutex::new(steps.into()));
    let actor = script.clone();
    let session = Session::open(
        game,
        Box::new(move |_, ear| Ok(Box::new(Actor(actor.clone(), ear)))),
        alone,
        || {},
    )
    .unwrap();
    (session, script)
}

/// Every event until the session rests.
fn rest(session: &Session) -> Vec<Event> {
    let mut out = Vec::new();
    loop {
        let event = session
            .events
            .recv_timeout(Duration::from_secs(60))
            .expect("the session is silent");
        if matches!(event, Event::Idle) {
            return out;
        }
        out.push(event);
    }
}

fn shown(events: &[Event]) -> String {
    events
        .iter()
        .map(|event| format!("{}\n", event.json()))
        .collect()
}

#[test]
fn a_request_becomes_an_accepted_change() {
    let game = game("accepted");
    let before = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    let steps = vec![
        // A forgotten wish goes back to the planner.
        Say(
            json!({"kind": "work", "reply": "", "requirements": ["a", "b"], "questions": [], "tasks": [task()]}),
        ),
        Expect("no task covers requirement 1: b"),
        Say(good()),
        // The code of the modules to change is there from the start.
        Expect("spawn CoinPiece(at: place(Coins.score))"),
        Call("view", json!({"names": ["coins.Collect"]})),
        Expect("system Collect"),
        Call("view", json!({"names": ["coins.Collect"]})),
        Expect("You already did exactly this"),
        edit("on Collected(e) as Score { scroe += 3; }"),
        Expect("coins.Score"),
        Call("finish", json!({"summary": "x"})),
        Expect("does not compile"),
        edit("on Collected(e) as Score { Coins.score += 3; transition Game.state -> Over; }"),
        Expect("R2: `coins.Score` writes `game.Game`"),
        test("red_coin", "scenario \"x\"\nend 2\n"),
        Expect("needs at least one `at N expect condition`"),
        done(),
        Expect("the game compiles"),
        Call(
            "play",
            json!({"scenario": "red_coin", "state": ["Coins.score"]}),
        ),
        Expect("ok   at 20 expect Coins.score == 3"),
        // What it says is missing is asked for once, then the user reads it.
        Call(
            "finish",
            json!({"summary": "Les pièces rouges.", "left": "Le son de la pièce"}),
        ),
        Expect("you say that this is missing: Le son de la pièce"),
        Call(
            "finish",
            json!({"summary": "Les pièces rouges valent trois points.", "left": "Le son de la pièce"}),
        ),
    ];
    let (session, script) = open(&game, steps, true);
    rest(&session);
    session.send(Command::Request("des pièces rouges".into(), vec![]));
    let events = rest(&session);
    let text = shown(&events);
    assert!(events.iter().any(|e| matches!(e, Event::Accepted { summary, images, .. } if summary.contains("rouges") && images.len() == 1)), "{text}");
    assert!(script.lock().unwrap().is_empty(), "{text}");
    assert!(events.iter().any(|e| matches!(e, Event::Accepted { warnings, .. } if warnings.contains(&"Le son de la pièce".into()))), "{text}");
    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    assert!(code.contains("private struct Worth"), "{code}");
    assert!(
        std::fs::read_to_string(game.join("decisions.md"))
            .unwrap()
            .contains("coins: a red coin is worth three")
    );
    assert!(game.join("tests/red_coin.play").exists() && !game.join(".forge/draft").exists());
    // Declarations that the task did not touch keep every byte.
    for item in scan(&before)
        .unwrap()
        .iter()
        .filter(|item| item.name != "Score")
    {
        assert!(code.contains(&before[item.whole()]), "{}", item.name);
    }
    session.send(Command::Undo);
    rest(&session);
    assert_eq!(
        std::fs::read_to_string(game.join("coins.ecs")).unwrap(),
        before
    );
    session.send(Command::Redo);
    rest(&session);
    assert_eq!(
        std::fs::read_to_string(game.join("coins.ecs")).unwrap(),
        code
    );
    assert!(
        std::fs::read_to_string(game.join(".forge/session.jsonl"))
            .unwrap()
            .contains("RedCoin")
    );
}

#[test]
fn a_pause_keeps_the_work_for_another_session() {
    let game = game("pause");
    let steps = vec![Say(good()), done(), Fail(Failure::PlanLimit)];
    let (session, _) = open(&game, steps, false);
    rest(&session);
    session.send(Command::Request("red coins".into(), vec![]));
    assert!(shown(&rest(&session)).contains("limit of your ChatGPT plan"));
    drop(session);
    // The user changes another declaration in the meantime.
    let hud = std::fs::read_to_string(game.join("coins.ecs"))
        .unwrap()
        .replace("REACH: f32 = 0.8", "REACH: f32 = 0.9");
    std::fs::write(game.join("coins.ecs"), hud).unwrap();
    let (session, script) = open(
        &game,
        vec![
            Expect("RedCoin"),
            Call("finish", json!({"summary": "done"})),
        ],
        false,
    );
    assert!(shown(&rest(&session)).contains("\"interrupted\""));
    session.send(Command::Resume);
    let text = shown(&rest(&session));
    assert!(text.contains("\"accepted\""), "{text}");
    assert!(script.lock().unwrap().is_empty());
    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    assert!(
        code.contains("REACH: f32 = 0.9") && code.contains("Worth"),
        "{code}"
    );
}

#[test]
fn a_task_that_never_works_stops_with_what_is_missing() {
    let game = game("fails");
    let before = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    // Each attempt ends on another error than the one before.
    let bad = |name: &str| {
        (3..6)
            .map(|n| edit(&format!("on Collected(e) as Score {{ {name} += {n}; }}")))
            .collect::<Vec<_>>()
    };
    let all = || ["scroe", "scoer", "scroe"].into_iter().flat_map(bad);
    let mut steps = vec![Say(good())];
    steps.extend(all());
    steps.push(Expect("A task that failed three times"));
    steps.push(Say(good()));
    steps.extend(all());
    let (session, script) = open(&game, steps, true);
    rest(&session);
    session.send(Command::Request("red coins".into(), vec![]));
    let text = shown(&rest(&session));
    assert!(
        text.contains("\"failed\"") && script.lock().unwrap().is_empty(),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(game.join("coins.ecs")).unwrap(),
        before
    );
    assert_eq!(History::open(&game).entries.len(), 1);
}

#[test]
fn the_same_error_twice_pauses_before_a_third_attempt() {
    let game = game("stuck");
    let mut steps = vec![Say(good())];
    // Its line moves, it is the same error.
    steps.extend((0..6).map(|n| {
        edit(&format!(
            "on Collected(e) as Score {{{} scroe += {n}; }}",
            "\n".repeat(n)
        ))
    }));
    steps.push(Expect("never asked"));
    let (session, script) = open(&game, steps, true);
    rest(&session);
    session.send(Command::Request("red coins".into(), vec![]));
    let text = shown(&rest(&session));
    assert!(
        text.contains("two attempts ended on the same error") && script.lock().unwrap().len() == 1,
        "{text}"
    );
    assert!(game.join(".forge/work.json").exists() && game.join(".forge/draft").exists());
}

#[test]
fn questions_answers_and_a_long_plan_wait_for_the_user() {
    let game = game("long");
    let mut first = good();
    first["questions"] = json!([{"question": "How many?", "default": "one"}]);
    let mut long = good();
    let extra = |name: &str| {
        let mut task = task();
        task["goal"] = json!(name);
        task
    };
    long["tasks"]
        .as_array_mut()
        .unwrap()
        .extend(["second", "third", "fourth", "fifth"].map(extra));
    let steps = vec![
        Say(first),
        Expect("How many? five"),
        Say(long),
        test("red_coin", TEST),
        done(),
        Call("finish", json!({"summary": "done"})),
        Say(
            json!({"kind": "answer", "reply": "Ten coins.", "requirements": [], "questions": [], "tasks": []}),
        ),
    ];
    let (session, script) = open(&game, steps, false);
    rest(&session);
    session.send(Command::Request(
        "red coins".into(),
        vec![forge::session::Attachment {
            text: "entity coin".into(),
            image: None,
        }],
    ));
    let mut waited = None;
    while waited.is_none() {
        match session
            .events
            .recv_timeout(Duration::from_secs(60))
            .unwrap()
        {
            Event::Questions(list) => {
                assert_eq!(list[0].1, "one");
                session.send(Command::Answers(vec!["five".into()]));
            }
            Event::Plan {
                plan,
                waiting: true,
            } => waited = Some(plan),
            Event::Paused(why) => panic!("{why}"),
            _ => {}
        }
    }
    let plan = waited.unwrap();
    session.send(Command::Approve(Box::new(Plan {
        tasks: plan.tasks[..1].to_vec(),
        ..plan
    })));
    let text = shown(&rest(&session));
    assert!(text.contains("\"accepted\""), "{text}");
    session.send(Command::Request("how many coins to win?".into(), vec![]));
    assert!(shown(&rest(&session)).contains("Ten coins."));
    assert!(script.lock().unwrap().is_empty());
}

#[test]
fn a_scenario_of_earlier_work_changes_or_leaves_with_its_rule() {
    let game = game("setup");
    let worth = TEST.replace("three points", "four points");
    let steps = vec![
        Say(good()),
        done(),
        Call("finish", json!({"summary": "one"})),
        Say(good()),
        test("red_coin", &worth),
        Expect("every scenario passes"),
        edit("const REACH: f32 = 0.85;"),
        Call("finish", json!({"summary": "two"})),
    ];
    let (session, script) = open(&game, steps, true);
    rest(&session);
    for request in ["red coins", "more"] {
        session.send(Command::Request(request.into(), vec![]));
        let text = shown(&rest(&session));
        assert!(text.contains("\"accepted\""), "{text}");
    }
    assert!(script.lock().unwrap().is_empty());
    assert!(
        std::fs::read_to_string(game.join("tests/red_coin.play"))
            .unwrap()
            .contains("four points")
    );
}

#[test]
fn a_whole_game_is_built_in_steps_seen_then_played() {
    let game = game("whole");
    let mut whole = good();
    whole["design"] = json!({"promise": "Run and grab.", "controls": "Arrows", "rules": ["Red is worth three."], "tension": "Red or gold.", "moments": ["One", "Two", "Three", "Four"], "look": "From above", "signature": ["A coin"], "interface": ""});
    let mut full = whole.clone();
    full["design"]["interface"] = json!("The score");
    full["tasks"] = json!([task(), task(), task(), task(), task()]);
    let say = |mark: u32, faults: Value| {
        Say(
            json!({"composition": mark, "richness": 8, "mood": 8, "clarity": 8, "interface": 8, "faults": faults, "title": "Stronger"}),
        )
    };
    let end = |text: &'static str| Call("finish", json!({"summary": text}));
    let Call(name, mut last) = done() else {
        unreachable!()
    };
    last["done"] = json!("three");
    let direct = || {
        Say(
            json!({"good": false, "title": "Reach", "repairs": ["The coin is hard to take"], "note": "It is short.", "modules": ["coins"], "cards": []}),
        )
    };
    let steps = vec![
        Expect("Forge draws take"),
        Say(whole),
        Expect("`interface` of the design is empty"),
        Expect("a whole game has 5 tasks"),
        Say(full),
        Expect("# This step: the play"),
        Call(name, last),
        // A new conversation.
        Expect("# This step: the moments"),
        end("two"),
        // The rules are played before the place exists.
        Expect("# Not made yet"),
        Say(json!({"good": true, "repairs": [], "unseen": ["The score is nine"]})),
        Expect("- The score is nine"),
        Call(
            "play",
            json!({"runs": [{"player": "starts late", "given": "Coins.score = 9", "busiest": true, "input": "", "ticks": 100}]}),
        ),
        Expect("Coins.score: always 9"),
        direct(),
        Expect("The coin is hard to take"),
        Call("draw", json!({"style": "Glass", "icons": []})),
        Expect("painted once, by the step of its interface"),
        end("early"),
        Expect("# This step: the world"),
        end("three"),
        // Only its look, not its code, and it goes back once.
        Expect("Look: From above"),
        say(4, json!(["The left is empty"])),
        Expect("The left is empty"),
        end("three again"),
        Expect("# This step: the mood"),
        end("four"),
        say(8, json!([])),
        Expect("# This step: the interface"),
        Call(
            "draw",
            json!({"style": "Glass", "icons": [{"name": "Heart", "shows": "a full heart"}, {"name": "Lost", "shows": "a broken heart"}]}),
        ),
        Expect("assets/lost.png: a broken heart"),
        end("five"),
        say(8, json!([])),
        Expect("Coins.score: always 0"),
        Call(
            "play",
            json!({"runs": [{"player": "goes right", "input": "0-40:Right", "ticks": 200}]}),
        ),
        Expect("Coins.score: 0 "),
        direct(),
        Expect("The coin is hard to take"),
        end("six"),
        direct(),
        end("seven"),
        direct(),
    ];
    let (session, script) = open(&game, steps, true);
    rest(&session);
    session.send(Command::Request("a coin game".into(), vec![]));
    let text = shown(&rest(&session));
    assert!(script.lock().unwrap().is_empty(), "{text}");
    assert!(
        forge::assets::describe(
            "heart.png",
            &std::fs::read(game.join("assets/heart.png")).unwrap()
        )
        .unwrap()
        .contains("192x192")
    );
    // What stays weak is told.
    assert!(text.contains("It is short."), "{text}");
    assert!(
        std::fs::read_to_string(game.join("design.md"))
            .unwrap()
            .starts_with("Promise: Run and grab.\nControls: Arrows")
    );
}

#[test]
fn the_fixed_prefix_fits_its_budget() {
    use forge::context::{PREFIX, estimate};
    let size = estimate(forge::worker::instructions())
        + estimate(&Value::from(forge::worker::tools().to_vec()).to_string());
    assert!(size <= PREFIX, "{size}");
}

#[test]
fn the_planner_knows_the_conversation_even_after_a_restart() {
    let game = game("talk");
    let answer = |text: &str| {
        Say(
            json!({"kind": "answer", "reply": text, "requirements": [], "questions": [], "tasks": []}),
        )
    };
    let (session, _) = open(
        &game,
        vec![answer("Crystals, a timer and moving traps.")],
        true,
    );
    rest(&session);
    session.send(Command::Request("an idea?".into(), vec![]));
    rest(&session);
    drop(session);
    let (session, script) = open(
        &game,
        vec![
            Expect("Forge: Crystals, a timer and moving traps."),
            answer("ok"),
        ],
        true,
    );
    rest(&session);
    session.send(Command::Request("do that".into(), vec![]));
    let text = shown(&rest(&session));
    assert!(script.lock().unwrap().is_empty(), "{text}");
}
