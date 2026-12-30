//! One attempt at one task: the pack, the tools, the loop, and the breakers
//! that stop a model that turns in circles.
use crate::context::{self, BYTES, TOTAL, cut, estimate};
use crate::draft::Draft;
use crate::gate::Verdict;
use crate::items::{Kind, squeeze};
use crate::model::{Effort, Failure, Model, Request, Usage};
use crate::plan::{Task, user};
use crate::rules;
use crate::sandbox::Sandbox;
use crate::tools::{edit, film, icons, read, run};
use crate::world::World;
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

const CALLS: usize = 60;
const STILL: usize = 10;
/// A conversation goes on with the corrections of its task under this size.
/// Beyond, sending it again costs more than a new pack.
pub const RENEW: usize = 60_000;
/// A module that is long to read. New features go elsewhere.
const LONG: usize = 12 << 10;
/// Pages that every task has.
const ALWAYS: [&str; 3] = ["kit", "arcade", "scenarios"];

/// Instructions, architecture, language and the structure of a game: the same bytes
/// for every task of every game, so the cache of the service keeps them.
pub fn instructions() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| {
        let mut out = [include_str!("prompt/worker.md"), include_str!("prompt/architecture.md"), include_str!("prompt/language.md")].join("\n");
        for name in ALWAYS {
            out += crate::cards::find(name).map_or("", |card| card.text);
        }
        out += "\n# What the libraries offer\n\n`place` in the scene or a `spawn`, `emit` to ask, `hear` with `on`, `call` a function. `view kit.stock` explains a whole file: never look for its code.\n\n";
        for (name, bytes) in crate::files::LIBRARIES {
            let Some((folder, file)) = name.split_once('/').filter(|(folder, file)| ["kit", "arcade"].contains(folder) && file.ends_with(".ecs") && *file != "models.ecs") else { continue };
            let text = String::from_utf8_lossy(bytes);
            let guide = recs::syntax::guide(&text, true).unwrap_or_default();
            if !guide.is_empty() {
                out += &format!("## {folder}, {}: {guide}\n", file.trim_end_matches(".ecs"));
            }
        }
        out += "\n# The module that every game starts with\n";
        // The pack holds the other modules when the task changes them.
        let text = crate::files::TEMPLATE.iter().find(|(name, _)| *name == "game.ecs").map_or("", |(_, text)| text);
        let lines = text.lines().filter(|line| !line.starts_with("use ")).collect::<Vec<_>>().join("\n");
        out += &format!("\n```ecs\n// module game\n{}\n```\n", lines.trim());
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
                "op": {"type": "string", "enum": ["put", "delete", "replace_in", "test"]},
                "module": maybe("put: the module"), "code": maybe("put: whole declarations. test: a whole scenario"),
                "address": maybe("delete, replace_in: module.name. test: its short name"),
                "old": maybe("replace_in: exact text, once in the declaration"), "new": maybe("replace_in: its replacement"),
            }}});
        vec![
            tool("map", "Interface of the game, or of one module", json!({"module": maybe("a module, or null for the game")})),
            tool("view", "Source of declarations and signatures of what they use. Also shows engine names", json!({"names": names("module.name, or an engine name")})),
            tool("uses", "Who reads, writes, emits, handles, spawns or orders a name", json!({"name": text("module.name, or an engine component")})),
            tool("edit", "Change the game. put adds or replaces whole declarations. All operations apply together. look: also play the game, as the tool look does", json!({"operations": operation, "done": maybe("when this edit completes the task, nothing missing: the summary, as for finish, and the task ends. Else null"), "look": {
                "type": ["object", "null"], "additionalProperties": false, "required": ["ticks", "given", "input"], "properties": {"ticks": {"type": "integer"}, "given": {"type": "string"}, "input": {"type": "string"}}}})),
            tool("play", "Play a scenario and check it", json!({"scenario": text("its name"), "state": names("components or globals to print at the end, or empty")})),
            tool("look", "Play the game: three pictures, and the course of its values", json!({"ticks": {"type": "integer", "description": "length in ticks of 16 ms, up to 5600: enough to meet the change"}, "given": text("empty from the start of the game. Else statements that prepare a later moment, one per line, such as clock = 180"), "input": text("such as 5-60:Right 40:Space 50-90:MouseLeft@640,300, or empty")})),
            tool("draw", "Icons painted for this game alone, all in one style, as PNG files. Once per task: ask for all of them together. It takes a minute", json!({
                "style": text("material, line, light and palette in hex colors, from the look of the design"),
                "icons": {"type": "array", "description": "nine at most", "items": {"type": "object", "additionalProperties": false, "required": ["name", "shows"], "properties": {
                    "name": text("a short name for the file"), "shows": text("one simple object, known by its silhouette")}}}})),
            tool("mesh", "Size, triangles and pictures of a mesh", json!({"name": text("Name, or Name(argument: value)")})),
            tool("doc", "One page of documentation", json!({"topic": {"type": "string", "enum": crate::cards::names().into_iter().filter(|name| !ALWAYS.contains(name)).collect::<Vec<_>>()}})),
            tool("finish", "The task is done: Forge checks everything. It can follow an edit in the same answer", json!({"summary": text("one sentence for the player, in the language of the task, about the game and not the code"), "left": maybe("what the task asks and the game does not do, even in part. Else null")})),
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
        out += &format!(
            "error in {}: {message}\n  {}\n",
            owner(world, at),
            cut(line, 200)
        );
        if let Some(help) = error["help"].as_str() {
            out += &format!("  help: {help}\n");
        }
        for note in error["notes"].as_array().into_iter().flatten().take(2) {
            let text = note["at"]["text"].as_str().unwrap_or("").trim();
            out += &format!(
                "  {}: {}\n",
                note["message"].as_str().unwrap_or(""),
                cut(text, 160)
            );
        }
        let quoted = message.split('`').nth(1).unwrap_or("");
        if message.starts_with("unknown") && !quoted.is_empty() {
            let mut close = world
                .resolve(quoted)
                .err()
                .and_then(|why| Some(why.split_once("close names: ")?.1.to_owned()))
                .unwrap_or_default();
            for name in context::api().close(quoted) {
                close += &format!(
                    "{}{name} (engine)",
                    if close.is_empty() { "" } else { ", " }
                );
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
    let file = Path::new(at["file"].as_str().unwrap_or(""))
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let start = at["start"].as_u64().unwrap_or(0) as usize;
    let found = world
        .modules
        .iter()
        .find(|module| module.own && module.name == file)
        .and_then(|module| {
            let decl = world.decls[module.items.clone()]
                .iter()
                .find(|decl| decl.item.span.contains(&start))?;
            let line = edit::line(
                &module.text[decl.item.span.clone()],
                start - decl.item.span.start,
            );
            Some(format!("{file}.{} line {line}", decl.item.name))
        });
    found.unwrap_or_else(|| {
        if file.is_empty() {
            "the game".into()
        } else {
            format!("{file} line {}", at["line"])
        }
    })
}

/// The declaration of the name under an error, or just before it.
fn signature(world: &World, at: &Value) -> Option<String> {
    let line = at["text"].as_str()?;
    let column = at["column"].as_u64()? as usize;
    let before: String = line.chars().take(column + 24).collect();
    let words: Vec<_> = before
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| word.starts_with(|c: char| c.is_uppercase()))
        .collect();
    words.iter().rev().find_map(
        |word| match world.names.get(*word).and_then(|ids| ids.first()) {
            Some(&id)
                if world.decls[id].item.kind.is_type()
                    || world.decls[id].item.kind == Kind::Prefab =>
            {
                Some(world.head(id))
            }
            _ => context::api().signature(word),
        },
    )
}

pub enum End {
    /// The gate accepted it: summary, pictures and warnings.
    Done(String, Vec<Vec<u8>>, Vec<String>),
    /// Another attempt, from a fresh pack.
    Again(String),
    /// The same, after edits that left one error: the error, then the report.
    Stuck(String, String),
    Stop(Failure),
}

/// Why an action did not succeed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    /// The game does not compile, or breaks a rule of the architecture.
    Build,
    /// A scenario fails.
    Test,
    Refused,
}

/// The answer of a tool, with its pictures and their titles.
type Seen = (String, Vec<(String, Vec<u8>)>);

/// What an action gave, for the interface.
#[derive(Clone, Debug, Default)]
pub struct Sight {
    pub fault: Option<Fault>,
    pub text: String,
    pub image: Option<Vec<u8>>,
    /// What it changed in the code.
    pub patch: String,
}

/// Who decides that a task is done and that a scenario is wrong.
pub trait Referee {
    fn finish(&mut self, model: &mut dyn Model, task: &Task) -> Verdict;
}

/// A conversation that can go on with the next task.
pub struct Talk {
    input: Vec<Value>,
    size: usize,
    /// The game as the model left it.
    files: BTreeMap<String, Vec<u8>>,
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
    /// Called before each action, for the journal and the interface.
    pub show: &'a mut dyn FnMut(&str, &Value),
    /// Called after each action.
    pub shown: &'a mut dyn FnMut(Sight),
    /// Costs and answers, for the journal only.
    pub note: &'a mut dyn FnMut(Value),
}

struct Loop {
    calls: usize,
    /// Calls since the last progress.
    still: usize,
    /// Answers without any action.
    silent: usize,
    passing: BTreeMap<String, usize>,
    /// The most scenarios that passed together.
    best: usize,
    errors: usize,
    /// The same first error after consecutive edits.
    repeated: (String, usize),
    seen: HashMap<(String, String), String>,
    world: World,
    hash: String,
    refused: Vec<String>,
    /// It said that something is missing, and was asked to do it.
    left: bool,
    /// The icons of this task are painted.
    drawn: bool,
    /// Pages of documentation that the model has.
    pages: BTreeSet<&'static str>,
    /// About the current action.
    sight: Sight,
}

impl Attempt<'_> {
    /// Task, scenarios, code, signatures and cards, within the budget.
    pub fn pack(&self, report: &str) -> String {
        let world = World::load(&self.draft.root);
        let mut design = self.task.design.clone();
        if !design.starts_with(crate::plan::WHOLE) {
            design = format!(
                "{}\n{design}",
                cut(&crate::plan::kept(&self.draft.game), 3_000)
            );
        }
        let mut out = format!(
            "# Design of the game\n\n{}\n\n{}\n# Task\n\n{}\n",
            design.trim(),
            self.task.page(),
            self.task.goal
        );
        let modules: Vec<_> = self.task.scope().into_iter().collect();
        out += &format!("Modules to change: {}\n", modules.join(", "));
        if !self.task.new_modules.is_empty() {
            out += &format!("New modules: {}\n", self.task.new_modules.join(", "));
        }
        if !report.is_empty() {
            out += &format!("\n# Earlier attempt, its changes are in the game\n\n{report}\n");
        }
        for name in scenarios(self.draft) {
            let text =
                std::fs::read_to_string(self.draft.root.join("tests").join(format!("{name}.play")))
                    .unwrap_or_default();
            out += &format!("\n# Scenario tests.{name}\n\n{}\n", text.trim());
        }
        let assets = crate::plan::assets(&self.draft.game);
        if !assets.is_empty() {
            out += &format!("\n# Assets\n\n{}\n", assets.join("\n"));
        }
        let limit = context::PACK * BYTES;
        out += "\n# Code to change, whole modules\n\n";
        let mut left = Vec::new();
        let mut ids: Vec<usize> = Vec::new();
        for name in &modules {
            let Some(index) = world.module(name) else {
                continue;
            };
            let source = context::module_source(&world, index);
            // Signatures and cards keep a third of the room.
            if out.len() + source.len() > limit * 2 / 3 {
                left.push(name.clone());
            } else {
                out += &source;
                ids.extend(
                    world.modules[index]
                        .items
                        .clone()
                        .filter(|&id| world.decls[id].item.kind != Kind::Import),
                );
            }
        }
        // Who shares the data that these declarations write.
        let written: BTreeSet<_> = ids
            .iter()
            .flat_map(|&id| world.decls[id].effects.writes.iter().cloned())
            .collect();
        let mut lines = context::signatures(&world, &ids);
        for (id, decl) in world.decls.iter().enumerate() {
            if !ids.contains(&id)
                && world.modules[decl.module].own
                && decl
                    .effects
                    .writes
                    .iter()
                    .any(|name| name.contains('.') && written.contains(name))
            {
                lines.push(format!(
                    "{} also writes it: {}",
                    world.address(id),
                    world.head(id)
                ));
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
        let mut cards: Vec<_> = self
            .task
            .cards
            .iter()
            .filter(|name| !ALWAYS.contains(&&***name))
            .filter_map(|name| crate::cards::find(name))
            .collect();
        let words = format!(
            "{} {}",
            self.task.goal.to_lowercase(),
            crate::cards::code(&world, &ids)
        );
        for card in crate::cards::choose(&words) {
            if !cards.iter().any(|known| known.name == card.name) && !ALWAYS.contains(&card.name) {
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
        let decisions =
            std::fs::read_to_string(self.draft.game.join("decisions.md")).unwrap_or_default();
        let about: Vec<_> = decisions
            .lines()
            .rev()
            .filter(|line| modules.iter().any(|module| line.contains(&**module)))
            .take(3)
            .collect();
        if !about.is_empty() {
            out += &format!("\n# Decisions\n\n{}\n", about.join("\n"));
        }
        out
    }

    /// The corrections of a task for the model that just did it: only what it does not know.
    fn next(&self, talk: &Talk, world: &World) -> String {
        let known = Value::from(talk.input.clone()).to_string();
        let seen = |text: &str| known.contains(json!(text).to_string().trim_matches('"'));
        let modules: Vec<_> = self.task.scope().into_iter().collect();
        let mut out = format!(
            "# Again\n\nThe game is as you left it, and what only its module uses is now `private`.\n\n{}\n\nModules to change: {}\n",
            self.task.goal,
            modules.join(", ")
        );
        if !self.task.new_modules.is_empty() {
            out += &format!("New modules: {}\n", self.task.new_modules.join(", "));
        }
        let mut code = String::new();
        for (index, module) in world.own() {
            let bare = |text: &str| text.replace("private ", "");
            let old = talk
                .files
                .get(&format!("{}.ecs", module.name))
                .map(|bytes| bare(&String::from_utf8_lossy(bytes)))
                .unwrap_or_default();
            if bare(&module.text) != old {
                for id in module.items.clone() {
                    if !old.contains(&bare(&module.text[world.decls[id].item.span.clone()])) {
                        code +=
                            &format!("The user changed this:\n{}\n", context::source(world, id));
                    }
                }
            } else if modules.contains(&module.name) {
                // Of the starting game, or from before this conversation.
                let new = module
                    .items
                    .clone()
                    .filter(|&id| {
                        world.decls[id].item.kind != Kind::Import
                            && !seen(
                                module.text[world.decls[id].item.head.clone()]
                                    .trim()
                                    .trim_start_matches("private "),
                            )
                    })
                    .count();
                if new * 2 > module.items.len() {
                    code += &context::module_source(world, index);
                }
            }
            if module.text.len() > LONG {
                out += &format!(
                    "`{}` is long: write new features in other modules.\n",
                    module.name
                );
            }
        }
        out += &format!("\n{}", context::limit(code, 5_000, "view"));
        let mut cards: Vec<_> = self
            .task
            .cards
            .iter()
            .filter_map(|name| crate::cards::find(name))
            .collect();
        cards.extend(crate::cards::choose(&self.task.goal.to_lowercase()));
        let mut given = BTreeSet::new();
        for card in cards {
            if given.len() < 4
                && !ALWAYS.contains(&card.name)
                && !seen(card.text.trim())
                && given.insert(card.name)
            {
                out += &format!("\n{}", card.text);
            }
        }
        out
    }

    pub fn run(
        &mut self,
        model: &mut dyn Model,
        report: &str,
        talk: &mut Option<Talk>,
        referee: &mut dyn Referee,
    ) -> End {
        let world = World::load(&self.draft.root);
        let (mut input, mut size, most);
        match talk
            .take()
            .filter(|talk| report.is_empty() && talk.size < RENEW)
        {
            Some(old) => {
                let next = user(&self.next(&old, &world));
                most = old.size + TOTAL;
                size = old.size + estimate(&next.to_string());
                input = old.input;
                input.push(next);
            }
            None => {
                let map = context::map(&world, &self.task.scope(), context::MAP);
                input = vec![
                    user(&format!("# The game\n\n{map}")),
                    user(&self.pack(report)),
                ];
                let fixed =
                    estimate(instructions()) + estimate(&Value::from(tools().to_vec()).to_string());
                size = fixed
                    + input
                        .iter()
                        .map(|item| estimate(&item.to_string()))
                        .sum::<usize>();
                most = TOTAL;
            }
        }
        let mut state = Loop {
            calls: 0,
            still: 0,
            silent: 0,
            passing: BTreeMap::new(),
            best: 0,
            errors: world.errors.len(),
            repeated: (String::new(), 0),
            seen: HashMap::new(),
            hash: self.draft.hash(),
            world,
            refused: Vec::new(),
            left: false,
            drawn: false,
            pages: BTreeSet::new(),
            sight: Sight::default(),
        };
        let known = Value::from(input.clone()).to_string();
        state.pages.extend(
            crate::cards::all()
                .iter()
                .filter(|card| {
                    known.contains(json!(card.text.trim()).to_string().trim_matches('"'))
                })
                .map(|card| card.name),
        );
        loop {
            if size >= most || state.calls >= CALLS {
                return End::Again(self.report(&state, "the attempt was too long"));
            }
            let request = Request {
                instructions: instructions(),
                input: &input,
                tools: tools(),
                effort: self.effort,
                schema: None,
            };
            let start = std::time::Instant::now();
            let answer = match model.respond(&request, self.stop) {
                Ok(answer) => answer,
                // A loop inside one answer costs an attempt, not the task.
                Err(Failure::TooLong) => {
                    return End::Again(
                        self.report(&state, "an answer was too long: send smaller edits"),
                    );
                }
                Err(failure) => return End::Stop(failure),
            };
            *self.usage += answer.usage;
            let used = answer.usage;
            (self.note)(
                json!({"turn": {"seconds": start.elapsed().as_secs_f32(), "input": used.input, "cached": used.cached, "output": used.output}}),
            );
            let sent = answer
                .items
                .iter()
                .map(|item| estimate(&item.to_string()))
                .sum::<usize>();
            size = match answer.usage.input + answer.usage.output {
                0 => size + sent,
                real => real as usize,
            };
            let calls = answer.calls();
            input.extend(answer.items);
            if calls.is_empty() {
                state.calls += 1;
                state.silent += 1;
                if state.silent == 1 {
                    input.push(user("Use the tools. When a part cannot be done in the game, do the rest and call finish: `left` says what is missing."));
                    size += 40;
                    continue;
                }
                // It will not do more: the gate decides with the game as it is.
                let said = input
                    .iter()
                    .rev()
                    .find_map(|item| {
                        item["content"][0]["text"]
                            .as_str()
                            .filter(|_| item["role"] == "assistant")
                    })
                    .unwrap_or("");
                let said = cut(&squeeze(said), 300).to_owned();
                return match referee.finish(model, self.task) {
                    Verdict::Accepted { images, warnings } => End::Done(said, images, warnings),
                    Verdict::Stop(failure) => End::Stop(failure),
                    Verdict::Refused(why) => End::Again(
                        self.report(&state, &format!("it stopped without finishing: {why}")),
                    ),
                };
            }
            let mut accepted = None;
            for call in calls {
                if accepted.is_some() {
                    input.push(json!({"type": "function_call_output", "call_id": call.id, "output": "not run: the task was already accepted"}));
                    continue;
                }
                state.calls += 1;
                let arguments = call.arguments.clone().unwrap_or(Value::Null);
                (self.show)(&call.name, &arguments);
                let start = std::time::Instant::now();
                let (text, mut pictures);
                pictures = Vec::new();
                state.sight = Sight::default();
                let key = (call.name.clone(), arguments.to_string());
                let left = squeeze(arguments["left"].as_str().unwrap_or(""));
                match (&call.arguments, state.seen.get(&key)) {
                    (Err(why), _) => {
                        state.sight.fault = Some(Fault::Refused);
                        text = why.clone();
                    }
                    (_, Some(old)) => {
                        text = format!(
                            "You already did exactly this and nothing changed since. The answer was:\n{}",
                            cut(old, 900)
                        );
                        state.still += 1;
                    }
                    // Asked once: what cannot be done must not hold the rest.
                    _ if call.name == "finish" && !left.is_empty() && !state.left => {
                        state.left = true;
                        state.sight.fault = Some(Fault::Refused);
                        text = format!(
                            "not done yet, you say that this is missing: {left}\nDo it now. If the game cannot do it, call finish again: the user will read what is missing"
                        );
                    }
                    _ if call.name == "finish" => {
                        let summary = squeeze(arguments["summary"].as_str().unwrap_or(""));
                        match referee.finish(model, self.task) {
                            Verdict::Accepted {
                                images,
                                mut warnings,
                            } => {
                                if !left.is_empty() {
                                    warnings.push(left);
                                }
                                accepted = Some((summary, images, warnings));
                                input.push(json!({"type": "function_call_output", "call_id": call.id, "output": "accepted"}));
                                continue;
                            }
                            Verdict::Stop(failure) => return End::Stop(failure),
                            Verdict::Refused(why) => {
                                state.sight.fault = Some(Fault::Refused);
                                text = format!("not done yet: {why}");
                            }
                        }
                    }
                    _ => match crate::trace::span(&format!("tool {}", call.name), || {
                        self.call(model, &call.name, &arguments, &mut state)
                    }) {
                        Ok((answer, seen)) => (text, pictures) = (answer, seen),
                        Err(why) => {
                            if let Some(failure) = Failure::halt(&why) {
                                return End::Stop(failure);
                            }
                            state.sight.fault.get_or_insert(Fault::Refused);
                            text = why;
                        }
                    },
                }
                (self.note)(
                    json!({"answer": cut(&text, 1200), "seconds": start.elapsed().as_secs_f32()}),
                );
                let good = state.sight.fault.is_none();
                (self.shown)(Sight {
                    text: text.clone(),
                    image: pictures.last().map(|(_, png)| png.clone()),
                    ..std::mem::take(&mut state.sight)
                });
                // The same `finish` can come again, after what it says is missing.
                if call.name != "edit" && call.name != "finish" {
                    state.seen.insert(key, text.clone());
                }
                size += estimate(&text) + 800 * pictures.len();
                // The edit that says it completes the task needs no other answer.
                let summary = squeeze(arguments["done"].as_str().unwrap_or(""));
                let mut text = text;
                if call.name == "edit" && !summary.is_empty() && good {
                    match referee.finish(model, self.task) {
                        Verdict::Accepted { images, warnings } => {
                            accepted = Some((summary, images, warnings));
                            text += "\naccepted";
                        }
                        Verdict::Stop(failure) => return End::Stop(failure),
                        Verdict::Refused(why) => text += &format!("\nnot done yet: {why}"),
                    }
                }
                let output = if pictures.is_empty() {
                    json!(text)
                } else {
                    json!(
                        film::Film {
                            text,
                            pictures,
                            signs: String::new()
                        }
                        .content()
                    )
                };
                input.push(
                    json!({"type": "function_call_output", "call_id": call.id, "output": output}),
                );
            }
            if let Some((summary, images, warnings)) = accepted {
                *talk = Some(Talk {
                    input,
                    size,
                    files: self.draft.files().unwrap_or_default(),
                });
                return End::Done(summary, images, warnings);
            }
            if state.repeated.1 >= 3 {
                let why = format!("three edits left the same error: {}", state.repeated.0);
                return End::Stuck(state.repeated.0.clone(), self.report(&state, &why));
            }
            if state.still >= STILL {
                return End::Again(self.report(&state, "ten calls brought no progress"));
            }
        }
    }

    fn call(
        &mut self,
        model: &mut dyn Model,
        name: &str,
        arguments: &Value,
        state: &mut Loop,
    ) -> Result<Seen, String> {
        let list = |name: &str| -> Vec<String> {
            arguments[name]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let word = |name: &str| arguments[name].as_str().unwrap_or("").trim().to_owned();
        // Reading is work too. Only what the model tries can turn in circles.
        state.still += usize::from(matches!(name, "edit" | "play" | "look" | "mesh"));
        let world = &state.world;
        match name {
            "map" => Ok((
                read::map(world, arguments["module"].as_str(), &self.task.scope())?,
                Vec::new(),
            )),
            "view" => {
                let (tests, names): (Vec<_>, Vec<_>) = list("names")
                    .into_iter()
                    .partition(|name| name.starts_with("tests."));
                let mut out = String::new();
                for name in &tests {
                    let file = format!("tests/{}.play", name.trim_start_matches("tests."));
                    let known = run::scenarios(&self.draft.root)
                        .contains(&name.trim_start_matches("tests.").to_owned());
                    let text = known
                        .then(|| std::fs::read_to_string(self.draft.root.join(file)).ok())
                        .flatten();
                    out += &text.map_or_else(
                        || format!("there is no {name}\n"),
                        |text| format!("// {name}\n{}\n\n", text.trim()),
                    );
                }
                if !names.is_empty() || tests.is_empty() {
                    out += &read::view(world, &names)?;
                }
                Ok((out, Vec::new()))
            }
            "uses" => Ok((read::uses(world, &word("name"))?, Vec::new())),
            "doc" => Ok((read::doc(&word("topic"))?, Vec::new())),
            "mesh" => run::mesh(self.sandbox, &self.draft.root, &word("name"), self.stop).map(
                |(text, image)| {
                    (
                        text,
                        image.map(|png| (String::new(), png)).into_iter().collect(),
                    )
                },
            ),
            "draw" => {
                // A task without a stage is a request on a game that exists.
                if state.drawn || self.task.again || !matches!(&*self.task.stage, "" | "interface")
                {
                    return Err("the icons of a game are painted once, by the step of its interface: use the files that are in assets".into());
                }
                let (text, sheet, used) = icons::draw(model, self.draft, arguments, self.stop)?;
                *self.usage += used;
                state.drawn = true;
                Ok((text, vec![(String::new(), sheet)]))
            }
            "look" => {
                if !world.errors.is_empty() {
                    state.sight.fault = Some(Fault::Build);
                    return Err(format!(
                        "the game does not compile\n{}",
                        diagnostics(world, 12)
                    ));
                }
                self.look(arguments, state)
            }
            "play" => {
                if !world.errors.is_empty() {
                    state.sight.fault = Some(Fault::Build);
                    return Err(format!(
                        "the game does not compile\n{}",
                        diagnostics(world, 12)
                    ));
                }
                let scenario = word("scenario").trim_end_matches(".play").to_owned();
                let played = run::play(
                    self.sandbox,
                    &self.draft.root,
                    &scenario,
                    &list("state"),
                    self.stop,
                )?;
                let best = state.passing.entry(scenario).or_insert(0);
                if played.passing() > *best || played.passed() && *best == 0 {
                    *best = played.passing().max(1);
                    state.still = 0;
                }
                state.sight.fault = (!played.passed()).then_some(Fault::Test);
                Ok((played.text(), Vec::new()))
            }
            "edit" => {
                let result = self.edit(arguments, state);
                if let Err(why) = &result {
                    state
                        .refused
                        .push(cut(why.lines().next().unwrap_or(""), 160).to_owned());
                }
                let mut text = result?;
                let look = &arguments["look"];
                if look.is_null() || !state.world.errors.is_empty() {
                    return Ok((text, Vec::new()));
                }
                let (seen, pictures) = self.look(look, state)?;
                text += &seen;
                Ok((text, pictures))
            }
            other => Err(format!("there is no tool `{other}`")),
        }
    }

    /// The game played for a while, as the player meets it.
    fn look(&mut self, arguments: &Value, state: &mut Loop) -> Result<Seen, String> {
        let input = arguments["input"].as_str().unwrap_or("");
        // What an input started must have the time to happen.
        let last = input
            .split_whitespace()
            .filter_map(|step| {
                step.split(':')
                    .next()?
                    .split('-')
                    .next_back()?
                    .parse::<u64>()
                    .ok()
            })
            .max()
            .unwrap_or(0);
        let ticks = arguments["ticks"]
            .as_u64()
            .unwrap_or(0)
            .max(last + 60)
            .max(240);
        let start = film::Start {
            given: arguments["given"].as_str().unwrap_or(""),
            input,
        };
        let film = film::film(
            self.sandbox,
            &self.draft.root,
            &state.world,
            start,
            ticks,
            film::Size {
                pictures: film::FEW,
                width: film::SMALL,
            },
            self.stop,
        )?;
        // Who judges the pictures plays from the start.
        if start.given.trim().is_empty() {
            self.task.played = input.into();
        }
        if film.text.contains(film::STOPPED) {
            state.sight.fault = Some(Fault::Test);
        }
        Ok((film.text, film.pictures))
    }

    fn edit(&mut self, arguments: &Value, state: &mut Loop) -> Result<String, String> {
        let operations = arguments["operations"]
            .as_array()
            .ok_or("operations must be a list")?;
        let (tests, operations): (Vec<_>, Vec<_>) =
            operations.iter().cloned().partition(|operation| {
                operation["op"] == "test"
                    || operation["module"] == "tests"
                    || operation["op"] != "put"
                        && operation["address"]
                            .as_str()
                            .is_some_and(|name| name.starts_with("tests."))
            });
        let before = self.draft.files().unwrap_or_default();
        let mut wrong = Vec::new();
        for test in &tests {
            if let Err(why) = self.test(test) {
                wrong.push(why);
            }
        }
        let mut change = match edit::apply(&state.world, &operations) {
            Ok(change) => change,
            // Scenarios alone are an edit too.
            Err(_) if operations.is_empty() && wrong.len() < tests.len() => edit::Change::default(),
            Err(why) if tests.is_empty() => return Err(why),
            Err(why) => edit::Change {
                refused: vec![why],
                ..edit::Change::default()
            },
        };
        if operations.is_empty() && wrong.len() == tests.len() {
            return Err(wrong.join("\n"));
        }
        change.refused.append(&mut wrong);
        if change.files.is_empty() && change.refused.is_empty() && tests.is_empty() {
            return Err("nothing changed: this code is already in the game".into());
        }
        let write = |files: &[(String, Option<String>)]| -> Result<(), String> {
            let mut files = files.iter();
            files
                .try_for_each(|(name, text)| self.draft.write(name, text.as_deref()))
                .map_err(|e| format!("cannot write the draft: {e}"))
        };
        let next: Vec<_> = change
            .files
            .iter()
            .map(|(module, text)| (format!("{module}.ecs"), text.clone()))
            .collect();
        write(&next)?;
        state.sight.patch = crate::patch::patch(&before, &self.draft.files().unwrap_or_default());
        let world = World::load(&self.draft.root);
        // Also when it does not compile: everything to repair comes together.
        let broken: Vec<_> = rules::fresh(&world, self.allowed)
            .into_iter()
            .take(6)
            .map(|found| found.text)
            .collect();
        let mut out = String::new();
        if !change.refused.is_empty() {
            out += &format!(
                "NOT done, send only this again, corrected:\n{}\nThe rest is done.\n",
                change.refused.join("\n")
            );
        }
        // The model knows what it sent: names only when they are few.
        if !change.put.is_empty() {
            let shown = if change.put.len() > 8 {
                format!("{} declarations", change.put.len())
            } else {
                change.put.join(", ")
            };
            out += &format!("changed: {shown}\n");
        }
        if !change.deleted.is_empty() {
            out += &format!("deleted: {}\n", change.deleted.join(", "));
        }
        if world.errors.is_empty() {
            state.repeated = (String::new(), 0);
            if state.errors > 0 {
                state.still = 0;
            }
            out += "the game compiles\n";
            if !broken.is_empty() {
                state.sight.fault = Some(Fault::Build);
                out += &format!(
                    "but it breaks the architecture. The draft is kept, change only these declarations:\n{}\n",
                    broken.join("\n")
                );
            }
            let mut names = scenarios(self.draft);
            let mut failed =
                crate::gate::play_all(self.sandbox, &self.draft.root, &names, self.stop)?;
            for gone in crate::gate::forget(self.draft, &mut failed)? {
                names.retain(|name| *name != gone.0);
                out += &format!(
                    "scenario `{}` is removed: the names it used are gone\n",
                    gone.0
                );
            }
            if !failed.is_empty() {
                state.sight.fault.get_or_insert(Fault::Test);
            }
            for (name, failure) in &failed {
                out += &format!("scenario `{name}` fails:\n{}", failure.text);
            }
            let passing = names.len() - failed.len();
            if passing > state.best {
                (state.best, state.still) = (passing, 0);
            }
            if failed.is_empty() && !names.is_empty() {
                out += "every scenario passes\n";
            }
            let idle: Vec<_> = rules::idle(&world)
                .into_iter()
                .filter(|found| !self.allowed.contains(&found.key))
                .map(|found| found.text)
                .collect();
            if !idle.is_empty() && arguments["done"].is_null() {
                out += &format!("not connected yet: {}\n", idle.join("; "));
            }
        } else {
            if world.errors.len() < state.errors {
                state.still = 0;
            }
            let text = diagnostics(&world, 12);
            self.repeat(state, &text);
            state.sight.fault = Some(Fault::Build);
            out += &format!("the draft is kept, send only the wrong declarations again:\n{text}");
            if !broken.is_empty() {
                out += &format!(
                    "the architecture is broken too, repair it in the same edit:\n{}\n",
                    broken.join("\n")
                );
            }
            // The page about what went wrong, once, before the model asks for it.
            let page = crate::cards::choose(&text)
                .into_iter()
                .find(|card| !ALWAYS.contains(&card.name));
            if let Some(page) = page.filter(|page| state.pages.insert(page.name)) {
                out += &format!("\n{}", page.text);
            }
        }
        state.errors = world.errors.len();
        state.world = world;
        state.hash = self.draft.hash();
        state.seen.clear();
        Ok(context::limit(out, 2_600, "view"))
    }

    /// Write or delete a scenario of this task.
    fn test(&self, operation: &Value) -> Result<(), String> {
        let address = operation["address"]
            .as_str()
            .unwrap_or("")
            .trim_start_matches("tests.")
            .trim_start_matches("tests/");
        let code = operation["code"].as_str().unwrap_or("");
        let title = code
            .lines()
            .find_map(|line| line.trim().strip_prefix("scenario "))
            .unwrap_or("");
        let name = crate::plan::slug(if address.is_empty() { title } else { address });
        let path = |name: &str| self.draft.root.join("tests").join(format!("{name}.play"));
        let old = std::fs::read_to_string(path(&name)).ok();
        let changed;
        let code = match (&operation["op"], &old) {
            (op, Some(old)) if op == "replace_in" => {
                let (from, to) = (
                    operation["old"].as_str().unwrap_or(""),
                    operation["new"].as_str().unwrap_or(""),
                );
                if from.is_empty() || old.matches(from).count() != 1 {
                    return Err(format!(
                        "scenario `{name}`: `old` must be there once. It is:\n{}",
                        old.trim()
                    ));
                }
                changed = old.replacen(from, to, 1);
                &changed
            }
            (op, None) if op == "replace_in" => {
                return Err(format!("there is no scenario `{name}`"));
            }
            _ => code,
        };
        let file = format!("tests/{name}.play");
        let save = |text: Option<&str>| self.draft.write(&file, text).map_err(|e| e.to_string());
        if operation["op"] == "delete" {
            return if old.is_some() {
                save(None)
            } else {
                Err(format!("there is no scenario `{name}`"))
            };
        }
        recs::inspect::Scenario::parse(code).map_err(|why| format!("scenario `{name}`: {why}"))?;
        save(Some(code))
    }

    fn repeat(&self, state: &mut Loop, text: &str) {
        // Its line moves with every edit.
        let first = text.lines().next().unwrap_or("");
        let first = match first.split_once(": ") {
            Some((place, what)) => {
                format!("{}: {what}", place.split(" line ").next().unwrap_or(place))
            }
            None => first.to_owned(),
        };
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
            let names = scenarios(self.draft);
            for (name, played) in names.iter().zip(
                run::play_all(self.sandbox, &self.draft.root, &names, &[], self.stop)
                    .unwrap_or_default(),
            ) {
                let word = if played.passed() { "passes" } else { "fails" };
                out += &format!("Scenario {name} {word}\n");
                if !played.passed() {
                    out += &played.text();
                }
            }
        } else {
            out += &format!(
                "The game does not compile:\n{}",
                diagnostics(&state.world, 3)
            );
        }
        if !state.refused.is_empty() {
            let last: Vec<_> = state
                .refused
                .iter()
                .rev()
                .take(3)
                .map(|line| format!("- {line}"))
                .collect();
            out += &format!("Refused edits:\n{}\n", last.join("\n"));
        }
        context::limit(out, 1_200, "play")
    }
}

/// The scenarios that this task wrote or changed. Those of a starting game
/// belong to its first task.
pub fn scenarios(draft: &Draft) -> Vec<String> {
    let young = !crate::draft::History::open(&draft.game)
        .entries
        .iter()
        .any(|entry| entry.kind == "task");
    let mut names = run::scenarios(&draft.root);
    names.retain(|name| {
        let file = format!("tests/{name}.play");
        young || std::fs::read(draft.root.join(&file)).ok().as_ref() != draft.base().get(&file)
    });
    names
}

/// Declarations that differ from the start of the task.
pub fn changed(draft: &Draft, world: &World) -> Vec<String> {
    let mut out = Vec::new();
    for (_, module) in world.own() {
        let base = draft
            .base()
            .get(&format!("{}.ecs", module.name))
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default();
        let old = crate::items::scan(&base).unwrap_or_default();
        for id in module.items.clone() {
            let item = &world.decls[id].item;
            let same = old.iter().any(|o| {
                o.name == item.name && base[o.span.clone()] == module.text[item.span.clone()]
            });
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
