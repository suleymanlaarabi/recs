//! Runs a built program and passes signals to it.
use super::Stage;

use super::{Artifact, BuildError, Runtime, Unit};
use std::ffi::{OsString, c_int, c_ulong};
use std::io;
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

/// Takes each line that the program prints, on a thread of its own.
pub type Output = Box<dyn FnMut(&str) + Send>;

/// Signal forwarding for the single-threaded run CLI. Create it before reading
/// the source so pending requests survive compilation.
pub struct Runner {
    signals: Signals,
    runtime: Runtime,
}

impl Runner {
    pub fn start(runtime: Runtime) -> Result<Self, BuildError> {
        Signals::block()
            .map(|signals| Self { signals, runtime })
            .map_err(BuildError::Run)
    }

    /// Run an executable unit, and write its measurements to `profile`.
    pub fn run(
        &self,
        unit: Unit,
        arguments: &[OsString],
        profile: Option<&Path>,
        output: Option<Output>,
    ) -> Result<ExitStatus, BuildError> {
        if !matches!(unit.artifact(), Artifact::Executable) {
            return Err(BuildError::Run(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected an executable unit",
            )));
        }
        let stage = Stage::new(&std::env::temp_dir().canonicalize()?)?;
        let file = unit.stage(&self.runtime, &stage)?.path;
        self.execute(&file, arguments, profile, output)
    }

    fn execute(
        &self,
        executable: &Path,
        arguments: &[OsString],
        profile: Option<&Path>,
        output: Option<Output>,
    ) -> Result<ExitStatus, BuildError> {
        // Keep the terminal's foreground process group and inherit the blocked
        // stop mask. The executable unblocks it after installing its handlers.
        // If the terminal also signals the child, both requests share its latch.
        let mut command = Command::new(executable);
        command.args(arguments);
        if let Some(profile) = profile {
            command.env("RECS_PROFILE_OUTPUT", profile);
        }
        if output.is_some() {
            command.stdout(std::process::Stdio::piped());
        }
        let mut child = command.spawn().map_err(BuildError::Run)?;
        let reader = (child.stdout.take().zip(output)).map(|(pipe, mut output)| {
            std::thread::spawn(move || {
                use io::BufRead;
                for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    output(&line);
                }
            })
        });
        let mut forwarded = false;
        loop {
            if let Some(status) = child.try_wait().map_err(BuildError::Run)? {
                // What the program printed last is still to be read.
                if let Some(reader) = reader {
                    let _ = reader.join();
                }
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
