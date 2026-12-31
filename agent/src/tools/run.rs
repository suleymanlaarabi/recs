//! `play`, `mesh` and the checks that need the compiler to build the game.
use crate::context::{cut, limit};
use crate::sandbox::{Folder, Output, Run, Sandbox, TEST};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// The widest image sent to the model.
pub const WIDTH: u32 = 768;

pub struct Played {
    pub report: Value,
    /// The sentence of each image, with its PNG.
    pub images: Vec<(String, Vec<u8>)>,
}

impl Played {
    /// Every expectation holds, and the input matters.
    pub fn passed(&self) -> bool {
        self.report["ok"] == true
    }

    pub fn passing(&self) -> usize {
        self.report["expectations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["passed"] == true)
            .count()
    }

    /// Without the picture, which another call judges.
    pub fn text(&self) -> String {
        let report = &self.report;
        let mut out = String::new();
        if let Some(error) = report["error"].as_str() {
            out += &format!("{error}\n");
        }
        for error in report["errors"].as_array().into_iter().flatten().take(5) {
            out += &format!(
                "{}: {}\n",
                place(&error["at"]),
                error["message"].as_str().unwrap_or("")
            );
        }
        for check in report["expectations"].as_array().into_iter().flatten() {
            let word = if check["passed"] == true {
                "ok  "
            } else {
                "FAIL"
            };
            out += &format!(
                "{word} at {} expect {}",
                check["tick"],
                check["condition"].as_str().unwrap_or("")
            );
            if let Some(value) = check["value"].as_str().filter(|_| check["passed"] != true) {
                out += &format!("   it was {value}");
            }
            out.push('\n');
        }
        if report["needs_input"] == false && report["error"].is_null() && report["errors"].is_null()
        {
            out += "FAIL every expectation also holds without the input: the scenario proves nothing\n";
        }
        if let Some(error) = report["runtime_error"].as_str() {
            out += &format!("the game stopped: {}\n", cut(error, 600));
        }
        if let Some(text) = report["output"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            out += &format!("printed:\n{}\n", text.trim_end());
        }
        limit(out, 800, "state with fewer names")
    }
}

fn place(at: &Value) -> String {
    let file = at["file"].as_str().unwrap_or("game");
    let file = file.rsplit('/').next().unwrap_or(file);
    format!(
        "{file} line {}: {}",
        at["line"],
        at["text"].as_str().unwrap_or("").trim()
    )
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| "the path of the game is not valid text".into())
}

fn json(output: &Output) -> Value {
    let line = output
        .stdout
        .lines()
        .rev()
        .find(|line| line.starts_with('{'));
    line.and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| json!({"ok": false, "error": silent(output)}))
}

/// Why a run gave no answer.
fn silent(output: &Output) -> &str {
    let why = output.stderr.trim();
    match why {
        _ if output.late => {
            "the run was stopped after 60 s: a loop never ends, or the scenario is too long"
        }
        "" => "the run died, probably out of memory",
        why => cut(why, 900),
    }
}

/// Play `tests/NAME.play` of a game.
pub fn play(
    sandbox: &Sandbox,
    root: &Path,
    scenario: &str,
    state: &[String],
    stop: &AtomicBool,
) -> Result<Played, String> {
    if scenario.contains(['/', '.'])
        || !root
            .join("tests")
            .join(format!("{scenario}.play"))
            .is_file()
    {
        let mut names = scenarios(root);
        names.truncate(30);
        return Err(format!(
            "there is no scenario `{scenario}`. Scenarios: {}",
            names.join(", ")
        ));
    }
    Ok(play_all(sandbox, root, &[scenario.to_owned()], state, stop)?.remove(0))
}

/// Play several scenarios of a game, which is compiled once. The answers follow the names.
pub fn play_all(
    sandbox: &Sandbox,
    root: &Path,
    names: &[String],
    state: &[String],
    stop: &AtomicBool,
) -> Result<Vec<Played>, String> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let files: Vec<_> = names
        .iter()
        .map(|name| root.join("tests").join(format!("{name}.play")))
        .collect();
    let files = files
        .iter()
        .map(|file| text(file))
        .collect::<Result<Vec<_>, _>>()?;
    stages(sandbox, root, Folder::new()?, &files, state, WIDTH, stop)
}

/// Play a scenario file, seen from inside the sandbox where `folder` is `/out`.
pub fn stage(
    sandbox: &Sandbox,
    root: &Path,
    folder: Folder,
    file: &str,
    state: &[String],
    width: u32,
    stop: &AtomicBool,
) -> Result<Played, String> {
    Ok(stages(sandbox, root, folder, &[file], state, width, stop)?.remove(0))
}

fn stages(
    sandbox: &Sandbox,
    root: &Path,
    folder: Folder,
    files: &[&str],
    state: &[String],
    width: u32,
    stop: &AtomicBool,
) -> Result<Vec<Played>, String> {
    let entry = root.join(crate::world::ENTRY);
    // `coins.Coin` is `Coin` for the compiler, and `Coins.score` stays whole.
    let names: Vec<_> = state
        .iter()
        .map(|name| match name.split_once('.') {
            Some((module, rest)) if root.join(format!("{module}.ecs")).exists() => rest,
            _ => name,
        })
        .collect();
    let names = names.join(",");
    let mut args = vec!["play", text(&entry)?];
    args.extend(files);
    args.extend(["--json", "--images", "/out"]);
    if !names.is_empty() {
        args.extend(["--state", &names]);
    }
    let output = sandbox.output(
        &Run {
            root,
            out: Some(&folder.0),
            window: None,
        },
        &args,
        TEST,
        stop,
    )?;
    let reports: Vec<Value> = output
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    files
        .iter()
        .map(|file| {
            // The others answered: only this one never ended.
            let report = reports
                .iter()
                .find(|report| report["file"] == *file)
                .cloned();
            let report = report.unwrap_or_else(|| json!({"ok": false, "error": silent(&output)}));
            let mut images = Vec::new();
            for image in report["images"].as_array().into_iter().flatten() {
                let name = image["file"]
                    .as_str()
                    .and_then(|file| Path::new(file).file_name());
                if let Some(bytes) = name.and_then(|name| std::fs::read(folder.0.join(name)).ok()) {
                    images.push((
                        image["sentence"].as_str().unwrap_or_default().to_owned(),
                        shrink(&bytes, width)?,
                    ));
                }
            }
            Ok(Played { report, images })
        })
        .collect()
}

/// Time of the systems per tick, in microseconds, and the heaviest ones. `head`
/// is the start of a scenario file: what it prepares comes before the run.
pub fn speed(
    sandbox: &Sandbox,
    root: &Path,
    head: Option<&str>,
    input: &str,
    ticks: u64,
    stop: &AtomicBool,
) -> Result<(f64, Vec<(String, f64)>), String> {
    let folder = Folder::new()?;
    let entry = root.join(crate::world::ENTRY);
    let length = ticks.to_string();
    let mut args = vec![
        "run",
        text(&entry)?,
        "-O3",
        "--ticks",
        &length,
        "--tick-period",
        "16ms",
        "--profile",
        "/out/profile.json",
    ];
    if let Some(head) = head {
        std::fs::write(
            folder.0.join("speed.play"),
            format!("{head}at 1 expect true\n"),
        )
        .map_err(|e| e.to_string())?;
        args.extend(["--given", "/out/speed.play"]);
    }
    let input = steps(input);
    if !input.is_empty() {
        args.extend(["--input", &input]);
    }
    let output = sandbox.output(
        &Run {
            root,
            out: Some(&folder.0),
            window: None,
        },
        &args,
        TEST,
        stop,
    )?;
    let seconds = ticks as f64 * 0.016;
    if output.late {
        return Err(format!(
            "a run of {seconds:.0} s of the game did not end within a minute"
        ));
    }
    if !output.ok {
        return Err(format!(
            "the game stops during a run of {seconds:.0} s:\n{}",
            cut(output.stderr.trim(), 900)
        ));
    }
    let profile = std::fs::read(folder.0.join("profile.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let mut systems = std::collections::BTreeMap::<String, f64>::new();
    for (stage, value) in profile
        .as_ref()
        .and_then(|profile| profile["stages"].as_object())
        .into_iter()
        .flatten()
    {
        if stage == "startup" || stage == "shutdown" {
            continue;
        }
        for entry in value["series"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["kind"] == "invocation")
        {
            let name = entry["source"]["declaration"]
                .as_str()
                .unwrap_or("engine")
                .to_owned();
            *systems.entry(name).or_default() +=
                entry["exclusive"]["total_ns"].as_f64().unwrap_or(0.0) / ticks as f64 / 1000.0;
        }
    }
    let total = systems.values().sum();
    let mut systems: Vec<_> = systems.into_iter().collect();
    systems.sort_by(|a, b| b.1.total_cmp(&a.1));
    systems.truncate(3);
    Ok((total, systems))
}

/// What is wrong with the interface at the images of a run, and the words shown.
pub fn signs(report: &Value) -> String {
    let moments: Vec<_> = report["interface"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let mut out = String::new();
    let mut said = std::collections::BTreeSet::new();
    for moment in &moments {
        for fault in moment["faults"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if said.len() < 8 && said.insert(fault) {
                out += &format!("INTERFACE at tick {}: {fault}\n", moment["tick"]);
            }
        }
    }
    let words: Vec<_> = moments
        .iter()
        .map(|moment| moment["words"].to_string())
        .collect();
    if words.iter().any(|count| count != "0") {
        out += &format!("words on the screen: {}\n", words.join(" "));
    }
    out
}

/// An input as `recs` reads it: ticks start at 1, a model often says 0.
pub fn steps(input: &str) -> String {
    let step = |step: &str| match step
        .strip_prefix('0')
        .filter(|rest| rest.starts_with(['-', ':']))
    {
        Some(rest) => format!("1{rest}"),
        None => step.to_owned(),
    };
    input
        .split_whitespace()
        .map(step)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Names of the scenarios of a game.
pub fn scenarios(root: &Path) -> Vec<String> {
    let mut out: Vec<_> = std::fs::read_dir(root.join("tests"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            Some(
                entry
                    .file_name()
                    .to_str()?
                    .strip_suffix(".play")?
                    .to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

/// Size, triangles and a picture of a mesh.
pub fn mesh(
    sandbox: &Sandbox,
    root: &Path,
    name: &str,
    stop: &AtomicBool,
) -> Result<(String, Option<Vec<u8>>), String> {
    let folder = Folder::new()?;
    let entry = root.join(crate::world::ENTRY);
    if name.starts_with('-') {
        return Err("give the name of a mesh".into());
    }
    let output = sandbox.output(
        &Run {
            root,
            out: Some(&folder.0),
            window: None,
        },
        &["mesh", text(&entry)?, name, "-o", "/out/sheet.png"],
        TEST,
        stop,
    )?;
    if !output.ok {
        return Err(limit(output.stderr, 300, "view"));
    }
    let image = std::fs::read(folder.0.join("sheet.png"))
        .ok()
        .map(|bytes| shrink(&bytes, WIDTH))
        .transpose()?;
    Ok((limit(output.stdout, 300, "view"), image))
}

/// Visible faces that overlap, as `recs surfaces --json` prints them.
pub fn surfaces(sandbox: &Sandbox, root: &Path, stop: &AtomicBool) -> Result<Value, String> {
    let entry = root.join(crate::world::ENTRY);
    let output = sandbox.output(
        &Run {
            root,
            out: None,
            window: None,
        },
        &["surfaces", text(&entry)?, "--json"],
        TEST,
        stop,
    )?;
    let report = json(&output);
    match report["error"].as_str() {
        Some(error) => Err(error.into()),
        None => Ok(report),
    }
}

/// Decode, reduce by averaging, encode.
pub fn shrink(bytes: &[u8], width: u32) -> Result<Vec<u8>, String> {
    let bad = |e: &dyn std::fmt::Display| format!("cannot read the image: {e}");
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| bad(&e))?;
    let mut pixels = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or("the image is too large")?
    ];
    let info = reader.next_frame(&mut pixels).map_err(|e| bad(&e))?;
    if info.width <= width {
        return Ok(bytes.into());
    }
    let channels = info.color_type.samples();
    let height = (u64::from(info.height) * u64::from(width) / u64::from(info.width)).max(1) as u32;
    let mut out = Vec::with_capacity((width * height) as usize * channels);
    let span = |i: u32, from: u32, to: u32| {
        let start = u64::from(i) * u64::from(from) / u64::from(to);
        let end = (u64::from(i + 1) * u64::from(from) / u64::from(to)).max(start + 1);
        start as usize..end as usize
    };
    for y in 0..height {
        let rows = span(y, info.height, height);
        for x in 0..width {
            let columns = span(x, info.width, width);
            for channel in 0..channels {
                let mut sum = 0;
                for row in rows.clone() {
                    for column in columns.clone() {
                        sum +=
                            usize::from(pixels[row * info.line_size + column * channels + channel]);
                    }
                }
                out.push((sum / (rows.len() * columns.len())) as u8);
            }
        }
    }
    let mut result = Vec::new();
    let mut encoder = png::Encoder::new(&mut result, width, height);
    encoder.set_color(info.color_type);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| bad(&e))?;
    writer.write_image_data(&out).map_err(|e| bad(&e))?;
    writer.finish().map_err(|e| bad(&e))?;
    Ok(result)
}
