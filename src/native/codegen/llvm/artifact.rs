//! Select the runtime archives of a program and link its ELF objects.
use super::super::{Optimization, Stage, delivery::Target};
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
    /// The compiler was built without the web runtime.
    Web,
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
            Self::Web => write!(
                out,
                "error[N028] — the web target needs emscripten: install it and rebuild the compiler"
            ),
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
    /// Optimized together with the program at `-O3`.
    pub bitcode: Archives,
    /// The same code, linked as is at the other levels.
    pub native: Archives,
    /// The engine functions missing from `native`, as bitcode. They are
    /// optimized with the program at every level.
    pub hot: [&'static [u8]; 8],
    pub web: WebRuntime,
}

/// The core for web programs. Empty when Emscripten was missing.
#[derive(Clone, Copy)]
pub struct WebRuntime {
    pub bitcode: &'static [u8],
    pub native: &'static [u8],
}

#[derive(Clone, Copy)]
pub struct Archives {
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
    pub native: Vec<&'static [u8]>,
    /// Empty at `-O3` and without an engine.
    pub hot: &'static [u8],
    packages: Vec<&'static str>,
}

impl Requirements {
    pub fn web(runtime: &Runtime, opt: Optimization) -> Result<Self, LinkError> {
        if runtime.web.bitcode.is_empty() {
            return Err(LinkError::Web);
        }
        Ok(Self {
            archives: vec![runtime.web.bitcode],
            native: if opt == Optimization::O3 {
                Vec::new()
            } else {
                vec![runtime.web.native]
            },
            hot: &[],
            packages: Vec::new(),
        })
    }

    pub fn new(
        runtime: &Runtime,
        engine: Option<&super::engine::EngineLink>,
        audio: bool,
        opt: Optimization,
    ) -> Result<Self, LinkError> {
        let select = |set: &Archives| {
            let mut archives = Vec::new();
            if audio {
                archives.push(set.audio);
            }
            if let Some(engine) = engine {
                archives.push(set.engine[engine.variant]);
            }
            archives.push(set.core);
            archives
        };
        let mut packages = Vec::new();
        if audio || engine.is_some() {
            packages.push("sdl3 >= 3.2");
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
        }
        let archives = select(&runtime.bitcode);
        if archives.iter().any(|bytes| bytes.is_empty()) {
            return Err(LinkError::Engine(packages.join(" ")));
        }
        Ok(Self {
            archives,
            native: if opt == Optimization::O3 {
                Vec::new()
            } else {
                select(&runtime.native)
            },
            hot: match engine {
                Some(engine) if opt != Optimization::O3 => runtime.hot[engine.variant],
                _ => &[],
            },
            packages,
        })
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

/// The Arch package only extends the PATH of new login shells.
fn emcc() -> &'static str {
    const PACKAGE: &str = "/usr/lib/emscripten/emcc";
    let on_path = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("emcc").is_file()));
    if !on_path && std::path::Path::new(PACKAGE).is_file() {
        PACKAGE
    } else {
        "emcc"
    }
}

pub(super) fn link(
    stage: &Stage,
    target: Target,
    objects: &[Vec<u8>],
    data: bool,
    runtime: &[&[u8]],
    output: Output,
    libraries: &[String],
) -> Result<PathBuf, LinkError> {
    let dir = &stage.0;
    let (driver, name) = match output {
        Output::Executable if target == Target::Web => (emcc(), "game.js"),
        Output::Executable => ("clang", "game"),
        Output::Relocatable => ("ld.lld", "combined.o"),
    };
    let mut command = Command::new(driver);
    command.current_dir(dir);
    match output {
        // One file that Node and browsers can load.
        Output::Executable if target == Target::Web => command.args([
            "-sMEMORY64=1",
            // Lets the host loop wait without blocking the page.
            "-sJSPI=1",
            "-O2",
            "-sSINGLE_FILE=1",
            // Base64 survives pages that do not declare UTF-8.
            "-sSINGLE_FILE_BINARY_ENCODE=0",
            "-sEXIT_RUNTIME=1",
            "-sALLOW_MEMORY_GROWTH=1",
            "-sSTACK_SIZE=8MB",
        ]),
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
    for (index, bytes) in runtime.iter().enumerate() {
        let file = format!("runtime.{index}.a");
        fs::write(dir.join(&file), bytes).map_err(LinkError::Stage)?;
        command.arg(file);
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
