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
    pub fn destination(self, input: &Path) -> PathBuf {
        match self {
            Self::Executable if input.extension().is_some_and(|ext| ext == "ecs") => {
                input.with_extension("")
            }
            Self::Executable => input.to_owned(),
            Self::LlvmIr => input.with_extension("ll"),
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
    Link(llvm::LinkError),
    Run(io::Error),
}
impl fmt::Display for BuildError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AliasesInput => write!(out, "error[N020] — output aliases the source file"),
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
    unit: &llvm::Unit,
) -> Result<(), BuildError> {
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
    let staged = unit.stage(&stage)?;
    check()?;
    fs::rename(staged, destination)?;
    Ok(())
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
