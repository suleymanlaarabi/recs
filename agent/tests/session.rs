//! Whole sessions with a model that follows a script. No network.
mod common;
use common::*;
use forge::draft::History;
use forge::items::scan;
use forge::model::Failure;
use forge::plan::Plan;
use forge::session::{Command, Event, Session};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use Step::*;

fn open(game: &PathBuf, steps: Vec<Step>, alone: bool) -> (Session, Script) {
    let script: Script = Arc::new(Mutex::new(steps.into()));
    let actor = script.clone();
    let session = Session::open(game, Box::new(move || Ok(Box::new(Actor(actor.clone())))), alone, || {}).unwrap();
    (session, script)
}

/// Every event until the session rests.
fn rest(session: &Session) -> Vec<Event> {
    let mut out = Vec::new();
    loop {
        let event = session.events.recv_timeout(Duration::from_secs(60)).expect("the session is silent");
        if matches!(event, Event::Idle) {
            return out;
        }
        out.push(event);
    }
}

fn shown(events: &[Event]) -> String {
    events.iter().map(|event| format!("{}\n", event.json())).collect()
}

#[test]
fn a_request_becomes_an_accepted_change() {
    let game = game("accepted");
    let before = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    let steps = vec![
        // A forgotten wish, an unknown name and a test that proves nothing go back to the planner.
        Say(json!({"kind": "work", "reply": "", "requirements": ["a", "b"], "questions": [], "tasks": [task(json!([]), TEST)]})),
        Expect("no task covers requirement 1: b"),
        Say(plan(vec![task(json!([]), TEST)])),
        Expect("RedCoin"),
        Say(plan(vec![task(json!([]), "scenario \"x\"\nat 5 expect score == 0\n")])),
        Expect("already passes before the work"),
        Say(good()),
        Expect("spawn CoinPiece(at: place(score))"),
        Call("view", json!({"names": ["coins.Collect"]})),
        Expect("system Collect"),
        Call("view", json!({"names": ["coins.Collect"]})),
        Expect("You already did exactly this"),
        edit("on Collected(e) as Score { scroe += 3; }"),
        Expect("coins.score"),
        edit("on Collected(e) as Score { score += 3; transition Game.Over; }"),
        Expect("R2: `coins.Score` writes `game.Game`"),
        Call("finish", json!({"summary": "x"})),
        Expect("does not compile"),
        edit(RED_DONE),
        Expect("the game compiles"),
        Call("play", json!({"scenario": "red_coin", "state": ["score"], "image": false})),
        Expect("ok   at 20 expect score == 3"),
        Call("finish", json!({"summary": "Les pièces rouges valent trois points."})),
    ];
    let (session, script) = open(&game, steps, true);
    rest(&session);
    session.send(Command::Request("des pièces rouges".into(), vec![]));
    let events = rest(&session);
    let text = shown(&events);
    assert!(events.iter().any(|e| matches!(e, Event::Accepted { summary, images, .. } if summary.contains("rouges") && images.len() == 1)), "{text}");
    assert!(script.lock().unwrap().is_empty(), "{text}");
    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    assert!(code.contains("private struct Worth"), "{code}");
    assert!(std::fs::read_to_string(game.join("decisions.md")).unwrap().contains("coins: a red coin is worth three"));
    assert!(game.join("tests/red_coin.play").exists() && !game.join(".forge/draft").exists());
    // Declarations that the task did not touch keep every byte.
    for item in scan(&before).unwrap().iter().filter(|item| item.name != "Score") {
        assert!(code.contains(&before[item.whole()]), "{}", item.name);
    }
    session.send(Command::Undo);
    rest(&session);
    assert_eq!(std::fs::read_to_string(game.join("coins.ecs")).unwrap(), before);
    session.send(Command::Redo);
    rest(&session);
    assert_eq!(std::fs::read_to_string(game.join("coins.ecs")).unwrap(), code);
    assert!(std::fs::read_to_string(game.join(".forge/session.jsonl")).unwrap().contains("RedCoin"));
}

#[test]
fn a_pause_keeps_the_work_for_another_session() {
    let game = game("pause");
    let steps = vec![Say(good()), edit(RED_DONE), Fail(Failure::PlanLimit)];
    let (session, _) = open(&game, steps, false);
    rest(&session);
    session.send(Command::Request("red coins".into(), vec![]));
    assert!(shown(&rest(&session)).contains("limit of your ChatGPT plan"));
    drop(session);
    // The user changes another declaration in the meantime.
    let hud = std::fs::read_to_string(game.join("coins.ecs")).unwrap().replace("REACH: f32 = 0.8", "REACH: f32 = 0.9");
    std::fs::write(game.join("coins.ecs"), hud).unwrap();
    let (session, script) = open(&game, vec![Expect("RedCoin"), Call("finish", json!({"summary": "done"}))], false);
    assert!(shown(&rest(&session)).contains("\"interrupted\""));
    session.send(Command::Resume);
    let text = shown(&rest(&session));
    assert!(text.contains("\"accepted\""), "{text}");
    assert!(script.lock().unwrap().is_empty());
    let code = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    assert!(code.contains("REACH: f32 = 0.9") && code.contains("Worth"), "{code}");
}

#[test]
fn a_task_that_never_works_stops_with_what_is_missing() {
    let game = game("fails");
    let before = std::fs::read_to_string(game.join("coins.ecs")).unwrap();
    let bad = || (0..3).map(|_| edit("on Collected(e) as Score { scroe += 3; }"));
    let mut steps = vec![Say(good())];
    for _ in 0..3 {
        steps.extend(bad().take(1));
        steps.push(edit("on Collected(e) as Score { scroe += 4; }"));
        steps.push(edit("on Collected(e) as Score { scroe += 5; }"));
    }
    steps.push(Expect("A task that failed three times"));
    steps.push(Say(good()));
    for _ in 0..3 {
        steps.extend(bad().take(1));
        steps.push(edit("on Collected(e) as Score { scroe += 4; }"));
        steps.push(edit("on Collected(e) as Score { scroe += 5; }"));
    }
    let (session, script) = open(&game, steps, true);
    rest(&session);
    session.send(Command::Request("red coins".into(), vec![]));
    let text = shown(&rest(&session));
    assert!(text.contains("\"failed\"") && script.lock().unwrap().is_empty(), "{text}");
    assert_eq!(std::fs::read_to_string(game.join("coins.ecs")).unwrap(), before);
    assert_eq!(History::open(&game).entries.len(), 1);
}

#[test]
fn questions_answers_and_a_long_plan_wait_for_the_user() {
    let game = game("long");
    let mut first = good();
    first["questions"] = json!([{"question": "How many?", "default": "one"}]);
    let mut long = good();
    let extra = |name: &str| {
        let mut task = task(json!([]), TEST);
        task["goal"] = json!(name);
        task
    };
    long["tasks"].as_array_mut().unwrap().extend([extra("second"), extra("third")]);
    let steps = vec![
        Say(first),
        Expect("How many? five"),
        Say(long),
        Call("dispute", json!({"scenario": "red_coin", "reason": "three is wrong"})),
        Expect("three is wrong"),
        Say(json!({"stands": true, "why": "three was asked", "text": ""})),
        Expect("the scenario stands: three was asked"),
        edit(RED_DONE),
        Call("finish", json!({"summary": "done"})),
        Say(json!({"kind": "answer", "reply": "Ten coins.", "requirements": [], "questions": [], "tasks": []})),
    ];
    let (session, script) = open(&game, steps, false);
    rest(&session);
    session.send(Command::Request("red coins".into(), vec![forge::session::Attachment { text: "entity coin".into(), image: None }]));
    let mut waited = None;
    while waited.is_none() {
        match session.events.recv_timeout(Duration::from_secs(60)).unwrap() {
            Event::Questions(list) => {
                assert_eq!(list[0].1, "one");
                session.send(Command::Answers(vec!["five".into()]));
            }
            Event::Plan { plan, waiting: true } => waited = Some(plan),
            Event::Paused(why) => panic!("{why}"),
            _ => {}
        }
    }
    let plan = waited.unwrap();
    session.send(Command::Approve(Box::new(Plan { tasks: plan.tasks[..1].to_vec(), ..plan })));
    let text = shown(&rest(&session));
    assert!(text.contains("\"accepted\""), "{text}");
    session.send(Command::Request("how many coins to win?".into(), vec![]));
    assert!(shown(&rest(&session)).contains("Ten coins."));
    assert!(script.lock().unwrap().is_empty());
}

#[test]
fn the_fixed_prefix_fits_its_budget() {
    use forge::context::{PREFIX, estimate};
    let size = estimate(forge::worker::instructions()) + estimate(&Value::from(forge::worker::tools().to_vec()).to_string());
    assert!(size <= PREFIX, "{size}");
}

#[test]
fn the_planner_knows_the_conversation_even_after_a_restart() {
    let game = game("talk");
    let answer = |text: &str| Say(json!({"kind": "answer", "reply": text, "requirements": [], "questions": [], "tasks": []}));
    let (session, _) = open(&game, vec![answer("Crystals, a timer and moving traps.")], true);
    rest(&session);
    session.send(Command::Request("an idea?".into(), vec![]));
    rest(&session);
    drop(session);
    let (session, script) = open(&game, vec![Expect("Forge: Crystals, a timer and moving traps."), answer("ok")], true);
    rest(&session);
    session.send(Command::Request("do that".into(), vec![]));
    let text = shown(&rest(&session));
    assert!(script.lock().unwrap().is_empty(), "{text}");
}
