//! What a request leaves behind, and what can be done with it. No network.
mod common;
use Step::*;
use common::*;
use forge::bench;
use forge::model::Failure;
use forge::sandbox::Folder;
use forge::session::Session;
use forge::trace;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

fn count(lines: &[Value], test: impl Fn(&Value) -> bool) -> usize {
    lines.iter().filter(|line| test(line)).count()
}

#[test]
fn a_request_leaves_a_trace_that_plays_again() {
    let game = game("trace");
    let mut change = json!({"operations": [
        {"op": "put", "module": "coins", "code": RED_DONE, "address": null, "old": null, "new": null},
        {"op": "test", "module": null, "code": TEST, "address": "red_coin", "old": null, "new": null}]});
    change["look"] = json!({"ticks": 90, "input": "5-20:Right"});
    let steps = vec![
        Say(good()),
        Call("edit", change),
        // One answer changes the game and sees it.
        Expect("score: "),
        Call("finish", json!({"summary": "done"})),
    ];
    let script: Script = Arc::new(Mutex::new(steps.into()));
    let session = Session::open(
        &game,
        Box::new(move |_, ear| Ok(Box::new(Actor(script.clone(), ear)))),
        true,
        || {},
    )
    .unwrap();
    assert!(bench::drive(&session, "red coins", |_| {}).0);

    let run = trace::runs(&game).pop().unwrap();
    let lines = trace::lines(&run);
    assert_eq!(lines[0]["run"], "red coins");
    assert_eq!(lines.last().unwrap()["end"], "done");
    assert_eq!(count(&lines, |line| line["call"].is_u64()), 3);
    assert_eq!(count(&lines, |line| line["span"] == "gate"), 1);
    // The runs of the threads are there too: both games are measured.
    assert!(
        count(&lines, |line| line["span"] == "recs run") >= 3,
        "{lines:?}"
    );
    let sent = std::fs::read_to_string(run.join("003-request.json")).unwrap();
    assert!(
        sent.contains(".png") && !sent.contains("base64"),
        "pictures are files"
    );
    let cost = trace::cost(&lines);
    assert!(
        cost.calls == 3
            && cost.gate > 0.0
            && cost.tools > 0.0
            && cost.total >= cost.gate + cost.tools
    );

    let work = Folder::new().unwrap();
    let again = trace::lines(&bench::replay(&game, &run, &work).unwrap());
    assert_eq!(again.last().unwrap()["end"], "done", "{again:?}");
    assert_eq!(trace::cost(&again).calls, 3);
}

#[test]
fn a_failure_ends_its_trace() {
    let game = game("trace-failure");
    let script: Script = Arc::new(Mutex::new(
        vec![Fail(Failure::Network("cut".into()))].into(),
    ));
    let session = Session::open(
        &game,
        Box::new(move |_, ear| Ok(Box::new(Actor(script.clone(), ear)))),
        true,
        || {},
    )
    .unwrap();
    assert!(!bench::drive(&session, "x", |_| {}).0);
    let lines = trace::lines(&trace::runs(&game).pop().unwrap());
    assert!(
        lines.last().unwrap()["end"]
            .as_str()
            .unwrap()
            .contains("cut")
    );
}

#[test]
fn lost_tries_count_as_network() {
    let lines = [
        json!({"try": "models", "why": null, "seconds": 1.0, "t": 1000}),
        json!({"try": "answer", "why": "network: cut", "seconds": 10.0, "wait": 0.5, "t": 11000}),
        json!({"try": "answer", "why": null, "seconds": 2.0, "t": 13500}),
        json!({"call": 1, "seconds": 12.5, "usage": {"output": 5}, "t": 13500}),
    ];
    let cost = trace::cost(&lines);
    assert_eq!(
        (cost.network, cost.model, cost.total, cost.failed),
        (11.5, 2.0, 13.5, 1)
    );
}

#[test]
fn the_cases_are_valid() {
    let cases = bench::cases(&Path::new(env!("CARGO_MANIFEST_DIR")).join("bench")).unwrap();
    assert!(
        cases.len() >= 5
            && cases
                .iter()
                .all(|case| case.start.as_ref().is_none_or(|start| start.is_dir()))
    );
    let rows = [
        json!({"case": "a", "ok": true, "total": 4.0}),
        json!({"case": "a", "ok": false, "total": 8.0}),
    ];
    let table = bench::table(&rows, &rows[..1]);
    assert!(
        table.contains("1/2") && table.contains("4.0 > 6.0"),
        "{table}"
    );
}
