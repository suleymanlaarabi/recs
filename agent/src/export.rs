//! A game that others can run: a Linux folder.
use crate::gate::play_all;
use crate::sandbox::{Folder, Run, Sandbox};
use crate::tools::run::scenarios;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Every scenario passes, then the game is built in `folder/NAME`.
pub fn export(
    sandbox: &Sandbox,
    game: &Path,
    folder: &Path,
    stop: &AtomicBool,
) -> Result<PathBuf, String> {
    let failed = play_all(sandbox, game, &scenarios(game), stop)?;
    if let Some((name, text)) = failed.first() {
        return Err(format!(
            "the scenario `{name}` fails, so nothing was exported:\n{}",
            text.text
        ));
    }
    let name = game
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let out = folder.join(format!("{name}-linux"));
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    let work = Folder::new()?;
    let entry = game.join(crate::world::ENTRY);
    let entry = entry
        .to_str()
        .ok_or("the path of the game is not valid text")?;
    let output = sandbox.output(
        &Run {
            root: game,
            out: Some(&work.0),
            window: None,
        },
        &["build", entry, "-O3", "-o", "/out/game"],
        Duration::from_secs(600),
        stop,
    )?;
    if !output.ok {
        return Err(format!(
            "the build failed: {}",
            crate::context::cut(output.stderr.trim(), 1500)
        ));
    }
    let bad = |e: std::io::Error| format!("cannot write {}: {e}", out.display());
    std::fs::create_dir_all(&out).map_err(bad)?;
    for entry in std::fs::read_dir(&work.0).map_err(bad)?.flatten() {
        std::fs::copy(entry.path(), out.join(entry.file_name())).map_err(bad)?;
    }
    let library = sdl(sandbox).ok_or("libSDL3.so.0 was not found on this system")?;
    std::fs::create_dir_all(out.join("lib")).map_err(bad)?;
    std::fs::copy(library, out.join("lib/libSDL3.so.0")).map_err(bad)?;
    let launcher = out.join(&name);
    let text = "#!/bin/sh\nhere=$(dirname \"$(readlink -f \"$0\")\")\nexport LD_LIBRARY_PATH=\"$here/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}\"\nexec \"$here/game\" \"$@\"\n";
    std::fs::write(&launcher, text).map_err(bad)?;
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).map_err(bad)?;
    Ok(out)
}

fn sdl(sandbox: &Sandbox) -> Option<PathBuf> {
    let beside = sandbox.recs.parent()?.parent()?.join("lib/forge");
    [
        beside,
        "/usr/lib".into(),
        "/usr/lib64".into(),
        "/usr/lib/x86_64-linux-gnu".into(),
        "/usr/local/lib".into(),
    ]
    .into_iter()
    .map(|folder| folder.join("libSDL3.so.0"))
    .find(|path| path.is_file())
}
