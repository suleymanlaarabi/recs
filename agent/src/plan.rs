//! From a request to requirements, tasks, contracts and scenarios. The model
//! proposes; code refuses a plan that does not compile or forgets a wish.
use crate::cards;
use crate::context::{self, cut};
use crate::draft::{Draft, History};
use crate::items::{Kind, scan, squeeze};
use crate::model::{Answer, Effort, Failure, Model, Request, Usage};
use crate::sandbox::Sandbox;
use crate::tools::{edit, run};
use crate::world::World;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Task {
    pub goal: String,
    pub modules: Vec<String>,
    pub new_modules: Vec<String>,
    pub targets: Vec<String>,
    pub cards: Vec<String>,
    pub requirements: Vec<usize>,
    /// Module and declarations.
    pub contract: Vec<(String, String)>,
    /// Name and text.
    pub scenarios: Vec<(String, String)>,
    pub decision: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub reply: String,
    pub requirements: Vec<String>,
    pub questions: Vec<(String, String)>,
    pub tasks: Vec<Task>,
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl Task {
    pub fn read(value: &Value) -> Self {
        let pairs = |list: &str, first: &str, second: &str| {
            let list = value[list].as_array().into_iter().flatten();
            list.map(|entry| (text(&entry[first]), text(&entry[second]))).collect::<Vec<_>>()
        };
        Self {
            goal: text(&value["goal"]),
            modules: strings(&value["modules"]),
            new_modules: strings(&value["new_modules"]),
            targets: strings(&value["targets"]),
            cards: strings(&value["cards"]),
            requirements: value["requirements"].as_array().into_iter().flatten().filter_map(|n| Some(n.as_u64()? as usize)).collect(),
            contract: pairs("contract", "module", "code"),
            scenarios: pairs("scenarios", "name", "text").into_iter().map(|(name, text)| (slug(&name), text)).collect(),
            decision: text(&value["decision"]),
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "goal": self.goal, "modules": self.modules, "new_modules": self.new_modules, "targets": self.targets,
            "cards": self.cards, "requirements": self.requirements, "decision": self.decision,
            "contract": self.contract.iter().map(|(module, code)| json!({"module": module, "code": code})).collect::<Vec<_>>(),
            "scenarios": self.scenarios.iter().map(|(name, text)| json!({"name": name, "text": text})).collect::<Vec<_>>(),
        })
    }

    /// Every module that the task may write.
    pub fn scope(&self) -> BTreeSet<String> {
        self.modules.iter().chain(&self.new_modules).cloned().collect()
    }
}

impl Plan {
    pub fn read(value: &Value) -> Self {
        let questions = value["questions"].as_array().into_iter().flatten();
        Self {
            reply: text(&value["reply"]),
            requirements: strings(&value["requirements"]),
            questions: questions.map(|entry| (text(&entry["question"]), text(&entry["default"]))).collect(),
            tasks: value["tasks"].as_array().into_iter().flatten().map(Task::read).collect(),
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "reply": self.reply, "requirements": self.requirements,
            "questions": self.questions.iter().map(|(q, d)| json!({"question": q, "default": d})).collect::<Vec<_>>(),
            "tasks": self.tasks.iter().map(Task::json).collect::<Vec<_>>(),
        })
    }
}

/// A file name for a scenario.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim_end_matches(".play").chars() {
        match c {
            c if c.is_ascii_alphanumeric() => out.push(c.to_ascii_lowercase()),
            _ if !out.is_empty() && !out.ends_with('_') => out.push('_'),
            _ => {}
        }
    }
    let out = cut(out.trim_end_matches('_'), 48).to_owned();
    if out.is_empty() { "scenario".into() } else { out }
}

fn object(fields: Value) -> Value {
    let names: Vec<_> = fields.as_object().into_iter().flatten().map(|(name, _)| name.clone()).collect();
    json!({"type": "object", "properties": fields, "required": names, "additionalProperties": false})
}

fn schema() -> Value {
    let string = json!({"type": "string"});
    let list = |items: &Value| json!({"type": "array", "items": items});
    let cards = json!({"type": "string", "enum": cards::names()});
    let task = object(json!({
        "goal": string, "modules": list(&string), "new_modules": list(&string), "targets": list(&string),
        "cards": list(&cards), "requirements": list(&json!({"type": "integer"})),
        "contract": list(&object(json!({"module": string, "code": string}))),
        "scenarios": list(&object(json!({"name": string, "text": string}))),
        "decision": string,
    }));
    object(json!({
        "kind": {"type": "string", "enum": ["work", "answer"]},
        "reply": string, "requirements": list(&string),
        "questions": list(&object(json!({"question": string, "default": string}))),
        "tasks": list(&task),
    }))
}

fn instructions() -> String {
    let card = cards::find("scenarios").map_or("", |card| card.text);
    [include_str!("prompt/planner.md"), include_str!("prompt/architecture.md"), include_str!("prompt/language.md"), card].join("\n")
}

pub fn user(text: &str) -> Value {
    json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]})
}

/// What every planning call shares.
pub struct Planner<'a> {
    pub model: &'a mut dyn Model,
    pub sandbox: &'a Sandbox,
    pub draft: &'a Draft,
    pub stop: &'a AtomicBool,
    pub usage: &'a mut Usage,
}

/// The state of the game for the planner.
pub fn situation(game: &Path, world: &World) -> String {
    let history = History::open(game);
    let mut out = format!("# The game\n\n{}\n", context::map(world, &BTreeSet::new(), context::MAP));
    let decisions = std::fs::read_to_string(game.join("decisions.md")).unwrap_or_default();
    let recent: Vec<_> = decisions.lines().rev().take(12).collect();
    if !recent.is_empty() {
        out += &format!("# Decisions, the latest first\n\n{}\n\n", recent.join("\n"));
    }
    let last: Vec<_> = history.entries.iter().rev().filter(|entry| entry.kind == "task").take(3).collect();
    if !last.is_empty() {
        out += "# Latest accepted work\n\n";
        for entry in last {
            out += &format!("- asked: {}; done: {}\n", cut(&squeeze(&entry.request), 200), cut(&squeeze(&entry.summary), 200));
        }
        out.push('\n');
    }
    let scenarios = run::scenarios(game);
    if !scenarios.is_empty() {
        out += &format!("# Existing scenarios\n\n{}\n\n", cut(&scenarios.join(", "), 900));
    }
    let assets = assets(game);
    if !assets.is_empty() {
        out += &format!("# Assets\n\n{}\n\n", assets.join("\n"));
    }
    out
}

/// Name, kind and size of each asset, never its contents.
pub fn assets(game: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(game.join("assets")).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        out.push(match crate::assets::describe(&name, &bytes) {
            Ok(what) => format!("assets/{name}: {what}"),
            Err(_) => continue,
        });
    }
    out.sort();
    out.truncate(40);
    out
}

impl Planner<'_> {
    fn ask(&mut self, input: &[Value], instructions: &str, name: &str, schema: &Value) -> Result<(Answer, Value), Failure> {
        let request = Request { instructions, input, tools: &[], effort: Effort::Medium, schema: Some((name, schema)) };
        let answer = self.model.respond(&request, self.stop)?;
        *self.usage += answer.usage;
        let text = answer.text();
        // Without strict schemas, the JSON can sit in a code block.
        let start = text.find('{').unwrap_or(0);
        let end = text.rfind('}').map_or(text.len(), |end| end + 1);
        let value = text.get(start..end).and_then(|text| serde_json::from_str(text).ok()).unwrap_or(Value::Null);
        Ok((answer, value))
    }

    /// A plan that passes every check, or why there is none.
    pub fn plan(&mut self, request: &str, extra: &str, images: &[Vec<u8>]) -> Result<Result<Plan, String>, Failure> {
        let world = World::load(&self.draft.root);
        let names: Vec<_> = self.cards(&(request.to_owned() + extra));
        let first = format!(
            "{}{extra}# Request\n\n{request}\n\n(Cards that seem close: {})\n",
            situation(&self.draft.game, &world),
            names.join(", ")
        );
        let mut message = user(&first);
        if let Some(content) = message["content"].as_array_mut() {
            content.extend(images.iter().map(|png| crate::worker::picture(png)));
        }
        let mut input = vec![message];
        let (instructions, schema) = (instructions(), schema());
        let mut last = String::new();
        for round in 0..4 {
            let (answer, value) = self.ask(&input, &instructions, "plan", &schema)?;
            if value.is_null() {
                last = "the answer is not the JSON of the schema".into();
            } else {
                let plan = Plan::read(&value);
                if value["kind"] == "answer" && plan.tasks.is_empty() {
                    return Ok(Ok(Plan { requirements: Vec::new(), ..plan }));
                }
                match self.verify(&plan, round < 3) {
                    Ok(()) => return Ok(Ok(plan)),
                    Err(why) => last = why,
                }
            }
            input.extend(answer.items);
            input.push(user(&format!("Forge refuses this plan. Send the whole corrected plan.\n{last}")));
        }
        Ok(Err(last))
    }

    fn cards(&self, text: &str) -> Vec<&'static str> {
        cards::choose(&text.to_lowercase()).into_iter().take(8).map(|card| card.name).collect()
    }

    /// Everything that code can check before the work.
    pub fn verify(&self, plan: &Plan, red: bool) -> Result<(), String> {
        let mut wrong = Vec::new();
        if plan.requirements.is_empty() || plan.tasks.is_empty() {
            return Err("work needs at least one requirement and one task".into());
        }
        let world = World::load(&self.draft.root);
        let mut known: BTreeSet<String> = world.own().map(|(_, module)| module.name.clone()).collect();
        for (index, task) in plan.tasks.iter().enumerate() {
            for name in &task.new_modules {
                if !edit::identifier(name) {
                    wrong.push(format!("task {index}: `{name}` is not a module name"));
                }
            }
            for name in &task.modules {
                if !known.contains(name) && !task.new_modules.contains(name) {
                    wrong.push(format!("task {index}: there is no module `{name}`, add it to new_modules"));
                }
            }
            known.extend(task.new_modules.iter().cloned());
            if task.scope().len() > 3 {
                wrong.push(format!("task {index} changes {} modules, three at most: split it", task.scope().len()));
            }
            if task.requirements.len() > 8 {
                wrong.push(format!("task {index} covers more than eight requirements: split it"));
            }
            if let Some(bad) = task.requirements.iter().find(|n| **n >= plan.requirements.len()) {
                wrong.push(format!("task {index}: requirement {bad} does not exist, they start at 0"));
            }
            if task.scenarios.is_empty() {
                wrong.push(format!("task {index} has no scenario"));
            }
        }
        for (index, sentence) in plan.requirements.iter().enumerate() {
            if !plan.tasks.iter().any(|task| task.requirements.contains(&index)) {
                wrong.push(format!("no task covers requirement {index}: {sentence}"));
            }
        }
        if !wrong.is_empty() {
            return Err(wrong.join("\n"));
        }
        self.compile(&plan.tasks, red)
    }

    /// The tasks that remain still fit the game.
    pub fn fits(&self, tasks: &[Task]) -> Result<(), String> {
        self.compile(tasks, false)
    }

    /// Contracts and scenarios compile, one task after the other.
    fn compile(&self, tasks: &[Task], red: bool) -> Result<(), String> {
        let bad = |e: std::io::Error| e.to_string();
        let trial = Trial::new(self.draft).map_err(bad)?;
        for (index, task) in tasks.iter().enumerate() {
            apply_contract(&trial.0, task).map_err(|why| format!("contract of task {index}: {why}"))?;
            let world = World::load(&trial.0.root);
            if !world.ok() {
                return Err(format!("the contract of task {index} does not compile:\n{}", crate::worker::diagnostics(&world, 5)));
            }
            let before = crate::rules::keys(&World::load(&self.draft.root));
            let broken: Vec<_> = crate::rules::fresh(&world, &before).into_iter().filter(|v| !v.key.starts_with("R9")).map(|v| v.text).collect();
            if !broken.is_empty() {
                return Err(format!("the contract of task {index} breaks the architecture:\n{}", broken.join("\n")));
            }
            let mut proves = false;
            for (name, text) in &task.scenarios {
                trial.0.write(&format!("tests/{name}.play"), Some(text)).map_err(bad)?;
                let played = run::play(self.sandbox, &trial.0.root, name, &[], self.stop)?;
                let report = &played.report;
                if report["errors"].is_array() || report["error"].is_string() {
                    return Err(format!("scenario `{name}` of task {index} cannot run:\n{}", played.text()));
                }
                let fails = report["expectations"].as_array().into_iter().flatten().any(|check| check["passed"] == false);
                proves |= fails || !report["runtime_error"].is_null() || !played.images.is_empty();
            }
            if red && !proves {
                return Err(format!(
                    "every scenario of task {index} already passes before the work: they prove nothing. Test what is missing now"
                ));
            }
        }
        Ok(())
    }

    /// The worker says that a scenario is wrong. Gives its new text, or why it stands.
    pub fn dispute(&mut self, task: &Task, name: &str, reason: &str) -> Result<Result<String, String>, Failure> {
        let Some((_, old)) = task.scenarios.iter().find(|(known, _)| known == name) else {
            return Ok(Err(format!("only the scenarios of this task can be disputed: {}", task.scenarios.iter().map(|(n, _)| &**n).collect::<Vec<_>>().join(", "))));
        };
        let schema = object(json!({"stands": {"type": "boolean"}, "why": {"type": "string"}, "text": {"type": "string"}}));
        let world = World::load(&self.draft.root);
        let prompt = format!(
            "{}# Task\n\n{}\n\n# Disputed scenario `{name}`\n\n{old}\n\nThe worker says: {reason}\n\nIs the scenario wrong for this task? If it is, `stands` is false and `text` is the corrected scenario, as demanding as before. Never weaken it because the work is hard.\n",
            situation(&self.draft.game, &world), task.goal,
        );
        let (_, value) = self.ask(&[user(&prompt)], &instructions(), "verdict", &schema)?;
        let next = text(&value["text"]);
        if value["stands"] != false || next.trim().is_empty() {
            return Ok(Err(format!("the scenario stands: {}", text(&value["why"]))));
        }
        let trial = match Trial::new(self.draft) {
            Ok(trial) => trial,
            Err(e) => return Ok(Err(e.to_string())),
        };
        let _ = trial.0.write(&format!("tests/{name}.play"), Some(&next));
        match run::play(self.sandbox, &trial.0.root, name, &[], self.stop) {
            Ok(played) if played.report["errors"].is_null() && played.report["error"].is_null() => Ok(Ok(next)),
            Ok(played) => Ok(Err(format!("the correction does not run, so the scenario stands: {}", played.text()))),
            Err(why) => Ok(Err(why)),
        }
    }
}

/// A second copy of the draft, to try things.
struct Trial(Draft);

impl Trial {
    fn new(draft: &Draft) -> std::io::Result<Self> {
        Ok(Self(draft.copy("trial")?))
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0.root);
    }
}

/// Put the declarations of a contract in the draft.
pub fn apply_contract(draft: &Draft, task: &Task) -> Result<(), String> {
    if task.contract.is_empty() {
        return Ok(());
    }
    let world = World::load(&draft.root);
    let operations: Vec<_> = task.contract.iter().map(|(module, code)| json!({"op": "put", "module": module, "code": code})).collect();
    for (module, code) in &task.contract {
        for item in scan(code).unwrap_or_default().iter().filter(|item| item.kind != Kind::Import) {
            if let Some(ids) = world.names.get(&item.name).filter(|ids| ids.iter().any(|&id| world.modules[world.decls[id].module].name == *module)) {
                return Err(format!("`{}` exists already: leave it out of the contract, and list it in targets if it changes", world.address(ids[0])));
            }
        }
    }
    let change = edit::apply(&world, &operations, &task.new_modules.iter().cloned().collect())?;
    for (module, text) in &change.files {
        draft.write(&format!("{module}.ecs"), text.as_deref()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A declaration of the contract that the work lost or changed.
pub fn broken_contract(world: &World, task: &Task) -> Option<String> {
    for (module, code) in &task.contract {
        for item in scan(code).unwrap_or_default().iter().filter(|item| item.kind != Kind::Import) {
            let address = format!("{module}.{}", item.name);
            let found = world.module(module).and_then(|index| {
                world.modules[index].items.clone().find(|&id| world.decls[id].item.name == item.name)
            });
            let Some(id) = found else { return Some(format!("`{address}` of the contract is missing")) };
            // A stub gets its body, everything else stays as it was agreed.
            let body = matches!(item.kind, Kind::Function | Kind::Prefab | Kind::System | Kind::Handler | Kind::Mesh | Kind::Entity | Kind::Derive | Kind::Surface | Kind::Track | Kind::Animation | Kind::Global | Kind::Const);
            let same = if body {
                let agreed = squeeze(&code[item.head.clone()]);
                let head = |text: &str| text.split('=').next().unwrap_or("").trim().to_owned();
                match item.kind {
                    Kind::Global | Kind::Const | Kind::Derive => head(&agreed) == head(&world.head(id)),
                    _ => agreed == world.head(id),
                }
            } else {
                squeeze(&code[item.span.clone()]) == squeeze(&world.modules[world.decls[id].module].text[world.decls[id].item.span.clone()])
            };
            if !same {
                return Some(format!("`{address}` must keep its agreed form: {}", squeeze(&code[item.head.clone()])));
            }
        }
    }
    None
}
