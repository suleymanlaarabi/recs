//! From a request to requirements and tasks, then the eyes on the result: an art
//! director on the pictures of a step, a player on the finished game. The model proposes; code refuses a plan that does not compile or forgets a wish.
use crate::cards;
use crate::context::{self, cut};
use crate::draft::{Draft, History};
use crate::items::squeeze;
use crate::model::{Answer, Effort, Failure, Model, Request, Usage};
use crate::sandbox::Sandbox;
use crate::tools::{edit, film, run};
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
    /// Its step of a whole game: a name of `STAGES`, `EARLY`, `FINISH`, or nothing.
    pub stage: String,
    /// The art director sent it back: the same conversation goes on.
    pub again: bool,
    /// The input that last played it, for who judges the pictures.
    pub played: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub reply: String,
    pub requirements: Vec<String>,
    pub questions: Vec<(String, String)>,
    pub tasks: Vec<Task>,
}

/// How the design of a whole game starts.
pub const WHOLE: &str = "Promise: ";
const DESIGN: [&str; 8] = [
    "promise",
    "controls",
    "rules",
    "tension",
    "moments",
    "look",
    "signature",
    "interface",
];

/// The steps of a whole game: it is played and repaired before it is dressed.
/// Each has its own conversation, with only the code that it changes, and its
/// own page of what makes it good.
pub const STAGES: [(&str, &str); 5] = [
    ("play", include_str!("prompt/stages/play.md")),
    ("moments", include_str!("prompt/stages/moments.md")),
    ("world", include_str!("prompt/stages/world.md")),
    ("mood", include_str!("prompt/stages/mood.md")),
    ("interface", include_str!("prompt/stages/interface.md")),
];
/// The steps that are judged on their pictures alone.
pub const SEEN: [&str; 3] = ["world", "mood", "interface"];
/// The last step of the rules. The game is played after it, and `EARLY` repairs once.
pub const RULES: &str = "moments";
pub const EARLY: &str = "early";
/// The repairs of what playing the finished game shows, and how often.
pub const FINISH: &str = "finish";
pub const REPAIRS: usize = 2;
/// The lowest mark of the art director that passes.
const PASS: f64 = 7.0;
const MARKS: [&str; 5] = ["composition", "richness", "mood", "clarity", "interface"];
/// Moments that a whole game has at least.
const MOMENTS: usize = 4;

/// What a design of a whole game lacks.
fn poor(design: &Value) -> Vec<String> {
    if text(&design["promise"]).trim().is_empty() {
        return Vec::new();
    }
    let empty = |name: &str| match &design[name] {
        Value::Array(list) => list.is_empty(),
        other => text(other).trim().is_empty(),
    };
    let mut out: Vec<_> = DESIGN
        .iter()
        .filter(|name| empty(name))
        .map(|name| format!("`{name}` of the design is empty"))
        .collect();
    let moments = strings(&design["moments"]).len();
    if (1..MOMENTS).contains(&moments) {
        out.push(format!(
            "the design has {moments} moments, {MOMENTS} at least"
        ));
    }
    out
}

/// The fields of a design, as one text for every task.
fn design(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.into();
    }
    let mut out = Vec::new();
    for name in DESIGN {
        let shown = match &value[name] {
            Value::Array(list) => list
                .iter()
                .map(|line| format!("\n- {}", text(line)))
                .collect(),
            other => text(other),
        };
        if !shown.trim().is_empty() {
            out.push(format!(
                "{}{}: {shown}",
                name[..1].to_uppercase(),
                &name[1..]
            ));
        }
    }
    out.join("\n")
}

/// The design that the game keeps between requests.
pub fn kept(game: &Path) -> String {
    std::fs::read_to_string(game.join("design.md")).unwrap_or_default()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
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
            requirements: value["requirements"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| Some(n.as_u64()? as usize))
                .collect(),
            decision: text(&value["decision"]),
            design: text(&value["design"]),
            stage: text(&value["stage"]),
            again: value["again"] == true,
            played: text(&value["played"]),
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "title": self.title, "goal": self.goal, "modules": self.modules, "new_modules": self.new_modules, "design": self.design,
            "cards": self.cards, "requirements": self.requirements, "decision": self.decision,
            "stage": self.stage, "again": self.again, "played": self.played,
        })
    }

    /// What makes this step of a whole game good.
    pub fn page(&self) -> &'static str {
        STAGES
            .iter()
            .find(|(name, _)| *name == self.stage)
            .map_or("", |(_, page)| page)
    }

    /// Whether the art director looks at the result: once, then the work goes on.
    pub fn seen(&self) -> bool {
        SEEN.contains(&&*self.stage) && !self.again
    }

    /// Every module that the task may write.
    pub fn scope(&self) -> BTreeSet<String> {
        self.modules
            .iter()
            .chain(&self.new_modules)
            .cloned()
            .collect()
    }
}

impl Plan {
    /// A new game, built step by step. Else a change, whose tasks are all known.
    pub fn whole(&self) -> bool {
        self.tasks.iter().any(|task| task.design.starts_with(WHOLE))
    }

    pub fn read(value: &Value) -> Self {
        let questions = value["questions"].as_array().into_iter().flatten();
        let mut plan = Self {
            reply: text(&value["reply"]),
            requirements: strings(&value["requirements"]),
            questions: questions
                .map(|entry| (text(&entry["question"]), text(&entry["default"])))
                .collect(),
            tasks: value["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|task| {
                    let mut task = Task::read(task);
                    if task.design.is_empty() {
                        task.design = design(&value["design"]);
                    }
                    task
                })
                .collect(),
        };
        // Some answers count the requirements from 1.
        let used = || plan.tasks.iter().flat_map(|task| &task.requirements);
        if used().max() == Some(&plan.requirements.len()) && !used().any(|n| *n == 0) {
            plan.tasks
                .iter_mut()
                .flat_map(|task| &mut task.requirements)
                .for_each(|n| *n -= 1);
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
    if out.is_empty() {
        "scenario".into()
    } else {
        out
    }
}

fn object(fields: Value) -> Value {
    let names: Vec<_> = fields
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name.clone())
        .collect();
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
        "takes": list(&object(json!({"idea": string, "odds": {"type": "number"}}))),
        "design": object(json!({
            "promise": string, "controls": string, "rules": list(&string), "tension": string, "moments": list(&string),
            "look": string, "signature": list(&string), "interface": string,
        })),
        "reply": string, "requirements": list(&string),
        "questions": list(&object(json!({"question": string, "default": string}))),
        "tasks": list(&task),
    }))
}

fn instructions() -> String {
    let card = |name| cards::find(name).map_or("", |card| card.text);
    [
        include_str!("prompt/planner.md"),
        include_str!("prompt/architecture.md"),
        card("kit"),
        card("arcade"),
    ]
    .join("\n")
}

pub fn user(text: &str) -> Value {
    json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]})
}

/// Times that the director may play, with a few players each time.
const ROUNDS: usize = 3;
const PLAYERS: usize = 4;
/// Ticks of a run without a player: 45 s.
const IDLE: u64 = 2_800;
/// The longest run whose speed is measured.
const MEASURED: u64 = 1_250;
const UNDRESSED: &str = "# Not made yet\n\nThe place, the light, the sounds and the interface come in the next steps, and simple shapes stand for the objects: say nothing of them. Judge the rules, the balance and the moments only.\n\n";
/// Ticks that the art director sees: 20 s.
const SHOWN: u64 = 1_250;

fn broken(why: String) -> Failure {
    Failure::halt(&why).unwrap_or(Failure::Other(why))
}

/// Which of the four takes becomes the game. Left to itself, a model always
/// develops the first, which is what everyone would make: it is never drawn.
fn draw() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.subsec_micros())
        % 3
        + 2
}

/// What every planning call shares.
pub struct Planner<'a> {
    pub model: &'a mut dyn Model,
    pub sandbox: &'a Sandbox,
    pub draft: &'a Draft,
    pub stop: &'a AtomicBool,
    pub usage: &'a mut Usage,
    /// Costs and refusals, for the journal only.
    pub note: Box<dyn FnMut(Value) + 'a>,
}

/// The state of the game for the planner.
pub fn situation(game: &Path, world: &World) -> String {
    let history = History::open(game);
    let mut out = format!(
        "# The game\n\n{}\n",
        context::map(world, &BTreeSet::new(), context::MAP)
    );
    let design = kept(game);
    if !design.is_empty() {
        out += &format!(
            "# Design that the game follows\n\n{}\n\n",
            cut(&design, 8_000)
        );
    }
    let decisions = std::fs::read_to_string(game.join("decisions.md")).unwrap_or_default();
    let recent: Vec<_> = decisions.lines().rev().take(12).collect();
    if !recent.is_empty() {
        out += &format!("# Decisions, the latest first\n\n{}\n\n", recent.join("\n"));
    }
    let last: Vec<_> = history
        .entries
        .iter()
        .rev()
        .filter(|entry| entry.kind == "task")
        .take(3)
        .collect();
    if !last.is_empty() {
        out += "# Latest accepted work\n\n";
        for entry in last {
            out += &format!(
                "- asked: {}; done: {}\n",
                cut(&squeeze(&entry.request), 200),
                cut(&squeeze(&entry.summary), 200)
            );
        }
        out.push('\n');
    }
    let scenarios = run::scenarios(game);
    if !scenarios.is_empty() {
        out += &format!(
            "# Existing scenarios\n\n{}\n\n",
            cut(&scenarios.join(", "), 900)
        );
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
    for entry in std::fs::read_dir(game.join("assets"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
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
    fn ask(
        &mut self,
        input: &[Value],
        instructions: &str,
        effort: Effort,
        name: &str,
        schema: &Value,
    ) -> Result<(Answer, Value), Failure> {
        let request = Request {
            instructions,
            input,
            tools: &[],
            effort,
            schema: Some((name, schema)),
        };
        self.send(&request)
    }

    fn send(&mut self, request: &Request) -> Result<(Answer, Value), Failure> {
        let start = std::time::Instant::now();
        let answer = self.model.respond(request, self.stop)?;
        *self.usage += answer.usage;
        let used = answer.usage;
        (self.note)(
            json!({"turn": {"seconds": start.elapsed().as_secs_f32(), "input": used.input, "cached": used.cached, "output": used.output}}),
        );
        let text = answer.text();
        // Without strict schemas, the JSON can sit in a code block.
        let start = text.find('{').unwrap_or(0);
        let end = text.rfind('}').map_or(text.len(), |end| end + 1);
        let value = text
            .get(start..end)
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or(Value::Null);
        Ok((answer, value))
    }

    /// A plan that passes every check, or why there is none.
    pub fn plan(
        &mut self,
        request: &str,
        extra: &str,
        images: &[Vec<u8>],
    ) -> Result<Result<Plan, String>, Failure> {
        let world = World::load(&self.draft.root);
        let names: Vec<_> = self.cards(&(request.to_owned() + extra));
        let first = format!(
            "{}{extra}# Request\n\n{request}\n\n(Cards that seem close: {}. If this is a new or whole game, Forge draws take {}.)\n",
            situation(&self.draft.game, &world),
            names.join(", "),
            draw()
        );
        let mut message = user(&first);
        if let Some(content) = message["content"].as_array_mut() {
            content.extend(images.iter().map(|png| crate::worker::picture(png)));
        }
        let mut input = vec![message];
        let (instructions, schema) = (instructions(), schema());
        let mut last = String::new();
        for _ in 0..4 {
            let (answer, value) =
                self.ask(&input, &instructions, Effort::Medium, "plan", &schema)?;
            if value.is_null() {
                last = "the answer is not the JSON of the schema".into();
            } else {
                let mut plan = Plan::read(&value);
                if plan.whole() {
                    let all: Vec<_> = (0..plan.requirements.len()).collect();
                    for (task, (stage, _)) in plan.tasks.iter_mut().zip(STAGES) {
                        task.stage = stage.into();
                        // Only rules are proved by a scenario.
                        task.requirements = if stage == "play" {
                            all.clone()
                        } else {
                            Vec::new()
                        };
                    }
                }
                if value["kind"] == "answer" && plan.tasks.is_empty() {
                    return Ok(Ok(Plan {
                        requirements: Vec::new(),
                        ..plan
                    }));
                }
                match self.verify(&plan, &value["design"]) {
                    Ok(()) => return Ok(Ok(plan)),
                    Err(why) => last = why,
                }
            }
            (self.note)(json!({"refused": last, "plan": value}));
            input.extend(answer.items);
            input.push(user(&format!(
                "Forge refuses this plan. Send the whole corrected plan.\n{last}"
            )));
        }
        Ok(Err(last))
    }

    fn cards(&self, text: &str) -> Vec<&'static str> {
        cards::choose(&text.to_lowercase())
            .into_iter()
            .take(8)
            .map(|card| card.name)
            .collect()
    }

    /// Everything that code can check before the work.
    fn verify(&self, plan: &Plan, design: &Value) -> Result<(), String> {
        let mut wrong = poor(design);
        if plan.requirements.is_empty() || plan.tasks.is_empty() {
            return Err("work needs at least one requirement and one task".into());
        }
        if plan.whole() && plan.tasks.len() != STAGES.len() {
            wrong.push(format!(
                "a whole game has {} tasks in this order: {}",
                STAGES.len(),
                STAGES.map(|(name, _)| name).join(", ")
            ));
        }
        let world = World::load(&self.draft.root);
        let mut known: BTreeSet<String> =
            world.own().map(|(_, module)| module.name.clone()).collect();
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
                    wrong.push(format!(
                        "task {index}: there is no module `{name}`, add it to new_modules"
                    ));
                }
            }
            known.extend(task.new_modules.iter().cloned());
            if task.scope().len() > 6 {
                wrong.push(format!(
                    "task {index} changes {} modules, six at most: split it",
                    task.scope().len()
                ));
            }
            if let Some(bad) = task
                .requirements
                .iter()
                .find(|n| **n >= plan.requirements.len())
            {
                wrong.push(format!(
                    "task {index}: requirement {bad} does not exist, they start at 0"
                ));
            }
        }
        for (index, sentence) in plan.requirements.iter().enumerate() {
            if !plan
                .tasks
                .iter()
                .any(|task| task.requirements.contains(&index))
            {
                wrong.push(format!("no task covers requirement {index}: {sentence}"));
            }
        }
        if !wrong.is_empty() {
            return Err(wrong.join("\n"));
        }
        Ok(())
    }

    /// Play the game after these steps and say what to repair, with what is still
    /// weak in words for the user. None when the game is good. `early` judges the
    /// rules alone, before the place, the light and the interface are made.
    pub fn direct(
        &mut self,
        request: &str,
        tasks: &[Task],
        early: bool,
    ) -> Result<Option<(Task, String)>, Failure> {
        let world = World::load(&self.draft.root);
        let design = &tasks[0].design;
        let done: Vec<_> = tasks
            .iter()
            .enumerate()
            .map(|(n, task)| format!("{}. {}\n{}", n + 1, task.title, cut(&task.goal, 700)))
            .collect();
        let mut message = user(&format!(
            "{}# Request\n\n{request}\n\n# Steps done\n\n{}\n\n{}# Numbers of the game\n\n{}\n# Run without touching the controls\n\n",
            situation(&self.draft.game, &world),
            done.join("\n"),
            if early { UNDRESSED } else { "" },
            film::numbers(&world)
        ));
        let show = |start: film::Start, ticks: u64, pictures: usize| {
            film::film(
                self.sandbox,
                &self.draft.root,
                &world,
                start,
                ticks,
                film::Size {
                    pictures,
                    width: film::SMALL,
                },
                self.stop,
            )
        };
        let idle = show(film::Start::default(), IDLE, film::FEW).map_err(broken)?;
        message["content"]
            .as_array_mut()
            .unwrap()
            .extend(idle.content());
        let string = json!({"type": "string"});
        let list = |items: &Value| json!({"type": "array", "items": items});
        let schema = object(json!({
            "good": {"type": "boolean"}, "title": string, "repairs": list(&string), "note": string,
            "unseen": list(&json!({"type": "string", "description": "a moment of the design that no run has shown yet"})),
            "modules": list(&string), "cards": list(&json!({"type": "string", "enum": cards::names()})),
        }));
        let run = object(json!({
            "player": {"type": "string", "description": "who plays, in three words"},
            "given": {"type": "string", "description": "empty to play from the start. Else statements that prepare a later moment, one per line, with the variables of the game: clock = 180"},
            "busiest": {"type": "boolean", "description": "true for the one run where the most things happen at once: its speed is measured"},
            "input": {"type": "string", "description": "every step of the run: 5-60:Right 40:Space 50:MouseLeft@640,300 80-120:Move@700,200"},
            "ticks": {"type": "integer", "description": "length of the run in ticks of 16 ms, at most 5600"},
        }));
        let play = [json!({
            "type": "function", "name": "play", "description": "Play runs of the game, one per player, and see them. They run together: send every player at once",
            "parameters": object(json!({"runs": list(&run)})),
        })];
        let instructions = include_str!("prompt/director.md");
        let mut input = vec![message];
        let mut rounds = 0;
        let value = loop {
            let tools: &[Value] = if rounds < ROUNDS { &play } else { &[] };
            let request = Request {
                instructions,
                input: &input,
                tools,
                effort: Effort::Medium,
                schema: Some(("director", &schema)),
            };
            let (answer, value) = self.send(&request)?;
            let calls = answer.calls();
            if calls.is_empty() {
                let unseen = strings(&value["unseen"]);
                if unseen.is_empty() || rounds >= ROUNDS {
                    break value;
                }
                // A game is not judged on its first minute.
                input.extend(answer.items);
                input.push(user(&format!("No run has shown these moments: play them now, each from just before it with `given`, then judge again.\n- {}", unseen.join("\n- "))));
                rounds += 1;
                continue;
            }
            input.extend(answer.items);
            rounds += 1;
            for call in calls {
                let output = match call.arguments {
                    _ if rounds > ROUNDS => json!("no run is left: give your judgement"),
                    Err(why) => json!(why),
                    Ok(arguments) => {
                        let runs: Vec<_> = arguments["runs"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .take(PLAYERS)
                            .collect();
                        let trace = crate::trace::current();
                        fn start(run: &Value) -> film::Start<'_> {
                            film::Start {
                                given: run["given"].as_str().unwrap_or(""),
                                input: run["input"].as_str().unwrap_or(""),
                            }
                        }
                        let films: Vec<_> = std::thread::scope(|scope| {
                            let threads: Vec<_> = runs
                                .iter()
                                .map(|run| {
                                    scope.spawn(|| {
                                        crate::trace::follow(trace.clone());
                                        show(
                                            start(run),
                                            run["ticks"].as_u64().unwrap_or(IDLE),
                                            film::SOME,
                                        )
                                    })
                                })
                                .collect();
                            threads
                                .into_iter()
                                .map(|thread| thread.join().unwrap())
                                .collect()
                        });
                        let mut content = Vec::new();
                        for (run, film) in runs.iter().zip(films) {
                            content.push(json!({"type": "input_text", "text": format!("# Player: {}", text(&run["player"]))}));
                            match film {
                                Ok(film) => content.extend(film.content()),
                                Err(why) => {
                                    if let Some(failure) = Failure::halt(&why) {
                                        return Err(failure);
                                    }
                                    content.push(json!({"type": "input_text", "text": why}));
                                    continue;
                                }
                            }
                            if run["busiest"] == true {
                                let ticks =
                                    run["ticks"].as_u64().unwrap_or(IDLE).clamp(60, MEASURED);
                                let head = film::head(film::Start {
                                    input: "",
                                    ..start(run)
                                });
                                let speed = run::speed(
                                    self.sandbox,
                                    &self.draft.root,
                                    Some(&head),
                                    start(run).input,
                                    ticks,
                                    self.stop,
                                );
                                if let Some(failure) =
                                    speed.as_ref().err().and_then(|why| Failure::halt(why))
                                {
                                    return Err(failure);
                                }
                                let text = speed.map_or_else(
                                    |why| why,
                                    |(total, systems)| {
                                        let heavy: Vec<_> = systems
                                            .iter()
                                            .map(|(name, time)| format!("{name} {time:.0} us"))
                                            .collect();
                                        format!(
                                            "the systems take {:.2} ms per tick, the heaviest: {}",
                                            total / 1000.0,
                                            heavy.join(", ")
                                        )
                                    },
                                );
                                content.push(json!({"type": "input_text", "text": text}));
                            }
                        }
                        if content.is_empty() {
                            json!("send at least one run")
                        } else {
                            json!(content)
                        }
                    }
                };
                input.push(
                    json!({"type": "function_call_output", "call_id": call.id, "output": output}),
                );
            }
        };
        (self.note)(json!({"director": value}));
        let repairs = strings(&value["repairs"]);
        if value["good"] == true || repairs.is_empty() {
            return Ok(None);
        }
        let goal = format!(
            "Someone played the game. Repair what they met, the worst first, and add nothing else:\n- {}\n",
            repairs.join("\n- ")
        );
        // Words of the design are not names of modules.
        let named: Vec<_> = strings(&value["modules"])
            .into_iter()
            .filter(|name| edit::identifier(name))
            .take(6)
            .collect();
        let (mut modules, new_modules): (Vec<_>, Vec<_>) = named
            .into_iter()
            .partition(|name| world.module(name).is_some());
        if modules.is_empty() {
            modules = world
                .own()
                .map(|(_, module)| module.name.clone())
                .take(6)
                .collect();
        }
        let task = Task {
            title: text(&value["title"]),
            goal,
            modules,
            new_modules,
            cards: strings(&value["cards"]),
            design: design.clone(),
            stage: if early { EARLY } else { FINISH }.into(),
            ..Task::default()
        };
        Ok(Some((task, text(&value["note"]))))
    }

    /// Look at the pictures of a step, large, without its code. A weak step
    /// goes back once to who made it, with what to change.
    pub fn criticize(&mut self, request: &str, task: &Task) -> Result<Option<Task>, Failure> {
        let world = World::load(&self.draft.root);
        let size = film::Size {
            pictures: film::FEW,
            width: film::LARGE,
        };
        let shot = film::film(
            self.sandbox,
            &self.draft.root,
            &world,
            film::Start {
                input: &task.played,
                ..film::Start::default()
            },
            SHOWN,
            size,
            self.stop,
        );
        let film = match shot {
            Ok(film) => film,
            // The gate already accepted the game: a picture less stops nothing.
            Err(why) => return Failure::halt(&why).map_or(Ok(None), Err),
        };
        let parts: Vec<_> = task
            .design
            .lines()
            .skip_while(|line| !line.starts_with("Look: "))
            .collect();
        let mut message = user(&format!(
            "# Request\n\n{request}\n\n# Intention\n\n{}\n\n# This step: {}\n\n{}\n\n# Pictures\n\n{}",
            parts.join("\n"),
            task.stage,
            task.goal,
            film.signs
        ));
        message["content"].as_array_mut().unwrap().extend(
            film.pictures
                .iter()
                .map(|(_, png)| crate::worker::picture(png)),
        );
        let string = json!({"type": "string"});
        let mut fields = json!({"title": string, "faults": {"type": "array", "items": string}});
        for mark in MARKS {
            fields[mark] = json!({"type": "number"});
        }
        let (_, value) = self.ask(
            &[message],
            include_str!("prompt/critic.md"),
            Effort::Medium,
            "critic",
            &object(fields),
        )?;
        (self.note)(json!({"critic": value, "stage": task.stage}));
        let faults = strings(&value["faults"]);
        let weak: Vec<_> = MARKS
            .iter()
            .filter_map(|mark| Some((mark, value[mark].as_f64()?)))
            .filter(|(_, mark)| *mark < PASS)
            .map(|(name, mark)| format!("{name} {mark}/10"))
            .collect();
        if weak.is_empty() || faults.is_empty() {
            return Ok(None);
        }
        let goal = format!(
            "An art director who saw only the pictures sends this step back: {}. Redo what they name, boldly: a small correction is not seen.\n- {}\n",
            weak.join(", "),
            faults.join("\n- ")
        );
        let title = Some(text(&value["title"]))
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| task.title.clone());
        Ok(Some(Task {
            title,
            goal,
            again: true,
            new_modules: Vec::new(),
            modules: task.scope().into_iter().collect(),
            requirements: Vec::new(),
            decision: String::new(),
            ..task.clone()
        }))
    }
}
