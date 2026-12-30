//! Measures of Forge itself: the same requests on fresh games, judged by
//! scenarios that the model never sees, and recorded requests played again.
use crate::gate::play_all;
use crate::sandbox::{Folder, Sandbox};
use crate::session::{Command, Connect, Event, Session};
use crate::trace::{self, Replay};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// One request to its end: whether nothing failed, and what was done.
pub fn drive(
    session: &Session,
    request: &str,
    mut show: impl FnMut(&Event),
) -> (bool, Vec<String>) {
    let (mut started, mut good, mut done) = (false, true, Vec::new());
    while let Ok(event) = session.events.recv() {
        show(&event);
        match event {
            Event::Idle if !started => {
                started = true;
                session.send(Command::Request(request.into(), Vec::new()));
            }
            Event::Idle => break,
            Event::Accepted { summary, .. } => done.push(summary),
            Event::Paused(_) | Event::Failed { .. } | Event::Error(_) => good = false,
            _ => {}
        }
    }
    (good, done)
}

pub struct Case {
    pub name: String,
    /// The game that the request changes: a folder of the bench, or none for a new game.
    pub start: Option<PathBuf>,
    pub request: String,
    /// The game must change. A question must not change it.
    pub work: bool,
    /// Hidden scenarios.
    pub tests: Vec<(String, String)>,
}

pub fn cases(folder: &Path) -> Result<Vec<Case>, String> {
    let mut paths: Vec<_> = std::fs::read_dir(folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "json"));
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let bad = |why: String| format!("{}: {why}", path.display());
            let value: Value =
                serde_json::from_slice(&std::fs::read(path).map_err(|e| bad(e.to_string()))?)
                    .map_err(|e| bad(e.to_string()))?;
            let text = |name: &str| {
                value[name]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| bad(format!("`{name}` is missing")))
            };
            let mut tests = Vec::new();
            for (name, lines) in value["tests"].as_object().into_iter().flatten() {
                let lines: Vec<_> = lines
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let text = format!("{}\n", lines.join("\n"));
                recs::inspect::Scenario::parse(&text)
                    .map_err(|why| bad(format!("{name}: {why}")))?;
                tests.push((name.clone(), text));
            }
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            Ok(Case {
                name,
                start: value["start"].as_str().map(|start| folder.join(start)),
                request: text("request")?,
                work: value["work"] != false,
                tests,
            })
        })
        .collect()
}

/// A new game with the modules and the scenarios of `from` over it.
pub fn start(game: &Path, from: Option<&Path>) -> Result<(), String> {
    crate::game::create(game, "Bench")?;
    let bad = |e: std::io::Error| format!("cannot copy the game: {e}");
    for (name, bytes) in from
        .map(crate::draft::read_game)
        .transpose()
        .map_err(bad)?
        .unwrap_or_default()
    {
        crate::draft::write(&game.join(name), &bytes).map_err(bad)?;
    }
    Ok(())
}

/// One case on a new game, which stays in `game` with its trace.
pub fn measure(case: &Case, game: &Path, connect: Connect) -> Result<Value, String> {
    start(game, case.start.as_deref())?;
    let session = Session::open(game, connect, true, || {})?;
    let mut why = Vec::new();
    let mut attempts = 0;
    let (good, done) = drive(&session, &case.request, |event| match event {
        Event::Paused(failure) => why.push(failure.to_string()),
        Event::Failed { fails, .. } => why.extend(fails.iter().cloned()),
        Event::Error(text) => why.push(text.clone()),
        Event::Task { .. } => attempts += 1,
        _ => {}
    });
    let mut names = Vec::new();
    for (name, text) in &case.tests {
        let name = format!("bench_{name}");
        crate::draft::write(
            &game.join("tests").join(format!("{name}.play")),
            text.as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        names.push(name);
    }
    let failed = play_all(&Sandbox::new()?, game, &names, &AtomicBool::new(false))?;
    let run = trace::runs(game).pop().ok_or("the request left no trace")?;
    let mut out = trace::cost(&trace::lines(&run)).json();
    out["case"] = json!(case.name);
    out["ok"] = json!(good && failed.is_empty() && done.is_empty() != case.work);
    out["attempts"] = json!(attempts);
    out["hidden"] = json!({"passed": names.len() - failed.len(), "failed": failed.iter().map(|(name, _)| name).collect::<Vec<_>>()});
    out["why"] = json!(why);
    out["trace"] = json!(run);
    Ok(out)
}

const SHOWN: [&str; 7] = [
    "total", "model", "network", "tools", "gate", "calls", "output",
];

fn median(rows: &[&Value], name: &str) -> f64 {
    let mut values: Vec<f64> = rows.iter().filter_map(|row| row[name].as_f64()).collect();
    values.sort_by(f64::total_cmp);
    match values.len() {
        0 => 0.0,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2.0,
    }
}

/// Medians of each case, beside those of an earlier bench.
pub fn table(results: &[Value], before: &[Value]) -> String {
    let mut names: Vec<&str> = results
        .iter()
        .filter_map(|row| row["case"].as_str())
        .collect();
    names.dedup();
    let mut out = format!("{:<12}{:>8}", "case", "ok");
    SHOWN.iter().for_each(|name| out += &format!("{name:>16}"));
    for name in names {
        let of = |rows: &'_ [Value]| {
            rows.iter()
                .filter(|row| row["case"] == name)
                .cloned()
                .collect::<Vec<_>>()
        };
        let (new, old) = (of(results), of(before));
        let (new, old): (Vec<_>, Vec<_>) = (new.iter().collect(), old.iter().collect());
        let good = new.iter().filter(|row| row["ok"] == true).count();
        out += &format!("\n{name:<12}{:>8}", format!("{good}/{}", new.len()));
        for column in SHOWN {
            let now = format!("{:.1}", median(&new, column));
            let cell = if old.is_empty() {
                now
            } else {
                format!("{:.1} > {now}", median(&old, column))
            };
            out += &format!("{cell:>16}");
        }
    }
    out + "\n"
}

/// Play a recorded request again: its answers come from the disk, all the
/// rest runs. Gives the folder of the new trace, inside `work`.
pub fn replay(game: &Path, run: &Path, work: &Folder) -> Result<PathBuf, String> {
    let lines = trace::lines(run);
    let request = lines
        .first()
        .and_then(|line| line["run"].as_str())
        .ok_or("this trace is empty")?;
    if request.starts_with(trace::RESUMED) {
        return Err(
            "a resumed request starts from a draft that is gone: replay another one".into(),
        );
    }
    let bad = |e: std::io::Error| format!("cannot copy the game: {e}");
    let copy = work.0.join("game");
    let mut files = crate::draft::read_game(&run.join("start")).map_err(bad)?;
    files.extend(
        crate::draft::read_game(game)
            .map_err(bad)?
            .into_iter()
            .filter(|(name, _)| name.starts_with("assets/")),
    );
    for (name, bytes) in files {
        crate::draft::write(&copy.join(name), &bytes).map_err(bad)?;
    }
    crate::game::supply(&copy).map_err(bad)?;
    let answers = run.to_owned();
    let session = Session::open(
        &copy,
        Box::new(move |_, _| Ok(Box::new(Replay::open(&answers)))),
        true,
        || {},
    )?;
    drive(&session, request, |_| {});
    trace::runs(&copy)
        .pop()
        .ok_or_else(|| "the replay left no trace".into())
}
