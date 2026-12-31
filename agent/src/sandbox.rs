//! Every game runs here: no network, no home folder, bounded memory. A game is
//! native code that nobody read.
use crate::model::CRASH;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Megabytes that one compilation and its game can use.
const MEMORY: u64 = 4096;
/// The group of every build, test and game, shared with `tools/capped`.
const SLICE: &str = "recsdev.slice";
/// Runs at once, for the whole program. A change needs three side by side: the
/// speed of both games and a photo.
const TOGETHER: usize = 3;
pub const TEST: Duration = Duration::from_secs(60);

pub struct Sandbox {
    /// Megabytes for one run.
    pub memory: u64,
    /// The compiler.
    pub recs: PathBuf,
}

pub struct Output {
    pub ok: bool,
    /// Its exit code, when it ended by itself.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// It was stopped at its time limit.
    pub late: bool,
}

/// What a run can see and change.
pub struct Run<'a> {
    /// The game or its draft.
    pub root: &'a Path,
    /// Writable, shown as `/out`.
    pub out: Option<&'a Path>,
    /// Show a window and play sounds, with saves in this folder.
    pub window: Option<&'a Path>,
}

/// In the repository, the last build of the compiler, whatever its profile.
fn find(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut beside: Vec<_> = exe
        .ancestors()
        .skip(1)
        .flat_map(|folder| {
            [
                folder.join(name),
                folder.join("release").join(name),
                folder.join("debug").join(name),
            ]
        })
        .filter(|path| path.is_file())
        .collect();
    beside.sort_by_key(|path| {
        std::cmp::Reverse(path.metadata().and_then(|file| file.modified()).ok())
    });
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path).map(|folder| folder.join(name));
    beside
        .into_iter()
        .chain(on_path)
        .find(|path| path.is_file())
}

impl Sandbox {
    /// Find the programs, and prove once that isolation works here.
    pub fn new() -> Result<Self, String> {
        let recs = find("recs")
            .ok_or("the `recs` compiler is missing: build it with `cargo build -p recs-cli`")?;
        static STATE: OnceLock<Result<(), String>> = OnceLock::new();
        STATE.get_or_init(probe).clone()?;
        Ok(Self {
            memory: MEMORY,
            recs: recs.canonicalize().unwrap_or(recs),
        })
    }

    pub fn command(&self, run: &Run, args: &[&str]) -> Result<Command, String> {
        let mut command = Command::new("systemd-run");
        command.args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--slice",
            SLICE,
            "-p",
        ]);
        command.arg(format!("MemoryMax={}M", self.memory)).args([
            "-p",
            "MemorySwapMax=0",
            "-p",
            "TasksMax=512",
        ]);
        command.arg(find("bwrap").ok_or("`bwrap` is missing")?);
        command.args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/sys",
            "/sys",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--dir",
            "/tmp/home",
            "--setenv",
            "HOME",
            "/tmp/home",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
        ]);
        for name in ["/bin", "/sbin", "/lib", "/lib64"] {
            match std::fs::read_link(name) {
                Ok(target) => command.arg("--symlink").arg(target).arg(name),
                Err(_) => command.args(["--ro-bind-try", name, name]),
            };
        }
        // Libraries, fonts, drivers and time zone. No accounts, no secrets.
        for name in [
            "ld.so.cache",
            "ld.so.conf",
            "ld.so.conf.d",
            "alternatives",
            "fonts",
            "vulkan",
            "glvnd",
            "localtime",
            "drirc",
        ] {
            let path = format!("/etc/{name}");
            command.args(["--ro-bind-try", &path, &path]);
        }
        command.args(["--dev-bind-try", "/dev/dri", "/dev/dri"]);
        for name in [
            "nvidia0",
            "nvidiactl",
            "nvidia-modeset",
            "nvidia-uvm",
            "nvidia-uvm-tools",
        ] {
            let path = format!("/dev/{name}");
            command.args(["--dev-bind-try", &path, &path]);
        }
        // The compiler, with the libraries that a package puts beside it.
        command
            .arg("--ro-bind")
            .arg(&self.recs)
            .arg("/forge/bin/recs");
        if let Some(lib) = self
            .recs
            .parent()
            .and_then(Path::parent)
            .map(|folder| folder.join("lib"))
            && lib.join("forge").is_dir()
        {
            command.arg("--ro-bind").arg(&lib).args([
                "/forge/lib",
                "--setenv",
                "LD_LIBRARY_PATH",
                "/forge/lib",
            ]);
        }
        for folder in visible(run.root)? {
            command.arg("--ro-bind").arg(&folder).arg(&folder);
        }
        if let Some(out) = run.out {
            command.arg("--bind").arg(out).arg("/out");
        }
        if let Some(saves) = run.window {
            std::fs::create_dir_all(saves)
                .map_err(|e| format!("cannot keep the saves of the game: {e}"))?;
            command.arg("--bind").arg(saves).arg("/saves");
            command.args([
                "--setenv",
                "XDG_DATA_HOME",
                "/saves/data",
                "--setenv",
                "XDG_CONFIG_HOME",
                "/saves/config",
            ]);
            show(&mut command);
        }
        command
            .arg("--chdir")
            .arg("/tmp")
            .args(["--", "/forge/bin/recs"])
            .args(args);
        // A stop reaches everything that the run started.
        command.process_group(0);
        Ok(command)
    }

    /// Run to the end, with its output. `stop` ends it early.
    pub fn output(
        &self,
        run: &Run,
        args: &[&str],
        limit: Duration,
        stop: &AtomicBool,
    ) -> Result<Output, String> {
        let mut command = self.command(run, args)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let _turn = Turn::wait(stop)?;
        let child = command
            .spawn()
            .map_err(|e| format!("cannot start the sandbox: {e}"))?;
        let output = crate::trace::span(&format!("recs {}", args.first().unwrap_or(&"")), || {
            wait(child, limit, stop)
        })?;
        match crash(&output) {
            Some(why) => Err(format!("{CRASH}{why}")),
            None => Ok(output),
        }
    }
}

/// The right to run, given back when it drops.
struct Turn;

static RUNNING: Mutex<usize> = Mutex::new(0);
static FREE: Condvar = Condvar::new();

impl Turn {
    fn wait(stop: &AtomicBool) -> Result<Self, String> {
        let mut running = RUNNING.lock().unwrap();
        while *running >= TOGETHER {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            running = FREE
                .wait_timeout(running, Duration::from_millis(50))
                .unwrap()
                .0;
        }
        *running += 1;
        Ok(Self)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap() -= 1;
        FREE.notify_one();
    }
}

/// Where the compiler panicked. A game that stops ends with another code.
fn crash(output: &Output) -> Option<String> {
    const PANIC: i32 = 101;
    let from = output
        .stderr
        .find("panicked at ")
        .filter(|_| output.code == Some(PANIC))?;
    let lines: Vec<_> = output.stderr[from..]
        .lines()
        .take(2)
        .map(str::trim)
        .collect();
    Some(crate::context::cut(&lines.join(" "), 400).to_owned())
}

/// Stop a run and everything it started.
pub fn kill(child: &mut Child) {
    // SAFETY: the child leads its own group and is not reaped yet.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.wait();
}

fn wait(mut child: Child, limit: Duration, stop: &AtomicBool) -> Result<Output, String> {
    // A game can print without end: only the first part is kept.
    const KEPT: u64 = 4 << 20;
    let read = |mut pipe: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.by_ref().take(KEPT).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read(Box::new(child.stdout.take().unwrap()));
    let stderr = read(Box::new(child.stderr.take().unwrap()));
    let end = Instant::now() + limit;
    let (mut late, mut ok, mut code) = (false, false, None);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ok = status.success();
                code = status.code();
                break;
            }
            Ok(None) if Instant::now() >= end || stop.load(Ordering::Relaxed) => {
                late = !stop.load(Ordering::Relaxed);
                kill(&mut child);
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let text = |thread: std::thread::JoinHandle<String>| thread.join().unwrap_or_default();
    let output = Output {
        ok,
        code,
        stdout: text(stdout),
        stderr: text(stderr),
        late,
    };
    if stop.load(Ordering::Relaxed) {
        Err("stopped".into())
    } else {
        Ok(output)
    }
}

/// The game, its manifest and its libraries.
fn visible(root: &Path) -> Result<Vec<PathBuf>, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    // A draft reads the assets of its game.
    let game = match root.parent() {
        Some(parent) if parent.ends_with(".forge") => parent.parent().unwrap_or(&root).to_owned(),
        _ => root.clone(),
    };
    let mut out = vec![game.clone()];
    if let Some(folder) = game
        .ancestors()
        .find(|folder| folder.join("recs.toml").is_file())
    {
        out.push(folder.join("recs.toml"));
    }
    let mut folders: Vec<PathBuf> = crate::tools::edit::dependencies(&root)
        .into_iter()
        .filter_map(|(_, path)| Some(path.canonicalize().ok()?.parent()?.to_owned()))
        .collect();
    // Links of the draft: `../libs` of the game.
    folders.extend(
        std::fs::read_dir(game.join(".forge"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                entry
                    .path()
                    .is_symlink()
                    .then(|| entry.path().canonicalize().ok())
                    .flatten()
            }),
    );
    // A library imports its neighbours.
    for at in 0..folders.len() {
        if let Some(parent) = folders[at].parent()
            && parent.file_name().is_some_and(|name| name == "libs")
        {
            folders[at] = parent.to_owned();
        }
    }
    out.extend(folders);
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|home| home.canonicalize().ok());
    if let Some(wide) = out
        .iter()
        .find(|path| home.as_ref().is_some_and(|home| home.starts_with(path)))
    {
        return Err(format!(
            "{} would show the whole home folder to the game: put the game in its own folder",
            wide.display()
        ));
    }
    let state = crate::auth::state_folder();
    if out.iter().any(|path| state.starts_with(path)) {
        return Err("the game and its libraries must stay outside of the folder of Forge".into());
    }
    out.sort();
    out.dedup();
    let all = out.clone();
    out.retain(|path| {
        !all.iter()
            .any(|other| other != path && path.starts_with(other))
    });
    Ok(out)
}

/// The display and the sound of the desktop.
fn show(command: &mut Command) {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        return;
    };
    command.arg("--setenv").arg("XDG_RUNTIME_DIR").arg(&runtime);
    let wayland = std::env::var("WAYLAND_DISPLAY").ok();
    for name in wayland
        .iter()
        .map(|name| &**name)
        .chain(["pipewire-0", "pulse/native"])
    {
        let path = runtime.join(name);
        command.arg("--ro-bind-try").arg(&path).arg(&path);
    }
    if let Some(name) = &wayland {
        command.args(["--setenv", "WAYLAND_DISPLAY", name]);
    }
    if let Ok(display) = std::env::var("DISPLAY") {
        command.args([
            "--setenv",
            "DISPLAY",
            &display,
            "--ro-bind-try",
            "/tmp/.X11-unix",
            "/tmp/.X11-unix",
        ]);
        if let Ok(file) = std::env::var("XAUTHORITY") {
            command.args([
                "--ro-bind-try",
                &file,
                &file,
                "--setenv",
                "XAUTHORITY",
                &file,
            ]);
        }
    }
    if let Ok(driver) = std::env::var("SDL_VIDEO_DRIVER") {
        command.args(["--setenv", "SDL_VIDEO_DRIVER", &driver]);
    }
}

/// Limit the memory of the whole group, with the rule of `tools/capped`: three
/// quarters of what the other programs of the computer leave.
fn share() -> Result<(), String> {
    let systemctl = |args: &[&str]| {
        let output = Command::new("systemctl").arg("--user").args(args).output();
        match output {
            Ok(output) if output.status.success() => {
                Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
            }
            Ok(output) => Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
            Err(e) => Err(e.to_string()),
        }
        .map_err(|e| format!("systemd cannot limit the memory of the games: {e}"))
    };
    // The first number after a name, in a file of the kernel.
    let number = |path: &str, name: &str| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        text.lines()
            .find_map(|line| {
                line.strip_prefix(name)?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap_or(0u64)
    };
    systemctl(&["start", SLICE])?;
    let group = systemctl(&["show", SLICE, "-P", "ControlGroup"])?;
    let used = number(&format!("/sys/fs/cgroup{group}/memory.stat"), "anon ");
    let free = number("/proc/meminfo", "MemAvailable:") * 1024;
    let most = format!("MemoryMax={}", (free + used) / 4 * 3);
    systemctl(&[
        "set-property",
        "--runtime",
        SLICE,
        &most,
        "MemorySwapMax=0",
        "CPUWeight=50",
    ])?;
    Ok(())
}

fn probe() -> Result<(), String> {
    let bwrap = find("bwrap").ok_or("`bwrap` is missing: install the package `bubblewrap`. Forge never runs a game without isolation")?;
    let test = Command::new(bwrap)
        .args([
            "--unshare-all",
            "--ro-bind",
            "/",
            "/",
            "--",
            "/usr/bin/true",
        ])
        .output()
        .map_err(|e| format!("cannot start bwrap: {e}"))?;
    if !test.status.success() {
        return Err(format!(
            "isolation is disabled on this system, so games cannot run: {}. Allow user namespaces, for example with `sudo sysctl kernel.unprivileged_userns_clone=1` or, on Ubuntu, an AppArmor profile for bwrap",
            String::from_utf8_lossy(&test.stderr).trim()
        ));
    }
    share()?;
    let limit = Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--slice",
            SLICE,
            "-p",
            "MemoryMax=1G",
            "/usr/bin/true",
        ])
        .output();
    match limit {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(format!(
            "systemd cannot limit the memory of a game: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(e) => Err(format!(
            "`systemd-run` is needed to limit the memory of a game: {e}"
        )),
    }
}

/// A folder that disappears with its owner.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Result<Self, String> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
        let name: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = std::env::temp_dir().join(format!("forge-{name}"));
        std::fs::create_dir(&path).map_err(|e| format!("cannot create a temporary folder: {e}"))?;
        Ok(Self(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
