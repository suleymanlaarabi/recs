//! `play`, `mesh` and the checks that need the compiler to build the game.
use crate::context::{cut, limit};
use crate::sandbox::{Folder, Output, Run, Sandbox, TEST};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// The widest image sent to the model.
const WIDTH: u32 = 768;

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
        self.report["expectations"].as_array().into_iter().flatten().filter(|e| e["passed"] == true).count()
    }

    /// Without the picture, which another call judges.
    pub fn text(&self) -> String {
        let report = &self.report;
        let mut out = String::new();
        if let Some(error) = report["error"].as_str() {
            out += &format!("{error}\n");
        }
        for error in report["errors"].as_array().into_iter().flatten().take(5) {
            out += &format!("{}: {}\n", place(&error["at"]), error["message"].as_str().unwrap_or(""));
        }
        for check in report["expectations"].as_array().into_iter().flatten() {
            let word = if check["passed"] == true { "ok  " } else { "FAIL" };
            out += &format!("{word} at {} expect {}", check["tick"], check["condition"].as_str().unwrap_or(""));
            if let Some(value) = check["value"].as_str().filter(|_| check["passed"] != true) {
                out += &format!("   it was {value}");
            }
            out.push('\n');
        }
        if report["needs_input"] == false && report["error"].is_null() && report["errors"].is_null() {
            out += "FAIL every expectation also holds without the input: the scenario proves nothing\n";
        }
        if let Some(error) = report["runtime_error"].as_str() {
            out += &format!("the game stopped: {}\n", cut(error, 600));
        }
        if let Some(text) = report["output"].as_str().filter(|text| !text.trim().is_empty()) {
            out += &format!("printed:\n{}\n", text.trim_end());
        }
        limit(out, 800, "state with fewer names")
    }
}

fn place(at: &Value) -> String {
    let file = at["file"].as_str().unwrap_or("game");
    let file = file.rsplit('/').next().unwrap_or(file);
    format!("{file} line {}: {}", at["line"], at["text"].as_str().unwrap_or("").trim())
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| "the path of the game is not valid text".into())
}

fn json(output: &Output) -> Value {
    if output.late {
        return json!({"ok": false, "error": "the run was stopped after 60 s: a loop never ends, or the scenario is too long"});
    }
    let line = output.stdout.lines().rev().find(|line| line.starts_with('{'));
    line.and_then(|line| serde_json::from_str(line).ok()).unwrap_or_else(|| {
        let why = output.stderr.trim();
        let why = if why.is_empty() { "the run died, probably out of memory" } else { cut(why, 900) };
        json!({"ok": false, "error": why})
    })
}

/// Play `tests/NAME.play` of a game.
pub fn play(sandbox: &Sandbox, root: &Path, scenario: &str, state: &[String], stop: &AtomicBool) -> Result<Played, String> {
    let file = root.join("tests").join(format!("{scenario}.play"));
    if scenario.contains(['/', '.']) || !file.is_file() {
        let mut names = scenarios(root);
        names.truncate(30);
        return Err(format!("there is no scenario `{scenario}`. Scenarios: {}", names.join(", ")));
    }
    stage(sandbox, root, Folder::new()?, text(&file)?, state, stop)
}

/// Play a scenario file, seen from inside the sandbox where `folder` is `/out`.
pub fn stage(sandbox: &Sandbox, root: &Path, folder: Folder, file: &str, state: &[String], stop: &AtomicBool) -> Result<Played, String> {
    let entry = root.join(crate::world::ENTRY);
    // `game.lives` is `lives` for the compiler.
    let names: Vec<_> = state.iter().map(|name| name.rsplit('.').next().unwrap_or(name)).collect();
    let names = names.join(",");
    let mut args = vec!["play", text(&entry)?, file, "--json", "--images", "/out"];
    if !names.is_empty() {
        args.extend(["--state", &names]);
    }
    let output = sandbox.output(&Run { root, out: Some(&folder.0), window: None }, &args, TEST, stop)?;
    let report = json(&output);
    let mut images = Vec::new();
    for image in report["images"].as_array().into_iter().flatten() {
        let name = image["file"].as_str().and_then(|file| Path::new(file).file_name());
        if let Some(bytes) = name.and_then(|name| std::fs::read(folder.0.join(name)).ok()) {
            images.push((image["sentence"].as_str().unwrap_or_default().to_owned(), shrink(&bytes, WIDTH)?));
        }
    }
    Ok(Played { report, images })
}

/// An input as `recs` reads it: ticks start at 1, a model often says 0.
pub fn steps(input: &str) -> String {
    let step = |step: &str| match step.strip_prefix('0').filter(|rest| rest.starts_with(['-', ':'])) {
        Some(rest) => format!("1{rest}"),
        None => step.to_owned(),
    };
    input.split_whitespace().map(step).collect::<Vec<_>>().join(" ")
}

/// A picture of the game after `tick`, played with `input`.
pub fn look(sandbox: &Sandbox, root: &Path, tick: u64, input: &str, stop: &AtomicBool) -> Result<(String, Option<Vec<u8>>), String> {
    let folder = Folder::new()?;
    let entry = root.join(crate::world::ENTRY);
    let ticks = tick.clamp(1, 4000).to_string();
    // A key without ticks is held from the start.
    let input: Vec<_> = steps(input).split_whitespace().map(|step| if step.contains(':') { step.into() } else { format!("1-{ticks}:{step}") }).collect();
    let input = input.join(" ");
    let mut args = vec!["run", text(&entry)?, "-O1", "--ticks", &ticks, "--tick-period", "16ms", "--screenshot", "/out/look.png"];
    if !input.is_empty() {
        args.extend(["--input", &input]);
    }
    let output = sandbox.output(&Run { root, out: Some(&folder.0), window: None }, &args, TEST, stop)?;
    let image = std::fs::read(folder.0.join("look.png")).ok().map(|bytes| shrink(&bytes, WIDTH)).transpose()?;
    Ok(match (output.ok, image) {
        (true, Some(image)) => (format!("the game after tick {ticks}"), Some(image)),
        _ => {
            let why: Vec<_> = output.stderr.lines().filter(|line| !line.starts_with("ALSA lib")).collect();
            (format!("the game stopped:\n{}", cut(why.join("\n").trim(), 900)), None)
        }
    })
}

/// Names of the scenarios of a game.
pub fn scenarios(root: &Path) -> Vec<String> {
    let mut out: Vec<_> = std::fs::read_dir(root.join("tests"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some(entry.file_name().to_str()?.strip_suffix(".play")?.to_owned()))
        .collect();
    out.sort();
    out
}

/// Size, triangles and a picture of a mesh.
pub fn mesh(sandbox: &Sandbox, root: &Path, name: &str, stop: &AtomicBool) -> Result<(String, Option<Vec<u8>>), String> {
    let folder = Folder::new()?;
    let entry = root.join(crate::world::ENTRY);
    if name.starts_with('-') {
        return Err("give the name of a mesh".into());
    }
    let output = sandbox.output(
        &Run { root, out: Some(&folder.0), window: None },
        &["mesh", text(&entry)?, name, "-o", "/out/sheet.png"],
        TEST,
        stop,
    )?;
    if !output.ok {
        return Err(limit(output.stderr, 300, "view"));
    }
    let image = std::fs::read(folder.0.join("sheet.png")).ok().map(|bytes| shrink(&bytes, WIDTH)).transpose()?;
    Ok((limit(output.stdout, 300, "view"), image))
}

/// Visible faces that overlap, as `recs surfaces --json` prints them.
pub fn surfaces(sandbox: &Sandbox, root: &Path, stop: &AtomicBool) -> Result<Value, String> {
    let entry = root.join(crate::world::ENTRY);
    let output = sandbox.output(&Run { root, out: None, window: None }, &["surfaces", text(&entry)?, "--json"], TEST, stop)?;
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
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("the image is too large")?];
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
                        sum += usize::from(pixels[row * info.line_size + column * channels + channel]);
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
