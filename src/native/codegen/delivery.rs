//! Publish the verified LLVM module or link its in-memory ELF object.
use super::{Stage, llvm};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};
#[derive(Clone, Copy, Debug, Default)]
pub enum Artifact {
    #[default]
    Executable,
    LlvmIr,
    Object,
}

impl Artifact {
    pub fn destination(self, input: &Path, target: Target) -> PathBuf {
        match self {
            Self::Executable if target == Target::Web => input.with_extension("html"),
            Self::Executable if input.extension().is_some_and(|ext| ext == "ecs") => {
                input.with_extension("")
            }
            Self::Executable => input.to_owned(),
            Self::LlvmIr => input.with_extension("ll"),
            Self::Object => input.with_extension("o"),
        }
    }
}

/// The machine and system a program is compiled for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    #[default]
    Linux,
    /// 64-bit WebAssembly with the C ABI and libc of Emscripten.
    Web,
}

impl Target {
    pub(super) fn triple(self) -> &'static std::ffi::CStr {
        match self {
            Self::Linux => c"x86_64-pc-linux-gnu",
            Self::Web => c"wasm64-unknown-emscripten",
        }
    }

    pub(super) fn cpu(self) -> &'static std::ffi::CStr {
        match self {
            Self::Linux => c"x86-64-v3",
            Self::Web => c"generic",
        }
    }

    pub(super) fn features(self) -> &'static std::ffi::CStr {
        match self {
            Self::Linux => c"",
            Self::Web => c"+simd128",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    /// LLVM rejected the merged program.
    Backend(String),
    Io(io::Error),
    Link(llvm::LinkError),
    Run(io::Error),
}
impl fmt::Display for BuildError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AliasesInput => write!(out, "error[N020] — output aliases the source file"),
            Self::Backend(error) => {
                write!(out, "error[N024] — cannot compile the program: {error}")
            }
            Self::Io(error) => write!(out, "error[N021] — cannot stage or publish output: {error}"),
            Self::Run(error) => write!(out, "error[N026] — cannot run executable: {error}"),
            Self::Link(error) => error.fmt(out),
        }
    }
}
impl From<io::Error> for BuildError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn publish_unit(
    inputs: &[impl AsRef<Path>],
    destination: &Path,
    unit: llvm::Unit,
    runtime: &llvm::Runtime,
) -> Result<(), BuildError> {
    publish(inputs, destination, unit, runtime, None).map(|_| ())
}

pub fn publish_explained_unit(
    inputs: &[impl AsRef<Path>],
    destination: &Path,
    unit: llvm::Unit,
    runtime: &llvm::Runtime,
) -> Result<String, BuildError> {
    let plan = unit.explanation().map(str::to_owned).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a unit with explain diagnostics",
        )
    })?;
    Ok(publish(inputs, destination, unit, runtime, Some(&plan))?.unwrap())
}

fn publish(
    inputs: &[impl AsRef<Path>],
    destination: &Path,
    mut unit: llvm::Unit,
    runtime: &llvm::Runtime,
    explain: Option<&str>,
) -> Result<Option<String>, BuildError> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let check = || {
        inputs
            .iter()
            .try_for_each(|input| reject_alias(input.as_ref(), destination))
    };
    check()?;
    let stage = Stage::new(&parent.canonicalize()?)?;
    let inline = unit.inline.clone();
    // A web program is a page, or the script of one.
    unit.script = destination
        .extension()
        .is_some_and(|extension| extension == "js");
    let llvm::Staged {
        path: staged,
        partitions,
    } = unit.stage(runtime, &stage)?;
    let explanation = explain
        .map(|plan| {
            let machine = if inline.is_empty() {
                None
            } else {
                super::machine::report(&fs::read(&staged)?, &inline)
            };
            linked_explanation(
                &stage,
                &format!(
                    r#"{plan},"partitions":{partitions},"machine":{}"#,
                    machine.as_deref().unwrap_or("null")
                ),
            )
        })
        .transpose()?;
    check()?;
    fs::rename(staged, destination)?;
    Ok(explanation)
}
fn linked_explanation(stage: &Stage, plan: &str) -> io::Result<String> {
    let mut files = fs::read_dir(&stage.0)?.collect::<io::Result<Vec<_>>>()?;
    files.sort_unstable_by_key(|file| file.file_name());
    let mut remarks = String::new();
    for file in files {
        if file
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"vectorization.yaml")
        {
            remarks.push_str(&fs::read_to_string(file.path())?);
        }
    }
    let report = if remarks.is_empty() {
        format!(r#"{plan},"llvm":{{"vectorization":"unknown"}}}}"#)
    } else {
        let remarks = crate::native::diagnostics::quote(&remarks);
        format!(
            r#"{plan},"llvm":{{"vectorization":"remarks","format":"yaml","remarks":{remarks}}}}}"#
        )
    };
    Ok(report + "\n")
}

fn reject_alias(source: &Path, destination: &Path) -> Result<(), BuildError> {
    let source = match fs::metadata(source) {
        // A generated part of the program is no file.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        source => source?,
    };
    match fs::metadata(destination) {
        Ok(output) if (source.dev(), source.ino()) == (output.dev(), output.ino()) => {
            Err(BuildError::AliasesInput)
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn check_report_destination(destination: &Path) -> io::Result<()> {
    match fs::metadata(destination) {
        Ok(metadata) if !metadata.is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "expected a regular report file at {}",
                destination.display()
            ),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Stage diagnostics next to their destination and replace it only on success.
pub struct Report {
    stage: Stage,
    destination: PathBuf,
}

impl Report {
    pub fn new(
        inputs: &[impl AsRef<Path>],
        destination: &Path,
        artifact: Option<&Path>,
    ) -> Result<Self, BuildError> {
        fn absolute(path: &Path) -> io::Result<PathBuf> {
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "expected a report file")
            })?;
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
            Ok(parent.unwrap_or(Path::new(".")).canonicalize()?.join(name))
        }
        let destination = absolute(destination)?;
        check_report_destination(&destination)?;
        for input in inputs {
            reject_alias(input.as_ref(), &destination)?;
        }
        if let Some(artifact) = artifact {
            let artifact = absolute(artifact)?;
            if artifact == destination {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "artifact and diagnostics require separate paths",
                )
                .into());
            }
            if artifact.exists() {
                reject_alias(&artifact, &destination)?;
            }
        }
        let stage = Stage::new(destination.parent().unwrap())?;
        Ok(Self { stage, destination })
    }

    pub fn path(&self) -> PathBuf {
        self.stage.0.join("report.json")
    }

    pub fn publish(self) -> Result<(), BuildError> {
        check_report_destination(&self.destination)?;
        fs::rename(self.path(), &self.destination)?;
        Ok(())
    }
}
