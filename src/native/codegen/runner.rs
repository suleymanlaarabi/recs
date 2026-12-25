use super::Stage;
use super::cache::{self, Cache};

use super::{Artifact, BuildError, Optimization, Runtime, Unit};
use crate::native::{CompileError, Diagnostics, compile_with_diagnostics};
use crate::source::Source;
use crate::syntax::ast::StringPart;
use crate::syntax::{TokenKind, token_iter};
use std::collections::HashSet;
use std::ffi::{OsString, c_int, c_ulong};
use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::process::{Command, ExitStatus};

const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;
const SIGCHLD: c_int = 17;
const SIG_BLOCK: c_int = 0;
const SIG_SETMASK: c_int = 2;

// Linux x86-64 libc ABI, the same target as the generated translation unit.
#[repr(C)]
struct SignalSet([c_ulong; 16]);

#[repr(C)]
struct TimeSpec {
    seconds: std::ffi::c_long,
    nanoseconds: std::ffi::c_long,
}

unsafe extern "C" {
    fn sigemptyset(set: *mut SignalSet) -> c_int;
    fn sigaddset(set: *mut SignalSet, signal: c_int) -> c_int;
    fn sigprocmask(how: c_int, set: *const SignalSet, old: *mut SignalSet) -> c_int;
    fn sigwait(set: *const SignalSet, signal: *mut c_int) -> c_int;
    fn sigtimedwait(
        set: *const SignalSet,
        info: *mut std::ffi::c_void,
        timeout: *const TimeSpec,
    ) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
}

struct Signals {
    set: SignalSet,
    previous: SignalSet,
}

impl Signals {
    fn block() -> io::Result<Self> {
        let mut set = SignalSet([0; 16]);
        let mut previous = SignalSet([0; 16]);
        // The CLI owns the thread mask and uses a synchronous wait below.
        if unsafe {
            sigemptyset(&mut set) != 0
                || sigaddset(&mut set, SIGINT) != 0
                || sigaddset(&mut set, SIGTERM) != 0
                || sigaddset(&mut set, SIGCHLD) != 0
                || sigprocmask(SIG_BLOCK, &set, &mut previous) != 0
        } {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { set, previous })
    }

    fn wait(&self) -> io::Result<c_int> {
        let mut signal = 0;
        // The mask is held until the child has exited and staging is cleaned up.
        let error = unsafe { sigwait(&self.set, &mut signal) };
        match error {
            0 => Ok(signal),
            error => Err(io::Error::from_raw_os_error(error)),
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        // Discard stop requests already queued after the final child status.
        let zero = TimeSpec {
            seconds: 0,
            nanoseconds: 0,
        };
        unsafe {
            while sigtimedwait(&self.set, std::ptr::null_mut(), &zero) >= 0 {}
            sigprocmask(SIG_SETMASK, &self.previous, std::ptr::null_mut());
        }
    }
}

/// Signal forwarding for the single-threaded run CLI. Create it before reading
/// the source so pending requests survive compilation.
pub struct Runner {
    signals: Signals,
    runtime: Runtime,
}

#[derive(Debug)]
pub enum RunError {
    Compile(CompileError),
    Build(BuildError),
}

/// Append the path and content hash of every file named by a string literal.
/// This runs before parsing, so it covers any literal that may name an asset.
fn embedded_files(source: &Source<'_>, out: &mut Vec<u8>) {
    let mut seen = HashSet::new();
    for token in token_iter(source).filter(|token| token.kind == TokenKind::Text) {
        let Some(text) = StringPart::Text(token.span(source.id())).text(source) else {
            continue;
        };
        let base = source.path_at(token.start as usize).parent();
        let path = base.unwrap_or(Path::new("")).join(&*text);
        if !path.is_file() || !seen.insert(path.clone()) {
            continue;
        }
        let name = path.as_os_str().as_encoded_bytes();
        out.extend(name.len().to_le_bytes());
        out.extend(name);
        // An unreadable asset is reported by the compiler.
        let content = std::fs::read(&path).unwrap_or_default();
        out.extend(cache::key(&[&content]).as_bytes());
    }
}

impl Runner {
    pub fn start(runtime: Runtime) -> Result<Self, BuildError> {
        Signals::block()
            .map(|signals| Self { signals, runtime })
            .map_err(BuildError::Run)
    }

    pub fn run_source(
        &self,
        source: &Source<'_>,
        optimization: Optimization,
        catch_up: Option<NonZeroU32>,
        waves: Option<NonZeroU32>,
        arguments: &[OsString],
    ) -> Result<ExitStatus, RunError> {
        self.run_source_with_profile(source, optimization, catch_up, waves, arguments, None)
    }

    pub fn run_source_with_profile(
        &self,
        source: &Source<'_>,
        optimization: Optimization,
        catch_up: Option<NonZeroU32>,
        waves: Option<NonZeroU32>,
        arguments: &[OsString],
        profile: Option<&Path>,
    ) -> Result<ExitStatus, RunError> {
        let cache = Cache::open();
        let compiler = cache::compiler();
        let entry = cache
            .as_ref()
            .zip(compiler.as_deref())
            .and_then(|(cache, tools)| {
                let mut files = Vec::new();
                if source.text().contains("persist") {
                    let path = source.path_at(0);
                    let game = crate::source::ImportResolver::new(path);
                    files.extend(path.canonicalize().ok()?.as_os_str().as_encoded_bytes());
                    files.push(0);
                    files.extend(game.game_id().ok()?.unwrap_or_default().as_bytes());
                }
                for file in source.files {
                    files.extend(file.start.to_le_bytes());
                    files.extend(file.name.len().to_le_bytes());
                    files.extend(file.name.as_bytes());
                }
                embedded_files(source, &mut files);
                let name = cache::key(&[
                    tools,
                    optimization.flag().as_bytes(),
                    if profile.is_some() {
                        super::llvm::PROFILE_ABI
                    } else {
                        b""
                    },
                    &catch_up.map_or(0, NonZeroU32::get).to_le_bytes(),
                    &waves.map_or(0, NonZeroU32::get).to_le_bytes(),
                    source.name().as_bytes(),
                    &files,
                    source.text().as_bytes(),
                ]) + ".run";
                Some((cache, name))
            });
        if let Some((cache, name)) = &entry
            && let Some(path) = cache.get(name)
        {
            return self
                .execute(&path, arguments, profile)
                .map_err(RunError::Build);
        }
        let diagnostics = if profile.is_some() {
            Diagnostics::Profile
        } else {
            Diagnostics::None
        };
        let unit = compile_with_diagnostics(
            source,
            catch_up,
            waves,
            Artifact::Executable,
            optimization,
            diagnostics,
        )
        .map_err(RunError::Compile)?;
        if let Some((cache, name)) = entry {
            let stage = Stage::new(cache.directory()).map_err(|e| RunError::Build(e.into()))?;
            let file = unit.stage(&self.runtime, &stage).map_err(RunError::Build)?;
            let executable = cache
                .insert(&name, &file)
                .map_err(|e| RunError::Build(e.into()))?;
            self.execute(&executable, arguments, profile)
                .map_err(RunError::Build)
        } else {
            self.run_unit(&unit, arguments, profile)
                .map_err(RunError::Build)
        }
    }

    pub fn run(&self, unit: &Unit, arguments: &[OsString]) -> Result<ExitStatus, BuildError> {
        self.run_unit(unit, arguments, None)
    }

    fn run_unit(
        &self,
        unit: &Unit,
        arguments: &[OsString],
        profile: Option<&Path>,
    ) -> Result<ExitStatus, BuildError> {
        if !matches!(unit.artifact(), Artifact::Executable) {
            return Err(BuildError::Run(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected an executable unit",
            )));
        }
        if let (Some(cache), Some(tools)) = (Cache::open(), cache::compiler()) {
            let key = unit.cache_key(&tools);
            let path = if let Some(path) = cache.get(&key) {
                path
            } else {
                let stage = Stage::new(cache.directory())?;
                cache.insert(&key, &unit.stage(&self.runtime, &stage)?)?
            };
            return self.execute(&path, arguments, profile);
        }
        let stage = Stage::new(&std::env::temp_dir().canonicalize()?)?;
        let file = unit.stage(&self.runtime, &stage)?;
        self.execute(&file, arguments, profile)
    }

    fn execute(
        &self,
        executable: &Path,
        arguments: &[OsString],
        profile: Option<&Path>,
    ) -> Result<ExitStatus, BuildError> {
        // Keep the terminal's foreground process group and inherit the blocked
        // stop mask. The executable unblocks it after installing its handlers.
        // If the terminal also signals the child, both requests share its latch.
        let mut command = Command::new(executable);
        command.args(arguments);
        if let Some(profile) = profile {
            command.env("RECS_PROFILE_OUTPUT", profile);
        }
        let mut child = command.spawn().map_err(BuildError::Run)?;
        let mut forwarded = false;
        loop {
            if let Some(status) = child.try_wait().map_err(BuildError::Run)? {
                return Ok(status);
            }
            let signal = self.signals.wait().map_err(BuildError::Run)?;
            if signal != SIGCHLD && !forwarded {
                // The child cannot be reaped by anyone else, so its PID is stable.
                unsafe { kill(child.id() as c_int, signal) };
                forwarded = true;
            }
        }
    }
}
