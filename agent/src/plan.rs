//! From a request to requirements and tasks. The model
//! proposes; code refuses a plan that does not compile or forgets a wish.
use crate::cards;
use crate::context::{self, cut};
use crate::draft::{Draft, History};
use crate::items::squeeze;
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
    /// A few words for the user. The goal is for the worker.
    pub title: String,
    pub goal: String,
    pub modules: Vec<String>,
    pub new_modules: Vec<String>,
    pub cards: Vec<String>,
    pub requirements: Vec<usize>,
    pub decision: String,
    /// The design of the whole game, the same for every task of a plan.
    pub design: String,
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
        Self {
            title: text(&value["title"]),
            goal: text(&value["goal"]),
            modules: strings(&value["modules"]),
            new_modules: strings(&value["new_modules"]),
            cards: strings(&value["cards"]),
            requirements: value["requirements"].as_array().into_iter().flatten().filter_map(|n| Some(n.as_u64()? as usize)).collect(),
            decision: text(&value["decision"]),
            design: text(&value["design"]),
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "title": self.title, "goal": self.goal, "modules": self.modules, "new_modules": self.new_modules, "design": self.design,
            "cards": self.cards, "requirements": self.requirements, "decision": self.decision,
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
        let mut plan = Self {
            reply: text(&value["reply"]),
            requirements: strings(&value["requirements"]),
            questions: questions.map(|entry| (text(&entry["question"]), text(&entry["default"]))).collect(),
            tasks: value["tasks"].as_array().into_iter().flatten().map(|task| {
                let mut task = Task::read(task);
                if task.design.is_empty() {
                    task.design = text(&value["design"]);
                }
                task
            }).collect(),
        };
        // Some answers count the requirements from 1.
        let used = || plan.tasks.iter().flat_map(|task| &task.requirements);
        if used().max() == Some(&plan.requirements.len()) && !used().any(|n| *n == 0) {
            plan.tasks.iter_mut().flat_map(|task| &mut task.requirements).for_each(|n| *n -= 1);
        }
        plan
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
pub fn slug(name: &str) -> String {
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
        "title": string, "goal": string, "modules": list(&string), "new_modules": list(&string),
        "cards": list(&cards), "requirements": list(&json!({"type": "integer"})), "decision": string,
    }));
    object(json!({
        "kind": {"type": "string", "enum": ["work", "answer"]},
        "reply": string, "design": string, "requirements": list(&string),
        "questions": list(&object(json!({"question": string, "default": string}))),
        "tasks": list(&task),
    }))
}

fn instructions() -> String {
    let card = cards::find("arcade").map_or("", |card| card.text);
    [include_str!("prompt/planner.md"), include_str!("prompt/architecture.md"), card].join("\n")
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
    /// Costs and refusals, for the journal only.
    pub note: &'a mut dyn FnMut(Value),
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
    fn ask(&mut self, input: &[Value], instructions: &str, effort: Effort, name: &str, schema: &Value) -> Result<(Answer, Value), Failure> {
        let request = Request { instructions, input, tools: &[], effort, schema: Some((name, schema)) };
        let start = std::time::Instant::now();
        let answer = self.model.respond(&request, self.stop)?;
        *self.usage += answer.usage;
        let used = answer.usage;
        (self.note)(json!({"turn": {"seconds": start.elapsed().as_secs_f32(), "input": used.input, "cached": used.cached, "output": used.output}}));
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
        for _ in 0..4 {
            let (answer, value) = self.ask(&input, &instructions, Effort::Medium, "plan", &schema)?;
            if value.is_null() {
                last = "the answer is not the JSON of the schema".into();
            } else {
                let plan = Plan::read(&value);
                if value["kind"] == "answer" && plan.tasks.is_empty() {
                    return Ok(Ok(Plan { requirements: Vec::new(), ..plan }));
                }
                match self.verify(&plan) {
                    Ok(()) => return Ok(Ok(plan)),
                    Err(why) => last = why,
                }
            }
            (self.note)(json!({"refused": last, "plan": value}));
            input.extend(answer.items);
            input.push(user(&format!("Forge refuses this plan. Send the whole corrected plan.\n{last}")));
        }
        Ok(Err(last))
    }

    fn cards(&self, text: &str) -> Vec<&'static str> {
        cards::choose(&text.to_lowercase()).into_iter().take(8).map(|card| card.name).collect()
    }

    /// Everything that code can check before the work.
    fn verify(&self, plan: &Plan) -> Result<(), String> {
        let mut wrong = Vec::new();
        if plan.requirements.is_empty() || plan.tasks.is_empty() {
            return Err("work needs at least one requirement and one task".into());
        }
        let world = World::load(&self.draft.root);
        let mut known: BTreeSet<String> = world.own().map(|(_, module)| module.name.clone()).collect();
        for (index, task) in plan.tasks.iter().enumerate() {
            if task.title.trim().is_empty() {
                wrong.push(format!("task {index} has no title"));
            }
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
            if task.scope().len() > 6 {
                wrong.push(format!("task {index} changes {} modules, six at most: split it", task.scope().len()));
            }
            if let Some(bad) = task.requirements.iter().find(|n| **n >= plan.requirements.len()) {
                wrong.push(format!("task {index}: requirement {bad} does not exist, they start at 0"));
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
        Ok(())
    }

    /// Look at the finished game, and say what still makes it poor.
    pub fn review(&mut self, request: &str, design: &str) -> Result<Option<Task>, Failure> {
        const PLAY: &str = "30-90:Right 60-150:Up 150-240:Left 200-300:Down 300-380:Right 20-600:Space 40-600:MouseLeft@800,260";
        let world = World::load(&self.draft.root);
        let mut message = user(&format!(
            "{}# Request\n\n{request}\n\n# Design\n\n{design}\n\nThe pictures show the game at its start, after 4 s and after 10 s, played by a robot that presses keys at random.\n",
            situation(&self.draft.game, &world)
        ));
        for tick in [30, 250, 620] {
            let (_, image) = run::look(self.sandbox, &self.draft.root, tick, PLAY, self.stop).map_err(Failure::Other)?;
            if let (Some(png), Some(content)) = (image, message["content"].as_array_mut()) {
                content.push(crate::worker::picture(&png));
            }
        }
        let string = json!({"type": "string"});
        let list = |items: &Value| json!({"type": "array", "items": items});
        let schema = object(json!({
            "title": string, "defects": list(&string), "modules": list(&string), "cards": list(&json!({"type": "string", "enum": cards::names()})),
        }));
        let card = cards::find("arcade").map_or("", |card| card.text);
        let instructions = [include_str!("prompt/reviewer.md"), card].join("\n");
        let (_, value) = self.ask(&[message], &instructions, Effort::Medium, "review", &schema)?;
        (self.note)(json!({"review": value}));
        let defects = strings(&value["defects"]);
        if defects.is_empty() {
            return Ok(None);
        }
        let known = |name: &String| world.module(name).is_some_and(|index| world.modules[index].own);
        let mut modules: Vec<_> = strings(&value["modules"]).into_iter().filter(known).collect();
        if modules.is_empty() {
            modules = world.own().map(|(_, module)| module.name.clone()).collect();
        }
        modules.truncate(6);
        Ok(Some(Task {
            title: text(&value["title"]),
            goal: format!("The game works. Correct what a player noticed:\n- {}", defects.join("\n- ")),
            modules, cards: strings(&value["cards"]), design: design.into(), ..Task::default()
        }))
    }

    /// The worker says that an earlier scenario no longer fits. Gives its new
    /// text, empty to remove it, or why it stands.
    pub fn dispute(&mut self, task: &Task, name: &str, reason: &str) -> Result<Result<String, String>, Failure> {
        let Ok(old) = std::fs::read_to_string(self.draft.root.join("tests").join(format!("{name}.play"))) else {
            return Ok(Err(format!("there is no scenario `{name}`: {}", run::scenarios(&self.draft.root).join(", "))));
        };
        let schema = object(json!({"stands": {"type": "boolean"}, "why": {"type": "string"}, "text": {"type": "string"}}));
        let world = World::load(&self.draft.root);
        let prompt = format!(
            "{}# Design\n\n{}\n\n# Task\n\n{}\n\n# Scenario `{name}`, written for earlier work\n\n{old}\n\nThe worker says: {reason}\n\nDoes the task ask for a change that makes this scenario wrong? If it does, `stands` is false and `text` is the corrected scenario, as demanding as before, or empty when the feature is gone. Never weaken it because the work is hard.\n",
            situation(&self.draft.game, &world), task.design, task.goal,
        );
        let card = cards::find("scenarios").map_or("", |card| card.text);
        let instructions = [include_str!("prompt/language.md"), card].join("\n");
        let (_, value) = self.ask(&[user(&prompt)], &instructions, Effort::Medium, "verdict", &schema)?;
        if value["stands"] != false {
            return Ok(Err(format!("the scenario stands: {}", text(&value["why"]))));
        }
        Ok(Ok(text(&value["text"])))
    }
}
