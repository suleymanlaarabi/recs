//! A model that follows a script, and the change that the scripts make.
#![allow(dead_code)]
use forge::model::{Answer, Failure, Model, Request, Usage};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub enum Step {
    Say(Value),
    Call(&'static str, Value),
    /// The last message must contain this, then the next step runs.
    Expect(&'static str),
    Fail(Failure),
}
use Step::*;

pub type Script = Arc<Mutex<VecDeque<Step>>>;

pub struct Actor(pub Script);

impl Model for Actor {
    fn respond(&mut self, request: &Request, _: &AtomicBool) -> Result<Answer, Failure> {
        let mut script = self.0.lock().unwrap();
        let size = request.instructions.len() + Value::from(request.input.to_vec()).to_string().len() + Value::from(request.tools.to_vec()).to_string().len();
        assert!(size / 3 < 31_000, "{size} bytes were sent");
        loop {
            let item = match script.pop_front().expect("the script is over") {
                Say(value) => json!({"type": "message", "content": [{"type": "output_text", "text": value.to_string()}]}),
                Call(name, arguments) => json!({"type": "function_call", "call_id": "c", "name": name, "arguments": arguments.to_string()}),
                Expect(text) => {
                    let last = request.input.last().unwrap().to_string();
                    assert!(last.contains(text), "expected {text} in:\n{}", last.replace("\\n", "\n"));
                    continue;
                }
                Fail(failure) => return Err(failure),
            };
            return Ok(Answer { items: vec![item], usage: Usage::default() });
        }
    }

    fn name(&self) -> String {
        "actor".into()
    }
}

pub fn game(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("forge-session-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    forge::game::create(&path, "topview", "Test").unwrap();
    path
}

pub const RED: &str = "prefab RedCoin(at: Vec3) : CoinPiece(at: at) {}";

pub fn task(contract: Value, scenario: &str) -> Value {
    json!({
        "goal": "Add red coins that give three points", "modules": ["coins"], "new_modules": [], "targets": ["coins.Score", "coins.CoinPiece"],
        "cards": ["spawning"], "requirements": [0], "contract": contract,
        "scenarios": [{"name": "Red coin", "text": scenario}], "decision": "a red coin is worth three",
    })
}

pub fn plan(tasks: Vec<Value>) -> Value {
    json!({"kind": "work", "reply": "Red coins arrive.", "requirements": ["A red coin gives three points"], "questions": [], "tasks": tasks})
}

pub const TEST: &str = "scenario \"A red coin gives three points\"\nrequirement \"A red coin gives three points\"\ngiven spawn RedCoin(at: Vec3 {0, 0.5, 0}) {};\nat 20 expect score == 3\nend 20\n";

pub fn good() -> Value {
    plan(vec![task(json!([{"module": "coins", "code": RED}]), TEST)])
}

pub fn edit(code: &str) -> Step {
    Call("edit", json!({"operations": [{"op": "put", "module": "coins", "code": code, "address": null, "old": null, "new": null}]}))
}

pub const RED_DONE: &str = "// How much a coin gives\nstruct Worth(points: u32 = 1)\nprefab RedCoin(at: Vec3) : CoinPiece(at: at) { Worth: {3} color: #ef233c }\n\
    on Collected(e) as Score {\n    score += e.coin[Worth].points ?? 1;\n    despawn e.coin;\n    if score >= GOAL { finish(); } else { spawn CoinPiece(at: place(score)) {}; }\n}";
