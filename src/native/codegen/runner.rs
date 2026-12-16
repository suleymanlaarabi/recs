use super::cache::Cache;
use super::gcc::{Stage, compile_artifact, prepare};
use super::{Artifact, BuildError, Optimization, Unit};
use std::ffi::{OsString, c_int, c_ulong};
use std::io;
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

impl Runner {
    pub fn start() -> Result<Self, BuildError> {
        Signals::block().map(Self).map_err(BuildError::Run)
    }

    pub fn run(
        &self,
        optimization: Optimization,
        unit: &Unit,
        arguments: &[OsString],
    ) -> Result<ExitStatus, BuildError> {
        let stage;
        let executable = match Cache::open() {
            Some(cache) => prepare(&cache, optimization, unit)?,
            None => {
                stage = Stage::new(&std::env::temp_dir().canonicalize()?)?;
                compile_artifact(
                    &stage,
                    Artifact::Executable,
                    optimization,
                    &unit.source,
                    true,
                )?
            }
        };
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
