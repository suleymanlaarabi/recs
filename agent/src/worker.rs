//! One attempt at one task: the pack, the tools, the loop, and the breakers
//! that stop a model that turns in circles.
use crate::context::{self, BYTES, TOTAL, cut, estimate};
use crate::draft::Draft;
use crate::items::{Kind, squeeze};
use crate::gate::Verdict;
use crate::model::{Effort, Failure, Model, Request, Usage};
use crate::plan::{Task, user};
use crate::rules;
use crate::sandbox::Sandbox;
use crate::tools::{edit, read, run};
use crate::world::World;
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

const CALLS: usize = 40;
const STILL: usize = 10;

/// Instructions, architecture, language and one whole game: the same bytes
/// for every task of every game, so the cache of the service keeps them.
pub fn instructions() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        let mut out = [include_str!("prompt/worker.md"), include_str!("prompt/architecture.md"), include_str!("prompt/language.md")].join("\n");
        out += "\n# A complete game, one block per module\n";
        for (name, text) in crate::files::TEMPLATES {
            if let Some(name) = name.strip_prefix("topview/").filter(|name| name.ends_with(".ecs")) {
                let lines = text.lines().filter(|line| !line.starts_with("use ")).collect::<Vec<_>>().join("\n");
                out += &format!("\n```ecs\n// module {}\n{}\n```\n", name.trim_end_matches(".ecs"), lines.trim());
            }
        }
        out
    })
}

pub fn tools() -> &'static [Value] {
    static TOOLS: OnceLock<Vec<Value>> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let text = |what: &str| json!({"type": "string", "description": what});
        let maybe = |what: &str| json!({"type": ["string", "null"], "description": what});
        let names = |what: &str| json!({"type": "array", "items": {"type": "string"}, "description": what});
        let tool = |name: &str, description: &str, fields: Value| {
            let required: Vec<_> = fields.as_object().unwrap().keys().cloned().collect();
            json!({"type": "function", "name": name, "description": description, "parameters": {
                "type": "object", "properties": fields, "required": required, "additionalProperties": false}})
        };
        let operation = json!({"type": "array", "items": {
            "type": "object", "additionalProperties": false,
            "required": ["op", "module", "address", "code", "old", "new"],
            "properties": {
                "op": {"type": "string", "enum": ["put", "delete", "replace_in"]},
                "module": maybe("put: the module"), "code": maybe("put: whole declarations"),
                "address": maybe("delete, replace_in: module.name"),
                "old": maybe("replace_in: exact text, once in the declaration"), "new": maybe("replace_in: its replacement"),
            }}});
        vec![
            tool("map", "Interface of the game, or of one module", json!({"module": maybe("a module, or null for the game")})),
            tool("view", "Source of declarations and signatures of what they use. Also shows engine names", json!({"names": names("module.name, or an engine name")})),
            tool("uses", "Who reads, writes, emits, handles, spawns or orders a name", json!({"name": text("module.name, or an engine component")})),
            tool("edit", "Change the game. put adds or replaces whole declarations. All operations apply together", json!({"operations": operation})),
            tool("play", "Play a scenario and check it", json!({"scenario": text("its name"), "state": names("components or globals to print at the end, or empty"), "image": {"type": "boolean", "description": "see its image"}})),
            tool("mesh", "Size, triangles and pictures of a mesh", json!({"name": text("Name, or Name(argument: value)")})),
            tool("doc", "One page of documentation", json!({"topic": {"type": "string", "enum": crate::cards::names()}})),
            tool("finish", "The task is done: Forge checks everything", json!({"summary": text("one sentence for the player, in the language of the task, about the game and not the code")})),
            tool("dispute", "A scenario contradicts the task", json!({"scenario": text("its name"), "reason": text("what contradicts what")})),
        ]
    })
}

/// The first errors by root cause, with what helps to repair them.
pub fn diagnostics(world: &World, most: usize) -> String {
    let mut seen = BTreeSet::new();
    let mut out = String::new();
    let mut hidden = 0;
    for error in &world.errors {
        let (at, message) = (&error["at"], error["message"].as_str().unwrap_or(""));
        // One line often gives a chain of errors.
        if !seen.insert((at["file"].to_string(), at["line"].as_u64())) {
            continue;
        }
        if seen.len() > most {
            hidden += 1;
            continue;
        }
        let line = at["text"].as_str().unwrap_or("").trim();
        out += &format!("error in {}: {message}\n  {}\n", owner(world, at), cut(line, 200));
        if let Some(help) = error["help"].as_str() {
            out += &format!("  help: {help}\n");
        }
        for note in error["notes"].as_array().into_iter().flatten().take(2) {
            let text = note["at"]["text"].as_str().unwrap_or("").trim();
            out += &format!("  {}: {}\n", note["message"].as_str().unwrap_or(""), cut(text, 160));
        }
        let quoted = message.split('`').nth(1).unwrap_or("");
        if message.starts_with("unknown") && !quoted.is_empty() {
            let mut close = world.resolve(quoted).err().and_then(|why| Some(why.split_once("close names: ")?.1.to_owned())).unwrap_or_default();
            for name in context::api().close(quoted) {
                close += &format!("{}{name} (engine)", if close.is_empty() { "" } else { ", " });
            }
            if !close.is_empty() {
                out += &format!("  close names: {close}\n");
            }
        } else if let Some(signature) = signature(world, at) {
            out += &format!("  {}\n", cut(&signature, 300));
        }
    }
    if hidden > 0 {
        out += &format!("[{hidden} more errors, probably from the same causes]\n");
    }
    out
}

/// `combat.Fire line 3`, from a place in a file.
fn owner(world: &World, at: &Value) -> String {
    let file = Path::new(at["file"].as_str().unwrap_or("")).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let start = at["start"].as_u64().unwrap_or(0) as usize;
    let found = world.modules.iter().find(|module| module.own && module.name == file).and_then(|module| {
        let decl = world.decls[module.items.clone()].iter().find(|decl| decl.item.span.contains(&start))?;
        let line = edit::line(&module.text[decl.item.span.clone()], start - decl.item.span.start);
        Some(format!("{file}.{} line {line}", decl.item.name))
    });
    found.unwrap_or_else(|| if file.is_empty() { "the game".into() } else { format!("{file} line {}", at["line"]) })
}

/// The declaration of the name under an error, or just before it.
fn signature(world: &World, at: &Value) -> Option<String> {
    let line = at["text"].as_str()?;
    let column = at["column"].as_u64()? as usize;
    let before: String = line.chars().take(column + 24).collect();
    let words: Vec<_> = before.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|word| word.starts_with(|c: char| c.is_uppercase())).collect();
    words.iter().rev().find_map(|word| match world.names.get(*word).and_then(|ids| ids.first()) {
        Some(&id) if world.decls[id].item.kind.is_type() || world.decls[id].item.kind == Kind::Prefab => Some(world.head(id)),
        _ => context::api().signature(word),
    })
}

pub enum End {
    /// The gate accepted it: summary, pictures and warnings.
    Done(String, Vec<Vec<u8>>, Vec<String>),
    /// Another attempt, from a fresh pack.
    Again(String),
    Stop(Failure),
}

/// Who decides that a task is done and that a scenario is wrong.
pub trait Referee {
    fn finish(&mut self, model: &mut dyn Model, task: &Task) -> Verdict;
    /// The new text of the scenario, or why it stands.
    fn dispute(&mut self, model: &mut dyn Model, task: &Task, name: &str, reason: &str) -> Result<Result<String, String>, Failure>;
}

pub struct Attempt<'a> {
    pub sandbox: &'a Sandbox,
    pub draft: &'a Draft,
    pub task: &'a mut Task,
    /// Violations that the game had before the task.
    pub allowed: &'a BTreeSet<String>,
    pub stop: &'a AtomicBool,
    pub usage: &'a mut Usage,
    pub effort: Effort,
    /// Names of the scenarios whose dispute was judged.
    pub disputed: &'a mut BTreeSet<String>,
    /// Called before each action, for the journal and the interface.
    pub show: &'a mut dyn FnMut(&str, &Value),
}

struct Loop {
    calls: usize,
    /// Calls since the last progress.
    still: usize,
    passing: BTreeMap<String, usize>,
    errors: usize,
    /// The same first error after consecutive edits.
    repeated: (String, usize),
    seen: HashMap<(String, String), String>,
    world: World,
    hash: String,
    refused: Vec<String>,
}

impl Attempt<'_> {
    /// Task, scenarios, code, signatures and cards, within the budget.
    pub fn pack(&self, report: &str) -> String {
        let world = World::load(&self.draft.root);
        let mut out = format!("# Task\n\n{}\n", self.task.goal);
        let modules: Vec<_> = self.task.scope().into_iter().collect();
        out += &format!("Modules to change: {}\n", modules.join(", "));
        if !self.task.new_modules.is_empty() {
            out += &format!("New modules: {}\n", self.task.new_modules.join(", "));
        }
        if !report.is_empty() {
            out += &format!("\n# Earlier attempt, its changes are in the game\n\n{report}\n");
        }
        for (name, text) in &self.task.scenarios {
            out += &format!("\n# Scenario {name}\n\n{}\n", text.trim());
        }
        let assets = crate::plan::assets(&self.draft.game);
        if !assets.is_empty() {
            out += &format!("\n# Assets\n\n{}\n", assets.join("\n"));
        }
        let limit = context::PACK * BYTES;
        let mut ids: Vec<usize> = Vec::new();
        let contract: Vec<_> = self.task.contract.iter().flat_map(|(module, code)| {
            crate::items::scan(code).unwrap_or_default().into_iter().map(move |item| format!("{module}.{}", item.name))
        }).collect();
        for address in self.task.targets.iter().chain(&contract) {
            if let Ok(id) = world.resolve(address)
                && !ids.contains(&id)
                && world.modules[world.decls[id].module].own
            {
                ids.push(id);
            }
        }
        if !contract.is_empty() {
            out += &format!("\nAgreed declarations, already in the game with stub bodies. Keep their form: {}\n", contract.join(", "));
        }
        out += "\n# Code to change\n\n";
        let mut left = Vec::new();
        for &id in &ids {
            let source = context::source(&world, id);
            // Signatures and cards keep a third of the room.
            if out.len() + source.len() > limit * 2 / 3 {
                left.push(world.address(id));
            } else {
                out += &source;
                out.push('\n');
            }
        }
        // Who shares the data that these declarations write.
        let written: BTreeSet<_> = ids.iter().flat_map(|&id| world.decls[id].effects.writes.iter().cloned()).collect();
        let mut lines = context::signatures(&world, &ids);
        for (id, decl) in world.decls.iter().enumerate() {
            if !ids.contains(&id) && world.modules[decl.module].own && decl.effects.writes.iter().any(|name| name.contains('.') && written.contains(name)) {
                lines.push(format!("{} also writes it: {}", world.address(id), world.head(id)));
            }
        }
        lines.extend(context::engine_signatures(&world, &ids));
        out += "# Signatures\n\n";
        let mut dropped = 0;
        for line in lines {
            if out.len() + line.len() > limit * 5 / 6 {
                dropped += 1;
            } else {
                out += &format!("{line}\n");
            }
        }
        if dropped > 0 {
            out += &format!("[{dropped} more: view the declaration that uses them]\n");
        }
        if !left.is_empty() {
            out += &format!("[not shown, use view: {}]\n", left.join(", "));
        }
        let mut cards: Vec<_> = self.task.cards.iter().filter_map(|name| crate::cards::find(name)).collect();
        let words = format!("{} {}", self.task.goal.to_lowercase(), crate::cards::code(&world, &ids));
        for card in crate::cards::choose(&words) {
            if !cards.iter().any(|known| known.name == card.name) {
                cards.push(card);
            }
        }
        let mut more = Vec::new();
        for card in cards.into_iter().take(10) {
            if out.len() + card.text.len() > limit {
                more.push(card.name);
            } else {
                out += &format!("\n{}", card.text);
            }
        }
        if !more.is_empty() {
            out += &format!("\n[more pages with doc: {}]\n", more.join(", "));
        }
        let decisions = std::fs::read_to_string(self.draft.game.join("decisions.md")).unwrap_or_default();
        let about: Vec<_> = decisions.lines().rev().filter(|line| modules.iter().any(|module| line.contains(&**module))).take(3).collect();
        if !about.is_empty() {
            out += &format!("\n# Decisions\n\n{}\n", about.join("\n"));
        }
        out
    }

    pub fn run(&mut self, model: &mut dyn Model, report: &str, referee: &mut dyn Referee) -> End {
        let world = World::load(&self.draft.root);
        let map = context::map(&world, &self.task.scope(), context::MAP);
        let mut input = vec![user(&format!("# The game\n\n{map}")), user(&self.pack(report))];
        let fixed = estimate(instructions()) + estimate(&Value::from(tools().to_vec()).to_string());
        let mut size = fixed + input.iter().map(|item| estimate(&item.to_string())).sum::<usize>();
        let mut state = Loop {
            calls: 0, still: 0, passing: BTreeMap::new(), errors: world.errors.len(), repeated: (String::new(), 0),
            seen: HashMap::new(), hash: self.draft.hash(), world, refused: Vec::new(),
        };
        loop {
            if size >= TOTAL || state.calls >= CALLS {
                return End::Again(self.report(&state, "the attempt was too long"));
            }
            let request = Request { instructions: instructions(), input: &input, tools: tools(), effort: self.effort, schema: None };
            let answer = match model.respond(&request, self.stop) {
                Ok(answer) => answer,
                // A loop inside one answer costs an attempt, not the task.
                Err(Failure::TooLong) => return End::Again(self.report(&state, "an answer was too long: send smaller edits")),
                Err(failure) => return End::Stop(failure),
            };
            *self.usage += answer.usage;
            let sent = answer.items.iter().map(|item| estimate(&item.to_string())).sum::<usize>();
            size = match answer.usage.input + answer.usage.output {
                0 => size + sent,
                real => real as usize,
            };
            let calls = answer.calls();
            input.extend(answer.items);
            if calls.is_empty() {
                state.calls += 1;
                input.push(user("Use the tools. Call finish when the task is done."));
                size += 20;
                continue;
            }
            for call in calls {
                state.calls += 1;
                let arguments = call.arguments.clone().unwrap_or(Value::Null);
                (self.show)(&call.name, &arguments);
                let (text, mut image);
                image = None;
                let key = (call.name.clone(), arguments.to_string());
                match (&call.arguments, state.seen.get(&key)) {
                    (Err(why), _) => text = why.clone(),
                    (_, Some(old)) => {
                        text = format!("You already did exactly this and nothing changed since. The answer was:\n{}", cut(old, 900));
                        state.still += 1;
                    }
                    _ if call.name == "finish" => {
                        let summary = squeeze(arguments["summary"].as_str().unwrap_or(""));
                        match referee.finish(model, self.task) {
                            Verdict::Accepted { images, warnings } => return End::Done(summary, images, warnings),
                            Verdict::Stop(failure) => return End::Stop(failure),
                            Verdict::Refused(why) => text = format!("not done yet: {why}"),
                        }
                    }
                    _ if call.name == "dispute" => {
                        let name = arguments["scenario"].as_str().unwrap_or("").trim_end_matches(".play").to_owned();
                        if !self.disputed.insert(name.clone()) {
                            text = "this scenario was already judged: it stands".into();
                        } else {
                            match referee.dispute(model, self.task, &name, arguments["reason"].as_str().unwrap_or("")) {
                                Err(failure) => return End::Stop(failure),
                                Ok(Err(why)) => text = why,
                                Ok(Ok(next)) => {
                                    let _ = self.draft.write(&format!("tests/{name}.play"), Some(&next));
                                    text = format!("the scenario changes:\n{next}");
                                    if let Some(entry) = self.task.scenarios.iter_mut().find(|(known, _)| *known == name) {
                                        entry.1 = next;
                                    }
                                    state.still = 0;
                                    self.renew(&mut state);
                                }
                            }
                        }
                    }
                    _ => match self.call(&call.name, &arguments, &mut state) {
                        Ok((answer, picture)) => (text, image) = (answer, picture),
                        Err(why) if why == "stopped" => return End::Stop(Failure::Cancelled),
                        Err(why) => text = why,
                    },
                }
                if call.name != "edit" {
                    state.seen.insert(key, text.clone());
                }
                size += estimate(&text) + if image.is_some() { 800 } else { 0 };
                let output = match image {
                    None => json!(text),
                    Some(png) => json!([{"type": "input_text", "text": text}, picture(&png)]),
                };
                input.push(json!({"type": "function_call_output", "call_id": call.id, "output": output}));
            }
            if state.repeated.1 >= 3 {
                let why = format!("three edits left the same error: {}", state.repeated.0);
                return End::Again(self.report(&state, &why));
            }
            if state.still >= STILL {
                return End::Again(self.report(&state, "ten calls brought no progress"));
            }
        }
    }

    fn renew(&self, state: &mut Loop) {
        state.hash = self.draft.hash();
        state.world = World::load(&self.draft.root);
        state.seen.clear();
    }

    fn call(&mut self, name: &str, arguments: &Value, state: &mut Loop) -> Result<(String, Option<Vec<u8>>), String> {
        let list = |name: &str| -> Vec<String> {
            arguments[name].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
        };
        let word = |name: &str| arguments[name].as_str().unwrap_or("").trim().to_owned();
        state.still += 1;
        let world = &state.world;
        match name {
            "map" => Ok((read::map(world, arguments["module"].as_str(), &self.task.scope())?, None)),
            "view" => Ok((read::view(world, &list("names"))?, None)),
            "uses" => Ok((read::uses(world, &word("name"))?, None)),
            "doc" => Ok((read::doc(&word("topic"))?, None)),
            "mesh" => run::mesh(self.sandbox, &self.draft.root, &word("name"), self.stop),
            "play" => {
                if !world.errors.is_empty() {
                    return Err(format!("the game does not compile\n{}", diagnostics(world, 5)));
                }
                let scenario = word("scenario").trim_end_matches(".play").to_owned();
                let played = run::play(self.sandbox, &self.draft.root, &scenario, &list("state"), self.stop)?;
                let best = state.passing.entry(scenario).or_insert(0);
                if played.passing() > *best || played.passed() && *best == 0 {
                    *best = played.passing().max(1);
                    state.still = 0;
                }
                let image = (arguments["image"] == true).then(|| played.images.first().map(|(_, png)| png.clone())).flatten();
                Ok((played.text(), image))
            }
            "edit" => {
                let result = self.edit(arguments, state);
                if let Err(why) = &result {
                    state.refused.push(cut(why.lines().next().unwrap_or(""), 160).to_owned());
                }
                result.map(|text| (text, None))
            }
            other => Err(format!("there is no tool `{other}`")),
        }
    }

    fn edit(&mut self, arguments: &Value, state: &mut Loop) -> Result<String, String> {
        let operations = arguments["operations"].as_array().ok_or("operations must be a list")?;
        let new: BTreeSet<_> = self.task.new_modules.iter().cloned().collect();
        let change = edit::apply(&state.world, operations, &new)?;
        if change.files.is_empty() {
            return Err("nothing changed: this code is already in the game".into());
        }
        let old: Vec<_> = change.files.keys().map(|module| {
            let text = state.world.module(module).map(|index| state.world.modules[index].text.clone());
            (format!("{module}.ecs"), text)
        }).collect();
        let write = |files: &[(String, Option<String>)]| -> Result<(), String> {
            let mut files = files.iter();
            files.try_for_each(|(name, text)| self.draft.write(name, text.as_deref())).map_err(|e| format!("cannot write the draft: {e}"))
        };
        let next: Vec<_> = change.files.iter().map(|(module, text)| (format!("{module}.ecs"), text.clone())).collect();
        write(&next)?;
        let world = World::load(&self.draft.root);
        let syntax = world.errors.iter().any(|error| error["code"].as_str().is_some_and(|code| code.starts_with("E1") || code.starts_with("E20") && code != "E208"))
            && state.world.errors.iter().all(|error| !error["code"].as_str().unwrap_or("").starts_with("E1"));
        let broken = if world.ok() { rules::fresh(&world, self.allowed) } else { Vec::new() };
        if syntax || !broken.is_empty() {
            write(&old)?;
            if syntax {
                let text = diagnostics(&world, 5);
                self.repeat(state, &text);
                return Err(format!("refused, the draft is unchanged:\n{text}"));
            }
            let list: Vec<_> = broken.iter().take(5).map(|found| &*found.text).collect();
            return Err(format!("refused by the architecture, the draft is unchanged:\n{}", list.join("\n")));
        }
        let mut out = String::new();
        if !change.put.is_empty() {
            out += &format!("changed: {}\n", change.put.join(", "));
        }
        if !change.deleted.is_empty() {
            out += &format!("deleted: {}\n", change.deleted.join(", "));
        }
        if world.errors.is_empty() {
            state.repeated = (String::new(), 0);
            if state.errors > 0 {
                state.still = 0;
            }
            for address in &change.put {
                let numbers = rules::numbers(&world, address);
                if numbers.len() > 1 {
                    out += &format!("R8: name the tuning numbers of `{address}` with const: {}\n", numbers.join(", "));
                }
            }
            out += "the game compiles\n";
        } else {
            if world.errors.len() < state.errors {
                state.still = 0;
            }
            let text = diagnostics(&world, 5);
            self.repeat(state, &text);
            out += &format!("the draft is kept, send only the wrong declarations again:\n{text}");
        }
        state.errors = world.errors.len();
        state.world = world;
        state.hash = self.draft.hash();
        state.seen.clear();
        Ok(context::limit(out, 1_000, "view"))
    }

    fn repeat(&self, state: &mut Loop, text: &str) {
        let first = text.lines().next().unwrap_or("").to_owned();
        if state.repeated.0 == first {
            state.repeated.1 += 1;
        } else {
            state.repeated = (first, 1);
        }
    }

    /// The handoff to the next attempt, written by code.
    fn report(&self, state: &Loop, why: &str) -> String {
        let mut out = format!("It ended because {why}.\n");
        let changed = changed(self.draft, &state.world);
        if !changed.is_empty() {
            out += &format!("Changed so far: {}\n", changed.join(", "));
        }
        if state.world.errors.is_empty() {
            for (name, _) in &self.task.scenarios {
                if let Ok(played) = run::play(self.sandbox, &self.draft.root, name, &[], self.stop) {
                    let word = if played.passed() { "passes" } else { "fails" };
                    out += &format!("Scenario {name} {word}\n");
                    if !played.passed() {
                        out += &played.text();
                    }
                }
            }
        } else {
            out += &format!("The game does not compile:\n{}", diagnostics(&state.world, 3));
        }
        if !state.refused.is_empty() {
            let last: Vec<_> = state.refused.iter().rev().take(3).map(|line| format!("- {line}")).collect();
            out += &format!("Refused edits:\n{}\n", last.join("\n"));
        }
        context::limit(out, 1_200, "play")
    }
}

/// Declarations that differ from the start of the task.
pub fn changed(draft: &Draft, world: &World) -> Vec<String> {
    let mut out = Vec::new();
    for (_, module) in world.own() {
        let base = draft.base().get(&format!("{}.ecs", module.name)).map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default();
        let old = crate::items::scan(&base).unwrap_or_default();
        for id in module.items.clone() {
            let item = &world.decls[id].item;
            let same = old.iter().any(|o| o.name == item.name && base[o.span.clone()] == module.text[item.span.clone()]);
            if !same && item.kind != Kind::Import {
                out.push(world.address(id));
            }
        }
    }
    out
}

pub fn picture(png: &[u8]) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    json!({"type": "input_image", "image_url": format!("data:image/png;base64,{data}")})
}
