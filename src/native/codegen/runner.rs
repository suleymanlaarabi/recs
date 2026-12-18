use super::cache::{self, Cache};
use super::gcc::{Stage, compile_artifact, prepare};
use super::{Artifact, BuildError, Optimization, Unit};
use crate::native::{CompileError, compile_for};
use crate::source::Source;
use std::ffi::{OsString, c_int, c_ulong};
use std::io;
use std::num::NonZeroU32;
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
pub struct Runner(Signals);

#[derive(Debug)]
pub enum RunError {
    Compile(CompileError),
    Build(BuildError),
}

impl Runner {
    pub fn start() -> Result<Self, BuildError> {
        Signals::block().map(Self).map_err(BuildError::Run)
    }

    pub fn run_source(
        &self,
        source: &Source<'_>,
        optimization: Optimization,
        catch_up: Option<NonZeroU32>,
        waves: Option<NonZeroU32>,
        arguments: &[OsString],
    ) -> Result<ExitStatus, RunError> {
        let cache = Cache::open();
        let compiler = cache::compiler();
        let entry = cache
            .as_ref()
            .zip(compiler.as_deref())
            .and_then(|(cache, gcc)| {
                let recs = std::fs::read("/proc/self/exe").ok()?;
                let mut files = Vec::new();
                for file in source.files {
                    files.extend(file.start.to_le_bytes());
                    files.extend(file.name.len().to_le_bytes());
                    files.extend(file.name.as_bytes());
                }
                let name = cache::key(&[
                    &recs,
                    gcc,
                    optimization.flag().as_bytes(),
                    &catch_up.map_or(0, NonZeroU32::get).to_le_bytes(),
                    &waves.map_or(0, NonZeroU32::get).to_le_bytes(),
                    source.name().as_bytes(),
                    &files,
                    source.text().as_bytes(),
                ]) + ".run";
                Some((cache, gcc, name))
            });
        if let Some((cache, _, name)) = &entry
            && let Some(path) = cache.get(name)
        {
            return self.execute(&path, arguments).map_err(RunError::Build);
        }
        let unit = compile_for(source, catch_up, waves, Artifact::Executable)
            .map_err(RunError::Compile)?;
        if let Some((cache, gcc, name)) = entry {
            let executable =
                prepare(cache, optimization, &unit, gcc, &name).map_err(RunError::Build)?;
            self.execute(&executable, arguments)
                .map_err(RunError::Build)
        } else {
            self.run(optimization, &unit, arguments)
                .map_err(RunError::Build)
        }
    }

    pub fn run(
        &self,
        optimization: Optimization,
        unit: &Unit,
        arguments: &[OsString],
    ) -> Result<ExitStatus, BuildError> {
        let stage;
        let executable = match Cache::open() {
            Some(cache) => {
                let compiler = cache::compiler().ok_or(BuildError::MissingGcc)?;
                let mut parts = vec![
                    compiler.as_slice(),
                    optimization.flag().as_bytes(),
                    unit.source.as_bytes(),
                ];
                parts.extend(unit.images.iter().map(|image| image.bytes.as_slice()));
                let name = cache::key(&parts) + ".run";
                match cache.get(&name) {
                    Some(program) => program,
                    None => prepare(&cache, optimization, unit, &compiler, &name)?,
                }
            }
            None => {
                stage = Stage::new(&std::env::temp_dir().canonicalize()?)?;
                compile_artifact(
                    &stage,
                    Artifact::Executable,
                    optimization,
                    &unit.source,
                    &unit.images,
                    true,
                )?
            }
        };
        self.execute(&executable, arguments)
    }

    fn execute(
        &self,
        executable: &std::path::Path,
        arguments: &[OsString],
    ) -> Result<ExitStatus, BuildError> {
        // Keep the terminal's foreground process group and inherit the blocked
        // stop mask. The executable unblocks it after installing its handlers.
        // If the terminal also signals the child, both requests share its latch.
        let mut child = Command::new(executable)
            .args(arguments)
            .spawn()
            .map_err(BuildError::Run)?;
        let mut forwarded = false;
        loop {
            if let Some(status) = child.try_wait().map_err(BuildError::Run)? {
                return Ok(status);
            }
            let signal = self.0.wait().map_err(BuildError::Run)?;
            if signal != SIGCHLD && !forwarded {
                // The child cannot be reaped by anyone else, so its PID is stable.
                unsafe { kill(child.id() as c_int, signal) };
                forwarded = true;
            }
        }
    }
}
