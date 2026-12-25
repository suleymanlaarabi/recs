//! Select the runtime archives of a program and link its ELF objects.
use super::super::Stage;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::{fmt, io};

#[derive(Debug)]
pub enum LinkError {
    Stage(io::Error),
    Driver(&'static str, io::Error),
    Link(std::process::Output),
    /// The engine variant or its system libraries are missing.
    Engine(String),
}

impl fmt::Display for LinkError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stage(error) => write!(out, "error[N021] — cannot stage output: {error}"),
            Self::Driver(tool, error) if error.kind() == io::ErrorKind::NotFound => {
                write!(out, "error[N022] — {tool} was not found on PATH")
            }
            Self::Driver(tool, error) => write!(out, "error[N023] — cannot start {tool}: {error}"),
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

/// Precompiled archives linked into generated programs.
#[derive(Clone, Copy)]
pub struct Runtime {
    pub core: &'static [u8],
    /// Empty when the system libraries were missing.
    pub audio: &'static [u8],
    /// Indexed by variant. Missing system libraries leave a variant empty.
    pub engine: [&'static [u8]; 8],
}

pub(super) enum Output {
    Executable,
    Relocatable,
}

/// The runtime archives and system libraries one program uses.
pub(super) struct Requirements {
    pub archives: Vec<&'static [u8]>,
    packages: Vec<&'static str>,
}

impl Requirements {
    pub fn new(
        runtime: &Runtime,
        engine: Option<&super::engine::EngineLink>,
        audio: bool,
    ) -> Result<Self, LinkError> {
        let mut archives = Vec::new();
        let mut packages = Vec::new();
        if audio || engine.is_some() {
            packages.push("sdl3 >= 3.2");
        }
        if audio {
            archives.push(runtime.audio);
        }
        if let Some(engine) = engine {
            if engine.ui {
                packages.extend([
                    "pangocairo",
                    "atk",
                    "atk-bridge-2.0",
                    "gdk-pixbuf-2.0",
                    "gio-2.0",
                ]);
            }
            archives.push(runtime.engine[engine.variant]);
        }
        if archives.iter().any(|bytes| bytes.is_empty()) {
            return Err(LinkError::Engine(packages.join(" ")));
        }
        archives.push(runtime.core);
        Ok(Self { archives, packages })
    }

    pub fn libraries(&self) -> Result<Vec<String>, LinkError> {
        if self.packages.is_empty() {
            return Ok(Vec::new());
        }
        let missing = || LinkError::Engine(self.packages.join(" "));
        let result = Command::new("pkg-config")
            .arg("--libs")
            .args(&self.packages)
            .output()
            .map_err(|_| missing())?;
        if !result.status.success() {
            return Err(missing());
        }
        Ok(String::from_utf8_lossy(&result.stdout)
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect())
    }
}

pub(super) fn link(
    stage: &Stage,
    objects: &[Vec<u8>],
    data: bool,
    output: Output,
    libraries: &[String],
) -> Result<PathBuf, LinkError> {
    let dir = &stage.0;
    let (driver, name) = match output {
        Output::Executable => ("clang", "game"),
        Output::Relocatable => ("ld.lld", "combined.o"),
    };
    let mut command = Command::new(driver);
    command.current_dir(dir);
    match output {
        Output::Executable => command.args([
            "--target=x86_64-pc-linux-gnu",
            "-fuse-ld=lld",
            "-pie",
            "-pthread",
            "-Wl,--as-needed,--gc-sections",
        ]),
        Output::Relocatable => command.arg("-r"),
    };
    for (index, bytes) in objects.iter().enumerate() {
        let file = format!("game.{index}.o");
        fs::write(dir.join(&file), bytes).map_err(LinkError::Stage)?;
        command.arg(file);
    }
    if data {
        command.arg("game.data.o");
    }
    if matches!(output, Output::Executable) {
        command.args(libraries).arg("-lm");
    }
    let result = command
        .args(["-o", name])
        .output()
        .map_err(|error| LinkError::Driver(driver, error))?;
    if !result.status.success() {
        return Err(LinkError::Link(result));
    }
    Ok(dir.join(name))
}
