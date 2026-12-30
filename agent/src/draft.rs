//! The work of the agent happens in `.forge/draft/`. The game changes in one
//! step when it is accepted, and every accepted state can come back.
use crate::items::{Kind, scan};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};

/// The format of `.forge/`.
const FORMAT: u64 = 1;
const KEPT: usize = 200;

/// Paths of a game and their contents.
pub type Files = BTreeMap<String, Vec<u8>>;

pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".forge-next");
    let next = path.with_file_name(name);
    let mut file = std::fs::File::create(&next)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&next, path)
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    let mut out: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    out.sort();
    out
}

fn walk(root: &Path, folder: &str, out: &mut Files) -> io::Result<()> {
    for path in entries(&root.join(folder)) {
        let name = format!(
            "{folder}/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        if path.is_dir() {
            walk(root, &name, out)?;
        } else if path.is_file() {
            out.insert(name, std::fs::read(&path)?);
        }
    }
    Ok(())
}

/// What a snapshot holds: modules, scenarios, decisions, manifest and assets.
pub fn read_game(root: &Path) -> io::Result<Files> {
    let mut out = Files::new();
    for path in entries(root) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let kept = path.extension().is_some_and(|ext| ext == "ecs")
            || matches!(&*name, "recs.toml" | "decisions.md" | "design.md");
        if path.is_file() && kept {
            out.insert(name, std::fs::read(&path)?);
        }
    }
    for folder in ["tests", "assets"] {
        walk(root, folder, &mut out)?;
    }
    Ok(out)
}

/// The part of a game that the agent works on.
fn worked(name: &str) -> bool {
    name.ends_with(".ecs") && !name.contains('/') || name.starts_with("tests/")
}

pub struct Draft {
    pub game: PathBuf,
    pub root: PathBuf,
    /// The game when the task started.
    base: Files,
}

#[derive(Debug, PartialEq)]
pub enum Merge {
    /// The user changed nothing since the start.
    Clean,
    /// Their changes are now in the draft, which must be checked again.
    Merged,
    /// Both changed these declarations: the task starts again.
    Conflict(Vec<String>),
}

fn forge(game: &Path) -> PathBuf {
    game.join(".forge")
}

/// Prepare `.forge/`, and finish what a crash interrupted.
pub fn prepare(game: &Path) -> io::Result<()> {
    let folder = forge(game);
    std::fs::create_dir_all(&folder)?;
    let format = folder.join("format");
    match std::fs::read_to_string(&format) {
        Ok(text) if text.trim().parse::<u64>().is_ok_and(|found| found > FORMAT) => {
            return Err(io::Error::other("this game was opened with a newer Forge"));
        }
        Ok(_) => {}
        Err(_) => write(&format, format!("{FORMAT}\n").as_bytes())?,
    }
    let ignore = game.join(".gitignore");
    if let Ok(text) = std::fs::read_to_string(&ignore)
        && !text
            .lines()
            .any(|line| line.trim().trim_matches('/') == ".forge")
    {
        let end = if text.is_empty() || text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        write(&ignore, format!("{text}{end}.forge/\n").as_bytes())?;
    }
    let pending = folder.join("pending");
    if let Ok(id) = std::fs::read_to_string(&pending) {
        let history = History::open(game);
        if let Some(entry) = id
            .trim()
            .parse()
            .ok()
            .and_then(|id: usize| history.entries.get(id))
        {
            restore(game, &history.files(entry)?)?;
        }
        std::fs::remove_file(&pending)?;
    }
    Ok(())
}

impl Draft {
    /// Copy the game. An older draft disappears.
    pub fn start(game: &Path) -> io::Result<Self> {
        let folder = forge(game);
        let (root, base) = (folder.join("draft"), folder.join("base"));
        for old in [&root, &base] {
            if old.exists() {
                std::fs::remove_dir_all(old)?;
            }
        }
        let files: Files = read_game(game)?
            .into_iter()
            .filter(|(name, _)| worked(name))
            .collect();
        for (name, bytes) in &files {
            write(&root.join(name), bytes)?;
            write(&base.join(name), bytes)?;
        }
        write(&base.join("ready"), b"")?;
        link(game, &root)?;
        Ok(Self {
            game: game.to_owned(),
            root,
            base: files,
        })
    }

    /// The draft of an interrupted task.
    pub fn resume(game: &Path) -> io::Result<Option<Self>> {
        let folder = forge(game);
        if !folder.join("base/ready").exists() {
            return Ok(None);
        }
        let base = read_game(&folder.join("base"))?;
        let root = folder.join("draft");
        link(game, &root)?;
        Ok(Some(Self {
            game: game.to_owned(),
            root,
            base,
        }))
    }

    /// Another folder with the same files, to try a change.
    pub fn copy(&self, name: &str) -> io::Result<Self> {
        let root = forge(&self.game).join(name);
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
        for (file, bytes) in self.files()? {
            write(&root.join(file), &bytes)?;
        }
        link(&self.game, &root)?;
        Ok(Self {
            game: self.game.clone(),
            root,
            base: self.base.clone(),
        })
    }

    /// The same draft, seen by someone else.
    pub fn again(&self) -> io::Result<Self> {
        Ok(Self {
            game: self.game.clone(),
            root: self.root.clone(),
            base: self.base.clone(),
        })
    }

    /// The game when the task started.
    pub fn base(&self) -> &Files {
        &self.base
    }

    /// No task uses the draft any more.
    pub fn close(&self) -> io::Result<()> {
        std::fs::remove_dir_all(forge(&self.game).join("base"))?;
        std::fs::remove_dir_all(&self.root)
    }

    pub fn files(&self) -> io::Result<Files> {
        Ok(read_game(&self.root)?
            .into_iter()
            .filter(|(name, _)| worked(name))
            .collect())
    }

    pub fn write(&self, name: &str, text: Option<&str>) -> io::Result<()> {
        let path = self.root.join(name);
        match text {
            Some(text) => write(&path, text.as_bytes()),
            None if path.exists() => std::fs::remove_file(path),
            None => Ok(()),
        }
    }

    /// Add a picture to the assets of the game, under a name that is free. A
    /// draft only links to them. Gives its path in the game.
    pub fn asset(&self, name: &str, png: &[u8]) -> io::Result<String> {
        let free = |file: &String| !self.game.join(file).exists();
        let mut names = std::iter::once(format!("assets/{name}.png"))
            .chain((2..).map(|n| format!("assets/{name}_{n}.png")));
        let file = names.find(free).unwrap();
        write(&self.game.join(&file), png)?;
        link(&self.game, &self.root)?;
        Ok(file)
    }

    /// Identifies the state of the draft.
    pub fn hash(&self) -> String {
        let mut hash = Sha256::new();
        for (name, bytes) in self.files().unwrap_or_default() {
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        hex(&hash.finalize())
    }

    /// Bring in what the user changed since the start. Their work always wins.
    pub fn merge(&mut self) -> io::Result<Merge> {
        let now: Files = read_game(&self.game)?
            .into_iter()
            .filter(|(name, _)| worked(name))
            .collect();
        if now == self.base {
            return Ok(Merge::Clean);
        }
        let mine = self.files()?;
        let names: BTreeSet<_> = now.keys().chain(self.base.keys()).cloned().collect();
        let (mut merged, mut conflicts) = (Vec::new(), Vec::new());
        for name in names {
            let (old, user, draft) = (self.base.get(&name), now.get(&name), mine.get(&name));
            if user == old || user == draft {
                continue;
            }
            if draft == old {
                merged.push((name, user.cloned()));
                continue;
            }
            let text = |bytes: Option<&Vec<u8>>| {
                bytes.and_then(|bytes| String::from_utf8(bytes.clone()).ok())
            };
            match (text(old), text(user), text(draft)) {
                (Some(old), Some(user), Some(draft)) if name.ends_with(".ecs") => {
                    match merge(&old, &user, &draft) {
                        Ok(text) => merged.push((name, Some(text.into_bytes()))),
                        Err(list) => conflicts.extend(
                            list.into_iter()
                                .map(|item| format!("{}.{item}", name.trim_end_matches(".ecs"))),
                        ),
                    }
                }
                _ => conflicts.push(name),
            }
        }
        if !conflicts.is_empty() {
            return Ok(Merge::Conflict(conflicts));
        }
        for (name, bytes) in merged {
            match bytes {
                Some(bytes) => write(&self.root.join(&name), &bytes)?,
                None => self.write(&name, None)?,
            }
        }
        // The version of the user is the new start.
        let folder = forge(&self.game).join("base");
        for name in self.base.keys().filter(|name| !now.contains_key(*name)) {
            std::fs::remove_file(folder.join(name))?;
        }
        for (name, bytes) in &now {
            write(&folder.join(name), bytes)?;
        }
        self.base = now;
        Ok(Merge::Merged)
    }

    /// Put the draft in the game, as one snapshot. Nothing when the user
    /// changed the game since the last merge: that change is checked first.
    pub fn accept(&self, note: Note) -> io::Result<Option<usize>> {
        change(&self.game, |history| self.put(history, note))
    }

    fn put(&self, history: &mut History, note: Note) -> io::Result<Option<usize>> {
        let now: Files = read_game(&self.game)?
            .into_iter()
            .filter(|(name, _)| worked(name))
            .collect();
        if now != self.base {
            return Ok(None);
        }
        history.keep_current("")?;
        let mut files = read_game(&self.game)?;
        files.retain(|name, _| !worked(name));
        files.extend(self.files()?);
        if let Some(design) = &note.design {
            files.insert(
                "design.md".into(),
                format!("{}\n", design.trim()).into_bytes(),
            );
        }
        if let Some(decision) = &note.decision {
            let list = files.entry("decisions.md".into()).or_default();
            if !list.is_empty() && !list.ends_with(b"\n") {
                list.push(b'\n');
            }
            list.extend(format!("- {}\n", crate::items::squeeze(decision)).bytes());
        }
        let id = history.push("task", &files, note)?;
        history.apply(id)?;
        Ok(Some(id))
    }
}

/// Make the imports and the assets of the game work from the draft.
fn link(game: &Path, root: &Path) -> io::Result<()> {
    std::fs::create_dir_all(root)?;
    let game = game.canonicalize()?;
    let point = |at: PathBuf, to: PathBuf| -> io::Result<()> {
        if at.is_symlink() {
            std::fs::remove_file(&at)?;
        }
        if !at.exists() && to.exists() {
            std::os::unix::fs::symlink(to, at)?;
        }
        Ok(())
    };
    for path in entries(&game) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        // `recs.toml` holds paths relative to itself: it stays above the draft.
        if !worked(&name) && !matches!(&*name, ".forge" | "tests" | "recs.toml" | ".git") {
            point(root.join(&name), path)?;
        }
    }
    // `../libs/x.ecs`, seen from the draft, is `.forge/libs/x.ecs`.
    for path in entries(&game)
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "ecs"))
    {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for item in scan(&text)
            .unwrap_or_default()
            .iter()
            .filter(|item| item.kind == Kind::Import)
        {
            let Some(target) = item.name.strip_prefix("use \"../") else {
                continue;
            };
            let first = Path::new(target.trim_end_matches('"')).components().next();
            match (first, game.parent()) {
                (Some(Component::Normal(first)), Some(parent))
                    if !["draft", "base", "trial", "before"]
                        .iter()
                        .any(|own| first == *own) =>
                {
                    point(forge(&game).join(first), parent.join(first))?;
                }
                _ => {
                    return Err(io::Error::other(format!(
                        "Forge cannot follow `{}`: declare this library in recs.toml",
                        item.name
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Declarations changed by the user go in the draft when it left them alone.
fn merge(old: &str, user: &str, draft: &str) -> Result<String, Vec<String>> {
    let all = || Err(vec!["*".to_owned()]);
    let (Ok(old_items), Ok(user_items), Ok(mine)) = (scan(old), scan(user), scan(draft)) else {
        return all();
    };
    let find = |items: &[crate::items::Item], text: &str, name: &str| {
        items
            .iter()
            .find(|item| item.name == name)
            .map(|item| text[item.whole()].to_owned())
    };
    let names: BTreeSet<_> = old_items
        .iter()
        .chain(&user_items)
        .map(|item| item.name.clone())
        .collect();
    let mut out = draft.to_owned();
    let mut conflicts = Vec::new();
    let mut changes = Vec::new();
    for name in names {
        let (a, b, c) = (
            find(&old_items, old, &name),
            find(&user_items, user, &name),
            find(&mine, draft, &name),
        );
        if a == b || b == c {
            continue;
        }
        if a != c {
            conflicts.push(name);
            continue;
        }
        changes.push((name, b));
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }
    for (name, code) in changes {
        let items = scan(&out).map_err(|_| vec![name.clone()])?;
        match (items.iter().find(|item| item.name == name), code) {
            (Some(item), Some(code)) => out.replace_range(item.whole(), &code),
            (Some(item), None) => out.replace_range(item.whole(), ""),
            (None, Some(code)) => {
                // Next to the declaration that precedes it for the user.
                let index = user_items
                    .iter()
                    .position(|item| item.name == name)
                    .unwrap_or(0);
                let before = user_items[..index]
                    .iter()
                    .rev()
                    .find_map(|b| items.iter().find(|item| item.name == b.name));
                let at = before.map_or(0, |item| item.span.end);
                let text = if at == 0 {
                    format!("{code}\n")
                } else {
                    format!("\n\n{code}")
                };
                out.insert_str(at, &text);
            }
            (None, None) => {}
        }
    }
    if scan(&out).is_err() { all() } else { Ok(out) }
}

/// One change of a game and of its history at a time: the user moves settings
/// while a task ends.
static CHANGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn change<T>(game: &Path, work: impl FnOnce(&mut History) -> T) -> T {
    let _one = CHANGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    work(&mut History::open(game))
}

/// What a snapshot says to the user.
#[derive(Clone, Debug, Default)]
pub struct Note {
    pub request: String,
    pub summary: String,
    pub decision: Option<String>,
    /// The design of a whole new game.
    pub design: Option<String>,
    /// PNG files.
    pub images: Vec<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: usize,
    /// `start`, `manual`, `task`, `undo` or `redo`.
    pub kind: String,
    pub time: u64,
    pub request: String,
    pub summary: String,
    pub images: Vec<String>,
    /// The entry whose contents came back.
    pub of: usize,
    files: BTreeMap<String, String>,
}

pub struct History {
    game: PathBuf,
    folder: PathBuf,
    pub entries: Vec<Entry>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Write a whole game, and remove what the snapshot does not have.
fn restore(game: &Path, files: &Files) -> io::Result<()> {
    let now = read_game(game)?;
    for (name, bytes) in files {
        if now.get(name) != Some(bytes) {
            write(&game.join(name), bytes)?;
        }
    }
    for name in now.keys().filter(|name| !files.contains_key(*name)) {
        std::fs::remove_file(game.join(name))?;
    }
    Ok(())
}

impl History {
    pub fn open(game: &Path) -> Self {
        let folder = forge(game).join("snapshots");
        let text = std::fs::read_to_string(folder.join("index.jsonl")).unwrap_or_default();
        let entries = text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .enumerate();
        let string = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let entries = entries
            .map(|(id, line)| Entry {
                id,
                kind: string(&line["kind"]),
                time: line["time"].as_u64().unwrap_or(0),
                request: string(&line["request"]),
                summary: string(&line["summary"]),
                images: line["images"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(string)
                    .collect(),
                of: line["of"].as_u64().map_or(id, |of| of as usize),
                files: line["files"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(name, hash)| (name.clone(), string(hash)))
                    .collect(),
            })
            .collect();
        Self {
            game: game.to_owned(),
            folder,
            entries,
        }
    }

    fn object(&self, hash: &str) -> PathBuf {
        self.folder.join("objects").join(hash)
    }

    pub fn image(&self, hash: &str) -> io::Result<Vec<u8>> {
        std::fs::read(self.object(hash))
    }

    fn store(&self, bytes: &[u8]) -> io::Result<String> {
        let hash = hex(&Sha256::digest(bytes));
        let path = self.object(&hash);
        if !path.exists() {
            write(&path, bytes)?;
        }
        Ok(hash)
    }

    pub fn files(&self, entry: &Entry) -> io::Result<Files> {
        entry
            .files
            .iter()
            .map(|(name, hash)| Ok((name.clone(), std::fs::read(self.object(hash))?)))
            .collect()
    }

    fn push(&mut self, kind: &str, files: &Files, note: Note) -> io::Result<usize> {
        let mut entry = Entry {
            id: self.entries.len(),
            kind: kind.into(),
            time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |t| t.as_secs()),
            request: note.request,
            summary: note.summary,
            images: Vec::new(),
            of: self.entries.len(),
            files: BTreeMap::new(),
        };
        for image in &note.images {
            entry.images.push(self.store(image)?);
        }
        for (name, bytes) in files {
            entry.files.insert(name.clone(), self.store(bytes)?);
        }
        self.record(entry)
    }

    fn record(&mut self, entry: Entry) -> io::Result<usize> {
        let id = entry.id;
        let line = json!({
            "kind": entry.kind, "time": entry.time, "request": entry.request, "summary": entry.summary,
            "images": entry.images, "of": entry.of, "files": entry.files,
        });
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.folder.join("index.jsonl"))?;
        file.write_all(format!("{line}\n").as_bytes())?;
        file.sync_all()?;
        self.entries.push(entry);
        self.prune()?;
        Ok(id)
    }

    /// Objects that only old snapshots use go away. Their lines stay.
    fn prune(&mut self) -> io::Result<()> {
        if self.entries.len() <= KEPT || !self.entries.len().is_multiple_of(20) {
            return Ok(());
        }
        let kept = &self.entries[self.entries.len() - KEPT..];
        let used: BTreeSet<_> = kept
            .iter()
            .flat_map(|entry| entry.files.values().chain(&entry.images))
            .cloned()
            .collect();
        for path in entries(&self.folder.join("objects")) {
            if !used.contains(&*path.file_name().unwrap_or_default().to_string_lossy()) {
                std::fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    /// Record the game when nobody did since the user changed it.
    pub fn keep_current(&mut self, summary: &str) -> io::Result<()> {
        let files = read_game(&self.game)?;
        let same = |entry: &Entry| {
            entry.files.len() == files.len()
                && files.iter().all(|(name, bytes)| {
                    entry.files.get(name) == Some(&hex(&Sha256::digest(bytes)))
                })
        };
        if self.entries.last().is_some_and(same) {
            return Ok(());
        }
        let kind = if self.entries.is_empty() {
            "start"
        } else {
            "manual"
        };
        self.push(
            kind,
            &files,
            Note {
                summary: summary.into(),
                ..Note::default()
            },
        )?;
        Ok(())
    }

    /// A crash during the copy ends at the next start.
    fn apply(&self, id: usize) -> io::Result<()> {
        let pending = forge(&self.game).join("pending");
        write(&pending, id.to_string().as_bytes())?;
        restore(&self.game, &self.files(&self.entries[id])?)?;
        std::fs::remove_file(pending)
    }

    /// The states that undo and redo walk, and the current one.
    fn line(&self) -> (Vec<usize>, usize) {
        let (mut line, mut at) = (Vec::new(), 0);
        for entry in &self.entries {
            if entry.of != entry.id {
                at = line.iter().position(|id| *id == entry.of).unwrap_or(at);
                continue;
            }
            if !line.is_empty() {
                line.truncate(at + 1);
            }
            line.push(entry.id);
            at = line.len() - 1;
        }
        (line, at)
    }

    pub fn can(&self, redo: bool) -> bool {
        let (line, at) = self.line();
        if redo { at + 1 < line.len() } else { at > 0 }
    }

    /// Go one state back or forward. The change is itself a snapshot.
    pub fn step(&mut self, redo: bool) -> io::Result<Option<Entry>> {
        self.keep_current("")?;
        let (line, at) = self.line();
        let target = if redo {
            line.get(at + 1)
        } else {
            at.checked_sub(1).and_then(|at| line.get(at))
        };
        match target.copied() {
            Some(target) => self
                .go(target, if redo { "redo" } else { "undo" })
                .map(Some),
            None => Ok(None),
        }
    }

    /// Return to the state before a task, which undoes the later ones too.
    pub fn before(&mut self, task: usize) -> io::Result<Option<Entry>> {
        self.keep_current("")?;
        let (line, at) = self.line();
        match line.iter().position(|id| *id == task) {
            Some(index) if index > 0 && index <= at => self.go(line[index - 1], "undo").map(Some),
            _ => Ok(None),
        }
    }

    fn go(&mut self, target: usize, kind: &str) -> io::Result<Entry> {
        // Read it whole first: a pruned state must not break the game.
        self.files(&self.entries[target])?;
        let mut entry = self.entries[target].clone();
        entry.id = self.entries.len();
        entry.kind = kind.into();
        entry.of = target;
        entry.time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs());
        let id = self.record(entry)?;
        self.apply(id)?;
        Ok(self.entries[target].clone())
    }
}
