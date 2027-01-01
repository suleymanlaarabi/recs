//! A run of the game as a playtester sees it: a few pictures, and the values
//! of the game over time.
use crate::context::cut;
use crate::items::{Kind, squeeze};
use crate::sandbox::{Folder, Sandbox};
use crate::tools::run;
use crate::worker::picture;
use crate::world::World;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Pictures for who judges the whole game, and for who looks at a change.
pub const SOME: usize = 4;
pub const FEW: usize = 3;
/// Widths of a picture: to follow a run, and to judge how it looks.
pub const SMALL: u32 = run::WIDTH;
pub const LARGE: u32 = 1280;
const MOMENTS: u64 = 10;
/// What a film says when the game died.
pub const STOPPED: &str = "THE GAME STOPPED";
/// How often a run is looked at to find when a state changes, and how long
/// after the change its picture is taken: what appears for a moment is seen.
const PROBES: u64 = 160;
const AFTER: u64 = 20;
/// The longest run: 90 s of play.
const LONGEST: u64 = 5_600;

#[derive(Clone, Copy)]
pub struct Size {
    pub pictures: usize,
    pub width: u32,
}

pub struct Film {
    pub text: String,
    /// The faults of the interface and its words, also in `text`.
    pub signs: String,
    /// Each picture with its tick.
    pub pictures: Vec<(String, Vec<u8>)>,
}

impl Film {
    /// For a message or the answer of a tool.
    pub fn content(&self) -> Vec<Value> {
        let mut out = vec![json!({"type": "input_text", "text": self.text})];
        for (tick, png) in &self.pictures {
            if !tick.is_empty() {
                out.push(json!({"type": "input_text", "text": tick}));
            }
            out.push(picture(png));
        }
        out
    }
}

/// Settings and variables of the game, private ones too: what a judge must
/// read instead of guessing.
pub fn numbers(world: &World) -> String {
    let mut out = String::new();
    for (_, module) in world.own() {
        for decl in &world.decls[module.items.clone()] {
            if matches!(decl.item.kind, Kind::Const | Kind::Global | Kind::Resource) {
                let code = squeeze(&module.text[decl.item.span.clone()]);
                out += &format!(
                    "{}: {}\n",
                    module.name,
                    cut(code.trim_start_matches("private "), 200)
                );
            }
        }
    }
    cut(&out, 6_000).into()
}

/// The types of the variables that a film can follow.
const READABLE: [&str; 7] = ["u32", "i32", "f32", "f64", "u64", "i64", "bool"];

/// What can be read at any moment: plain variables, states, and how many
/// entities each query holds. The variables, the states among them, the counts.
fn values(world: &World) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut plain, mut states, mut counts) = (Vec::new(), Vec::new(), Vec::new());
    let enums: Vec<_> = (world.own())
        .flat_map(|(_, module)| {
            (world.decls[module.items.clone()].iter())
                .filter(|decl| decl.item.kind == Kind::Enum)
                .map(|decl| {
                    let code = squeeze(&module.text[decl.item.span.clone()]);
                    let inside = code
                        .split_once('{')
                        .and_then(|(_, rest)| rest.split_once('}'))
                        .map_or("", |(inside, _)| inside);
                    let variants: Vec<String> = (inside.split(',').map(str::trim))
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect();
                    (decl.item.name.clone(), variants)
                })
        })
        .collect();
    for (_, module) in world.own() {
        for decl in &world.decls[module.items.clone()] {
            let (item, code) = (&decl.item, squeeze(&module.text[decl.item.span.clone()]));
            if item.private {
                continue;
            }
            match item.kind {
                Kind::Global => {
                    let head = code.split('=').next().unwrap_or("");
                    let kind = head.split_once(':').map_or("", |(_, kind)| kind.trim());
                    if READABLE.contains(&kind) {
                        plain.push(item.name.clone());
                    }
                }
                Kind::Resource => {
                    let inside = code.split_once('(').map_or("", |(_, rest)| rest);
                    for field in inside.split(',') {
                        let Some((name, rest)) = field.split_once(':') else {
                            continue;
                        };
                        let kind = rest.split(['=', ')']).next().unwrap_or("").trim();
                        let field = format!("{}.{}", item.name, name.trim());
                        if READABLE.contains(&kind) {
                            plain.push(field);
                        } else if let Some((_, variants)) =
                            enums.iter().find(|(name, _)| name == kind)
                        {
                            states.extend(
                                variants
                                    .iter()
                                    .map(|variant| format!("{field} == {variant}")),
                            );
                        }
                    }
                }
                // A pair or a changed term has no count.
                Kind::Query
                    if !code.contains("changed ")
                        && !code.contains(", (")
                        && !code.contains(" of ") =>
                {
                    counts.push(format!("{}.count", item.name))
                }
                _ => {}
            }
        }
    }
    plain.truncate(24);
    states.truncate(24);
    counts.truncate(8);
    (plain, states, counts)
}

/// What a run starts from and what its player does.
#[derive(Clone, Copy, Default)]
pub struct Start<'a> {
    /// Statements of RECS, one per line, that prepare the moment. Empty from the start of the game.
    pub given: &'a str,
    pub input: &'a str,
}

/// The first lines of a scenario.
pub fn head(Start { given, input }: Start) -> String {
    let mut text = String::from("scenario \"Film\"\nstep 16ms\n");
    for line in given.lines().map(str::trim).filter(|line| !line.is_empty()) {
        text += &format!("given {}\n", line.trim_start_matches("given "));
    }
    if !input.trim().is_empty() {
        text += &format!("input {}\n", run::steps(input));
    }
    text
}

/// The ticks to photograph: the start, just after a state changes, and the
/// rest of the run at regular distances.
fn turns(
    sandbox: &Sandbox,
    root: &Path,
    states: &[String],
    start: Start,
    ticks: u64,
    pictures: usize,
    stop: &AtomicBool,
) -> Result<Vec<u64>, String> {
    let probes: Vec<_> = (1..=PROBES).map(|n| (ticks * n / PROBES).max(1)).collect();
    let mut out = BTreeSet::from([AFTER.min(ticks), ticks]);
    if !states.is_empty() {
        let mut text = head(start);
        for tick in &probes {
            for name in states {
                text += &format!("at {tick} expect {name}\n");
            }
        }
        text += &format!("end {ticks}\n");
        let folder = Folder::new()?;
        std::fs::write(folder.0.join("turns.play"), &text).map_err(|e| e.to_string())?;
        let played = run::stage(sandbox, root, folder, "/out/turns.play", &[], SMALL, stop)?;
        let checks: Vec<_> = played.report["expectations"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|check| check["passed"] == true)
            .collect();
        let rows: Vec<_> = checks.chunks(states.len()).collect();
        let changes = rows
            .windows(2)
            .zip(&probes[1..])
            .filter(|(pair, _)| pair[0] != pair[1])
            .map(|(_, tick)| (tick + AFTER).min(ticks));
        out.extend(changes.take(pictures - 2));
    }
    let mut part = 2;
    while out.len() < pictures && part < 6 {
        out.insert((ticks * (part - 1) / part).max(1));
        part += 1;
    }
    Ok(out.into_iter().collect())
}

/// Play `ticks` of the game with an input and tell what happened.
pub fn film(
    sandbox: &Sandbox,
    root: &Path,
    world: &World,
    start: Start,
    ticks: u64,
    size: Size,
    stop: &AtomicBool,
) -> Result<Film, String> {
    let ticks = ticks.clamp(60, LONGEST);
    let (plain, states, counts) = values(world);
    let kept: Vec<_> = states.iter().chain(&plain).cloned().collect();
    let all: Vec<_> = kept.iter().chain(&counts).cloned().collect();
    let shown = turns(sandbox, root, &states, start, ticks, size.pictures, stop)?;
    let moments: Vec<_> = (1..=MOMENTS).map(|n| ticks * n / MOMENTS).collect();
    let mut last = String::new();
    // A query without a count costs the counts, not the run.
    for names in [&all, &kept] {
        let mut text = head(start);
        for tick in &moments {
            for name in names {
                // A false comparison shows its left side.
                let check = if states.contains(name) {
                    name.clone()
                } else {
                    format!("{name} != {name}")
                };
                text += &format!("at {tick} expect {check}\n");
            }
        }
        for tick in &shown {
            text += &format!("at {tick} image \"tick {tick}\"\n");
        }
        text += &format!("end {ticks}\n");
        let folder = Folder::new()?;
        std::fs::write(folder.0.join("film.play"), &text).map_err(|e| e.to_string())?;
        let played = run::stage(
            sandbox,
            root,
            folder,
            "/out/film.play",
            &[],
            size.width,
            stop,
        )?;
        let report = &played.report;
        if report["errors"].is_array() || report["error"].is_string() {
            last = played.text();
            continue;
        }
        // The player made a mistake, not the game.
        if let Some(why) = report["runtime_error"]
            .as_str()
            .filter(|why| why.contains("--input step"))
        {
            return Err(format!(
                "this run did not start, its input is wrong: {}",
                cut(why, 300)
            ));
        }
        let signs = run::signs(report);
        return Ok(Film {
            text: table(report, names, &moments) + &signs,
            signs,
            pictures: played.images,
        });
    }
    Err(last)
}

/// One line per value, so that its course is read at a glance.
fn table(report: &Value, names: &[String], moments: &[u64]) -> String {
    let empty = Vec::new();
    let checks = report["expectations"].as_array().unwrap_or(&empty);
    let seconds: Vec<_> = moments
        .iter()
        .map(|tick| format!("{:.0}s", *tick as f64 * 0.016))
        .collect();
    let mut out = format!("time: {}\n", seconds.join(" "));
    for (index, name) in names.iter().enumerate() {
        let course: Vec<_> = (0..moments.len())
            .map(|moment| {
                let check = &checks
                    .get(moment * names.len() + index)
                    .unwrap_or(&Value::Null);
                match (check["value"].as_str(), check["passed"].as_bool()) {
                    (Some(value), _) => value.parse::<f64>().map_or(value.to_owned(), |n| {
                        format!("{}", (n * 100.0).round() / 100.0)
                    }),
                    (None, Some(true)) => "yes".into(),
                    (None, Some(false)) => "no".into(),
                    (None, None) => "-".into(),
                }
            })
            .collect();
        // A game that stopped before every moment has no course to show.
        if report["runtime_error"].is_string() && course.iter().all(|value| value == "-") {
            continue;
        }
        // A state that never comes is worth knowing, a constant is worth one word.
        let same = course.windows(2).all(|pair| pair[0] == pair[1]);
        out += &if same {
            format!("{name}: always {}\n", course[0])
        } else {
            format!("{name}: {}\n", course.join(" "))
        };
    }
    if let Some(error) = report["runtime_error"].as_str() {
        out += &format!("{STOPPED}: {}\n", cut(error, 600));
    }
    out
}
