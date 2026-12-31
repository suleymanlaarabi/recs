//! A model that follows a script, and the change that the scripts make.
#![allow(dead_code)]
use forge::model::{Answer, Ear, Failure, Live, Model, Request, Usage};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub enum Step {
    Say(Value),
    Call(&'static str, Value),
    /// The last message must contain this, then the next step runs.
    Expect(&'static str),
    Fail(Failure),
    /// Heard before the answer.
    Hear(Live),
    /// Wait for the test.
    Hold(Arc<AtomicBool>),
}
use Step::*;

pub type Script = Arc<Mutex<VecDeque<Step>>>;

pub struct Actor(pub Script, pub Ear);

impl Model for Actor {
    fn respond(&mut self, request: &Request, _: &AtomicBool) -> Result<Answer, Failure> {
        let mut script = self.0.lock().unwrap();
        let size = request.instructions.len()
            + Value::from(request.input.to_vec()).to_string().len()
            + Value::from(request.tools.to_vec()).to_string().len();
        // A picture has a fixed price, whatever its bytes.
        let text = Value::from(request.input.to_vec()).to_string();
        let pictures: usize = text
            .split("data:image/png;base64,")
            .skip(1)
            .map(|data| data.find('"').unwrap_or(0))
            .sum();
        let size = size - pictures;
        assert!(size / 3 < forge::context::TOTAL, "{size} bytes were sent");
        loop {
            let item = match script.pop_front().expect("the script is over") {
                Say(value) => {
                    json!({"type": "message", "content": [{"type": "output_text", "text": value.to_string()}]})
                }
                Call(name, arguments) => {
                    json!({"type": "function_call", "call_id": "c", "name": name, "arguments": arguments.to_string()})
                }
                Expect(text) => {
                    let last = request.input.last().unwrap().to_string();
                    assert!(
                        last.contains(text),
                        "expected {text} in:\n{}",
                        last.replace("\\n", "\n")
                    );
                    continue;
                }
                Hear(live) => {
                    (self.1)(live);
                    continue;
                }
                Hold(gate) => {
                    while !gate.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    continue;
                }
                Fail(failure) => return Err(failure),
            };
            let input = size as u64 / 3;
            let usage = Usage {
                input,
                cached: input * 4 / 5,
                output: item.to_string().len() as u64 / 3,
                reasoning: 0,
            };
            (self.1)(Live::Cost(usage));
            return Ok(Answer {
                items: vec![item],
                usage,
            });
        }
    }

    /// A sheet of two squares, for two icons.
    fn draw(&mut self, sentence: &str, _: &AtomicBool) -> Result<(Vec<u8>, Usage), Failure> {
        assert!(
            sentence.contains("Row 1: a full heart; a broken heart."),
            "{sentence}"
        );
        let ink = |x: usize, y: usize| {
            (20..40).contains(&y) && ((10..40).contains(&x) || (80..110).contains(&x))
        };
        let pixels: Vec<u8> = (0..120 * 60)
            .flat_map(|at| {
                if ink(at % 120, at / 120) {
                    [200, 30, 80, 255]
                } else {
                    [0; 4]
                }
            })
            .collect();
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 120, 60);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        Ok((png, Usage::default()))
    }

    fn name(&self) -> String {
        "actor".into()
    }
}

/// The small game that the tests and the benches change.
pub fn coins(path: &std::path::Path) {
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/coins");
    forge::bench::start(path, Some(&from)).unwrap();
}

/// A path for one test, whose folder does not exist yet. All of them leave with
/// the program, whether its tests pass or not.
pub fn place(name: &str) -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    extern "C" fn clean() {
        let _ = std::fs::remove_dir_all(ROOT.get().unwrap());
    }
    let root = ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("forge-tests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    });
    static CLEAN: std::sync::Once = std::sync::Once::new();
    // SAFETY: `clean` only reads a path that is already set.
    CLEAN.call_once(|| assert_eq!(unsafe { libc::atexit(clean) }, 0));
    root.join(name)
}

pub fn game(name: &str) -> PathBuf {
    let path = place(&format!("session-{name}"));
    coins(&path);
    path
}

pub fn task() -> Value {
    json!({
        "title": "Red coins", "goal": "Add red coins that give three points", "modules": ["coins"], "new_modules": [],
        "cards": ["spawning"], "requirements": [0], "decision": "a red coin is worth three",
    })
}

pub fn plan(tasks: Vec<Value>) -> Value {
    json!({"kind": "work", "reply": "Red coins arrive.", "requirements": ["A red coin gives three points"], "questions": [], "tasks": tasks})
}

pub const TEST: &str = "scenario \"A red coin gives three points\"\nrequirement \"A red coin gives three points\"\ngiven spawn RedCoin(at: Vec3 {0, 0.5, 0}) {};\nat 20 expect Coins.score == 3\nend 20\n";

pub fn good() -> Value {
    plan(vec![task()])
}

pub fn edit(code: &str) -> Step {
    Call(
        "edit",
        json!({"operations": [{"op": "put", "module": "coins", "code": code, "address": null, "old": null, "new": null}]}),
    )
}

pub const RED_DONE: &str = "// How much a coin gives\nstruct Worth(points: u32 = 1)\nprefab RedCoin(at: Vec3) : CoinPiece(at: at) { Worth: {3} scale: 1.4 }\n\
    on Collected(e) as Score {\n    Coins.score += e.coin[Worth].points ?? 1;\n    e.coin.despawn_tree();\n    if Coins.score >= GOAL { finish(); } else { spawn CoinPiece(at: place(Coins.score)) {}; }\n}";

fn operation(op: &str, module: Value, address: Value, code: &str) -> Value {
    json!({"op": op, "module": module, "code": code, "address": address, "old": null, "new": null})
}

pub fn test(name: &str, text: &str) -> Step {
    Call(
        "edit",
        json!({"operations": [operation("test", Value::Null, json!(name), text)]}),
    )
}

/// The whole change, with its scenario.
pub fn done() -> Step {
    Call(
        "edit",
        json!({"operations": [
        operation("put", json!("coins"), Value::Null, RED_DONE), operation("test", Value::Null, json!("red_coin"), TEST)]}),
    )
}
