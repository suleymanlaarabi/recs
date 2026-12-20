use super::Unit;
use super::cache::{self, Cache};
use super::data::Image;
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
    MissingUi(String),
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
            Self::MissingUi(packages) => write!(
                out,
                "error[N028] — missing UI development files (pkg-config {packages})"
            ),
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
    publish_parts(inputs, destination, artifact, optimization, c, &[])
}

pub fn publish_unit(
    inputs: &[impl AsRef<Path>],
    destination: &Path,
    artifact: Artifact,
    optimization: Optimization,
    unit: &Unit,
) -> Result<(), BuildError> {
    publish_parts(
        inputs,
        destination,
        artifact,
        optimization,
        &unit.source,
        &unit.images,
    )
}

fn publish_parts(
    inputs: &[impl AsRef<Path>],
    destination: &Path,
    artifact: Artifact,
    optimization: Optimization,
    c: &str,
    images: &[Image],
) -> Result<(), BuildError> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for input in inputs {
        reject_alias(input.as_ref(), destination)?;
    }
    let stage = Stage::new(&parent.canonicalize()?)?;
    let staged = compile_artifact(&stage, artifact, optimization, c, images, false)?;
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
    images: &[Image],
    isolated: bool,
) -> Result<PathBuf, BuildError> {
    if matches!(artifact, Artifact::C) {
        let path = stage.0.join("unit.c");
        fs::write(&path, c)?;
        return Ok(path);
    }
    let graphics = c.lines().nth(1) == Some("#define RECS_ENGINE_SDL3 1");
    let flags = if graphics {
        sdl_flags("--cflags", c)?
    } else {
        Vec::new()
    };
    let mut objects = compile_objects(stage, optimization, c, &flags, images, isolated, None)?;
    if matches!(artifact, Artifact::Object) {
        if objects.len() == 1 {
            return Ok(objects.remove(0));
        }
        let combined = stage.0.join("combined.o");
        link(
            Command::new("gcc").arg("-r").args(objects),
            &combined,
            isolated,
        )?;
        return Ok(combined);
    }
    let executable = stage.0.join("program");
    let libraries = if graphics {
        sdl_flags("--libs", c)?
    } else {
        Vec::new()
    };
    let executable_link = |flag: Option<&str>| {
        let mut command = Command::new("gcc");
        command
            .args(flag)
            .args(&objects)
            .args(&libraries)
            .arg("-lm");
        link(&mut command, &executable, isolated)
    };
    // Hashing hundreds of MB for the default build ID can dominate linking.
    // Keep a deterministic ID and the default linker on supporting toolchains.
    if images.is_empty() || executable_link(Some("-Wl,--build-id=xx")).is_err() {
        executable_link(None)?;
    }
    Ok(executable)
}

// The extern arrays of the code only need to be ready when the linker starts.
fn compile_objects(
    stage: &Stage,
    optimization: Optimization,
    source: &str,
    flags: &[String],
    images: &[Image],
    isolated: bool,
    reuse: Option<&Objects<'_>>,
) -> Result<Vec<PathBuf>, BuildError> {
    let compile = || compile_code(stage, optimization, source, flags, isolated, reuse);
    if images.is_empty() {
        return compile();
    }

    std::thread::scope(|scope| {
        let code = std::thread::Builder::new().spawn_scoped(scope, compile)?;
        let mut tables = Vec::new();
        let mut group = Vec::new();
        for image in images {
            // Keep large cached tables independent. Amortize assembler
            // startup for the other tables.
            if reuse.is_some() && image.bytes.len() >= 1024 * 1024 {
                tables.push(assemble(stage, vec![image], isolated, reuse)?);
            } else {
                group.push(image);
            }
        }
        if !group.is_empty() {
            tables.push(assemble(stage, group, isolated, reuse)?);
        }
        let mut objects = code.join().unwrap()?;
        objects.append(&mut tables);
        Ok(objects)
    })
}

/// Compile the code of a program. A large program is preprocessed once and
/// split into units that compile concurrently; see `shards`.
fn compile_code(
    stage: &Stage,
    optimization: Optimization,
    source: &str,
    flags: &[String],
    isolated: bool,
    reuse: Option<&Objects<'_>>,
) -> Result<Vec<PathBuf>, BuildError> {
    let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get());
    let units = super::shards::count(source, parallelism);
    let input = stage.0.join("unit.c");
    fs::write(&input, source)?;
    let parts = if units == 1 {
        vec![None]
    } else {
        let output = gcc(
            Command::new("gcc")
                .args(LINUX_X86_64.c_flags)
                .args(flags)
                .args(["-E", "-P"])
                .arg(&input),
            isolated,
        )?;
        if !output.status.success() {
            return Err(BuildError::Compile(output));
        }
        let preprocessed = String::from_utf8_lossy(&output.stdout);
        super::shards::split(&preprocessed, units)
            .into_iter()
            .map(Some)
            .collect()
    };
    let mut objects = Vec::with_capacity(parts.len());
    let mut running = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let text = part.as_deref().unwrap_or(source);
        let key = reuse.map(|objects| {
            cache::key(&[
                objects.common[0],
                objects.common[1],
                optimization.flag().as_bytes(),
                text.as_bytes(),
            ]) + ".code.o"
        });
        if let (Some(objects_cache), Some(key)) = (reuse, &key)
            && let Some(path) = objects_cache.get(stage, key)
        {
            objects.push(path);
            continue;
        }
        let (input, object) = match part {
            Some(part) => {
                let input = stage.0.join(format!("unit{index}.i"));
                fs::write(&input, part)?;
                (input, stage.0.join(format!("unit{index}.o")))
            }
            None => (input.clone(), stage.0.join("unit.o")),
        };
        let mut command = Command::new("gcc");
        command
            .args(LINUX_X86_64.c_flags)
            .args(if part.is_some() { &[][..] } else { flags })
            .arg(optimization.flag())
            .arg("-c")
            .arg(input)
            .arg("-o")
            .arg(&object);
        running.push((start(&mut command, isolated)?, object, key));
    }
    let mut failure = None;
    for (child, object, key) in running {
        let output = child.wait_with_output().map_err(BuildError::StartGcc)?;
        if !output.status.success() {
            failure.get_or_insert(BuildError::Compile(output));
            continue;
        }
        match (reuse, key) {
            (Some(cached), Some(key)) => objects.push(cached.insert(stage, &key, &object)?),
            _ => objects.push(object),
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(objects),
    }
}

fn link(command: &mut Command, output: &Path, isolated: bool) -> Result<(), BuildError> {
    let result = gcc(command.arg("-o").arg(output), isolated)?;
    if !result.status.success() {
        return Err(BuildError::Link(result));
    }
    Ok(())
}

struct Objects<'a> {
    cache: &'a Cache,
    common: [&'a [u8]; 2],
}

impl Objects<'_> {
    // Keep objects alive until linking finishes, even if another run evicts them.
    fn get(&self, stage: &Stage, key: &str) -> Option<PathBuf> {
        let local = stage.0.join(key);
        if !local.exists() {
            fs::hard_link(self.cache.get(key)?, &local).ok()?;
        }
        Some(local)
    }

    fn insert(&self, stage: &Stage, key: &str, object: &Path) -> io::Result<PathBuf> {
        let local = stage.0.join(key);
        fs::hard_link(object, &local)?;
        self.cache.insert(key, object)?;
        Ok(local)
    }
}

// The assembler copies the target bytes verbatim. Each symbol has the same
// mutability and alignment as its C declaration. No runtime loader is needed.
fn assemble(
    stage: &Stage,
    images: Vec<&Image>,
    isolated: bool,
    reuse: Option<&Objects<'_>>,
) -> Result<PathBuf, BuildError> {
    use std::fmt::Write;
    use std::io::Write as _;
    let mut assembly = String::new();
    let mut offset = 0;
    for image in &images {
        let (section, flags) = if image.read_only {
            ("rodata", "a")
        } else {
            ("data", "aw")
        };
        let name = &image.name;
        let size = image.bytes.len();
        writeln!(
            assembly,
            ".section .{section}.{name},\"{flags}\",@progbits
.balign 16
.globl {name}
.hidden {name}
.type {name},@object
{name}:
.incbin \"tables.bin\", {offset}, {size}
.size {name}, {size}"
        )
        .unwrap();
        offset += size;
    }
    assembly.push_str(".section .note.GNU-stack,\"\",@progbits\n");
    let key = reuse.map(|objects| {
        let mut parts = objects.common.to_vec();
        parts.push(assembly.as_bytes());
        parts.extend(images.iter().map(|image| image.bytes.as_slice()));
        cache::key(&parts) + ".data.o"
    });
    if let (Some(objects), Some(key)) = (reuse, &key)
        && let Some(path) = objects.get(stage, key)
    {
        return Ok(path);
    }
    let mut bytes = fs::File::create(stage.0.join("tables.bin"))?;
    for image in images {
        bytes.write_all(&image.bytes)?;
    }
    let input = stage.0.join("tables.s");
    fs::write(&input, assembly)?;
    let object = stage.0.join("tables.o");
    let output = gcc(
        Command::new("gcc")
            .args(["-Xassembler", "-I", "-Xassembler"])
            .arg(&stage.0)
            .arg("-c")
            .arg(input)
            .arg("-o")
            .arg(&object),
        isolated,
    )?;
    if !output.status.success() {
        return Err(BuildError::Compile(output));
    }
    match (reuse, key) {
        (Some(objects), Some(key)) => Ok(objects.insert(stage, &key, &object)?),
        _ => Ok(object),
    }
}

fn sdl_flags(mode: &str, source: &str) -> Result<Vec<String>, BuildError> {
    let mut packages = vec![mode, "sdl3 >= 3.2"];
    if source.contains("#define UI_ATK 1") {
        packages.extend(["atk", "atk-bridge-2.0"]);
    }
    if source.contains("#define UI_TEXT 1") {
        packages.push("pangocairo");
    } else if source.contains("#define UI_ICON 1") {
        packages.extend(["cairo", "glib-2.0"]);
    }
    if source.contains("#define UI_IMAGE 1") {
        packages.extend(["gdk-pixbuf-2.0", "gio-2.0"]);
    }
    let result = Command::new("pkg-config")
        .args(&packages)
        .output()
        .map_err(|_| BuildError::MissingSdl)?;
    if !result.status.success() {
        if packages.len() > 2 {
            return Err(BuildError::MissingUi(packages[1..].join(" ")));
        }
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
    compiler: &[u8],
    name: &str,
) -> Result<PathBuf, BuildError> {
    let flags = LINUX_X86_64.c_flags.join(" ");
    let split = if matches!(optimization, Optimization::O3) {
        None
    } else {
        unit.split()
    };
    let common = [compiler, flags.as_bytes()];
    let stage = Stage::new(cache.directory())?;
    let objects = Objects { cache, common };
    let fast = match &split {
        Some((engine, parts)) => {
            let engine = prepare_engine(&objects, &stage, engine)?;
            let program = ["#define RECS_SPLIT_ENGINE\n", parts[0], parts[1]].concat();
            build_fast(
                &stage,
                optimization,
                &program,
                Some(engine),
                &objects,
                &unit.images,
            )?
        }
        None if matches!(optimization, Optimization::O3) => None,
        None => build_fast(
            &stage,
            optimization,
            &unit.source,
            None,
            &objects,
            &unit.images,
        )?,
    };
    let staged = match fast {
        Some(program) => program,
        // The separate steps also report which one failed.
        None => compile_artifact(
            &stage,
            Artifact::Executable,
            optimization,
            &unit.source,
            &unit.images,
            true,
        )?,
    };
    Ok(cache.insert(name, &staged)?)
}

/// Return the engine object and its link flags.
fn prepare_engine(
    objects: &Objects<'_>,
    stage: &Stage,
    source: &str,
) -> Result<(PathBuf, Vec<String>), BuildError> {
    let key = cache::key(&[objects.common[0], objects.common[1], source.as_bytes()]);
    let (object, libraries) = (format!("{key}.o"), format!("{key}.libs"));
    if let (Some(object), Some(libraries)) =
        (objects.get(stage, &object), objects.get(stage, &libraries))
    {
        let libraries = fs::read_to_string(libraries)?;
        return Ok((object, libraries.lines().map(str::to_owned).collect()));
    }
    let flags = sdl_flags("--libs", source)?;
    let staged = stage.0.join("libs");
    fs::write(&staged, flags.join("\n"))?;
    objects.cache.insert(&libraries, &staged)?;
    let (input, output) = (stage.0.join("engine.c"), stage.0.join("engine.o"));
    fs::write(&input, source)?;
    let result = gcc(
        Command::new("gcc")
            .args(LINUX_X86_64.c_flags)
            .args(sdl_flags("--cflags", source)?)
            .args(["-O3", "-ffunction-sections", "-c"])
            .arg(&input)
            .arg("-o")
            .arg(&output),
        true,
    )?;
    if !result.status.success() {
        return Err(BuildError::Compile(result));
    }
    Ok((objects.insert(stage, &object, &output)?, flags))
}

// Small programs compile and link in one invocation. Larger ones reuse objects.
fn build_fast(
    stage: &Stage,
    optimization: Optimization,
    source: &str,
    engine: Option<(PathBuf, Vec<String>)>,
    objects: &Objects<'_>,
    images: &[Image],
) -> Result<Option<PathBuf>, BuildError> {
    let (input, output) = (stage.0.join("unit.c"), stage.0.join("program"));
    let (object, libraries) = engine.unzip();
    if !images.is_empty() {
        let compiled = compile_objects(
            stage,
            optimization,
            source,
            &[],
            images,
            true,
            Some(objects),
        )?;
        let mut command = Command::new("gcc");
        command.args(compiled);
        link(
            command
                .args(object)
                .args(libraries.unwrap_or_default())
                .args(cache::linker())
                .args(["-Wl,--gc-sections", "-lm"]),
            &output,
            true,
        )?;
        return Ok(Some(output));
    }
    fs::write(&input, source)?;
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

/// Start GCC with its output captured.
fn start(command: &mut Command, isolated: bool) -> Result<std::process::Child, BuildError> {
    if isolated {
        // The run wrapper queues terminal stop requests during compilation.
        command.process_group(0);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                BuildError::MissingGcc
            } else {
                BuildError::StartGcc(error)
            }
        })
}

fn gcc(command: &mut Command, isolated: bool) -> Result<Output, BuildError> {
    start(command, isolated)?
        .wait_with_output()
        .map_err(BuildError::StartGcc)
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
