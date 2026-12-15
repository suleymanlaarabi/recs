use super::target::LINUX_X86_64;
use std::fmt;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::{
    fs::{DirBuilderExt, MetadataExt},
    process::CommandExt,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Default)]
pub enum Artifact {
    #[default]
    Executable,
    C,
    Object,
}

impl Artifact {
    pub fn destination(self, input: &Path) -> PathBuf {
        match self {
            Self::Executable if input.extension().is_some_and(|ext| ext == "ecs") => {
                input.with_extension("")
            }
            Self::Executable => input.to_owned(),
            Self::C => input.with_extension("c"),
            Self::Object => input.with_extension("o"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Optimization {
    O0,
    #[default]
    O3,
}

#[derive(Debug)]
pub enum BuildError {
    AliasesInput,
    Io(io::Error),
    MissingGcc,
    MissingSdl,
    StartGcc(io::Error),
    Compile(Output),
    Link(Output),
    Run(io::Error),
}

impl fmt::Display for BuildError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AliasesInput => write!(out, "error[N020] — output aliases the source file"),
            Self::Io(error) => write!(out, "error[N021] — cannot stage or publish output: {error}"),
            Self::MissingGcc => write!(out, "error[N022] — GCC was not found on PATH"),
            Self::MissingSdl => write!(
                out,
                "error[N028] — the engine requires SDL3 development files (pkg-config sdl3 >= 3.2)"
            ),
            Self::StartGcc(error) => write!(out, "error[N023] — cannot start GCC: {error}"),
            Self::Compile(output) => gcc_error(out, "N024", "C compilation", output),
            Self::Run(error) => write!(out, "error[N026] — cannot run executable: {error}"),
            Self::Link(output) => gcc_error(out, "N025", "link", output),
        }
    }
}

fn gcc_error(
    out: &mut fmt::Formatter<'_>,
    code: &str,
    stage: &str,
    output: &Output,
) -> fmt::Result {
    writeln!(
        out,
        "error[{code}] — GCC {stage} failed ({})",
        output.status
    )?;
    for stream in [&output.stdout, &output.stderr] {
        if !stream.is_empty() {
            writeln!(out, "{}", String::from_utf8_lossy(stream).trim_end())?;
        }
    }
    Ok(())
}

impl From<io::Error> for BuildError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn publish(
    source: &Path,
    destination: &Path,
    artifact: Artifact,
    optimization: Optimization,
    c: &str,
) -> Result<(), BuildError> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    reject_alias(source, destination)?;
    let stage = Stage::new(&parent.canonicalize()?)?;
    let staged = compile_artifact(&stage, artifact, optimization, c, false)?;
    reject_alias(source, destination)?;
    fs::rename(staged, destination)?;
    Ok(())
}

pub(super) fn compile_artifact(
    stage: &Stage,
    artifact: Artifact,
    optimization: Optimization,
    c: &str,
    isolated: bool,
) -> Result<PathBuf, BuildError> {
    let translation_unit = stage.0.join("unit.c");
    fs::write(&translation_unit, c)?;
    Ok(match artifact {
        Artifact::C => translation_unit,
        Artifact::Object | Artifact::Executable => {
            let graphics = c.lines().nth(1) == Some("#define RECS_ENGINE_SDL3 1");
            let sdl_flags = |mode: &str| -> Result<Vec<String>, BuildError> {
                if !graphics {
                    return Ok(Vec::new());
                }
                let result = Command::new("pkg-config")
                    .args([mode, "sdl3 >= 3.2"])
                    .output()
                    .map_err(|_| BuildError::MissingSdl)?;
                if !result.status.success() {
                    return Err(BuildError::MissingSdl);
                }
                Ok(String::from_utf8_lossy(&result.stdout)
                    .split_ascii_whitespace()
                    .map(str::to_owned)
                    .collect())
            };
            let object = stage.0.join("unit.o");
            let opt = match optimization {
                Optimization::O0 => "-O0",
                Optimization::O3 => "-O3",
            };
            let output = gcc(
                Command::new("gcc")
                    .args(LINUX_X86_64.c_flags)
                    .args(sdl_flags("--cflags")?)
                    .arg(opt)
                    .arg("-c")
                    .arg(&translation_unit)
                    .arg("-o")
                    .arg(&object),
                isolated,
            )?;
            if !output.status.success() {
                return Err(BuildError::Compile(output));
            }
            if matches!(artifact, Artifact::Object) {
                object
            } else {
                let executable = stage.0.join("program");
                let output = gcc(
                    Command::new("gcc")
                        .arg(&object)
                        .args(sdl_flags("--libs")?)
                        .arg("-lm")
                        .arg("-o")
                        .arg(&executable),
                    isolated,
                )?;
                if !output.status.success() {
                    return Err(BuildError::Link(output));
                }
                executable
            }
        }
    })
}

fn reject_alias(source: &Path, destination: &Path) -> Result<(), BuildError> {
    let source = fs::metadata(source)?;
    match fs::metadata(destination) {
        Ok(output) if (source.dev(), source.ino()) == (output.dev(), output.ino()) => {
            Err(BuildError::AliasesInput)
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn gcc(command: &mut Command, isolated: bool) -> Result<Output, BuildError> {
    if isolated {
        // The run wrapper queues terminal stop requests during compilation.
        command.process_group(0);
    }
    command.output().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            BuildError::MissingGcc
        } else {
            BuildError::StartGcc(error)
        }
    })
}

pub(super) struct Stage(PathBuf);

impl Stage {
    pub(super) fn new(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".recs-{}-{id}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
