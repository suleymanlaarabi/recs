//! `edit`: whole declarations go in and out of the modules. This file only
//! computes the new texts. A refusal changes nothing.
use crate::items::{Item, Kind, scan};
use crate::world::{ENTRY, World};
use recs::source::{FileId, Program, Source};
use recs::syntax::{TokenKind, tokens};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// The new text of each changed module. `None` removes the module.
#[derive(Debug, Default)]
pub struct Change {
    pub files: BTreeMap<String, Option<String>>,
    /// Addresses added or replaced.
    pub put: Vec<String>,
    pub deleted: Vec<String>,
    /// What could not be done. The rest of the call is.
    pub refused: Vec<String>,
}

/// Rewrite one text at a time, and find its declarations again.
struct Texts<'a> {
    world: &'a World,
    new: BTreeMap<String, String>,
    known: RefCell<HashMap<String, Rc<Vec<Item>>>>,
    /// The libraries that the code asked for: module and `use name`.
    links: BTreeSet<(String, String)>,
}

/// The libraries of the compiler, which are not in `[dependencies]`.
const BUILT_IN: [&str; 4] = ["engine", "ui", "persist", "std"];

impl Texts<'_> {
    fn text(&self, module: &str) -> Option<&str> {
        let old = || {
            self.world
                .module(module)
                .map(|index| &*self.world.modules[index].text)
        };
        self.new.get(module).map(|text| &**text).or_else(old)
    }

    fn items(&self, module: &str) -> Result<Rc<Vec<Item>>, String> {
        if let Some(items) = self.known.borrow().get(module) {
            return Ok(items.clone());
        }
        let text = self.text(module).unwrap_or("");
        let items =
            scan(text).map_err(|(at, why)| format!("{module} line {}: {why}", line(text, at)))?;
        let items = Rc::new(items);
        self.known.borrow_mut().insert(module.into(), items.clone());
        Ok(items)
    }

    fn splice(&mut self, module: &str, range: std::ops::Range<usize>, code: &str) {
        let mut text = self.text(module).unwrap_or("").to_owned();
        if text[range.clone()] == *code {
            return;
        }
        text.replace_range(range, code);
        self.known.borrow_mut().remove(module);
        self.new.insert(module.into(), text);
    }

    fn modules(&self) -> BTreeSet<String> {
        let old = self.world.own().map(|(_, module)| module.name.clone());
        old.chain(self.new.keys().cloned()).collect()
    }
}

pub fn line(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

pub fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub fn apply(world: &World, operations: &[Value]) -> Result<Change, String> {
    if operations.is_empty() {
        return Err("no operation was given".into());
    }
    let operations = &plain(world, operations);
    let mut texts = Texts {
        world,
        new: BTreeMap::new(),
        known: RefCell::default(),
        links: BTreeSet::new(),
    };
    let mut change = Change::default();
    // Deletions first: a declaration can move to another module in one call.
    let kind = |operation: &Value| operation["op"].as_str().unwrap_or_default().to_owned();
    for operation in operations
        .iter()
        .filter(|operation| kind(operation) == "delete")
    {
        if let Err(why) =
            field(operation, "address").and_then(|address| delete(&mut texts, address, &mut change))
        {
            change.refused.push(why);
        }
    }
    for operation in operations {
        let result = match &*kind(operation) {
            "delete" => Ok(()),
            "put" => field(operation, "module")
                .or_else(|why| {
                    // The address of a declaration names its module too.
                    operation["address"]
                        .as_str()
                        .and_then(|address| address.split('.').next())
                        .filter(|name| !name.is_empty())
                        .ok_or(why)
                })
                .and_then(|module| put(&mut texts, module, field(operation, "code")?, &mut change)),
            "replace_in" => field(operation, "address").and_then(|address| {
                replace_in(
                    &mut texts,
                    address,
                    field(operation, "old")?,
                    operation["new"].as_str().unwrap_or(""),
                    &mut change,
                )
            }),
            other => Err(format!(
                "unknown op `{other}`: use put, delete or replace_in"
            )),
        };
        if let Err(why) = result {
            change.refused.push(why);
        }
    }
    if change.put.is_empty() && change.deleted.is_empty() {
        return Err(change.refused.join("\n"));
    }
    publish(&mut texts)?;
    imports(&mut texts)?;
    let entry = ENTRY.trim_end_matches(".ecs");
    for (module, text) in texts.new {
        let empty = module != entry
            && scan(&text).is_ok_and(|items| items.iter().all(|i| i.kind == Kind::Import));
        if world
            .module(&module)
            .is_none_or(|index| world.modules[index].text != text)
        {
            change.files.insert(module, (!empty).then_some(text));
        }
    }
    Ok(change)
}

/// Code as RECS reads it: one namespace, so `game.score` is `score`, and a value
/// ends with `;`. A model often writes both, and neither is worth another answer.
fn plain(world: &World, operations: &[Value]) -> Vec<Value> {
    let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, module) in world.own() {
        names.insert(
            module.name.clone(),
            world.decls[module.items.clone()]
                .iter()
                .map(|decl| decl.item.name.clone())
                .collect(),
        );
    }
    for operation in operations
        .iter()
        .filter(|operation| operation["op"] == "put")
    {
        let (Some(module), Some(code)) = (operation["module"].as_str(), operation["code"].as_str())
        else {
            continue;
        };
        names.entry(module.into()).or_default().extend(
            scan(&ended(code))
                .unwrap_or_default()
                .into_iter()
                .map(|item| item.name),
        );
    }
    // `board.size` stays when an entity or a variable is named `board`.
    let all: BTreeSet<_> = names.values().flatten().cloned().collect();
    names.retain(|module, _| !all.contains(module));
    operations
        .iter()
        .map(|operation| {
            let mut operation = operation.clone();
            if operation["op"] == "put"
                && let Some(code) = operation["code"].as_str()
            {
                operation["code"] = Value::from(bare(&ended(code), &names));
            }
            if operation["op"] == "replace_in"
                && let Some(code) = operation["new"].as_str()
            {
                operation["new"] = Value::from(bare(code, &names));
            }
            operation
        })
        .collect()
}

fn ended(code: &str) -> String {
    let text = code.trim_end();
    let missing =
        scan(text).is_err() && !text.ends_with([';', '}']) && scan(&format!("{text};")).is_ok();
    if missing {
        format!("{text};")
    } else {
        code.into()
    }
}

fn bare(code: &str, names: &BTreeMap<String, BTreeSet<String>>) -> String {
    let Ok(source) = Source::new(FileId(0), "", code) else {
        return code.into();
    };
    let tokens = tokens(&source);
    let word = |i: usize| {
        code.get(tokens[i].start as usize..tokens[i].end as usize)
            .unwrap_or("")
    };
    let mut out = code.to_owned();
    for i in (0..tokens.len().saturating_sub(2)).rev() {
        let path = tokens[i].kind == TokenKind::Name
            && tokens[i + 1].kind == TokenKind::Dot
            && (i == 0 || tokens[i - 1].kind != TokenKind::Dot);
        // `let board = ...` hides the module.
        let local = |name: &str| {
            [
                format!("let {name}"),
                format!("mut {name}"),
                format!("{name}:"),
            ]
            .iter()
            .any(|text| code.contains(&**text))
        };
        if path
            && names
                .get(word(i))
                .is_some_and(|names| names.contains(word(i + 2)))
            && !local(word(i))
        {
            out.replace_range(tokens[i].start as usize..tokens[i + 2].start as usize, "");
        }
    }
    out
}

/// Where `old` is, whatever the white space between its words.
fn places(code: &str, old: &str) -> Vec<std::ops::Range<usize>> {
    let exact: Vec<_> = code
        .match_indices(old)
        .map(|(at, text)| at..at + text.len())
        .collect();
    let words: Vec<_> = old.split_whitespace().collect();
    if !exact.is_empty() || words.is_empty() {
        return exact;
    }
    code.match_indices(words[0])
        .filter_map(|(start, _)| {
            let mut at = start;
            for word in &words {
                at += code[at..].len() - code[at..].trim_start().len();
                at += code[at..].starts_with(word).then_some(word.len())?;
            }
            Some(start..at)
        })
        .collect()
}

fn field<'a>(operation: &'a Value, name: &str) -> Result<&'a str, String> {
    operation[name]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("the operation {} needs `{name}`", operation["op"]))
}

/// The module and the declaration of an address of the game.
fn locate(texts: &Texts, address: &str) -> Result<(String, Item), String> {
    let missing = || {
        let known = texts.world.resolve(address);
        match known {
            Ok(id) if !texts.world.modules[texts.world.decls[id].module].own => {
                format!("`{address}` belongs to a library, which cannot change")
            }
            Ok(id) => format!(
                "`{address}` is now `{}`, or this call deleted it",
                texts.world.address(id)
            ),
            Err(why) => why,
        }
    };
    let (module, name) = match address.split_once('.') {
        Some((module, name)) if texts.modules().contains(module) => {
            (module.to_owned(), name.to_owned())
        }
        _ => {
            let id = texts.world.resolve(address)?;
            let decl = &texts.world.decls[id];
            (
                texts.world.modules[decl.module].name.clone(),
                decl.item.name.clone(),
            )
        }
    };
    if !texts.modules().contains(&module) {
        return Err(missing());
    }
    let items = texts.items(&module)?;
    let copies = items
        .iter()
        .filter(|item| item.name.split('#').next() == Some(&name))
        .count();
    if copies > 1 && !name.contains('#') {
        return Err(format!(
            "`{address}` is ambiguous: {copies} copies, from `{module}.{name}` to `{module}.{name}#{copies}`"
        ));
    }
    let index = items
        .iter()
        .position(|item| item.kind != Kind::Import && item.name == name)
        .ok_or_else(missing)?;
    Ok((module, items[index].clone()))
}

fn delete(texts: &mut Texts, address: &str, change: &mut Change) -> Result<(), String> {
    // The name of a module means all of it.
    if texts.modules().contains(address) && address != ENTRY.trim_end_matches(".ecs") {
        let end = texts.text(address).unwrap_or("").len();
        texts.splice(address, 0..end, "");
        change.deleted.push(address.into());
        return Ok(());
    }
    let (module, item) = locate(texts, address)?;
    let text = texts.text(&module).unwrap_or("");
    let range = item.whole();
    // Its line ends go too, and one of the empty lines around it.
    let after = &text[range.end..];
    let mut end = range.end + usize::from(after.starts_with('\n'));
    let gap = text[..range.start].ends_with("\n\n") || range.start == 0;
    if gap && text[end..].starts_with('\n') {
        end += 1;
    }
    texts.splice(&module, range.start..end, "");
    change.deleted.push(format!("{module}.{}", item.name));
    Ok(())
}

fn replace_in(
    texts: &mut Texts,
    address: &str,
    old: &str,
    new: &str,
    change: &mut Change,
) -> Result<(), String> {
    let (module, item) = locate(texts, address)?;
    let text = texts.text(&module).unwrap_or("");
    let range = item.whole();
    let code = &text[range.clone()];
    let found = places(code, old);
    match found.len() {
        1 => {}
        0 => return Err(format!("`old` is not in `{address}`: copy it from `view`")),
        n => {
            return Err(format!(
                "`old` is {n} times in `{address}`: take a longer piece"
            ));
        }
    }
    let mut next = code.to_owned();
    next.replace_range(found[0].clone(), new);
    let found = scan(&next).map_err(|(at, why)| {
        format!(
            "after the change, line {} of `{address}`: {why}",
            line(&next, at)
        )
    })?;
    if found.is_empty() {
        return Err(format!("nothing would be left of `{address}`: use delete"));
    }
    let same = |other: &&Item| other.name == item.name;
    for new in found.iter().filter(|new| !same(new) && found.len() > 1) {
        check_new(texts, &module, new, &next)?;
    }
    texts.splice(&module, range, &next);
    change
        .put
        .extend(found.iter().map(|item| format!("{module}.{}", item.name)));
    Ok(())
}

fn put(texts: &mut Texts, module: &str, code: &str, change: &mut Change) -> Result<(), String> {
    if !texts.modules().contains(module) {
        if !identifier(module) {
            return Err(format!(
                "`{module}` is not a module name: use a word such as `combat`"
            ));
        }
        texts.new.insert(module.into(), String::new());
    }
    let items = scan(code).map_err(|(at, why)| {
        let number = line(code, at);
        let shown = code.lines().nth(number - 1).unwrap_or("").trim();
        format!("{why} at line {number} of the code for `{module}`: {shown}")
    })?;
    let (links, items): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|item| item.kind == Kind::Import);
    for link in &links {
        let name = link.name.trim_start_matches("use ").trim();
        // Forge links the modules of the game itself.
        if name.starts_with('"') {
            continue;
        }
        let libraries = dependencies(&texts.world.root);
        if BUILT_IN.contains(&name) || libraries.iter().any(|(library, _)| library == name) {
            // After the declarations: an empty module has no place for it.
            texts.links.insert((module.into(), link.name.clone()));
        } else {
            let known: Vec<_> = BUILT_IN
                .into_iter()
                .chain(libraries.iter().map(|(library, _)| &**library))
                .collect();
            change.refused.push(format!(
                "there is no library `{name}`: {}",
                known.join(", ")
            ));
        }
    }
    if items.is_empty() && texts.links.iter().any(|(user, _)| user == module) {
        change
            .put
            .extend(links.iter().map(|link| format!("{module}: {}", link.name)));
        return Ok(());
    }
    if items.is_empty() {
        return Err("the code has no declaration".into());
    }
    let mut previous: Option<String> = None;
    for item in &items {
        let plain = item.name.split('#').next().unwrap_or(&item.name);
        let copies = items
            .iter()
            .filter(|other| other.name.split('#').next() == Some(plain))
            .count();
        let old = texts.items(module)?;
        let same: Vec<_> = old
            .iter()
            .filter(|other| {
                other.kind != Kind::Import && other.name.split('#').next() == Some(plain)
            })
            .collect();
        let source = &code[item.whole()];
        let target = match (&same[..], copies) {
            ([], 1) => None,
            ([one], 1) => Some(*one),
            // All copies come back together, in the same order.
            (many, n) if many.len() == n => {
                many.iter().find(|other| other.name == item.name).copied()
            }
            ([], _) => {
                return Err(format!(
                    "`{plain}` is {copies} times in the code: give each one a name"
                ));
            }
            (many, _) => {
                return Err(format!(
                    "`{module}.{plain}` is ambiguous, {} declarations have this name: use replace_in on one of `{module}.{plain}` to `{module}.{plain}#{}`",
                    many.len(),
                    many.len()
                ));
            }
        };
        if let Some(target) = target {
            // The comment stays when the new code has none.
            let commented = item.comment < item.span.start;
            let range = if commented {
                target.whole()
            } else {
                target.span.clone()
            };
            texts.splice(module, range, source);
        } else {
            if let Err(why) = check_new(texts, module, item, code) {
                change.refused.push(why);
                continue;
            }
            insert(texts, module, item, source, code, previous.as_deref())?;
        }
        previous = Some(item.name.clone());
        change.put.push(format!("{module}.{}", item.name));
    }
    Ok(())
}

fn check_new(texts: &Texts, module: &str, item: &Item, code: &str) -> Result<(), String> {
    if item.nameless(code) {
        return Err(format!(
            "R10: name the handler `{}`: add `as Name` before its body",
            item.name
        ));
    }
    // `Cube { ... }` has no name of its own.
    if item.kind == Kind::Entity && item.name.starts_with(|c: char| c.is_uppercase()) {
        return Err(format!(
            "give this entity a name: `name : {} {{ ... }}`",
            item.name
        ));
    }
    if item.private || matches!(item.kind, Kind::Scene) {
        return Ok(());
    }
    for other in texts.modules() {
        let taken = other != module
            && texts.items(&other).is_ok_and(|items| {
                items
                    .iter()
                    .any(|old| old.name == item.name && !old.private && old.kind != Kind::Import)
            });
        if taken {
            return Err(format!(
                "`{}` exists as `{other}.{}`: put it in `{other}`, or delete it there in the same call",
                item.name, item.name
            ));
        }
    }
    Ok(())
}

/// After the previous declaration of the call, or after what it uses.
fn insert(
    texts: &mut Texts,
    module: &str,
    item: &Item,
    source: &str,
    code: &str,
    previous: Option<&str>,
) -> Result<(), String> {
    let old = texts.items(module)?;
    let text = texts.text(module).unwrap_or("").to_owned();
    let uses = |other: &Item| {
        item.names
            .iter()
            .any(|range| code[range.clone()] == other.name)
    };
    let after = previous
        .and_then(|name| old.iter().rposition(|other| other.name == name))
        .or_else(|| match item.kind {
            Kind::Const => old
                .iter()
                .rposition(|other| matches!(other.kind, Kind::Const | Kind::Import)),
            _ => old
                .iter()
                .rposition(|other| other.kind != Kind::Import && uses(other)),
        });
    let at = match after {
        Some(index) => {
            let end = old[index].span.end;
            // A comment at the end of the line stays with its line.
            end + text[end..].find('\n').unwrap_or(text.len() - end)
        }
        None if item.kind == Kind::Const && !text.is_empty() => {
            // The comment that describes the module stays first.
            let lines = text
                .split_inclusive('\n')
                .take_while(|line| line.starts_with("//"));
            lines.map(str::len).sum::<usize>()
        }
        None => text.trim_end().len(),
    };
    let before = if at == 0 {
        ""
    } else if text[..at].ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let next = &text[at..];
    let end = if next.trim().is_empty() {
        "\n"
    } else if next.starts_with("\n\n") {
        ""
    } else if next.starts_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let range = if next.trim().is_empty() {
        at..text.len()
    } else {
        at..at
    };
    texts.splice(
        module,
        range,
        &format!("{before}{}{end}", source.trim_end()),
    );
    Ok(())
}

/// Forge manages `private`: a name that another module now uses is public.
fn publish(texts: &mut Texts) -> Result<(), String> {
    let changed: Vec<_> = texts.new.keys().cloned().collect();
    for user in changed {
        let text = texts.text(&user).unwrap_or("").to_owned();
        let items = texts.items(&user)?;
        let used: BTreeSet<_> = items
            .iter()
            .flat_map(|item| item.names.iter().map(|range| &text[range.clone()]))
            .collect();
        for owner in texts.modules() {
            if owner == user || texts.items(&owner).is_err() {
                continue;
            }
            // From the end, so that offsets stay right.
            for item in texts.items(&owner)?.iter().rev() {
                let hidden = item.private
                    && used.contains(&*item.name)
                    && !items.iter().any(|mine| mine.name == item.name);
                if hidden {
                    texts.splice(&owner, item.span.start..item.head.start, "");
                }
            }
        }
    }
    Ok(())
}

/// `main` links every module, and a module links the libraries it names.
fn imports(texts: &mut Texts) -> Result<(), String> {
    let entry = ENTRY.trim_end_matches(".ecs");
    for (module, text) in texts.new.clone() {
        if module == entry {
            continue;
        }
        let empty = texts
            .items(&module)?
            .iter()
            .all(|item| item.kind == Kind::Import);
        let import = format!("use \"./{module}.ecs\"");
        if empty {
            for user in texts.modules() {
                if let Some(item) = texts.items(&user)?.iter().find(|item| item.name == import) {
                    let after = texts.text(&user).unwrap_or("")[item.span.end..].starts_with('\n');
                    texts.splice(
                        &user,
                        item.span.start..item.span.end + usize::from(after),
                        "",
                    );
                }
            }
        } else if texts.world.module(&module).is_none() && !text.is_empty() {
            add_import(texts, entry, &import)?;
        }
    }
    for (module, link) in std::mem::take(&mut texts.links) {
        if texts
            .items(&module)?
            .iter()
            .any(|item| item.kind != Kind::Import)
        {
            add_import(texts, &module, &link)?;
        }
    }
    let mut libraries: Option<BTreeMap<String, String>> = None;
    for module in texts.new.keys().cloned().collect::<Vec<_>>() {
        let text = texts.text(&module).unwrap_or("").to_owned();
        let items = texts.items(&module)?;
        let known = |name: &str| {
            texts.world.names.contains_key(name)
                || texts.new.keys().any(|module| {
                    texts
                        .items(module)
                        .is_ok_and(|items| items.iter().any(|i| i.name == name))
                })
        };
        // `save Career { ... }`, and `save.commit()` far from it.
        let saves = |item: &Item| {
            item.kind == Kind::Persist
                || item.names.iter().any(|range| {
                    let name = &text[range.clone()];
                    ["save", "settings", "profile"].contains(&name)
                        && text[range.end..].starts_with('.')
                        && !known(name)
                })
        };
        if items.iter().any(saves) {
            add_import(texts, &module, "use persist")?;
        }
        let mut seen = BTreeSet::new();
        for range in items
            .iter()
            .filter(|item| item.kind != Kind::Import)
            .flat_map(|item| &item.names)
        {
            let name = &text[range.clone()];
            let called =
                name.starts_with(|c: char| c.is_uppercase()) || text[range.end..].starts_with('(');
            let known = texts.world.names.contains_key(name)
                || texts.new.keys().any(|module| {
                    texts
                        .items(module)
                        .is_ok_and(|items| items.iter().any(|i| i.name == name))
                });
            if !called || known || !seen.insert(name) {
                continue;
            }
            let index = libraries.get_or_insert_with(|| library_names(texts.world));
            if let Some(library) = index.get(name).cloned() {
                add_import(texts, &module, &format!("use {library}"))?;
            }
        }
    }
    Ok(())
}

fn add_import(texts: &mut Texts, module: &str, import: &str) -> Result<(), String> {
    let items = texts.items(module)?;
    if items.iter().any(|item| item.name == import) {
        return Ok(());
    }
    let last = items
        .iter()
        .take_while(|item| item.kind == Kind::Import)
        .last()
        .map(|item| item.span.end);
    let text = texts.text(module).unwrap_or("");
    let (at, code) = match last {
        Some(end) => (end, format!("\n{import};")),
        None => {
            let lines = text
                .split_inclusive('\n')
                .take_while(|line| line.starts_with("//"));
            (lines.map(str::len).sum(), format!("{import};\n\n"))
        }
    };
    texts.splice(module, at..at, &code);
    Ok(())
}

/// The public names of the UI and of the dependencies that the game does not link yet.
fn library_names(world: &World) -> BTreeMap<String, String> {
    // The UI and the saves are part of the compiler, not of `[dependencies]`.
    let mut out: BTreeMap<_, _> = crate::context::api()
        .linked()
        .map(|(name, word)| (name.to_owned(), word.to_owned()))
        .collect();
    let std = ("std".to_owned(), recs::source::STD[0].0.into());
    for (library, path) in std::iter::once(std).chain(dependencies(&world.root)) {
        let Ok(program) = Program::load(&path) else {
            continue;
        };
        for (file, _) in program.files() {
            let items = recs::source::embedded(file)
                .map(str::to_owned)
                .or_else(|| std::fs::read_to_string(file).ok())
                .and_then(|text| scan(&text).ok())
                .unwrap_or_default();
            for item in items
                .into_iter()
                .filter(|item| !item.private && item.kind != Kind::Import)
            {
                out.entry(item.name).or_insert_with(|| library.clone());
            }
        }
    }
    out
}

/// `[dependencies]` of the closest `recs.toml`.
pub fn dependencies(root: &std::path::Path) -> Vec<(String, std::path::PathBuf)> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let Some(folder) = root
        .ancestors()
        .find(|folder| folder.join("recs.toml").is_file())
    else {
        return Vec::new();
    };
    let text = std::fs::read_to_string(folder.join("recs.toml")).unwrap_or_default();
    let section = text.split("[dependencies]").nth(1).unwrap_or("");
    section
        .lines()
        .take_while(|line| !line.trim_start().starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(name, path)| {
            (
                name.trim().to_owned(),
                folder.join(path.trim().trim_matches('"')),
            )
        })
        .collect()
}
