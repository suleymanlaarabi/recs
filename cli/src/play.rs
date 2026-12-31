//! `recs play`: run scenarios of `src/inspect/play.rs`, each with its input, again
//! without it, and once per image. The status is 1 when an expectation fails.
use super::{FILE, Folder, build_in, failure};
use recs::inspect::{Interface, Scenario, print_state, stage};
use recs::native::CompileError;
use recs::source::{Program, diagnostics_json};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

/// What a run prints beyond the checks, kept from its end.
const OUTPUT: usize = 4096;

/// Games that run at once. A scenario is one, one more without its input, and one
/// per image.
const TOGETHER: usize = 6;
static RUNNING: Mutex<usize> = Mutex::new(0);
static FREE: Condvar = Condvar::new();

/// Run a game to its end when its turn comes.
fn in_turn(command: &mut Command) -> Result<Output, String> {
    let mut running = FREE
        .wait_while(RUNNING.lock().unwrap(), |running| *running >= TOGETHER)
        .unwrap();
    *running += 1;
    drop(running);
    let output = command.output();
    *RUNNING.lock().unwrap() -= 1;
    FREE.notify_one();
    output.map_err(|error| format!("cannot run the game: {error}"))
}

pub struct Options {
    scenarios: Vec<PathBuf>,
    json: bool,
    state: Option<String>,
    images: Option<PathBuf>,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Self> {
        let mut out = Self {
            scenarios: vec![args.next()?.into()],
            json: false,
            state: None,
            images: None,
        };
        while let Some(flag) = args.next() {
            match flag.to_str() {
                Some("--json") => out.json = true,
                Some("--state") => out.state = Some(args.next()?.into_string().ok()?),
                Some("--images") => out.images = Some(args.next()?.into()),
                Some(flag) if flag.starts_with("--") => return None,
                _ => out.scenarios.push(flag.into()),
            }
        }
        Some(out)
    }
}

enum Failure {
    Message(String),
    Compile(Box<Program>, Vec<(usize, usize)>, CompileError),
}

/// A scenario of the command, by its place there.
struct Case {
    index: usize,
    scenario: Scenario,
}

/// One compilation of the game plays every scenario.
pub fn play(path: &Path, options: &Options) -> Result<u8, ()> {
    let good = Mutex::new(true);
    // A report leaves as soon as it is known: a later run that hangs hides nothing.
    let tell = |index: usize, mut report: Value| {
        let mut good = good.lock().unwrap();
        *good &= report["ok"] == true;
        report["file"] = json!(options.scenarios[index]);
        if options.json {
            println!("{report}");
        } else {
            print(&report);
        }
    };
    let mut cases = Vec::new();
    for (index, file) in options.scenarios.iter().enumerate() {
        let text = std::fs::read_to_string(file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()));
        match text.and_then(|text| Scenario::parse(&text)) {
            Ok(scenario) => cases.push(Case { index, scenario }),
            Err(message) => tell(index, json!({"ok": false, "error": message})),
        }
    }
    all(path, cases, options, &tell);
    let good = *good.lock().unwrap();
    Ok(u8::from(!good))
}

/// Play together what compiles together. A scenario that does not compile is
/// told, and the others go on without it.
fn all(path: &Path, mut cases: Vec<Case>, options: &Options, tell: &(dyn Fn(usize, Value) + Sync)) {
    let everyone = |cases: &[Case], report: Value| {
        cases
            .iter()
            .for_each(|case| tell(case.index, report.clone()))
    };
    while !cases.is_empty() {
        let folder = match Folder::new() {
            Ok(folder) => folder,
            Err(error) => {
                return everyone(&cases, json!({"ok": false, "error": error.to_string()}));
            }
        };
        // A value that cannot be printed only costs its text.
        let game = match build(path, &cases, options, &folder.0, true) {
            Err(Failure::Compile(_, _, CompileError::Frontend(_))) => {
                build(path, &cases, options, &folder.0, false)
            }
            result => result,
        };
        let (program, lines, error) = match game {
            Ok(game) => return run_all(&game, &cases, options, tell),
            Err(Failure::Message(message)) => {
                return everyone(&cases, json!({"ok": false, "error": message}));
            }
            Err(Failure::Compile(program, lines, error)) => (program, lines, error),
        };
        let source = program.source(FILE);
        let found = match &error {
            CompileError::Frontend(found) | CompileError::Unsupported(found) => {
                diagnostics_json(&source, found)
            }
            CompileError::Defect(message) => {
                return everyone(&cases, json!({"ok": false, "error": message}));
            }
        };
        if !options.json {
            failure(&source, error);
        }
        let mut wrong: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
        for mut error in found.as_array().cloned().unwrap_or_default() {
            // The generated file points at the line that asked for it.
            if error["at"]["file"] == "scenario" {
                let line = error["at"]["line"].as_u64().unwrap_or(1) as usize - 1;
                let (case, line) = lines.get(line).copied().unwrap_or_default();
                error["at"]["line"] = json!(line);
                wrong.entry(case).or_default().push(error);
            }
        }
        if wrong.is_empty() {
            if cases.len() == 1 {
                return everyone(&cases, json!({"ok": false, "errors": found}));
            }
            // The game is wrong, or one of them makes it so.
            for case in cases {
                all(path, vec![case], options, tell);
            }
            return;
        }
        for (position, case) in std::mem::take(&mut cases).into_iter().enumerate() {
            match wrong.remove(&position) {
                Some(errors) => tell(case.index, json!({"ok": false, "errors": errors})),
                None => cases.push(case),
            }
        }
    }
}

fn build(
    path: &Path,
    cases: &[Case],
    options: &Options,
    folder: &Path,
    values: bool,
) -> Result<PathBuf, Failure> {
    let mut program = Program::load(path).map_err(Failure::Message)?;
    if let Some(names) = &options.state {
        print_state(&mut program, names).map_err(Failure::Message)?;
    }
    let scenarios: Vec<_> = cases.iter().map(|case| &case.scenario).collect();
    let lines = stage(&mut program, &scenarios, values).map_err(Failure::Message)?;
    build_in(folder, &program).map_err(|error| Failure::Compile(Box::new(program), lines, error))
}

fn run_all(game: &Path, cases: &[Case], options: &Options, tell: &(dyn Fn(usize, Value) + Sync)) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..TOGETHER.min(cases.len()) {
            scope.spawn(|| {
                loop {
                    let chosen = next.fetch_add(1, Ordering::Relaxed);
                    let Some(case) = cases.get(chosen) else { break };
                    let report = run(game, chosen, case, options);
                    tell(
                        case.index,
                        report.unwrap_or_else(|message| json!({"ok": false, "error": message})),
                    );
                }
            });
        }
    });
}

fn run(game: &Path, chosen: usize, case: &Case, options: &Options) -> Result<Value, String> {
    let scenario = &case.scenario;
    let play = |ticks: u64, input: bool, image: Option<&Path>| {
        let mut command = Command::new(game);
        command.env("RECS_CHOSEN", chosen.to_string());
        command.args([
            "--ticks",
            &ticks.to_string(),
            "--tick-period",
            &scenario.step,
        ]);
        if input && !scenario.input.is_empty() {
            command.args(["--input", &scenario.input]);
        }
        if let Some(image) = image {
            command.arg("--screenshot").arg(image);
        }
        command.stdin(Stdio::null());
        command
    };
    let (main, alone, pictures) = std::thread::scope(|scope| {
        let start = |mut game: Command| scope.spawn(move || in_turn(&mut game));
        let main = start(play(scenario.end, true, None));
        let alone = (!scenario.input.is_empty() && !scenario.expect.is_empty())
            .then(|| start(play(scenario.end, false, None)));
        let mut pictures = Vec::new();
        for (index, image) in scenario.images.iter().enumerate() {
            let Some(folder) = &options.images else { break };
            let file = folder.join(format!("{}-{index}.png", case.index));
            pictures.push((
                image,
                file.clone(),
                start(play(image.tick, true, Some(&file))),
            ));
        }
        let pictures: Vec<_> = pictures
            .into_iter()
            .map(|(i, f, run)| (i, f, run.join().unwrap()))
            .collect();
        (
            main.join().unwrap(),
            alone.map(|run| run.join().unwrap()),
            pictures,
        )
    });
    let main = main?;
    let checks = results(&main, scenario);
    let failed = |output: &Output| {
        (!output.status.success()).then(|| {
            let text = String::from_utf8_lossy(&output.stderr);
            // The noise of a machine without a sound card hides the reason.
            let text = text
                .lines()
                .filter(|line| !line.starts_with("ALSA lib"))
                .collect::<Vec<_>>()
                .join("\n");
            let text = text.trim();
            if text.is_empty() {
                format!("the game stopped with {}", output.status)
            } else {
                text.into()
            }
        })
    };
    let runtime = failed(&main);
    let expectations: Vec<_> = (scenario.expect.iter().zip(&checks))
        .map(|(expect, (passed, value))| {
            json!({"line": expect.line, "tick": expect.tick, "condition": expect.condition,
                "passed": passed, "value": value})
        })
        .collect();
    // A test that passes without playing proves nothing.
    let needs_input = match alone {
        Some(output) => Some(
            results(&output?, scenario)
                .iter()
                .any(|(passed, _)| *passed != Some(true)),
        ),
        None => None,
    };
    let mut interface = Interface::default();
    for line in String::from_utf8_lossy(&main.stdout).lines() {
        interface.read(line);
    }
    let interface: Vec<_> = (interface.faults().into_iter())
        .map(|(tick, faults, words)| json!({"tick": tick, "faults": faults, "words": words}))
        .collect();
    let mut images = Vec::new();
    for (image, file, output) in pictures {
        let error = failed(&output?);
        images.push(
            json!({"tick": image.tick, "sentence": image.sentence, "file": file, "error": error}),
        );
    }
    let mut ok = runtime.is_none() && checks.iter().all(|(passed, _)| *passed == Some(true));
    ok &= needs_input != Some(false) && images.iter().all(|image| image["error"].is_null());
    Ok(json!({
        "ok": ok,
        "scenario": scenario.title,
        "requirement": scenario.requirement,
        "expectations": expectations,
        "needs_input": needs_input,
        "runtime_error": runtime,
        "images": images,
        "interface": interface,
        "output": tail(&main),
    }))
}

/// The answer and the value of each check. A tick that never came has none.
fn results(output: &Output, scenario: &Scenario) -> Vec<(Option<bool>, Option<String>)> {
    let mut out = vec![(None, None); scenario.expect.len()];
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((index, rest)) = (line.strip_prefix("@play ").or(line.strip_prefix("@value ")))
            .and_then(|rest| rest.split_once(' '))
        else {
            continue;
        };
        if let Some(check) = index
            .parse()
            .ok()
            .and_then(|index: usize| out.get_mut(index))
        {
            if line.starts_with("@play") {
                check.0 = Some(rest == "true");
            } else {
                check.1 = Some(rest.to_owned());
            }
        }
    }
    out
}

fn tail(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<_> = text
        .lines()
        .filter(|line| {
            !line.starts_with("@play ") && !line.starts_with("@value ") && !line.starts_with("@ui ")
        })
        .collect();
    let text = lines.join("\n");
    let mut start = text.len().saturating_sub(OUTPUT);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn print(report: &Value) {
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    println!(
        "{}: {}",
        text(&report["scenario"]),
        if report["ok"] == true {
            "passed"
        } else {
            "failed"
        }
    );
    for check in report["expectations"].as_array().into_iter().flatten() {
        let state = match check["passed"].as_bool() {
            Some(true) => "ok",
            Some(false) => "FALSE",
            None => "not reached",
        };
        let value = check["value"]
            .as_str()
            .map_or(String::new(), |value| format!("  (was {value})"));
        println!(
            "  at {} {}: {state}{value}",
            check["tick"],
            text(&check["condition"])
        );
    }
    if report["needs_input"] == false {
        println!("  every expectation also passes without the input: the scenario proves nothing");
    }
    for image in report["images"].as_array().into_iter().flatten() {
        println!(
            "  image {} at {}: {}",
            text(&image["file"]),
            image["tick"],
            text(&image["sentence"])
        );
    }
    for moment in report["interface"].as_array().into_iter().flatten() {
        for fault in moment["faults"].as_array().into_iter().flatten() {
            println!("  interface at {}: {}", moment["tick"], text(fault));
        }
    }
    if let Some(error) = report["runtime_error"]
        .as_str()
        .or(report["error"].as_str())
    {
        println!("{error}");
    }
    if report["output"] != "" {
        println!("{}", text(&report["output"]));
    }
}
