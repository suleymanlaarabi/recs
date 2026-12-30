//! `map`, `view`, `uses` and `doc`: questions about the game and the engine.
use crate::cards;
use crate::context::{self, BYTES, MAP, api};
use crate::items::Kind;
use crate::world::World;
use std::collections::BTreeSet;

pub fn map(
    world: &World,
    module: Option<&str>,
    focus: &BTreeSet<String>,
) -> Result<String, String> {
    match module.filter(|name| !name.is_empty()) {
        Some(name) => context::map_module(world, name),
        None => Ok(context::map(world, focus, MAP)),
    }
}

/// Source of each name, then the signatures of what they use.
pub fn view(world: &World, names: &[String]) -> Result<String, String> {
    const LIMIT: usize = 3_000 * BYTES;
    if names.is_empty() {
        return Err("give at least one name".into());
    }
    let (mut out, mut ids, mut errors, mut left) =
        (String::new(), Vec::new(), Vec::new(), Vec::new());
    for name in names {
        let text = match world.resolve(name) {
            Ok(id) if ids.contains(&id) => continue,
            Ok(id) => {
                ids.push(id);
                context::source(world, id)
            }
            // A module name shows its code, or its interface when it is long.
            Err(_) if world.module(name).is_some() => {
                let source = world
                    .module(name)
                    .map(|index| context::module_source(world, index))
                    .unwrap_or_default();
                if source.len() < 2_000 * BYTES {
                    source
                } else {
                    context::map_module(world, name)?
                }
            }
            Err(_) if context::library(world, name).is_some() => {
                context::library(world, name).unwrap_or_default()
            }
            Err(why) => match api().signature(name) {
                Some(signature) => format!("// engine\n{signature}\n"),
                None => {
                    let close = api().close(name);
                    let more = if close.is_empty() {
                        String::new()
                    } else {
                        format!(". Engine: {}", close.join(", "))
                    };
                    errors.push(format!("{why}{more}"));
                    continue;
                }
            },
        };
        if !out.is_empty() && out.len() + text.len() > LIMIT {
            left.push(&**name);
            continue;
        }
        out += &text;
        out.push('\n');
    }
    if out.is_empty() {
        return Err(errors.join("\n"));
    }
    if out.len() > LIMIT {
        out = context::limit(out, 3_000, "replace_in with a piece you see, or uses");
    }
    for line in context::signatures(world, &ids)
        .into_iter()
        .chain(context::engine_signatures(world, &ids))
    {
        if out.len() + line.len() > LIMIT {
            break;
        }
        out += &line;
        out.push('\n');
    }
    if !left.is_empty() {
        out += &format!("[not shown, view them alone: {}]\n", left.join(", "));
    }
    for error in errors {
        out += &format!("[{error}]\n");
    }
    Ok(out)
}

/// Who reads, writes, emits, handles, spawns and orders a name.
pub fn uses(world: &World, name: &str) -> Result<String, String> {
    let (address, users, plain) = match world.resolve(name) {
        Ok(id) => (
            world.address(id),
            world.users(id),
            world.decls[id].item.name.clone(),
        ),
        Err(why) => {
            let plain = name.split('.').next().unwrap_or(name).to_owned();
            if api().signature(&plain).is_none() {
                return Err(why);
            }
            let users = (0..world.decls.len()).filter(|&id| {
                let decl = &world.decls[id];
                let text = &world.modules[decl.module].text;
                world.modules[decl.module].own
                    && decl
                        .item
                        .names
                        .iter()
                        .any(|range| text[range.clone()] == plain)
            });
            (plain.clone(), users.collect(), plain)
        }
    };
    let mut groups: Vec<(&str, Vec<String>)> = [
        "writes",
        "reads",
        "emits",
        "transitions",
        "handles",
        "spawns",
        "orders",
        "uses",
    ]
    .map(|word| (word, Vec::new()))
    .into();
    for id in users {
        let decl = &world.decls[id];
        let code = world.code(id);
        let head = world.head(id);
        let effects = &decl.effects;
        let mut words = Vec::new();
        for (word, set) in [
            ("writes", &effects.writes),
            ("reads", &effects.reads),
            ("emits", &effects.emits),
            ("transitions", &effects.transitions),
        ] {
            if set.contains(&address) {
                words.push(word);
            }
        }
        if decl.item.kind == Kind::Handler && head.contains(&plain) {
            words.push("handles");
        }
        if code.contains(&format!("spawn {plain}")) {
            words.push("spawns");
        }
        if ["after", "before"]
            .iter()
            .any(|word| head.contains(&format!("{word} {plain}")))
        {
            words.push("orders");
        }
        if words.is_empty() {
            words.push("uses");
        }
        for (word, list) in &mut groups {
            if words.contains(word) {
                list.push(world.address(id));
            }
        }
    }
    let mut out = String::new();
    for (word, list) in groups.iter().filter(|(_, list)| !list.is_empty()) {
        out += &format!("{word}: {}\n", list.join(", "));
    }
    if out.is_empty() {
        out = format!("nothing uses `{address}`\n");
    }
    Ok(context::limit(out, 600, "view on one of them"))
}

pub fn doc(topic: &str) -> Result<String, String> {
    let card = cards::find(topic).ok_or_else(|| {
        format!(
            "no card is named `{topic}`. Cards: {}",
            cards::names().join(", ")
        )
    })?;
    Ok(card.text.into())
}
