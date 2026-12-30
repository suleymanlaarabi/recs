//! The architecture of a generated game. A violation that already exists in
//! the game stays allowed; the user is never refused.
use crate::items::{Item, Kind};
use crate::world::{Decl, World};
use recs::source::{FileId, Source};
use recs::syntax::{TokenKind, tokens};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct Violation {
    /// The rule, the place and the other side, without numbers that move.
    pub key: String,
    pub text: String,
}

const MODULE: usize = 12 << 10;
const BODY: usize = 60;

fn hud(module: &str) -> bool {
    module == "hud" || module.starts_with("hud_")
}

/// The module that owns a datum, by its address.
fn owner<'a>(world: &'a World, address: &str) -> Option<(&'a str, &'a Item)> {
    let (module, name) = address.split_once('.')?;
    let module = &world.modules[world.module(module)?];
    let item = &world.decls[module.items.clone()].iter().find(|decl| decl.item.name == name)?.item;
    Some((&module.name, item))
}

pub fn violations(world: &World) -> Vec<Violation> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut add = |key: String, text: String| {
        out.entry(key.clone()).or_insert_with(|| format!("{}: {text}", key.split(' ').next().unwrap_or("")));
    };
    for (_, module) in world.own() {
        let name = &*module.name;
        if module.text.len() > MODULE {
            add(
                format!("R1 {name}"),
                format!("`{name}` is {} bytes and a module holds at most {MODULE}: move one feature to its own module", module.text.len()),
            );
        }
        for id in module.items.clone() {
            let decl = &world.decls[id];
            let item = &decl.item;
            let address = world.address(id);
            let lines = module.text[item.span.clone()].matches('\n').count() + 1;
            if item.kind.runs() && lines > BODY {
                add(
                    format!("R1 {address}"),
                    format!("`{address}` has {lines} lines and a body has at most {BODY}: split it into functions or systems with one job"),
                );
            }
            if item.nameless(&module.text) {
                add(format!("R10 {address}"), format!("name the handler `{address}`: `{} as Name {{`", item.name));
            }
            let declared = crate::items::squeeze(&module.text[item.span.clone()]);
            if item.kind == Kind::Global && declared.contains("Buffer<entity>") {
                add(
                    format!("R11 {address}"),
                    format!("`{address}` is a global list of entities: put a tag or a component on them and use a query, or link them with a relation, `(On, tile)`, read with `for id: entity, (On, = tile)`"),
                );
            }
            let head = declared.split('{').next().unwrap_or("");
            if item.kind == Kind::Function && head.contains("Buffer<") {
                add(
                    format!("R11 {address}"),
                    format!("`{address}` works on a `Buffer` that its callers hold: make each row an entity with a component, and this work a system or a handler over a query"),
                );
            }
            let entering = item.head_starts(&module.text, "on enter");
            for target in decl.effects.writes.iter().chain(&decl.effects.transitions) {
                let Some((home, data)) = owner(world, target) else { continue };
                if home == name || !matches!(data.kind, Kind::Struct | Kind::Tag | Kind::Relation | Kind::Global | Kind::State | Kind::Machine) {
                    continue;
                }
                let (rule, help) = if entering {
                    ("R3", format!("reset it in an `on enter` handler of `{home}`"))
                } else if hud(name) {
                    ("R4", format!("a HUD only reads: emit an event that `{home}` handles"))
                } else {
                    ("R2", format!("call a public function of `{home}`, or emit an event that it handles"))
                };
                add(format!("{rule} {address} {target}"), format!("`{address}` writes `{target}`, which belongs to `{home}`: {help}"));
            }
            for other in world.uses(id) {
                let used = &world.decls[other];
                let home = &world.modules[used.module];
                if !home.own || home.name == name {
                    continue;
                }
                if home.name == "main" && !matches!(used.item.kind, Kind::Phase | Kind::Import) {
                    let target = world.address(other);
                    add(
                        format!("R6 {address} {target}"),
                        format!("`{address}` uses `{target}`, and a module never depends on `main`: declare it in the module that owns it, or in `game` when it is shared"),
                    );
                }
                let changes = !used.reach.writes.is_empty() || !used.reach.transitions.is_empty();
                if hud(name) && used.item.kind == Kind::Function && changes {
                    let target = world.address(other);
                    add(
                        format!("R4 {address} {target}"),
                        format!("`{address}` calls `{target}`, which changes the game: a HUD emits an event instead"),
                    );
                }
            }
            let assembly = !item.kind.runs()
                && !matches!(item.kind, Kind::Struct | Kind::Tag | Kind::Relation | Kind::Event | Kind::Global | Kind::Handler | Kind::Machine);
            if name == "main" && !assembly {
                add(
                    format!("R6 {address}"),
                    format!("`{address}` is gameplay, and `main` holds the window, cameras, lights, phases, states and the assembly: put it in the module of its feature"),
                );
            }
        }
    }
    for cycle in cycles(world) {
        add(format!("R7 {cycle}"), format!("`{cycle}` import each other: only `main` imports the modules of the game"));
    }
    for (first, second, data) in unordered(world) {
        let (a, b) = (world.address(first), world.address(second));
        add(
            format!("R9 {a} {b}"),
            format!("`{a}` writes `{data}`, `{b}` reads it in the same phase, and nothing orders them: add `after {}` to `{b}`, or `before {}` for the value of the last tick", world.decls[first].item.name, world.decls[first].item.name),
        );
    }
    out.into_iter().map(|(key, text)| Violation { key, text }).collect()
}

/// Violations that `before` does not have. A missing order (R9) costs one tick
/// of delay at most: it is worth a line of the instructions, not another edit.
pub fn fresh(world: &World, before: &BTreeSet<String>) -> Vec<Violation> {
    violations(world).into_iter().filter(|found| !before.contains(&found.key) && !found.key.starts_with("R9")).collect()
}

pub fn keys(world: &World) -> BTreeSet<String> {
    violations(world).into_iter().map(|found| found.key).collect()
}

/// Pairs of modules of the game that import each other, directly or not.
fn cycles(world: &World) -> Vec<String> {
    let names: Vec<_> = world.own().map(|(_, module)| &*module.name).collect();
    let imports: Vec<Vec<usize>> = world
        .own()
        .map(|(_, module)| {
            let items = world.decls[module.items.clone()].iter().filter(|decl| decl.item.kind == Kind::Import);
            items.filter_map(|decl| {
                let target = decl.item.name.strip_prefix("use \"./")?.strip_suffix(".ecs\"")?;
                names.iter().position(|name| *name == target)
            })
            .collect()
        })
        .collect();
    let reaches = |from: usize, to: usize| {
        let (mut seen, mut open) = (vec![false; names.len()], imports[from].clone());
        while let Some(at) = open.pop() {
            if !std::mem::replace(&mut seen[at], true) {
                open.extend(&imports[at]);
            }
        }
        seen[to]
    };
    let mut out = Vec::new();
    for a in 0..names.len() {
        for b in a..names.len() {
            if (a != b || imports[a].contains(&a)) && reaches(a, b) && reaches(b, a) {
                out.push(format!("{}+{}", names[a], names[b]));
            }
        }
    }
    out
}

/// Systems of one phase where one reads what the other writes, without order.
fn unordered(world: &World) -> Vec<(usize, usize, String)> {
    let systems: Vec<_> = (0..world.decls.len())
        .filter(|&id| {
            let decl = &world.decls[id];
            decl.item.kind == Kind::System && world.modules[decl.module].own && decl.phase.is_some()
        })
        .collect();
    let comes_after = |from: usize, to: usize| {
        let (mut seen, mut open) = (BTreeSet::new(), vec![from]);
        while let Some(at) = open.pop() {
            if at == to {
                return true;
            }
            if seen.insert(at) {
                open.extend(&world.decls[at].after);
            }
        }
        false
    };
    let mut out = Vec::new();
    for &a in &systems {
        for &b in &systems {
            let (writer, reader): (&Decl, &Decl) = (&world.decls[a], &world.decls[b]);
            if a == b || writer.phase != reader.phase {
                continue;
            }
            let shared = writer.reach.writes.iter().find(|data| {
                // Two writers of one datum are reported once.
                let both = reader.reach.writes.contains(*data);
                owner(world, data).is_some() && reader.reach.reads.contains(*data) && (!both || a < b)
            });
            let Some(data) = shared else { continue };
            if !comes_after(a, b) && !comes_after(b, a) {
                out.push((a, b, data.clone()));
            }
        }
    }
    out
}

/// R8, a warning: numbers of gameplay without a name.
pub fn numbers(world: &World, address: &str) -> Vec<String> {
    let Ok(id) = world.resolve(address) else { return Vec::new() };
    let decl = &world.decls[id];
    if !decl.item.kind.runs() {
        return Vec::new();
    }
    let module = &world.modules[decl.module];
    let text = &module.text[decl.item.head.end.min(decl.item.span.end)..decl.item.span.end];
    let Ok(source) = Source::new(FileId(0), "", text) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for token in tokens(&source) {
        let number = matches!(token.kind, TokenKind::Number(_));
        let shown = text.get(token.start as usize..token.end as usize).unwrap_or("");
        let value = shown.trim_end_matches(|c: char| c.is_ascii_alphabetic()).trim_end_matches(".0");
        if number && !matches!(value, "0" | "1" | "2" | "0.5") && !out.iter().any(|old| old == shown) {
            out.push(shown.into());
        }
    }
    out
}

impl Item {
    /// A handler that could have a name and has none. Hooks of a `machine`
    /// and `after` cannot have one.
    pub fn nameless(&self, text: &str) -> bool {
        let head = crate::items::squeeze(&text[self.head.clone()]);
        let hook = head.starts_with("after ") || (head.starts_with("on enter ") || head.starts_with("on exit ")) && head.contains('(');
        self.kind == Kind::Handler && !self.named && !hook
    }

    fn head_starts(&self, text: &str, words: &str) -> bool {
        crate::items::squeeze(&text[self.head.clone()]).starts_with(words)
    }
}
