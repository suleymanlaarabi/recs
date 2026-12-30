//! The game in its own window, beside the app. Commands go to its input, and
//! what it says comes back as lines.
use crate::sandbox::{Folder, Run, Sandbox, kill};
use crate::session::Attachment;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Debug)]
pub enum Said {
    Ready,
    /// The user clicked an object.
    Picked(Attachment),
    Unpicked,
    /// The game ended, with its error.
    Closed(Option<String>),
}

pub struct Player {
    child: Child,
    input: ChildStdin,
    said: Receiver<Said>,
    lines: Receiver<Option<String>>,
    folder: Folder,
    picked: Vec<String>,
    errors: String,
    _keep: Sender<Said>,
}

impl Player {
    /// `given`: the scenario that prepares the state.
    pub fn start(
        sandbox: &Sandbox,
        game: &Path,
        given: Option<&str>,
        wake: impl Fn() + Clone + Send + 'static,
    ) -> Result<Self, String> {
        let folder = Folder::new()?;
        let entry = game.join(crate::world::ENTRY);
        let entry = entry
            .to_str()
            .ok_or("the path of the game is not valid text")?;
        let mut args = vec!["run", entry, "-O1", "--control", "0"];
        let scenario = given.map(|name| {
            game.join("tests")
                .join(format!("{name}.play"))
                .display()
                .to_string()
        });
        if let Some(scenario) = &scenario {
            args.extend(["--given", scenario]);
        }
        let saves = game.join(".forge/saves");
        let mut command = sandbox.command(
            &Run {
                root: game,
                out: Some(&folder.0),
                window: Some(&saves),
            },
            &args,
        )?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start the game: {e}"))?;
        let input = child.stdin.take().ok_or("the game has no input")?;
        let (send, lines) = channel();
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let errors = send.clone();
        let wake_error = wake.clone();
        std::thread::spawn(move || {
            for line in err
                .into_iter()
                .flat_map(|pipe| BufReader::new(pipe).lines())
                .map_while(Result::ok)
            {
                let _ = errors.send(Some(format!("!{line}")));
                wake_error();
            }
        });
        std::thread::spawn(move || {
            for line in out
                .into_iter()
                .flat_map(|pipe| BufReader::new(pipe).lines())
                .map_while(Result::ok)
            {
                let _ = send.send(Some(line));
                wake();
            }
            let _ = send.send(None);
            wake();
        });
        let (keep, said) = channel();
        Ok(Self {
            child,
            input,
            said,
            lines,
            folder,
            picked: Vec::new(),
            errors: String::new(),
            _keep: keep,
        })
    }

    fn command(&mut self, text: &str) {
        // A game that just closed says so itself.
        let _ = writeln!(self.input, "{text}");
        let _ = self.input.flush();
    }

    pub fn pause(&mut self, on: bool) {
        self.command(if on { "pause" } else { "resume" });
    }

    pub fn step(&mut self) {
        self.command("step");
    }

    pub fn pick(&mut self, on: bool) {
        self.command(if on { "pick" } else { "unpick" });
    }

    pub fn quit(&mut self) {
        self.command("quit");
    }

    /// Click a point of the window, for tests.
    pub fn click(&mut self, x: u32, y: u32) {
        self.command(&format!("click {x},{y}"));
    }

    pub fn poll(&mut self) -> Option<Said> {
        if let Ok(said) = self.said.try_recv() {
            return Some(said);
        }
        while let Ok(line) = self.lines.try_recv() {
            let Some(line) = line else {
                let status = self.child.wait();
                // The last lines of the error can still be on their way.
                std::thread::sleep(std::time::Duration::from_millis(30));
                while let Ok(Some(line)) = self.lines.try_recv() {
                    self.note(&line);
                }
                let failed = !status.is_ok_and(|status| status.success());
                let error = std::mem::take(&mut self.errors);
                return Some(Said::Closed(failed.then(|| {
                    if error.trim().is_empty() {
                        "the game stopped".into()
                    } else {
                        error
                    }
                })));
            };
            if self.note(&line) {
                continue;
            }
            match line
                .strip_prefix("@control ")
                .map(|rest| rest.split_once(' ').unwrap_or((rest, "")))
            {
                Some(("ready", _)) => return Some(Said::Ready),
                Some(("unpicked", _)) => return Some(Said::Unpicked),
                Some(("from", name)) => self.picked.insert(0, format!("Created by `{name}`")),
                Some(("has", component)) => self.picked.push(format!("- {component}")),
                Some(("picked", _)) => {
                    let _ = std::fs::remove_file(self.folder.0.join("pick.png"));
                    self.command("capture /out/pick.png");
                    // Without a picture, the object is enough.
                    if self.picked.is_empty() {
                        self.picked.push("An object of the engine".into());
                    }
                }
                Some(("captured", _)) => {
                    let image = std::fs::read(self.folder.0.join("pick.png")).ok();
                    let image = image.and_then(|bytes| crate::tools::run::shrink(&bytes, 768).ok());
                    return Some(Said::Picked(Attachment {
                        text: std::mem::take(&mut self.picked).join("\n"),
                        image,
                    }));
                }
                _ => {}
            }
        }
        None
    }

    fn note(&mut self, line: &str) -> bool {
        let Some(error) = line.strip_prefix('!') else {
            return false;
        };
        if self.errors.len() < 4000 {
            self.errors += error;
            self.errors.push('\n');
        }
        true
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            kill(&mut self.child);
        }
    }
}
