//! `recs surfaces`: see `src/inspect/surfaces.rs`.
use super::{FILE, Folder, build_in, failure};
use recs::inspect::{Conflict, conflicts, probe, triangles};
use recs::source::Program;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

pub struct Options {
    json: bool,
    ticks: u32,
    gap: f64,
    near: Option<[f64; 2]>,
    radius: f64,
    limit: usize,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Self> {
        let mut out = Self {
            json: false,
            ticks: 3,
            gap: 0.001,
            near: None,
            radius: 20.,
            limit: 60,
        };
        while let Some(flag) = args.next() {
            if flag == "--json" {
                out.json = true;
                continue;
            }
            let value = args.next()?;
            let value = value.to_str()?;
            match flag.to_str()? {
                "--ticks" => out.ticks = value.parse().ok()?,
                "--gap" => out.gap = value.parse().ok()?,
                "--radius" => out.radius = value.parse().ok()?,
                "--limit" => out.limit = value.parse().ok()?,
                "--near" => {
                    let (x, z) = value.split_once(',')?;
                    out.near = Some([x.parse().ok()?, z.parse().ok()?]);
                }
                _ => return None,
            }
        }
        Some(out)
    }
}

/// The status is 1 when visible faces conflict.
pub fn surfaces(path: &Path, options: &Options) -> Result<u8, ()> {
    let mut program = Program::load(path).map_err(|error| eprintln!("{error}"))?;
    let shapes = triangles(&program.source(FILE)).map_err(|error| eprint!("{error}"))?;
    probe(&mut program).map_err(|error| eprintln!("{error}"))?;
    let folder = Folder::new().map_err(|error| eprintln!("{error}"))?;
    let game =
        build_in(&folder.0, &program).map_err(|error| failure(&program.source(FILE), error))?;
    let output = Command::new(&game)
        .args([
            "--ticks",
            &options.ticks.to_string(),
            "--tick-period",
            "16ms",
        ])
        .output()
        .map_err(|error| eprintln!("{error}"))?;
    if !output.status.success() {
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        return Err(());
    }
    let near = options.near.map(|at| (at, options.radius));
    let found = conflicts(
        &shapes,
        &String::from_utf8_lossy(&output.stdout),
        options.gap,
        near,
    );
    if options.json {
        let list = |found: &[Conflict]| -> Vec<_> {
            found
                .iter()
                .map(|c| {
                    serde_json::json!({"parts": c.parts, "count": c.count, "at": c.at, "facing": c.facing,
                        "area": c.area, "gap": c.gap})
                })
                .collect()
        };
        println!(
            "{}",
            serde_json::json!({"solids": found.solids, "visible": list(&found.visible), "hidden": list(&found.hidden)})
        );
        return Ok(u8::from(!found.visible.is_empty()));
    }
    println!("{} solids checked", found.solids);
    for (title, list) in [
        ("Visible conflicts", &found.visible),
        ("Conflicts if both parts are shown together", &found.hidden),
    ] {
        println!("\n{title}: {}", list.len());
        for c in list.iter().take(options.limit) {
            let [x, y, z] = c.at;
            let [a, b, d] = c.facing;
            println!(
                "  x{}  world {{{x:.2}, {y:.2}, {z:.2}}}  facing {{{a:.2},{b:.2},{d:.2}}}  {:.0} cm2  {:.2} mm apart",
                c.count,
                c.area * 1e4,
                c.gap * 1e3
            );
            println!("      {}\n      {}", c.parts[0], c.parts[1]);
        }
        if list.len() > options.limit {
            println!("  ... {} more (--limit)", list.len() - options.limit);
        }
    }
    Ok(u8::from(!found.visible.is_empty()))
}
