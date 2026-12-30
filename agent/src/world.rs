//! A game as the agent sees it: its modules, their declarations, and what each
//! declaration reads, writes and emits according to the compiler.
use crate::items::{self, Item, Kind, squeeze};
use recs::ir::{AccessMode, AccessRoot, EffectKind, Hir, Structural};
use recs::source::{FileId, Program, diagnostics_json};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub const ENTRY: &str = "main.ecs";
const FILE: FileId = FileId(0);

pub struct Module {
    pub name: String,
    pub path: PathBuf,
    pub text: String,
    /// It belongs to the game. The others come from libraries.
    pub own: bool,
    pub items: std::ops::Range<usize>,
    /// Why its declarations are unknown.
    pub broken: Option<String>,
}

#[derive(Default, Clone, Debug)]
pub struct Effects {
    pub reads: BTreeSet<String>,
    pub writes: BTreeSet<String>,
    pub emits: BTreeSet<String>,
    pub transitions: BTreeSet<String>,
}

pub struct Decl {
    pub module: usize,
    pub item: Item,
    /// Its own effects, without those of the functions it calls.
    pub effects: Effects,
    /// The same with the functions it calls.
    pub reach: Effects,
    /// The phase and the declarations it runs after, for a system.
    pub phase: Option<String>,
    pub after: Vec<usize>,
}

pub struct World {
    pub root: PathBuf,
    pub modules: Vec<Module>,
    pub decls: Vec<Decl>,
    /// Diagnostics as `recs check --json` gives them.
    pub errors: Vec<Value>,
    pub warnings: Vec<Value>,
    /// The effects are known: the game compiles.
    pub complete: bool,
    /// Declarations by plain name.
    pub names: HashMap<String, Vec<usize>>,
}

impl World {
    pub fn load(root: &Path) -> Self {
        let mut out = Self {
            root: root.to_owned(),
            modules: Vec::new(),
            decls: Vec::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            complete: false,
            names: HashMap::new(),
        };
        let mut program = match Program::load(root.join(ENTRY)) {
            Ok(program) => program,
            Err(message) => {
                out.errors
                    .push(json!({"code": "E003", "message": message.trim_end()}));
                out.read_folder();
                return out;
            }
        };
        let source = program.source(FILE);
        let files: Vec<_> = program
            .files()
            .map(|(path, start)| (path.to_owned(), start))
            .collect();
        let place = root.canonicalize().unwrap_or_else(|_| root.to_owned());
        for (index, (path, start)) in files.iter().enumerate() {
            let end = files
                .get(index + 1)
                .map_or(source.text().len(), |next| next.1 - 1);
            let folder = path
                .canonicalize()
                .ok()
                .and_then(|p| p.parent().map(Path::to_owned));
            out.add(
                path,
                &source.text()[*start..end],
                folder.as_deref() == Some(&*place),
            );
        }
        out.index();
        let starts: Vec<usize> = files.iter().map(|file| file.1).collect();
        match recs::lower_compact(&source) {
            Ok(hir) => {
                if let Value::Array(warnings) = diagnostics_json(&source, &hir.warnings) {
                    out.warnings = warnings;
                }
                out.analyze(&hir, &starts);
                out.complete = true;
            }
            Err(found) => {
                if let Value::Array(errors) = diagnostics_json(&source, &found) {
                    out.errors = errors;
                }
                out.deeper(&mut program, &starts);
            }
        }
        out
    }

    /// The errors of one stage of the compiler hide those of the next one. Leave
    /// the wrong declarations out and compile the rest, so that every error is
    /// repaired in one edit.
    fn deeper(&mut self, program: &mut Program, starts: &[usize]) {
        let mut gone = BTreeSet::new();
        let mut fresh = self.errors.clone();
        for _ in 0..5 {
            let before = gone.len();
            for error in &fresh {
                let Some(id) = self.at(&error["at"]).filter(|id| !gone.contains(id)) else {
                    continue;
                };
                let decl = &self.decls[id];
                let start = starts[decl.module];
                program.blank(start + decl.item.span.start..start + decl.item.span.end);
                gone.insert(id);
            }
            if gone.len() == before {
                return;
            }
            let source = program.source(FILE);
            let found = match recs::lower_compact(&source) {
                Err(found) => found,
                // What compiles without them already shows its effects.
                Ok(hir) => return self.analyze(&hir, starts),
            };
            let Value::Array(found) = diagnostics_json(&source, &found) else {
                return;
            };
            fresh = found;
            for error in &fresh {
                let Some(id) = self.at(&error["at"]).filter(|id| !gone.contains(id)) else {
                    continue;
                };
                // What speaks of a declaration that was left out is no error.
                let text = format!("{} {}", error["message"], error["at"]["text"]);
                let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
                let echo = words.any(|word| {
                    gone.iter()
                        .any(|&other| other != id && self.decls[other].item.name == word)
                });
                if !echo {
                    self.errors.push(error.clone());
                }
            }
        }
    }

    /// The declaration of the game at the place of a diagnostic.
    pub fn at(&self, at: &Value) -> Option<usize> {
        let file = Path::new(at["file"].as_str()?)
            .file_stem()?
            .to_string_lossy();
        let start = at["start"].as_u64()? as usize;
        let module = &self.modules[self.module(&file)?];
        module
            .items
            .clone()
            .find(|&id| self.decls[id].item.span.contains(&start))
    }

    /// Without a linked program, the files next to the entry still have text.
    fn read_folder(&mut self) {
        let mut paths: Vec<_> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "ecs"))
            .collect();
        paths.sort_by_key(|path| (path.file_name() != Some(ENTRY.as_ref()), path.clone()));
        for path in paths {
            if let Ok(text) = std::fs::read_to_string(&path) {
                self.add(&path, &text, true);
            }
        }
        self.index();
    }

    fn add(&mut self, path: &Path, text: &str, own: bool) {
        let first = self.decls.len();
        let module = self.modules.len();
        let broken = match items::scan(text) {
            Ok(items) => {
                self.decls.extend(items.into_iter().map(|item| Decl {
                    module,
                    item,
                    effects: Effects::default(),
                    reach: Effects::default(),
                    phase: None,
                    after: Vec::new(),
                }));
                None
            }
            Err((at, why)) => Some(format!(
                "line {}: {why}",
                text[..at].matches('\n').count() + 1
            )),
        };
        self.modules.push(Module {
            name: path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path: path.to_owned(),
            text: text.to_owned(),
            own,
            items: first..self.decls.len(),
            broken,
        });
    }

    fn index(&mut self) {
        for (id, decl) in self.decls.iter().enumerate() {
            if decl.item.kind != Kind::Import {
                self.names
                    .entry(decl.item.name.clone())
                    .or_default()
                    .push(id);
            }
        }
    }

    fn analyze(&mut self, hir: &Hir, starts: &[usize]) {
        let find = |world: &Self, at: usize| -> Option<usize> {
            let file = starts
                .partition_point(|&start| start <= at)
                .checked_sub(1)?;
            let module = &world.modules[file];
            let at = at - starts[file];
            let items = &world.decls[module.items.clone()];
            let index = items.partition_point(|decl| decl.item.span.end <= at);
            let item = &items.get(index)?.item;
            (item.span.start <= at && item.kind != Kind::Import)
                .then_some(module.items.start + index)
        };
        let owners: Vec<Option<usize>> = hir
            .declaration_info
            .iter()
            .enumerate()
            .map(|(index, info)| {
                (info.span.file == FILE && !hir.library_names.contains_key(&index))
                    .then(|| find(self, info.span.start as usize))
                    .flatten()
            })
            .collect();
        let name = |world: &Self, id: usize| -> Option<String> {
            match hir.library_names.get(&id) {
                Some(name) => (!name.starts_with("__")).then(|| name.to_string()),
                None => owners[id].map(|decl| world.address(decl)),
            }
        };
        let data = |world: &Self, access: recs::ir::AccessId| match hir.analysis.accesses
            [access.index()]
        .root
        {
            AccessRoot::Global(id) | AccessRoot::Data { data: id, .. } => name(world, id.index()),
            _ => None,
        };
        let gather = |world: &Self, range: std::ops::Range<u32>, out: &mut Effects| {
            for effect in hir.effects(range) {
                match effect.kind {
                    EffectKind::Access(access, mode) | EffectKind::Acquire(access, mode, _) => {
                        let Some(name) = data(world, access) else {
                            continue;
                        };
                        match mode {
                            AccessMode::Write => out.writes.insert(name),
                            AccessMode::Read => out.reads.insert(name),
                            AccessMode::Presence => false,
                        };
                    }
                    EffectKind::Structure(Structural::Add(access) | Structural::Remove(access)) => {
                        out.writes.extend(data(world, access));
                    }
                    EffectKind::Emit(event) => out.emits.extend(name(world, event.index())),
                    EffectKind::Transition(state, _) => {
                        out.transitions.extend(name(world, state.index()))
                    }
                    EffectKind::State(state) => out.reads.extend(name(world, state.index())),
                    _ => {}
                }
            }
        };
        let mut found: BTreeMap<usize, [Effects; 2]> = BTreeMap::new();
        for (id, owner) in owners.iter().enumerate() {
            let Some(owner) = *owner else { continue };
            let Some(body) = hir.analysis.bodies.get(id) else {
                continue;
            };
            let [direct, reach] = found.entry(owner).or_default();
            gather(self, body.direct.clone(), direct);
            gather(self, body.effects.clone(), reach);
        }
        for (decl, [mut direct, reach]) in found {
            direct.reads.retain(|name| !direct.writes.contains(name));
            self.decls[decl].effects = direct;
            self.decls[decl].reach = reach;
        }
        for edge in &hir.analysis.orders {
            if let (Some(before), Some(after)) =
                (owners[edge.before.index()], owners[edge.after.index()])
            {
                self.decls[after].after.push(before);
            }
        }
        for (id, declaration) in hir.declarations.iter().enumerate() {
            if let Some(owner) = owners[id] {
                let phase = declaration.phase.unwrap_or(recs::ir::Phase::Update);
                self.decls[owner].phase = Some(format!("{phase:?}"));
            }
        }
    }

    pub fn own(&self) -> impl Iterator<Item = (usize, &Module)> {
        self.modules
            .iter()
            .enumerate()
            .filter(|(_, module)| module.own)
    }

    pub fn module(&self, name: &str) -> Option<usize> {
        self.own()
            .find(|(_, module)| module.name == name)
            .map(|(index, _)| index)
    }

    /// `module.name`, or the plain name of a library.
    pub fn address(&self, id: usize) -> String {
        let decl = &self.decls[id];
        let module = &self.modules[decl.module];
        format!("{}.{}", module.name, decl.item.name)
    }

    pub fn code(&self, id: usize) -> &str {
        let decl = &self.decls[id];
        &self.modules[decl.module].text[decl.item.whole()]
    }

    /// The declaration without its body or its comment.
    pub fn head(&self, id: usize) -> String {
        let decl = &self.decls[id];
        squeeze(&self.modules[decl.module].text[decl.item.head.clone()])
    }

    /// Resolve `module.name`, or a plain name that only one module declares.
    /// A failure lists the closest addresses.
    pub fn resolve(&self, address: &str) -> Result<usize, String> {
        let address = address.trim();
        let candidates = |ids: &[usize]| {
            ids.iter()
                .map(|&id| self.address(id))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some((module, name)) = address.split_once('.') {
            for (index, _) in self
                .modules
                .iter()
                .enumerate()
                .filter(|(_, m)| m.name == module)
            {
                let items = self.modules[index].items.clone();
                let found = items.clone().find(|&id| self.decls[id].item.name == name);
                // `combat.Hit.amount` names a field of `combat.Hit`.
                let parent = name.split_once('.').map(|(first, _)| first);
                let found = found.or_else(|| {
                    items
                        .clone()
                        .find(|&id| Some(&*self.decls[id].item.name) == parent)
                });
                if let Some(id) = found {
                    return Ok(id);
                }
            }
        }
        // Components are also written `Component.field`.
        let plain = address.split('.').next().unwrap_or(address);
        for name in [address, plain] {
            let mut ids = self.names.get(name).cloned();
            if let Some(ids) = &mut ids
                && ids
                    .iter()
                    .any(|&id| self.modules[self.decls[id].module].own)
            {
                ids.retain(|&id| self.modules[self.decls[id].module].own);
            }
            match ids.as_deref() {
                Some([id]) => return Ok(*id),
                Some(ids) if !ids.is_empty() => {
                    return Err(format!("`{address}` is ambiguous: {}", candidates(ids)));
                }
                _ => {}
            }
        }
        let wanted = address.rsplit('.').next().unwrap_or(address);
        let mut close: Vec<_> = self
            .decls
            .iter()
            .enumerate()
            .filter(|(_, decl)| decl.item.kind != Kind::Import)
            .filter_map(|(id, decl)| {
                Some((
                    near(wanted, &decl.item.name)?,
                    !self.modules[decl.module].own,
                    id,
                ))
            })
            .collect();
        close.sort();
        let ids: Vec<_> = close.iter().take(4).map(|(.., id)| *id).collect();
        Err(if ids.is_empty() {
            format!("nothing is named `{address}`; `map` lists the declarations")
        } else {
            format!(
                "nothing is named `{address}`; close names: {}",
                candidates(&ids)
            )
        })
    }

    /// The declarations of other names that this one uses, each once.
    pub fn uses(&self, id: usize) -> Vec<usize> {
        let decl = &self.decls[id];
        let text = &self.modules[decl.module].text;
        let mut out = Vec::new();
        for range in &decl.item.names {
            for &other in self.visible(&text[range.clone()], decl.module) {
                if other != id && !out.contains(&other) {
                    out.push(other);
                }
            }
        }
        out
    }

    fn visible(&self, name: &str, module: usize) -> impl Iterator<Item = &usize> {
        // The game and a library can have the same name: each sees its own first.
        let own = self.modules[module].own;
        let ids = self.names.get(name).map_or(&[][..], Vec::as_slice);
        let side = ids
            .iter()
            .any(|&id| self.modules[self.decls[id].module].own == own);
        ids.iter().filter(move |&&id| {
            let decl = &self.decls[id];
            (!decl.item.private || decl.module == module)
                && (!side || self.modules[decl.module].own == own)
        })
    }

    /// The declarations that name this one.
    pub fn users(&self, id: usize) -> Vec<usize> {
        let decl = &self.decls[id];
        let name = &*decl.item.name;
        (0..self.decls.len())
            .filter(|&other| {
                let user = &self.decls[other];
                other != id
                    && user.item.kind != Kind::Import
                    && (!decl.item.private || user.module == decl.module)
                    && user
                        .item
                        .names
                        .iter()
                        .any(|range| &self.modules[user.module].text[range.clone()] == name)
            })
            .collect()
    }

    pub fn ok(&self) -> bool {
        self.complete && self.errors.is_empty()
    }
}

/// The distance of a name that can be a slip of the other. A name that only
/// looks a little like it sends the model the wrong way.
pub fn near(a: &str, b: &str) -> Option<usize> {
    let cost = distance(a, b);
    (cost * 5 <= a.len().max(b.len()) * 2).then_some(cost)
}

/// Edit distance, without case.
pub fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.bytes().enumerate() {
            let cost = corner + usize::from(!x.eq_ignore_ascii_case(&y));
            corner = row[j + 1];
            row[j + 1] = cost.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}
