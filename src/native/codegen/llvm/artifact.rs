//! Object-only linking. The compiler carries the archive built for its ABI.
use super::super::Stage;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::{fmt, io};

#[derive(Debug)]
pub enum LinkError {
    Stage(io::Error),
    Driver(io::Error),
    Link(std::process::Output),
    /// The engine variant or its system libraries are missing.
    Engine(String),
}

impl fmt::Display for LinkError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stage(error) => write!(out, "error[N021] — cannot stage output: {error}"),
            Self::Driver(error) if error.kind() == io::ErrorKind::NotFound => {
                write!(out, "error[N022] — clang was not found on PATH")
            }
            Self::Driver(error) => write!(out, "error[N023] — cannot start clang: {error}"),
            Self::Link(result) => {
                writeln!(
                    out,
                    "error[N025] — clang/LLD link failed ({})",
                    result.status
                )?;
                for stream in [&result.stdout, &result.stderr] {
                    if !stream.is_empty() {
                        writeln!(out, "{}", String::from_utf8_lossy(stream).trim_end())?;
                    }
                }
                Ok(())
            }
            Self::Engine(packages) => write!(
                out,
                "error[N028] — the engine needs {packages}: install it and rebuild the compiler"
            ),
        }
    }
}

pub(super) enum Output {
    Executable,
    Relocatable,
}

#[cfg(test)]
pub(super) fn link(stage: &Stage, bytes: &[u8], output: Output) -> Result<PathBuf, LinkError> {
    link_engine(stage, bytes, output, None)
}

/// Link a program with an engine archive variant (see `Gen::engine_runtime`)
/// and the system libraries of that variant.
pub(super) fn link_engine(
    stage: &Stage,
    bytes: &[u8],
    output: Output,
    engine: Option<&super::engine::EngineLink>,
) -> Result<PathBuf, LinkError> {
    let dir = &stage.0;
    fs::write(dir.join("game.o"), bytes).map_err(LinkError::Stage)?;
    fs::write(dir.join("librecs.a"), recs_runtime::CORE).map_err(LinkError::Stage)?;
    let mut libraries = Vec::new();
    if let Some(engine) = engine {
        let mut packages = vec!["sdl3 >= 3.2"];
        if engine.ui {
            packages.extend([
                "pangocairo",
                "atk",
                "atk-bridge-2.0",
                "gdk-pixbuf-2.0",
                "gio-2.0",
            ]);
        }
        let archive = recs_runtime::ENGINE[engine.variant];
        let missing = || LinkError::Engine(packages.join(" "));
        if archive.is_empty() {
            return Err(missing());
        }
        fs::write(dir.join("libengine.a"), archive).map_err(LinkError::Stage)?;
        let result = Command::new("pkg-config")
            .arg("--libs")
            .args(&packages)
            .output()
            .map_err(|_| missing())?;
        if !result.status.success() {
            return Err(missing());
        }
        libraries.push("libengine.a".to_owned());
        libraries.extend(
            String::from_utf8_lossy(&result.stdout)
                .split_ascii_whitespace()
                .map(str::to_owned),
        );
    }
    let mut command = Command::new("clang");
    command
        .current_dir(dir)
        .args(["--target=x86_64-pc-linux-gnu", "-fuse-ld=lld"]);
    let name = match output {
        Output::Executable => {
            command.args(["-pie", "game.o"]);
            command.args(&libraries);
            command.args(["librecs.a", "-Wl,--gc-sections", "-lm"]);
            "game"
        }
        Output::Relocatable => {
            command.args(["-r", "-nostdlib", "game.o"]);
            command.args(libraries.iter().filter(|l| !l.starts_with('-')));
            command.arg("librecs.a");
            "combined.o"
        }
    };
    let result = command
        .args(["-o", name])
        .output()
        .map_err(LinkError::Driver)?;
    if !result.status.success() {
        return Err(LinkError::Link(result));
    }
    Ok(dir.join(name))
}
