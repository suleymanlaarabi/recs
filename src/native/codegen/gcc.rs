use super::Unit;
use super::cache::{self, Cache};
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
    /// The default of `recs run`. It compiles quickly.
    O1,
    /// The default of `recs build`.
    #[default]
    O3,
}

impl Optimization {
    pub(super) fn flag(self) -> &'static str {
        match self {
            Self::O0 => "-O0",
            Self::O1 => "-O1",
            Self::O3 => "-O3",
        }
    }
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
    publish_program(&[source], destination, artifact, optimization, c)
}

pub fn publish_program(
    inputs: &[impl AsRef<Path>],
    destination: &Path,
    artifact: Artifact,
    optimization: Optimization,
    c: &str,
) -> Result<(), BuildError> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for input in inputs {
        reject_alias(input.as_ref(), destination)?;
    }
    let stage = Stage::new(&parent.canonicalize()?)?;
    let staged = compile_artifact(&stage, artifact, optimization, c, false)?;
    for input in inputs {
        reject_alias(input.as_ref(), destination)?;
    }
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
            let sdl_flags = |mode: &str| {
                if graphics {
                    sdl_flags(mode)
                } else {
                    Ok(Vec::new())
                }
            };
            let object = stage.0.join("unit.o");
            let output = gcc(
                Command::new("gcc")
                    .args(LINUX_X86_64.c_flags)
                    .args(sdl_flags("--cflags")?)
                    .arg(optimization.flag())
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

fn sdl_flags(mode: &str) -> Result<Vec<String>, BuildError> {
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
}

/// Compile a program to run it now. Reuse the executable when nothing
/// changed, and reuse the compiled engine otherwise.
pub(super) fn prepare(
    cache: &Cache,
    optimization: Optimization,
    unit: &Unit,
) -> Result<PathBuf, BuildError> {
    let compiler = cache::compiler().ok_or(BuildError::MissingGcc)?;
    let flags = LINUX_X86_64.c_flags.join(" ");
    let split = if matches!(optimization, Optimization::O3) {
        None
    } else {
        unit.split()
    };
    let common = [&compiler[..], flags.as_bytes()];
    let name = cache::key(&[
        common[0],
        common[1],
        optimization.flag().as_bytes(),
        unit.source.as_bytes(),
    ]) + ".run";
    if let Some(program) = cache.get(&name) {
        return Ok(program);
    }
    let stage = Stage::new(cache.directory())?;
    let fast = match &split {
        Some((engine, parts)) => {
            let engine = prepare_engine(cache, &stage, &common, engine)?;
            let program = ["#define RECS_SPLIT_ENGINE\n", parts[0], parts[1]].concat();
            build_fast(&stage, optimization, &program, Some(engine))?
        }
        None if matches!(optimization, Optimization::O3) => None,
        None => build_fast(&stage, optimization, &unit.source, None)?,
    };
    let staged = match fast {
        Some(program) => program,
        // The separate steps also report which one failed.
        None => compile_artifact(
            &stage,
            Artifact::Executable,
            optimization,
            &unit.source,
            true,
        )?,
    };
    Ok(cache.insert(&name, &staged)?)
}

/// Return the engine object and its link flags.
fn prepare_engine(
    cache: &Cache,
    stage: &Stage,
    common: &[&[u8]; 2],
    source: &str,
) -> Result<(PathBuf, Vec<String>), BuildError> {
    let key = cache::key(&[common[0], common[1], source.as_bytes()]);
    let (object, libraries) = (format!("{key}.o"), format!("{key}.libs"));
    if let (Some(object), Some(libraries)) = (cache.get(&object), cache.get(&libraries)) {
        let libraries = fs::read_to_string(libraries)?;
        return Ok((object, libraries.lines().map(str::to_owned).collect()));
    }
    let flags = sdl_flags("--libs")?;
    let staged = stage.0.join("libs");
    fs::write(&staged, flags.join("\n"))?;
    cache.insert(&libraries, &staged)?;
    let (input, output) = (stage.0.join("engine.c"), stage.0.join("engine.o"));
    fs::write(&input, source)?;
    let result = gcc(
        Command::new("gcc")
            .args(LINUX_X86_64.c_flags)
            .args(sdl_flags("--cflags")?)
            .args(["-O3", "-ffunction-sections", "-c"])
            .arg(&input)
            .arg("-o")
            .arg(&output),
        true,
    )?;
    if !result.status.success() {
        return Err(BuildError::Compile(result));
    }
    Ok((cache.insert(&object, &output)?, flags))
}

// One GCC process compiles and links. Return `None` when either step fails.
fn build_fast(
    stage: &Stage,
    optimization: Optimization,
    source: &str,
    engine: Option<(PathBuf, Vec<String>)>,
) -> Result<Option<PathBuf>, BuildError> {
    let (input, output) = (stage.0.join("unit.c"), stage.0.join("program"));
    fs::write(&input, source)?;
    let (object, libraries) = engine.unzip();
    let result = gcc(
        Command::new("gcc")
            .args(LINUX_X86_64.c_flags)
            .arg(optimization.flag())
            .arg(&input)
            .args(object)
            .args(libraries.unwrap_or_default())
            .args(cache::linker())
            .args(["-Wl,--gc-sections", "-lm", "-o"])
            .arg(&output),
        true,
    )?;
    Ok(result.status.success().then_some(output))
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
