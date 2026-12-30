//! What a request costs, step by step. Each request leaves a folder in
//! `.forge/traces/`: every call to the model as it was sent and answered,
//! every try on the network, every run of the compiler. `forge trace` reads
//! it, `forge replay` plays it again without the model.
use crate::draft;
use crate::model::{Answer, Choice, Effort, Failure, Model, Request, Usage};
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::cell::RefCell;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Requests that a game remembers.
const KEPT: usize = 30;
/// The start of the request of a trace that continues an interrupted work.
pub const RESUMED: &str = "(resumed) ";

struct Run {
    folder: PathBuf,
    file: Mutex<std::fs::File>,
    start: Instant,
    calls: AtomicUsize,
}

/// The recording of one request, shared by the threads that work on it.
#[derive(Clone)]
pub struct Trace(Arc<Run>);

thread_local! {
    static CURRENT: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub fn folder(game: &Path) -> PathBuf {
    game.join(".forge/traces")
}

/// The recorded requests of a game, the oldest first.
pub fn runs(game: &Path) -> Vec<PathBuf> {
    let mut out: Vec<_> = std::fs::read_dir(folder(game))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("trace.jsonl").is_file())
        .collect();
    out.sort();
    out
}

/// Record this thread until `end`. A trace that cannot be written never stops the work.
pub fn begin(game: &Path, request: &str) {
    let old = runs(game);
    for path in old.iter().take(old.len().saturating_sub(KEPT - 1)) {
        let _ = std::fs::remove_dir_all(path);
    }
    let at = std::time::UNIX_EPOCH
        .elapsed()
        .map_or(0, |now| now.as_millis() as u64);
    let folder = folder(game).join(at.to_string());
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    for (name, bytes) in draft::read_game(game).unwrap_or_default() {
        // Assets are large and the game still has them.
        if !name.starts_with("assets/") {
            let path = folder.join("start").join(name);
            let _ = path.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(path, bytes);
        }
    }
    let Ok(file) = std::fs::File::create(folder.join("trace.jsonl")) else {
        return;
    };
    let trace = Trace(Arc::new(Run {
        folder,
        file: Mutex::new(file),
        start: Instant::now(),
        calls: AtomicUsize::new(0),
    }));
    follow(Some(trace));
    note(
        json!({"run": request, "at": at, "version": env!("CARGO_PKG_VERSION"), "debug": cfg!(debug_assertions)}),
    );
}

pub fn end(result: &str) {
    note(json!({"end": result}));
    follow(None);
}

pub fn current() -> Option<Trace> {
    CURRENT.with(|current| current.borrow().clone())
}

/// Make this thread write in the trace of another one.
pub fn follow(trace: Option<Trace>) {
    CURRENT.with(|current| *current.borrow_mut() = trace);
}

/// One line, with its time in milliseconds since the request.
pub fn note(mut line: Value) {
    let Some(Trace(run)) = current() else { return };
    line["t"] = json!(run.start.elapsed().as_millis() as u64);
    if let Ok(mut file) = run.file.lock() {
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

/// Time a step. Its line is written when it ends.
pub fn span<T>(name: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = work();
    note(json!({"span": name, "seconds": start.elapsed().as_secs_f64()}));
    out
}

/// Pictures leave the text and become files.
fn lighten(value: &mut Value, folder: &Path) {
    match value {
        Value::String(text) => {
            let Some(data) = text.strip_prefix("data:image/png;base64,") else {
                return;
            };
            let Ok(png) = base64::engine::general_purpose::STANDARD.decode(data) else {
                return;
            };
            let name: String = Sha256::digest(&png)
                .iter()
                .take(6)
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let name = format!("{name}.png");
            let _ = std::fs::write(folder.join(&name), png);
            *text = name;
        }
        Value::Array(list) => list.iter_mut().for_each(|value| lighten(value, folder)),
        Value::Object(fields) => fields.values_mut().for_each(|value| lighten(value, folder)),
        _ => {}
    }
}

/// A model whose calls are recorded.
pub struct Recorded(pub Box<dyn Model>);

impl Model for Recorded {
    fn respond(&mut self, request: &Request, stop: &AtomicBool) -> Result<Answer, Failure> {
        let Some(Trace(run)) = current() else {
            return self.0.respond(request, stop);
        };
        let number = run.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let kind = request.schema.map_or("worker", |(name, _)| name);
        let mut sent = json!({
            "kind": kind, "instructions": request.instructions, "input": request.input, "tools": request.tools,
            "effort": self.0.effort(request.effort).name(), "schema": request.schema.map(|(_, schema)| schema),
        });
        let bytes = sent.to_string().len();
        lighten(&mut sent, &run.folder);
        let _ = std::fs::write(
            run.folder.join(format!("{number:03}-request.json")),
            format!("{sent:#}"),
        );
        let start = Instant::now();
        let result = self.0.respond(request, stop);
        let mut line = json!({"call": number, "kind": kind, "model": self.0.name(), "bytes": bytes, "seconds": start.elapsed().as_secs_f64()});
        match &result {
            Ok(answer) => {
                let usage = answer.usage;
                line["usage"] = json!({"input": usage.input, "cached": usage.cached, "output": usage.output, "reasoning": usage.reasoning});
                line["tools"] = json!(
                    answer
                        .calls()
                        .iter()
                        .map(|call| call.name.clone())
                        .collect::<Vec<_>>()
                );
                let text = json!({"items": answer.items, "usage": line["usage"]});
                let _ = std::fs::write(
                    run.folder.join(format!("{number:03}-answer.json")),
                    format!("{text:#}"),
                );
            }
            Err(failure) => line["failure"] = json!(failure.to_string()),
        }
        note(line);
        result
    }

    fn draw(&mut self, sentence: &str, stop: &AtomicBool) -> Result<(Vec<u8>, Usage), Failure> {
        let start = Instant::now();
        let result = self.0.draw(sentence, stop);
        let failure = result.as_ref().err().map(Failure::to_string);
        note(
            json!({"picture": sentence, "seconds": start.elapsed().as_secs_f64(), "failure": failure}),
        );
        if let (Some(Trace(run)), Ok((png, _))) = (current(), &result) {
            let _ = std::fs::write(
                run.folder
                    .join(format!("sheet-{}.png", run.calls.load(Ordering::Relaxed))),
                png,
            );
        }
        result
    }

    fn name(&self) -> String {
        self.0.name()
    }

    fn choose(&mut self, choice: &Choice) -> Result<(), Failure> {
        self.0.choose(choice)
    }

    fn stale(&self) -> bool {
        self.0.stale()
    }

    fn effort(&self, asked: Effort) -> Effort {
        self.0.effort(asked)
    }
}

/// The answers of a recorded request, in their order.
pub struct Replay(std::vec::IntoIter<Answer>);

impl Replay {
    pub fn open(run: &Path) -> Self {
        let mut names: Vec<_> = std::fs::read_dir(run)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        names.retain(|path| path.to_string_lossy().ends_with("-answer.json"));
        names.sort();
        let read = |path: &PathBuf| -> Option<Answer> {
            let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            let count = |name: &str| value["usage"][name].as_u64().unwrap_or(0);
            let usage = Usage {
                input: count("input"),
                cached: count("cached"),
                output: count("output"),
                reasoning: count("reasoning"),
            };
            Some(Answer {
                items: value["items"].as_array()?.clone(),
                usage,
            })
        };
        Self(
            names
                .iter()
                .filter_map(read)
                .collect::<Vec<_>>()
                .into_iter(),
        )
    }
}

impl Model for Replay {
    fn respond(&mut self, _: &Request, _: &AtomicBool) -> Result<Answer, Failure> {
        self.0.next().ok_or_else(|| {
            Failure::Other(
                "the recording has no more answers: Forge now asks for more than it did then"
                    .into(),
            )
        })
    }

    fn name(&self) -> String {
        "replay".into()
    }
}

/// Where the time of a request went, in seconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cost {
    pub total: f64,
    /// Calls that the service answered, from the request to the last byte.
    pub model: f64,
    /// Failed tries, the waits between them and the first contact.
    pub network: f64,
    pub tools: f64,
    pub gate: f64,
    pub calls: usize,
    /// Tries that failed.
    pub failed: usize,
    pub usage: Usage,
}

impl Cost {
    pub fn json(&self) -> Value {
        json!({
            "total": self.total, "model": self.model, "network": self.network, "tools": self.tools, "gate": self.gate,
            "calls": self.calls, "failed_tries": self.failed,
            "input": self.usage.input, "cached": self.usage.cached, "output": self.usage.output, "reasoning": self.usage.reasoning,
        })
    }
}

pub fn lines(run: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(run.join("trace.jsonl")).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

pub fn cost(lines: &[Value]) -> Cost {
    let mut out = Cost::default();
    for line in lines {
        let seconds = line["seconds"].as_f64().unwrap_or(0.0);
        out.total = out.total.max(line["t"].as_f64().unwrap_or(0.0) / 1000.0);
        if line["call"].is_u64() {
            let count = |name: &str| line["usage"][name].as_u64().unwrap_or(0);
            out.calls += 1;
            out.model += seconds;
            out.usage += Usage {
                input: count("input"),
                cached: count("cached"),
                output: count("output"),
                reasoning: count("reasoning"),
            };
        } else if line["try"].is_string() {
            if line["why"].is_string() {
                let lost = seconds + line["wait"].as_f64().unwrap_or(0.0);
                out.failed += 1;
                out.network += lost;
                // A failed try is inside the time of its call, except those of the first contact.
                if line["try"] == "answer" {
                    out.model -= lost;
                }
            } else if line["try"] == "models" {
                out.network += seconds;
            }
        } else if let Some(name) = line["span"].as_str() {
            match name.split_once(' ') {
                Some(("tool", _)) => out.tools += seconds,
                _ if name == "gate" => out.gate += seconds,
                _ => {}
            }
        }
    }
    out
}

/// The whole request for a reader: each step at its time, then the sums.
pub fn report(run: &Path) -> String {
    let lines = lines(run);
    let mut out = String::new();
    for line in &lines {
        let seconds = line["seconds"].as_f64().unwrap_or(0.0);
        let at = line["t"].as_f64().unwrap_or(0.0) / 1000.0;
        let number = |value: &Value| value.as_f64().map_or("-".into(), |n| format!("{n:.1}"));
        let text = if let Some(request) = line["run"].as_str() {
            let slow = if line["debug"] == true {
                " (debug build of Forge)"
            } else {
                ""
            };
            format!("{}{slow}", crate::context::cut(request, 200))
        } else if line["call"].is_u64() {
            let usage = &line["usage"];
            let tools = line["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let end = line["failure"]
                .as_str()
                .map_or(tools, |why| format!("FAILED {why}"));
            format!(
                "call {} {} {seconds:.1}s, in {} ({} cached), out {} ({} reasoning) {end}",
                line["call"],
                line["kind"].as_str().unwrap_or(""),
                usage["input"],
                usage["cached"],
                usage["output"],
                usage["reasoning"]
            )
        } else if let Some(name) = line["try"].as_str() {
            let marks = format!(
                "token {}s, headers {}s, first text {}s, longest silence {}s",
                number(&line["token"]),
                number(&line["headers"]),
                number(&line["first"]),
                number(&line["silence"])
            );
            match line["why"].as_str() {
                Some(why) => format!(
                    "  ! try {name} lost {seconds:.1}s ({marks}): {why}, waits {}s",
                    number(&line["wait"])
                ),
                None => format!("  try {name} {seconds:.1}s ({marks})"),
            }
        } else if let Some(name) = line["span"].as_str() {
            format!("  {name} {seconds:.1}s")
        } else if let Some(end) = line["end"].as_str() {
            format!("end: {end}")
        } else {
            continue;
        };
        out += &format!("{at:7.1}  {text}\n");
    }
    let cost = cost(&lines);
    let other = (cost.total - cost.model - cost.network - cost.tools - cost.gate).max(0.0);
    let share = |seconds: f64| {
        format!(
            "{seconds:7.1}s {:3.0}%",
            100.0 * seconds / cost.total.max(0.001)
        )
    };
    out += &format!(
        "\nmodel    {}  {} calls\nnetwork  {}  {} failed tries\ntools    {}\ngate     {}\nother    {}\ntotal    {:7.1}s\ntokens   {} in, {} cached, {} out, {} of them reasoning\n",
        share(cost.model),
        cost.calls,
        share(cost.network),
        cost.failed,
        share(cost.tools),
        share(cost.gate),
        share(other),
        cost.total,
        cost.usage.input,
        cost.usage.cached,
        cost.usage.output,
        cost.usage.reasoning
    );
    out
}
