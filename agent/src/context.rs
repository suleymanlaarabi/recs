//! What the model reads about a game, within fixed budgets. The compiler
//! chooses it; the model asks for the rest by name.
use crate::items::{Item, Kind, scan, squeeze};
use crate::world::World;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// Bytes per token of our estimates.
pub const BYTES: usize = 3;
pub const PREFIX: usize = 9_000;
pub const MAP: usize = 2_000;
pub const PACK: usize = 10_000;
pub const TOTAL: usize = 60_000;

pub fn estimate(text: &str) -> usize {
    text.len().div_ceil(BYTES)
}

/// Public names of the engine, of its UI and of its saves.
pub struct Api {
    items: Vec<(&'static str, Item)>,
}

const UI: &str = include_str!("../../src/syntax/ui.ecs");
const PERSIST: &str = include_str!("../../src/syntax/persist.ecs");

pub fn api() -> &'static Api {
    static API: OnceLock<Api> = OnceLock::new();
    API.get_or_init(|| {
        let texts = [include_str!("../../src/syntax/engine.ecs"), UI, PERSIST];
        let items = texts.into_iter().flat_map(|text| {
            scan(text)
                .unwrap_or_default()
                .into_iter()
                .map(move |item| (text, item))
        });
        Api {
            items: items
                .filter(|(_, item)| !item.name.starts_with("__"))
                .collect(),
        }
    })
}

impl Api {
    pub fn signature(&self, name: &str) -> Option<String> {
        let (text, item) = self.items.iter().find(|(_, item)| item.name == name)?;
        let head = squeeze(&text[item.head.clone()]);
        let note = squeeze(&text[item.comment..item.span.start].replace("//", " "));
        Some(if note.is_empty() {
            head
        } else {
            format!("{head} // {note}")
        })
    }

    /// The names that need `use ui` or `use persist`, with the word to use.
    pub fn linked(&self) -> impl Iterator<Item = (&str, &'static str)> {
        let word = |text| {
            if text == UI {
                Some("ui")
            } else {
                (text == PERSIST).then_some("persist")
            }
        };
        self.items
            .iter()
            .filter_map(move |(text, item)| Some((&*item.name, word(*text)?)))
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn close(&self, name: &str) -> Vec<&str> {
        let mut found: Vec<_> = self
            .items
            .iter()
            .filter_map(|(_, item)| Some((crate::world::near(name, &item.name)?, &*item.name)))
            .collect();
        found.sort();
        found.into_iter().take(2).map(|(_, name)| name).collect()
    }
}

/// `names` that share data, events or calls with a module, itself included.
fn related(world: &World, focus: &BTreeSet<String>) -> BTreeSet<usize> {
    let mut out: BTreeSet<_> = world
        .own()
        .filter(|(_, m)| focus.contains(&m.name))
        .map(|(index, _)| index)
        .collect();
    for index in out.clone() {
        for id in world.modules[index].items.clone() {
            out.extend(
                world
                    .uses(id)
                    .into_iter()
                    .chain(world.users(id))
                    .map(|other| world.decls[other].module),
            );
        }
    }
    out
}

fn list<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    names
        .into_iter()
        .map(|name| &**name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The sentence at the top of a module.
fn role(text: &str) -> Option<&str> {
    let first = text
        .lines()
        .find(|line| !line.trim().is_empty() && !line.starts_with("use "))?;
    first
        .strip_prefix("//")
        .map(|line| line.trim().trim_start_matches('/').trim())
}

pub fn cut(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn short(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        text.into()
    } else {
        format!("{}...", cut(text, bytes))
    }
}

/// One module: 0 is its whole interface, 1 its names, 2 its size only.
fn module(world: &World, index: usize, level: usize) -> String {
    let module = &world.modules[index];
    let mut out = module.name.clone();
    if let Some(role) = role(&module.text) {
        out += &format!("  \"{}\"", short(role, 90));
    }
    if let Some(broken) = &module.broken {
        return format!("{out}\n  unreadable: {broken}\n");
    }
    let public: Vec<_> = (module.items.clone())
        .filter(|&id| !world.decls[id].item.private && world.decls[id].item.kind != Kind::Import)
        .collect();
    if level == 2 {
        return format!("{out}  ({} declarations)\n", public.len());
    }
    out.push('\n');
    let is_name_only = |kind: Kind| {
        level == 1
            || matches!(
                kind,
                Kind::System
                    | Kind::Handler
                    | Kind::Entity
                    | Kind::Scene
                    | Kind::Track
                    | Kind::Animation
            )
    };
    let mut names: Vec<(Kind, Vec<&str>)> = Vec::new();
    for &id in &public {
        let item = &world.decls[id].item;
        if is_name_only(item.kind) {
            match names.iter_mut().find(|(kind, _)| *kind == item.kind) {
                Some((_, list)) => list.push(&item.name),
                None => names.push((item.kind, vec![&item.name])),
            }
        } else {
            out += &format!("  {}\n", short(&world.head(id), 220));
        }
    }
    for (kind, list) in names {
        let shown = if level == 0 { 24 } else { 12 };
        let more = if list.len() > shown {
            format!(" and {} more", list.len() - shown)
        } else {
            String::new()
        };
        let list: Vec<_> = list
            .iter()
            .take(shown)
            .copied()
            .map(|name| short(name, 60))
            .collect();
        out += &format!("  {}: {}{more}\n", kind.word(), list.join(", "));
    }
    if level == 0 {
        let mut all = crate::world::Effects::default();
        for id in module.items.clone() {
            let effects = &world.decls[id].effects;
            all.writes.extend(effects.writes.iter().cloned());
            all.emits.extend(effects.emits.iter().cloned());
            all.reads.extend(effects.reads.iter().cloned());
            all.transitions.extend(effects.transitions.iter().cloned());
        }
        let own = format!("{}.", module.name);
        // Data of the game that other modules own. The engine is everywhere.
        let game = |set: BTreeSet<String>| {
            set.into_iter()
                .filter(|name| name.contains('.') && !name.starts_with(&own))
                .collect::<BTreeSet<_>>()
        };
        let parts: Vec<_> = [
            ("writes", all.writes),
            ("transitions", all.transitions),
            ("emits", all.emits),
            ("reads", all.reads),
        ]
        .into_iter()
        .map(|(word, set)| (word, game(set)))
        .filter(|(_, set)| !set.is_empty())
        .map(|(word, set)| format!("{word} {}", list(&set)))
        .collect();
        if !parts.is_empty() {
            out += &format!("  {}\n", short(&parts.join(" | "), 300));
        }
    }
    out
}

/// The public interface of the game. Modules far from `focus` shrink first.
pub fn map(world: &World, focus: &BTreeSet<String>, budget: usize) -> String {
    let near = related(world, focus);
    let own: Vec<_> = world.own().map(|(index, _)| index).collect();
    let mut levels = vec![0; own.len()];
    let mut texts: Vec<_> = own.iter().map(|&index| module(world, index, 0)).collect();
    let libraries: Vec<_> = libraries(world);
    let tail = if libraries.is_empty() {
        String::new()
    } else {
        format!("libraries in use: {}\n", libraries.join(", "))
    };
    while texts.iter().map(String::len).sum::<usize>() + tail.len() > budget * BYTES {
        let shrink = (0..own.len()).filter(|&i| levels[i] < 2).max_by_key(|&i| {
            let distance = if focus.contains(&world.modules[own[i]].name) {
                0
            } else if near.contains(&own[i]) {
                1
            } else {
                2
            };
            // Names go before sizes.
            (2 - levels[i], distance, texts[i].len())
        });
        let Some(i) = shrink else { break };
        levels[i] += 1;
        texts[i] = module(world, own[i], levels[i]);
    }
    let mut out = texts.concat() + &tail;
    if levels.iter().any(|&level| level > 0) {
        out += "`map` with a module name shows its whole interface.\n";
    }
    limit(out, budget, "map with a module name")
}

pub fn map_module(world: &World, name: &str) -> Result<String, String> {
    let index = world.module(name).ok_or_else(|| {
        let names: Vec<_> = world.own().map(|(_, module)| &*module.name).collect();
        format!("there is no module `{name}`. Modules: {}", names.join(", "))
    })?;
    Ok(limit(module(world, index, 0), MAP, "view with exact names"))
}

/// What a file of a library in use offers: `kit.move`, or `panels`.
pub fn library(world: &World, name: &str) -> Option<String> {
    let (folder, file) = name
        .rsplit_once('.')
        .map_or((None, name), |(folder, file)| (Some(folder), file));
    let index = world.modules.iter().position(|module| {
        !module.own
            && module.name == file
            && folder.is_none_or(|folder| {
                module
                    .path
                    .parent()
                    .is_some_and(|parent| parent.ends_with(folder))
            })
    })?;
    let guide = recs::syntax::guide(&world.modules[index].text, false).ok()?;
    Some(limit(
        format!("// {name}: {guide}"),
        MAP,
        "view with exact names",
    ))
}

pub fn libraries(world: &World) -> Vec<String> {
    let mut out = BTreeSet::new();
    for module in world.modules.iter().filter(|module| !module.own) {
        let folder = module.path.parent().and_then(|folder| folder.file_name());
        out.extend(folder.map(|name| name.to_string_lossy().into_owned()));
    }
    out.into_iter().collect()
}

/// Cut at a line, and say so.
pub fn limit(text: String, tokens: usize, call: &str) -> String {
    let bytes = tokens * BYTES;
    if text.len() <= bytes {
        return text;
    }
    let kept = cut(&text, bytes.saturating_sub(120));
    let kept = &kept[..kept.rfind('\n').unwrap_or(kept.len())];
    let missing = text[kept.len()..].lines().count();
    format!("{kept}\n[{missing} lines are missing: use {call}]\n")
}

/// A whole module, without its links.
pub fn module_source(world: &World, index: usize) -> String {
    let module = &world.modules[index];
    let lines: Vec<_> = module
        .text
        .lines()
        .filter(|line| !line.starts_with("use "))
        .collect();
    format!("// module {}\n{}\n\n", module.name, lines.join("\n").trim())
}

/// The source of a declaration under its address.
pub fn source(world: &World, id: usize) -> String {
    format!("// {}\n{}\n", world.address(id), world.code(id).trim_end())
}

/// One line per name that `ids` use and that is not among them.
pub fn signatures(world: &World, ids: &[usize]) -> Vec<String> {
    let mut seen: BTreeSet<_> = ids.iter().copied().collect();
    let mut out = Vec::new();
    for &id in ids {
        for other in world.uses(id) {
            if seen.insert(other) {
                let shown = match world.decls[other].item.kind {
                    Kind::Const
                    | Kind::Struct
                    | Kind::Tag
                    | Kind::Relation
                    | Kind::Event
                    | Kind::Global
                    | Kind::State
                    | Kind::Enum
                    | Kind::Machine
                    | Kind::Query => squeeze(world.code(other)),
                    _ => world.head(other),
                };
                let module = &world.modules[world.decls[other].module].name;
                out.push(format!("{module}: {}", short(&shown, 300)));
            }
        }
    }
    out
}

/// Engine names that `ids` use.
pub fn engine_signatures(world: &World, ids: &[usize]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for &id in ids {
        let decl = &world.decls[id];
        let text = &world.modules[decl.module].text;
        for range in &decl.item.names {
            let name = &text[range.clone()];
            if !world.names.contains_key(name) && seen.insert(name) {
                out.extend(
                    api()
                        .signature(name)
                        .map(|signature| short(&signature, 400)),
                );
            }
        }
    }
    out
}
