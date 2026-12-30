//! `recs play`: run a scenario of `src/inspect/play.rs`, with its input, again
//! without it, and once per image. The status is 1 when an expectation fails.
use super::{FILE, Folder, build_in, failure};
use recs::inspect::{Interface, Scenario, print_state, stage};
use recs::native::CompileError;
use recs::source::{Diagnostic, FileId, Program, diagnostics_json};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

/// What a run prints beyond the checks, kept from its end.
const OUTPUT: usize = 4096;

pub struct Options {
    scenario: PathBuf,
    json: bool,
    state: Option<String>,
    images: Option<PathBuf>,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Self> {
        let mut out = Self { scenario: args.next()?.into(), json: false, state: None, images: None };
        while let Some(flag) = args.next() {
            match flag.to_str()? {
                "--json" => out.json = true,
                "--state" => out.state = Some(args.next()?.into_string().ok()?),
                "--images" => out.images = Some(args.next()?.into()),
                _ => return None,
            }
        }
        Some(out)
    }
}

enum Failure {
    Message(String),
    Compile(Box<Program>, Vec<usize>, CompileError),
}

pub fn play(path: &Path, options: &Options) -> Result<u8, ()> {
    let text = std::fs::read_to_string(&options.scenario)
        .map_err(|error| format!("cannot read {}: {error}", options.scenario.display()));
    let result = text
        .and_then(|text| Scenario::parse(&text))
        .map_err(Failure::Message)
        .and_then(|scenario| run(path, &scenario, options));
    let report = match result {
        Ok(report) => report,
        Err(Failure::Message(message)) if options.json => json!({"ok": false, "error": message}),
        Err(Failure::Message(message)) => {
            eprintln!("{message}");
            return Err(());
        }
        Err(Failure::Compile(program, lines, error)) => {
            let source = program.source(FILE);
            if !options.json {
                failure(&source, error);
                return Err(());
            }
            match error {
                CompileError::Frontend(found) | CompileError::Unsupported(found) => {
                    json!({"ok": false, "errors": in_scenario(diagnostics_json(&source, &found), &lines)})
                }
                CompileError::Defect(message) => json!({"ok": false, "error": message}),
            }
        }
    };
    if options.json {
        println!("{report}");
    } else {
        print(&report);
    }
    Ok(u8::from(report["ok"] != true))
}

/// Diagnostics of the generated file point at the line that asked for it.
fn in_scenario(mut found: Value, lines: &[usize]) -> Value {
    for diagnostic in found.as_array_mut().into_iter().flatten() {
        let at = &mut diagnostic["at"];
        if at["file"] == "scenario" {
            let line = at["line"].as_u64().unwrap_or(1) as usize - 1;
            at["line"] = json!(lines.get(line).copied().unwrap_or(0));
        }
    }
    found
}

fn build(
    path: &Path,
    scenario: &Scenario,
    options: &Options,
    folder: &Path,
    values: bool,
) -> Result<PathBuf, Failure> {
    let mut program = Program::load(path).map_err(Failure::Message)?;
    if let Some(names) = &options.state {
        print_state(&mut program, names).map_err(Failure::Message)?;
    }
    let lines = stage(&mut program, scenario, values).map_err(Failure::Message)?;
    build_in(folder, &program).map_err(|error| Failure::Compile(Box::new(program), lines, error))
}

fn run(path: &Path, scenario: &Scenario, options: &Options) -> Result<Value, Failure> {
    let folder = Folder::new().map_err(|error| Failure::Message(error.to_string()))?;
    // A value that cannot be printed only costs its text.
    let from_values = |diagnostics: &[Diagnostic]| {
        diagnostics.iter().all(|d| d.primary.file == FileId(0))
    };
    let game = match build(path, scenario, options, &folder.0, true) {
        Err(Failure::Compile(_, _, CompileError::Frontend(found))) if from_values(&found) => {
            build(path, scenario, options, &folder.0, false)?
        }
        result => result?,
    };
    let spawn = |ticks: u64, input: bool, image: Option<&Path>| -> Result<Child, Failure> {
        let mut command = Command::new(&game);
        command.args(["--ticks", &ticks.to_string(), "--tick-period", &scenario.step]);
        if input && !scenario.input.is_empty() {
            command.args(["--input", &scenario.input]);
        }
        if let Some(image) = image {
            command.arg("--screenshot").arg(image);
        }
        (command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn())
            .map_err(|error| Failure::Message(format!("cannot run the game: {error}")))
    };
    let (main, alone, pictures) = std::thread::scope(|scope| {
        let start = |child: Result<Child, Failure>| {
            scope.spawn(|| {
                child.and_then(|child| {
                    child.wait_with_output().map_err(|error| Failure::Message(error.to_string()))
                })
            })
        };
        let main = start(spawn(scenario.end, true, None));
        let alone = (!scenario.input.is_empty() && !scenario.expect.is_empty())
            .then(|| start(spawn(scenario.end, false, None)));
        let mut pictures = Vec::new();
        for (index, image) in scenario.images.iter().enumerate() {
            let Some(folder) = &options.images else { break };
            let file = folder.join(format!("{index}.png"));
            pictures.push((image, file.clone(), start(spawn(image.tick, true, Some(&file)))));
        }
        let pictures: Vec<_> = pictures.into_iter().map(|(i, f, run)| (i, f, run.join().unwrap())).collect();
        (main.join().unwrap(), alone.map(|run| run.join().unwrap()), pictures)
    });
    let main = main?;
    let checks = results(&main, scenario);
    let failed = |output: &Output| {
        (!output.status.success()).then(|| {
            let text = String::from_utf8_lossy(&output.stderr);
            // The noise of a machine without a sound card hides the reason.
            let text = text.lines().filter(|line| !line.starts_with("ALSA lib")).collect::<Vec<_>>().join("\n");
            let text = text.trim();
            if text.is_empty() { format!("the game stopped with {}", output.status) } else { text.into() }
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
        Some(output) => Some(results(&output?, scenario).iter().any(|(passed, _)| *passed != Some(true))),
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
        images.push(json!({"tick": image.tick, "sentence": image.sentence, "file": file, "error": error}));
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
        if let Some(check) = index.parse().ok().and_then(|index: usize| out.get_mut(index)) {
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
    let lines: Vec<_> =
        text.lines().filter(|line| !line.starts_with("@play ") && !line.starts_with("@value ") && !line.starts_with("@ui ")).collect();
    let text = lines.join("\n");
    let mut start = text.len().saturating_sub(OUTPUT);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn print(report: &Value) {
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    println!("{}: {}", text(&report["scenario"]), if report["ok"] == true { "passed" } else { "failed" });
    for check in report["expectations"].as_array().into_iter().flatten() {
        let state = match check["passed"].as_bool() {
            Some(true) => "ok",
            Some(false) => "FALSE",
            None => "not reached",
        };
        let value = check["value"].as_str().map_or(String::new(), |value| format!("  (was {value})"));
        println!("  at {} {}: {state}{value}", check["tick"], text(&check["condition"]));
    }
    if report["needs_input"] == false {
        println!("  every expectation also passes without the input: the scenario proves nothing");
    }
    for image in report["images"].as_array().into_iter().flatten() {
        println!("  image {} at {}: {}", text(&image["file"]), image["tick"], text(&image["sentence"]));
    }
    for moment in report["interface"].as_array().into_iter().flatten() {
        for fault in moment["faults"].as_array().into_iter().flatten() {
            println!("  interface at {}: {}", moment["tick"], text(fault));
        }
    }
    if let Some(error) = report["runtime_error"].as_str() {
        println!("{error}");
    }
    if report["output"] != "" {
        println!("{}", text(&report["output"]));
    }
}
