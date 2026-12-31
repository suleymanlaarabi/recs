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

const BODY: usize = 60;

fn hud(module: &str) -> bool {
    module == "hud" || module.starts_with("hud_")
}

/// The module that owns a datum, by its address.
fn owner<'a>(world: &'a World, address: &str) -> Option<(&'a str, &'a Item)> {
    let (module, name) = address.split_once('.')?;
    let module = &world.modules[world.module(module)?];
    let item = &world.decls[module.items.clone()]
        .iter()
        .find(|decl| decl.item.name == name)?
        .item;
    Some((&module.name, item))
}

pub fn violations(world: &World) -> Vec<Violation> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut add = |key: String, text: String| {
        out.entry(key.clone())
            .or_insert_with(|| format!("{}: {text}", key.split(' ').next().unwrap_or("")));
    };
    for (_, module) in world.own() {
        let name = &*module.name;
        for id in module.items.clone() {
            let decl = &world.decls[id];
            let item = &decl.item;
            let address = world.address(id);
            let lines = module.text[item.span.clone()].matches('\n').count() + 1;
            if item.kind.runs() && lines > BODY {
                add(
                    format!("R1 {address}"),
                    format!(
                        "`{address}` has {lines} lines and a body has at most {BODY}: split it into functions or systems with one job"
                    ),
                );
            }
            if item.nameless(&module.text) {
                add(
                    format!("R10 {address}"),
                    format!("name the handler `{address}`: `{} as Name {{`", item.name),
                );
            }
            let declared = crate::items::squeeze(&module.text[item.span.clone()]);
            if matches!(item.kind, Kind::Global | Kind::Resource)
                && declared.contains("Buffer<entity>")
            {
                add(
                    format!("R11 {address}"),
                    format!(
                        "`{address}` is a global list of entities: put a tag or a component on them and use a query, or link them with a relation, `(On, tile)`, read with `for id: entity, (On, = tile)`"
                    ),
                );
            }
            let head = declared.split('{').next().unwrap_or("");
            if item.kind == Kind::Function && head.contains("Buffer<") {
                add(
                    format!("R11 {address}"),
                    format!(
                        "`{address}` works on a `Buffer` that its callers hold: make each row an entity with a component, and this work a system or a handler over a query"
                    ),
                );
            }
            let entering = item.head_starts(&module.text, "on enter");
            for target in decl.effects.writes.iter().chain(&decl.effects.transitions) {
                let Some((home, data)) = owner(world, target) else {
                    continue;
                };
                if home == name
                    || !matches!(
                        data.kind,
                        Kind::Struct
                            | Kind::Tag
                            | Kind::Relation
                            | Kind::Global
                            | Kind::Resource
                            | Kind::State
                            | Kind::Enum
                    )
                {
                    continue;
                }
                let (rule, help) = if entering {
                    (
                        "R3",
                        format!("reset it in an `on enter` handler of `{home}`"),
                    )
                } else if hud(name) {
                    (
                        "R4",
                        format!("a HUD only reads: emit an event that `{home}` handles"),
                    )
                } else {
                    (
                        "R2",
                        format!(
                            "call a public function of `{home}`, or emit an event that it handles"
                        ),
                    )
                };
                add(
                    format!("{rule} {address} {target}"),
                    format!("`{address}` writes `{target}`, which belongs to `{home}`: {help}"),
                );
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
                        format!(
                            "`{address}` uses `{target}`, and a module never depends on `main`: declare it in the module that owns it, or in `game` when it is shared"
                        ),
                    );
                }
                let changes = !used.reach.writes.is_empty() || !used.reach.transitions.is_empty();
                if hud(name) && used.item.kind == Kind::Function && changes {
                    let target = world.address(other);
                    add(
                        format!("R4 {address} {target}"),
                        format!(
                            "`{address}` calls `{target}`, which changes the game: a HUD emits an event instead"
                        ),
                    );
                }
            }
            // What runs once at the start is assembly too: the style of the panels.
            let once = item.kind == Kind::System && head.contains(" in Startup");
            let assembly = once
                || !item.kind.runs()
                    && !matches!(
                        item.kind,
                        Kind::Struct
                            | Kind::Tag
                            | Kind::Relation
                            | Kind::Event
                            | Kind::Global
                            | Kind::Resource
                            | Kind::Handler
                            | Kind::Enum
                    );
            if name == "main" && !assembly {
                add(
                    format!("R6 {address}"),
                    format!(
                        "`{address}` is gameplay, and `main` holds the window, cameras, lights, phases, states and the assembly: put it in the module of its feature"
                    ),
                );
            }
        }
    }
    for cycle in cycles(world) {
        add(
            format!("R7 {cycle}"),
            format!("`{cycle}` import each other: only `main` imports the modules of the game"),
        );
    }
    for (first, second, data) in unordered(world) {
        let (a, b) = (world.address(first), world.address(second));
        add(
            format!("R9 {a} {b}"),
            format!(
                "`{a}` writes `{data}`, `{b}` reads it in the same phase, and nothing orders them: add `after {}` to `{b}`, or `before {}` for the value of the last tick",
                world.decls[first].item.name, world.decls[first].item.name
            ),
        );
    }
    out.into_iter()
        .map(|(key, text)| Violation { key, text })
        .collect()
}

/// Violations that `before` does not have. A missing order (R9) costs one tick
/// of delay at most: it is worth a line of the instructions, not another edit.
pub fn fresh(world: &World, before: &BTreeSet<String>) -> Vec<Violation> {
    violations(world)
        .into_iter()
        .filter(|found| !before.contains(&found.key) && !found.key.starts_with("R9"))
        .collect()
}

pub fn keys(world: &World) -> BTreeSet<String> {
    violations(world)
        .into_iter()
        .chain(idle(world))
        .map(|found| found.key)
        .collect()
}

/// A word of the game, with what stands around it.
struct Mention {
    decl: usize,
    before: String,
    after: String,
}

/// What exists and does nothing: an event that nobody emits, a choice that
/// nothing makes, a value that nothing reads. The compiler accepts it, and the
/// player never meets it.
pub fn idle(world: &World) -> Vec<Violation> {
    let mut words: BTreeMap<String, Vec<Mention>> = BTreeMap::new();
    for (_, module) in world.own() {
        for id in module
            .items
            .clone()
            .filter(|&id| world.decls[id].item.kind != Kind::Import)
        {
            let code = &module.text[world.decls[id].item.span.clone()];
            let Ok(source) = Source::new(FileId(0), "", code) else {
                continue;
            };
            let tokens = tokens(&source);
            let text = |i: usize| {
                code.get(tokens[i].start as usize..tokens[i].end as usize)
                    .unwrap_or("")
            };
            for i in 0..tokens.len() {
                match tokens[i].kind {
                    TokenKind::Eof => {}
                    // "Score {score}" reads `score`.
                    _ if text(i).starts_with('"') => {
                        for word in text(i).split(|c: char| !c.is_alphanumeric() && c != '_') {
                            words.entry(word.into()).or_default().push(Mention {
                                decl: id,
                                before: String::new(),
                                after: String::new(),
                            });
                        }
                    }
                    TokenKind::Name => {
                        let before = (i.saturating_sub(4)..i)
                            .map(text)
                            .collect::<Vec<_>>()
                            .join(" ");
                        let after = (i + 1..tokens.len().min(i + 5))
                            .map(text)
                            .collect::<Vec<_>>()
                            .join(" ");
                        words.entry(text(i).into()).or_default().push(Mention {
                            decl: id,
                            before,
                            after,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    // A scenario may look at a value or call a function that only it needs.
    let mut tests = String::new();
    for name in crate::tools::run::scenarios(&world.root) {
        tests += &std::fs::read_to_string(world.root.join("tests").join(format!("{name}.play")))
            .unwrap_or_default();
    }
    let tested = |name: &str| {
        tests
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == name)
    };
    let none = Vec::new();
    let mut out = Vec::new();
    for (_, module) in world.own() {
        for id in module.items.clone() {
            let item = &world.decls[id].item;
            let name = &*item.name;
            let all = words.get(name).unwrap_or(&none);
            let others: Vec<_> = all.iter().filter(|mention| mention.decl != id).collect();
            let mut add = |what: String| {
                out.push(Violation {
                    key: format!("idle {}.{what}", module.name),
                    text: format!("{}: {what}", module.name),
                });
            };
            match item.kind {
                Kind::Event => {
                    let sent = others
                        .iter()
                        .any(|mention| mention.before.ends_with("emit"));
                    let heard = others.iter().any(|mention| mention.before.ends_with("on"));
                    match (sent, heard) {
                        (false, _) => add(format!("nothing emits `{name}`")),
                        (_, false) if !tested(name) => add(format!("nothing handles `{name}`")),
                        _ => {}
                    }
                }
                Kind::Global => {
                    let written = |mention: &&Mention| {
                        ["= ", "+ =", "- =", "+=", "-=", "*="]
                            .iter()
                            .any(|sign| mention.after.starts_with(sign))
                            && !mention.after.starts_with("= =")
                    };
                    if !tested(name) && others.iter().all(|mention| written(mention)) {
                        add(format!("nothing reads `{name}`"));
                    }
                }
                Kind::Tag => {
                    let given = others.iter().any(|mention| {
                        let user = &world.decls[mention.decl].item;
                        !user.kind.runs() && user.kind != Kind::Query
                            || ["add (", "spawn", "{", "( ("]
                                .iter()
                                .any(|word| mention.before.contains(word))
                    });
                    if !given {
                        add(format!("nothing has the tag `{name}`"));
                    }
                }
                Kind::Enum | Kind::State => {
                    if others.is_empty() {
                        add(format!("nothing uses `{name}`"));
                        continue;
                    }
                    let whole = all.iter().any(|mention| {
                        mention.before.ends_with(" in") || mention.before.ends_with(" as")
                    });
                    if item.kind == Kind::Enum && whole {
                        continue;
                    }
                    let body = &module.text[item.head.end..item.span.end];
                    for (index, variant) in variants(body).into_iter().enumerate() {
                        // It is the first value of a component or of a game.
                        if index == 0 || tested(&variant) {
                            continue;
                        }
                        let path = format!(". {variant}");
                        let mut uses = all.iter().filter(|mention| {
                            mention.after == path || mention.after.starts_with(&format!("{path} "))
                        });
                        let made = if item.kind == Kind::Enum {
                            uses.any(|mention| {
                                let rest = mention.after[path.len()..].trim_start();
                                let compared = |text: &str| {
                                    ["==", "!=", "= =", "! ="]
                                        .iter()
                                        .any(|sign| text.starts_with(sign) || text.ends_with(sign))
                                };
                                let read = ["enter", "exit", "[", "has ("];
                                !read.iter().any(|word| mention.before.ends_with(word))
                                    && !compared(&mention.before)
                                    && !compared(rest)
                                    && !rest.starts_with("=>")
                                    && !rest.starts_with("= >")
                            })
                        } else {
                            uses.any(|mention| {
                                mention.before.ends_with("transition")
                                    || mention.before.ends_with('>')
                                    || mention.before.ends_with(':')
                            })
                        };
                        if !made {
                            add(format!("the game never reaches `{name}.{variant}`"));
                        }
                    }
                }
                Kind::Prefab
                | Kind::Mesh
                | Kind::Function
                | Kind::Const
                | Kind::Struct
                | Kind::Relation
                | Kind::Query
                | Kind::Derive
                | Kind::Resource
                | Kind::Track
                | Kind::Surface => {
                    if others.is_empty() && !tested(name) && !name.starts_with("operator ") {
                        add(format!("nothing uses `{name}`"));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// The names in the body of an enum.
fn variants(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let Ok(source) = Source::new(FileId(0), "", body) else {
        return out;
    };
    let mut fresh = false;
    for token in tokens(&source) {
        match token.kind {
            TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                depth += 1;
                fresh = depth == 1;
            }
            TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => depth -= 1,
            TokenKind::Comma if depth == 1 => fresh = true,
            TokenKind::Name if depth == 1 && fresh => {
                fresh = false;
                out.extend(
                    body.get(token.start as usize..token.end as usize)
                        .map(str::to_owned),
                );
            }
            _ => {}
        }
    }
    out
}

/// Pairs of modules of the game that import each other, directly or not.
fn cycles(world: &World) -> Vec<String> {
    let names: Vec<_> = world.own().map(|(_, module)| &*module.name).collect();
    let imports: Vec<Vec<usize>> = world
        .own()
        .map(|(_, module)| {
            let items = world.decls[module.items.clone()]
                .iter()
                .filter(|decl| decl.item.kind == Kind::Import);
            items
                .filter_map(|decl| {
                    let target = decl
                        .item
                        .name
                        .strip_prefix("use \"./")?
                        .strip_suffix(".ecs\"")?;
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
                owner(world, data).is_some()
                    && reader.reach.reads.contains(*data)
                    && (!both || a < b)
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
    let Ok(id) = world.resolve(address) else {
        return Vec::new();
    };
    let decl = &world.decls[id];
    if !decl.item.kind.runs() {
        return Vec::new();
    }
    let module = &world.modules[decl.module];
    let text = &module.text[decl.item.head.end.min(decl.item.span.end)..decl.item.span.end];
    let Ok(source) = Source::new(FileId(0), "", text) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for token in tokens(&source) {
        let number = matches!(token.kind, TokenKind::Number(_));
        let shown = text
            .get(token.start as usize..token.end as usize)
            .unwrap_or("");
        let value = shown
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .trim_end_matches(".0");
        if number
            && !matches!(value, "0" | "1" | "2" | "0.5")
            && !out.iter().any(|old| old == shown)
        {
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
        let hook = head.starts_with("after ")
            || (head.starts_with("on enter ") || head.starts_with("on exit "))
                && head.contains('(');
        self.kind == Kind::Handler && !self.named && !hook
    }

    fn head_starts(&self, text: &str, words: &str) -> bool {
        crate::items::squeeze(&text[self.head.clone()]).starts_with(words)
    }
}
