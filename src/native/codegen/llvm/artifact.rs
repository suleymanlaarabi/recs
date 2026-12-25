//! Link native ELF inputs and ThinLTO objects with the matching runtime archives.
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

#[cfg(test)]
pub(super) fn link(stage: &Stage, bytes: &[u8], output: Output) -> Result<PathBuf, LinkError> {
    link_engine(stage, bytes, output, None)
}

#[cfg(test)]
pub(super) fn link_engine(
    stage: &Stage,
    bytes: &[u8],
    output: Output,
    engine: Option<&super::engine::EngineLink>,
) -> Result<PathBuf, LinkError> {
    link_objects(
        &super::tests::RUNTIME,
        stage,
        &[bytes],
        false,
        output,
        engine,
        false,
        false,
    )
}

fn archive(
    stage: &Stage,
    name: &str,
    bytes: &[u8],
    cache: Option<&super::super::cache::Cache>,
    identity: &str,
) -> io::Result<()> {
    let dst = stage.0.join(name);
    if let Some(cache) = cache {
        let key = format!("{identity}.{name}");
        if let Some(path) = cache.get(&key)
            && fs::hard_link(path, &dst).is_ok()
        {
            return Ok(());
        }
        if let Ok(tmp) = Stage::new(cache.directory()) {
            let file = tmp.0.join(name);
            if fs::write(&file, bytes).is_ok()
                && let Ok(path) = cache.insert(&key, &file)
                && fs::hard_link(path, &dst).is_ok()
            {
                return Ok(());
            }
        }
    }
    fs::write(dst, bytes)
}

fn libraries(
    packages: &[&str],
    cache: Option<&super::super::cache::Cache>,
    identity: &str,
) -> Result<Vec<String>, LinkError> {
    let flags = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let key = format!(
        "{identity}.{}.libs",
        super::super::cache::key(&[packages.join(" ").as_bytes()])
    );
    if let Some(cache) = cache
        && let Some(path) = cache.get(&key)
        && let Ok(data) = fs::read(path)
    {
        return Ok(flags(&data));
    }
    let missing = || LinkError::Engine(packages.join(" "));
    let result = Command::new("pkg-config")
        .arg("--libs")
        .args(packages)
        .output()
        .map_err(|_| missing())?;
    if !result.status.success() {
        return Err(missing());
    }
    if let Some(cache) = cache
        && let Ok(stage) = Stage::new(cache.directory())
    {
        let path = stage.0.join("libs");
        if fs::write(&path, &result.stdout).is_ok() {
            let _ = cache.insert(&key, &path);
        }
    }
    Ok(flags(&result.stdout))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn link_objects(
    runtime: &Runtime,
    stage: &Stage,
    objects: &[impl AsRef<[u8]>],
    data: bool,
    output: Output,
    engine: Option<&super::engine::EngineLink>,
    audio: bool,
    remarks: bool,
) -> Result<PathBuf, LinkError> {
    use super::super::cache;
    let dir = &stage.0;
    let tools = cache::compiler();
    let cache = tools.as_ref().and_then(|_| cache::Cache::open());
    let identity = cache::key(&[tools.as_deref().unwrap_or_default()]);
    let (mut command, name) = match output {
        Output::Executable => {
            let mut cmd = Command::new("clang");
            cmd.args([
                "--target=x86_64-pc-linux-gnu",
                "-march=x86-64-v3",
                "-fuse-ld=lld",
                "-pie",
                "-pthread",
                "-Wl,--as-needed,--gc-sections,--lto-O3",
                // ThinLTO generates the final code. Bitcode functions carry
                // no CPU, so the linker needs the target explicitly.
                "-Wl,-plugin-opt=mcpu=x86-64-v3",
            ]);
            (cmd, "game")
        }
        Output::Relocatable => {
            let mut cmd = Command::new("ld.lld");
            cmd.args(["-r", "--lto-O3", "-plugin-opt=mcpu=x86-64-v3"]);
            (cmd, "combined.o")
        }
    };
    command.current_dir(dir);
    if remarks {
        for arg in [
            "--opt-remarks-filename",
            "vectorization.yaml",
            "--opt-remarks-passes",
            "loop-vectorize|slp-vectorizer",
        ] {
            if matches!(output, Output::Executable) {
                command.arg("-Xlinker");
            }
            command.arg(arg);
        }
    }
    if let Some(cache) = &cache {
        let path = cache.directory().join("thinlto");
        if fs::create_dir_all(&path).is_ok() {
            if matches!(output, Output::Executable) {
                command.arg("-Xlinker");
            }
            command.arg(format!("--thinlto-cache-dir={}", path.display()));
        }
    }
    for (index, bytes) in objects.iter().enumerate() {
        let file = if index == 0 {
            "game.o".to_string()
        } else {
            format!("game.{index}.o")
        };
        fs::write(dir.join(&file), bytes).map_err(LinkError::Stage)?;
        command.arg(file);
    }
    if data {
        command.arg("game.data.o");
    }
    let mut packages = Vec::new();
    if audio || engine.is_some() {
        packages.push("sdl3 >= 3.2");
    }
    if audio {
        if runtime.audio.is_empty() {
            return Err(LinkError::Engine(packages.join(" ")));
        }
        archive(
            stage,
            "libaudio.a",
            runtime.audio,
            cache.as_ref(),
            &identity,
        )
        .map_err(LinkError::Stage)?;
        command.arg("libaudio.a");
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
        let bytes = runtime.engine[engine.variant];
        if bytes.is_empty() {
            return Err(LinkError::Engine(packages.join(" ")));
        }
        let file = format!("libengine{}.a", engine.variant);
        archive(stage, &file, bytes, cache.as_ref(), &identity).map_err(LinkError::Stage)?;
        command.arg(file);
    }
    if !packages.is_empty() && matches!(output, Output::Executable) {
        command.args(libraries(&packages, cache.as_ref(), &identity)?);
    }
    archive(stage, "librecs.a", runtime.core, cache.as_ref(), &identity)
        .map_err(LinkError::Stage)?;
    command.arg("librecs.a");
    if matches!(output, Output::Executable) {
        command.arg("-lm");
    }
    let result = command.args(["-o", name]).output().map_err(|e| {
        LinkError::Driver(
            match output {
                Output::Executable => "clang",
                Output::Relocatable => "ld.lld",
            },
            e,
        )
    })?;
    if !result.status.success() {
        return Err(LinkError::Link(result));
    }
    Ok(dir.join(name))
}
