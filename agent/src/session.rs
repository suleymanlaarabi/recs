//! A conversation about one game. The app, the terminal and the tests send
//! the same commands and receive the same events.
use crate::draft::{self, Draft, Merge, Note};
use crate::gate::{Gate, Verdict};
use crate::model::{Choice, Ear, Effort, Failure, Live, Model, Usage};
use crate::plan::{FINISH, Plan, Planner, REPAIRS, RULES, SEEN, Task};
use crate::rules;
use crate::sandbox::Sandbox;
use crate::trace;
use crate::worker::{Attempt, End, Referee, Sight, Talk};
use crate::world::World;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

const ATTEMPTS: usize = 3;
/// From this many tasks, the user reads the plan first.
const LONG: usize = 5;

/// An object that the user clicked in the running game.
#[derive(Clone, Default)]
pub struct Attachment {
    /// The declaration that created it, its components and their values.
    pub text: String,
    /// A PNG of the game at that moment.
    pub image: Option<Vec<u8>>,
}

impl std::fmt::Debug for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

#[derive(Clone, Debug)]
pub enum Command {
    /// A request, with the attached objects.
    Request(String, Vec<Attachment>),
    Answers(Vec<String>),
    /// The plan, as the user changed it.
    Approve(Box<Plan>),
    /// Leave out a task that did not start.
    Skip(usize),
    /// The judgement of the user on an image.
    Decide(bool),
    /// The model and the effort of the next requests.
    Choose(Choice),
    Resume,
    /// Forget the interrupted work.
    Discard,
    Undo,
    Redo,
    /// Return to the state before a task.
    Before(usize),
}

#[derive(Clone, Debug)]
pub enum Event {
    /// What Forge is doing, for a status line.
    Status(String),
    Reply(String),
    Questions(Vec<(String, String)>),
    Plan {
        plan: Plan,
        waiting: bool,
    },
    Task {
        index: usize,
        attempt: usize,
    },
    /// A tool of the agent, with its subject.
    Tool {
        name: String,
        subject: String,
    },
    /// What the last tool gave.
    Sight(Sight),
    /// The model answers now. Never in the journal.
    Live(Live),
    Usage(Usage),
    /// Tokens of the conversation that writes the code.
    Context(u64),
    Accepted {
        id: usize,
        index: usize,
        summary: String,
        images: Vec<Vec<u8>>,
        warnings: Vec<String>,
    },
    /// The task stopped for good. The draft stays.
    Failed {
        works: Vec<String>,
        fails: Vec<String>,
        proposals: Vec<String>,
    },
    Paused(Failure),
    /// Work from an earlier session can continue.
    Interrupted(String),
    Look {
        sentence: String,
        image: Vec<u8>,
    },
    /// The game changed without a task.
    Moved(String),
    Error(String),
    /// Nothing runs any more.
    Idle,
}

impl Event {
    pub fn json(&self) -> Value {
        match self {
            Self::Status(text) => json!({"event": "status", "text": text}),
            Self::Reply(text) => json!({"event": "reply", "text": text}),
            Self::Questions(list) => {
                json!({"event": "questions", "questions": list.iter().map(|(q, d)| json!({"question": q, "default": d})).collect::<Vec<_>>()})
            }
            Self::Plan { plan, waiting } => {
                json!({"event": "plan", "plan": plan.json(), "waiting": waiting})
            }
            Self::Task { index, attempt } => {
                json!({"event": "task", "index": index, "attempt": attempt})
            }
            Self::Tool { name, subject } => {
                json!({"event": "tool", "name": name, "subject": subject})
            }
            Self::Sight(sight) => {
                json!({"event": "sight", "ok": sight.fault.is_none(), "text": sight.text})
            }
            Self::Live(Live::Thought(text)) => json!({"event": "thought", "text": text}),
            Self::Live(Live::Text(text)) => json!({"event": "text", "text": text}),
            Self::Live(Live::Wait(delay)) => json!({"event": "wait", "seconds": delay.as_secs()}),
            Self::Live(Live::Cost(usage)) => {
                json!({"event": "cost", "input": usage.input, "cached": usage.cached, "output": usage.output})
            }
            Self::Live(Live::Quota(quotas)) => {
                json!({"event": "quota", "plan": quotas.iter().map(|quota| json!({"used": quota.used, "minutes": quota.minutes})).collect::<Vec<_>>()})
            }
            Self::Context(tokens) => json!({"event": "context", "tokens": tokens}),
            Self::Usage(usage) => {
                json!({"event": "usage", "input": usage.input, "cached": usage.cached, "output": usage.output})
            }
            Self::Accepted {
                id,
                index,
                summary,
                warnings,
                ..
            } => {
                json!({"event": "accepted", "id": id, "index": index, "summary": summary, "warnings": warnings})
            }
            Self::Failed {
                works,
                fails,
                proposals,
            } => json!({"event": "failed", "works": works, "fails": fails, "proposals": proposals}),
            Self::Paused(failure) => json!({"event": "paused", "why": failure.to_string()}),
            Self::Interrupted(request) => json!({"event": "interrupted", "request": request}),
            Self::Look { sentence, .. } => json!({"event": "look", "sentence": sentence}),
            Self::Moved(what) => json!({"event": "moved", "what": what}),
            Self::Error(why) => json!({"event": "error", "why": why}),
            Self::Idle => json!({"event": "idle"}),
        }
    }
}

/// Opens the model when the first request needs it, until the flag asks to stop. The ear hears its answers.
pub type Connect = Box<dyn FnMut(&AtomicBool, Ear) -> Result<Box<dyn Model>, Failure> + Send>;

pub struct Session {
    commands: Sender<Command>,
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Session {
    /// `alone`: nobody can answer, so defaults decide.
    pub fn open(
        game: &Path,
        connect: Connect,
        alone: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let game = game
            .canonicalize()
            .map_err(|e| format!("{}: {e}", game.display()))?;
        if !game.join(crate::world::ENTRY).is_file() {
            return Err(format!("{} has no main.ecs", game.display()));
        }
        let _ = crate::game::supply(&game);
        draft::prepare(&game).map_err(|e| format!("cannot open the game: {e}"))?;
        draft::change(&game, |history| history.keep_current(""))
            .map_err(|e| format!("cannot open the history: {e}"))?;
        let sandbox = Sandbox::new()?;
        let (commands, inbox) = channel();
        let (outbox, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let mut desk = Desk {
            game,
            connect,
            alone,
            sandbox,
            inbox,
            queue: VecDeque::new(),
            stop: stop.clone(),
            model: None,
            choice: Choice::default(),
            out: Out {
                outbox,
                wake: Arc::new(wake),
                journal: None,
                talk: VecDeque::new(),
            },
            usage: Usage::default(),
            skipped: BTreeSet::new(),
        };
        std::thread::spawn(move || desk.serve());
        Ok(Self {
            commands,
            events,
            stop,
        })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// End the current action. The work stays and can resume.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Out {
    outbox: Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
    journal: Option<std::fs::File>,
    /// The latest exchanges, so that "do that" means something to the planner.
    talk: VecDeque<String>,
}

/// One line of the journal, with the time in milliseconds.
fn log(mut file: &std::fs::File, line: &Value) {
    let mut line = line.clone();
    line["at"] = json!(
        std::time::UNIX_EPOCH
            .elapsed()
            .map_or(0, |now| now.as_millis() as u64)
    );
    let _ = file.write_all(format!("{line}\n").as_bytes());
}

impl Out {
    fn event(&mut self, event: Event) {
        self.write(&event.json());
        let _ = self.outbox.send(event);
        (self.wake)();
    }

    /// For who speaks to the interface only, from inside another call.
    fn voice(&self) -> Arc<dyn Fn(Event) + Send + Sync> {
        let (outbox, wake) = (self.outbox.clone(), self.wake.clone());
        Arc::new(move |event| {
            let _ = outbox.send(event);
            wake();
        })
    }

    /// The journal is on the disk before the action.
    fn write(&mut self, line: &Value) {
        self.remember(line);
        if let Some(file) = &mut self.journal {
            log(file, line);
        }
    }
}

impl Out {
    fn remember(&mut self, line: &Value) {
        let (who, text) = match line["event"].as_str() {
            None => ("User", &line["request"]),
            Some("reply") => ("Forge", &line["text"]),
            Some("plan") if line["waiting"] == false => ("Forge", &line["plan"]["reply"]),
            Some("accepted") => ("Forge, work done", &line["summary"]),
            _ => return,
        };
        let Some(text) = text.as_str().filter(|text| !text.trim().is_empty()) else {
            return;
        };
        self.talk.push_back(format!(
            "{who}: {}",
            crate::context::cut(&crate::items::squeeze(text), 600)
        ));
        if self.talk.len() > 10 {
            self.talk.pop_front();
        }
    }
}

struct Desk {
    game: PathBuf,
    connect: Connect,
    alone: bool,
    sandbox: Sandbox,
    inbox: Receiver<Command>,
    /// Commands that arrived during other work.
    queue: VecDeque<Command>,
    stop: Arc<AtomicBool>,
    model: Option<Box<dyn Model>>,
    choice: Choice,
    out: Out,
    usage: Usage,
    skipped: BTreeSet<usize>,
}

/// The gate and the planner, for one task.
struct Judge<'a> {
    sandbox: &'a Sandbox,
    draft: &'a mut Draft,
    allowed: &'a BTreeSet<String>,
    stop: &'a AtomicBool,
    usage: Usage,
    images: HashMap<String, usize>,
    idle: bool,
    out: &'a mut Out,
    inbox: &'a Receiver<Command>,
    queue: &'a mut VecDeque<Command>,
    alone: bool,
    /// The user changed the same declarations.
    conflict: Option<Vec<String>>,
}

impl Referee for Judge<'_> {
    fn finish(&mut self, model: &mut dyn Model, task: &Task) -> Verdict {
        self.out.event(Event::Status("checking".into()));
        loop {
            let (out, inbox, queue, alone) =
                (&mut *self.out, self.inbox, &mut *self.queue, self.alone);
            let mut gate = Gate {
                sandbox: self.sandbox,
                draft: self.draft,
                task,
                allowed: self.allowed,
                stop: self.stop,
                usage: &mut self.usage,
                images: &mut self.images,
                idle: &mut self.idle,
                ask: &mut |sentence, png| {
                    if alone {
                        return false;
                    }
                    out.event(Event::Look {
                        sentence: sentence.into(),
                        image: png.into(),
                    });
                    while let Ok(command) = inbox.recv() {
                        match command {
                            Command::Decide(yes) => return yes,
                            other => queue.push_back(other),
                        }
                    }
                    false
                },
            };
            let verdict = trace::span("gate", || gate.judge(model));
            if !matches!(verdict, Verdict::Accepted { .. }) {
                return verdict;
            }
            // What the user changed meanwhile is checked with the work.
            match self.draft.merge() {
                Ok(Merge::Clean) => return verdict,
                Ok(Merge::Merged) => {}
                Ok(Merge::Conflict(list)) => {
                    let why = format!("the user changed {} during the task", list.join(", "));
                    self.conflict = Some(list);
                    return Verdict::Stop(Failure::Other(why));
                }
                Err(e) => {
                    return Verdict::Stop(Failure::Other(format!("cannot read the game: {e}")));
                }
            }
        }
    }
}

/// Work that a pause or a crash interrupted.
struct Work {
    request: String,
    plan: Plan,
    index: usize,
    split: bool,
}

enum Outcome {
    Done,
    Failed(String),
    Stop(Failure),
}

impl Desk {
    fn serve(&mut self) {
        let path = self.game.join(".forge/session.jsonl");
        for line in std::fs::read_to_string(&path).unwrap_or_default().lines() {
            self.out
                .remember(&serde_json::from_str(line).unwrap_or_default());
        }
        self.out.journal = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok();
        if let Some(work) = self.saved() {
            self.out.event(Event::Interrupted(work.request));
        }
        self.out.event(Event::Idle);
        while let Some(command) = self.queue.pop_front().or_else(|| self.inbox.recv().ok()) {
            self.stop.store(false, Ordering::Relaxed);
            self.out.write(&match &command {
                Command::Request(text, _) => json!({"request": text}),
                other => json!({"command": format!("{other:?}")}),
            });
            let traced = match &command {
                Command::Request(text, _) => Some(text.clone()),
                Command::Resume => self
                    .saved()
                    .map(|work| format!("{}{}", trace::RESUMED, work.request)),
                _ => None,
            };
            if let Some(request) = &traced {
                trace::begin(&self.game, request);
            }
            let result = match command {
                Command::Request(text, attached) => self.request(&text, &attached),
                Command::Resume => self.resume(),
                Command::Discard => self.discard(),
                Command::Undo | Command::Redo | Command::Before(_) => self.travel(&command),
                Command::Choose(choice) => {
                    self.choice = choice;
                    continue;
                }
                // Answers to a question that is over.
                Command::Answers(_)
                | Command::Approve(_)
                | Command::Decide(_)
                | Command::Skip(_) => continue,
            };
            if traced.is_some() {
                trace::end(
                    &result
                        .as_ref()
                        .err()
                        .map_or("done".into(), Failure::to_string),
                );
            }
            match result {
                Ok(()) => {}
                Err(failure) => {
                    // The next request connects again, after a new sign-in.
                    if matches!(failure, Failure::SignIn | Failure::Codex) {
                        self.model = None;
                    }
                    self.out.event(Event::Paused(failure));
                }
            }
            let usage = self.usage;
            self.out.event(Event::Usage(usage));
            self.out.event(Event::Idle);
        }
    }

    fn file(&self) -> PathBuf {
        self.game.join(".forge/work.json")
    }

    fn save(&self, work: &Work) {
        let state = json!({"request": work.request, "plan": work.plan.json(), "index": work.index, "split": work.split});
        let _ = draft::write(&self.file(), state.to_string().as_bytes());
    }

    fn saved(&self) -> Option<Work> {
        let state: Value = serde_json::from_slice(&std::fs::read(self.file()).ok()?).ok()?;
        Some(Work {
            request: state["request"].as_str()?.into(),
            plan: Plan::read(&state["plan"]),
            index: state["index"].as_u64()? as usize,
            split: state["split"] == true,
        })
    }

    fn discard(&mut self) -> Result<(), Failure> {
        let _ = std::fs::remove_file(self.file());
        if let Ok(Some(draft)) = Draft::resume(&self.game) {
            let _ = draft.close();
        }
        Ok(())
    }

    fn travel(&mut self, command: &Command) -> Result<(), Failure> {
        let result = draft::change(&self.game, |history| match command {
            Command::Undo => history.step(false),
            Command::Redo => history.step(true),
            Command::Before(id) => history.before(*id),
            _ => Ok(None),
        });
        match result {
            Ok(Some(entry)) => self.out.event(Event::Moved(entry.summary)),
            Ok(None) => self
                .out
                .event(Event::Error("there is nothing to undo or redo".into())),
            Err(e) => self
                .out
                .event(Event::Error(format!("cannot change the game: {e}"))),
        }
        Ok(())
    }

    fn wait<T>(&mut self, take: impl Fn(Command) -> Result<T, Command>) -> Result<T, Failure> {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            match self
                .inbox
                .recv_timeout(std::time::Duration::from_millis(50))
            {
                Ok(command) => match take(command) {
                    Ok(value) => return Ok(value),
                    Err(other) => self.queue.push_back(other),
                },
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(Failure::Cancelled),
            }
        }
    }

    fn connect(&mut self) -> Result<Box<dyn Model>, Failure> {
        let mut model = match self.model.take().filter(|model| !model.stale()) {
            Some(model) => model,
            None => {
                let voice = self.out.voice();
                let model = trace::span("connect", || {
                    (self.connect)(&self.stop, Arc::new(move |live| voice(Event::Live(live))))
                })?;
                Box::new(trace::Recorded(model))
            }
        };
        model.choose(&self.choice)?;
        Ok(model)
    }

    fn planner<'a>(&'a mut self, model: &'a mut dyn Model, draft: &'a Draft) -> Planner<'a> {
        let out = &mut self.out;
        Planner {
            model,
            sandbox: &self.sandbox,
            draft,
            stop: &self.stop,
            usage: &mut self.usage,
            note: Box::new(|line| out.write(&line)),
        }
    }

    fn plan(
        &mut self,
        model: &mut dyn Model,
        draft: &Draft,
        request: &str,
        extra: &str,
        images: &[Vec<u8>],
    ) -> Result<Plan, Failure> {
        self.out.event(Event::Status("planning".into()));
        let talk: Vec<_> = self
            .out
            .talk
            .iter()
            .map(|line| format!("{line}\n"))
            .collect();
        let extra = &format!(
            "# Conversation, the latest last\n\n{}\n{extra}",
            talk.concat()
        );
        self.planner(model, draft)
            .plan(request, extra, images)?
            .map_err(|why| {
                Failure::Other(format!(
                    "no valid plan was found for this request. The last problem: {why}"
                ))
            })
    }

    fn request(&mut self, text: &str, attached: &[Attachment]) -> Result<(), Failure> {
        self.discard()?;
        self.skipped.clear();
        let mut model = self.connect()?;
        let result = self.plan_and_work(&mut *model, text, attached);
        self.model = Some(model);
        result
    }

    fn plan_and_work(
        &mut self,
        model: &mut dyn Model,
        text: &str,
        attached: &[Attachment],
    ) -> Result<(), Failure> {
        let draft = self.start()?;
        let mut extra = String::new();
        if !attached.is_empty() {
            extra += &format!(
                "# Objects that the user clicked\n\n{}\n\n",
                attached
                    .iter()
                    .map(|object| &*object.text)
                    .collect::<Vec<_>>()
                    .join("\n\n")
            );
        }
        let images: Vec<_> = attached
            .iter()
            .filter_map(|object| object.image.clone())
            .take(2)
            .collect();
        let mut plan = self.plan(model, &draft, text, &extra, &images)?;
        if plan.tasks.is_empty() {
            self.out.event(Event::Reply(plan.reply));
            return self.discard();
        }
        if !plan.questions.is_empty() && !self.alone {
            let questions = std::mem::take(&mut plan.questions);
            self.out.event(Event::Questions(questions.clone()));
            let answers = self.wait(|command| match command {
                Command::Answers(answers) => Ok(answers),
                other => Err(other),
            })?;
            let pairs = questions.iter().enumerate();
            let mut same = true;
            let mut lines = String::new();
            for (index, (question, default)) in pairs {
                let answer = answers
                    .get(index)
                    .filter(|answer| !answer.trim().is_empty())
                    .unwrap_or(default);
                same &= answer == default;
                lines += &format!("- {question} {answer}\n");
            }
            // The plan already follows the defaults.
            if !same {
                extra += &format!("# Answers of the user, ask nothing more\n\n{lines}\n");
                plan = self.plan(model, &draft, text, &extra, &images)?;
            }
        }
        plan.questions.clear();
        let long = plan.tasks.len() >= LONG && !plan.whole() && !self.alone;
        self.out.event(Event::Plan {
            plan: plan.clone(),
            waiting: long,
        });
        if long {
            plan = *self.wait(|command| match command {
                Command::Approve(plan) => Ok(plan),
                other => Err(other),
            })?;
            self.out.event(Event::Plan {
                plan: plan.clone(),
                waiting: false,
            });
        }
        self.work(
            model,
            Work {
                request: text.into(),
                plan,
                index: 0,
                split: false,
            },
            None,
        )
    }

    fn start(&self) -> Result<Draft, Failure> {
        Draft::start(&self.game)
            .map_err(|e| Failure::Other(format!("cannot prepare the work: {e}")))
    }

    fn resume(&mut self) -> Result<(), Failure> {
        let Some(work) = self.saved() else {
            self.out
                .event(Event::Error("there is nothing to resume".into()));
            return Ok(());
        };
        let draft = Draft::resume(&self.game).ok().flatten();
        self.out.event(Event::Plan {
            plan: work.plan.clone(),
            waiting: false,
        });
        let mut model = self.connect()?;
        let result = self.work(&mut *model, work, draft);
        self.model = Some(model);
        result
    }

    fn work(
        &mut self,
        model: &mut dyn Model,
        mut work: Work,
        mut resumed: Option<Draft>,
    ) -> Result<(), Failure> {
        let mut talk = None;
        loop {
            if work.index == work.plan.tasks.len() {
                if !work.plan.whole() {
                    break;
                }
                // The finished game is played, repaired, and played again.
                self.out.event(Event::Status("reviewing".into()));
                let draft = self.start()?;
                let found =
                    self.planner(model, &draft)
                        .direct(&work.request, &work.plan.tasks, false)?;
                let _ = draft.close();
                let Some((task, note)) = found else { break };
                if work
                    .plan
                    .tasks
                    .iter()
                    .filter(|task| task.stage == FINISH)
                    .count()
                    >= REPAIRS
                {
                    // The user knows what the last look found.
                    if !note.trim().is_empty() {
                        self.out.event(Event::Reply(note));
                    }
                    break;
                }
                work.plan.tasks.push(task);
                self.out.event(Event::Plan {
                    plan: work.plan.clone(),
                    waiting: false,
                });
            }
            self.save(&work);
            // Commands sent during the last task.
            while let Ok(command) = self.inbox.try_recv() {
                match command {
                    Command::Skip(index) => drop(self.skipped.insert(index)),
                    other => self.queue.push_back(other),
                }
            }
            if self.skipped.contains(&work.index) {
                work.index += 1;
                continue;
            }
            let mut draft = match resumed.take() {
                Some(draft) => draft,
                None => self.start()?,
            };
            let mut task = work.plan.tasks[work.index].clone();
            // A conversation holds one step: the next one starts from the game, not from its attempts.
            if !task.again {
                talk = None;
            }
            match self.attempts(model, &mut draft, &mut task, &work, &mut talk) {
                Outcome::Done => {
                    let _ = draft.close();
                    work.index += 1;
                    self.save(&work);
                    let next = work.plan.tasks.get(work.index);
                    if task.stage == RULES && next.is_some_and(|next| next.stage != RULES) {
                        // The rules are played before anything is built round them.
                        self.out.event(Event::Status("reviewing".into()));
                        let draft = self.start()?;
                        let found = self.planner(model, &draft).direct(
                            &work.request,
                            &work.plan.tasks[..work.index],
                            true,
                        )?;
                        let _ = draft.close();
                        if let Some((repair, _)) = found {
                            work.plan.tasks.insert(work.index, repair);
                            self.save(&work);
                            self.out.event(Event::Plan {
                                plan: work.plan.clone(),
                                waiting: false,
                            });
                        }
                    }
                    if task.seen() {
                        self.out.event(Event::Status("reviewing".into()));
                        let draft = self.start()?;
                        let again = self
                            .planner(model, &draft)
                            .criticize(&work.request, &task)?;
                        let _ = draft.close();
                        if let Some(again) = again {
                            work.plan.tasks.insert(work.index, again);
                            self.out.event(Event::Plan {
                                plan: work.plan.clone(),
                                waiting: false,
                            });
                        }
                    }
                }
                Outcome::Stop(failure) => return Err(failure),
                Outcome::Failed(report) if !work.split => {
                    let wishes: Vec<_> = task
                        .requirements
                        .iter()
                        .filter_map(|n| work.plan.requirements.get(*n))
                        .map(|r| format!("- {r}"))
                        .collect();
                    let extra = format!(
                        "# A task that failed three times\n\n{}\nRequirements:\n{}\n\nLast report:\n{report}\n\nPlan only these requirements again, in smaller tasks that each work alone.\n\n",
                        task.goal,
                        wishes.join("\n")
                    );
                    let clean = self.start()?;
                    let mut next = self.plan(model, &clean, &work.request, &extra, &[])?;
                    // The smaller tasks belong to the same step of the same game.
                    for small in &mut next.tasks {
                        (small.design, small.stage) = (task.design.clone(), task.stage.clone());
                    }
                    // The later tasks follow the smaller ones.
                    let offset = next.requirements.len();
                    let later =
                        work.plan.tasks[work.index + 1..]
                            .iter()
                            .cloned()
                            .map(|mut task| {
                                task.requirements.iter_mut().for_each(|n| *n += offset);
                                task
                            });
                    work = Work {
                        plan: Plan {
                            requirements: next
                                .requirements
                                .iter()
                                .chain(&work.plan.requirements)
                                .cloned()
                                .collect(),
                            tasks: next.tasks.iter().cloned().chain(later).collect(),
                            questions: Vec::new(),
                            reply: next.reply,
                        },
                        request: work.request,
                        index: 0,
                        split: true,
                    };
                    self.skipped.clear();
                    self.out.event(Event::Plan {
                        plan: work.plan.clone(),
                        waiting: false,
                    });
                }
                Outcome::Failed(_) => {
                    self.failed(&draft, &task, &work);
                    return Ok(());
                }
            }
        }
        let _ = std::fs::remove_file(self.file());
        Ok(())
    }

    /// What the user reads when Forge gives up.
    fn failed(&mut self, draft: &Draft, task: &Task, work: &Work) {
        let (mut works, mut fails) = (Vec::new(), Vec::new());
        for name in &crate::worker::scenarios(draft) {
            let text =
                std::fs::read_to_string(draft.root.join("tests").join(format!("{name}.play")))
                    .unwrap_or_default();
            let requirement = text
                .lines()
                .find_map(|line| line.trim().strip_prefix("requirement "))
                .unwrap_or(name)
                .trim_matches('"')
                .to_owned();
            let passed = crate::tools::run::play(&self.sandbox, &draft.root, name, &[], &self.stop)
                .is_ok_and(|played| played.passed());
            if passed {
                works.push(requirement)
            } else {
                fails.push(requirement)
            }
        }
        let mut proposals = Vec::new();
        if !works.is_empty() {
            proposals.push(works.join(". "));
        }
        proposals.push(fails.first().cloned().unwrap_or_else(|| task.goal.clone()));
        if proposals.len() < 2 {
            proposals.push(work.request.clone());
        }
        self.out.event(Event::Failed {
            works,
            fails,
            proposals,
        });
    }

    fn attempts(
        &mut self,
        model: &mut dyn Model,
        draft: &mut Draft,
        task: &mut Task,
        work: &Work,
        talk: &mut Option<Talk>,
    ) -> Outcome {
        let allowed = rules::keys(&World::load(&self.game));
        let mut report = String::new();
        // The error that the last attempt could not repair.
        let mut stuck = None;
        let mut number = 0;
        while number < ATTEMPTS {
            number += 1;
            self.out.event(Event::Task {
                index: work.index,
                attempt: number,
            });
            let view = match draft.again() {
                Ok(view) => view,
                Err(e) => return Outcome::Stop(Failure::Other(e.to_string())),
            };
            let stop = self.stop.clone();
            // Both the tools and the gate speak to the interface.
            let journal = self
                .out
                .journal
                .as_ref()
                .and_then(|file| file.try_clone().ok());
            let voice = self.out.voice();
            let mut judge = Judge {
                sandbox: &self.sandbox,
                draft,
                allowed: &allowed,
                stop: &stop,
                usage: Usage::default(),
                images: HashMap::new(),
                idle: false,
                out: &mut self.out,
                inbox: &self.inbox,
                queue: &mut self.queue,
                alone: self.alone,
                conflict: None,
            };
            // What the eye judges deserves a thought.
            let eye = SEEN.contains(&&*task.stage);
            let mut attempt = Attempt {
                sandbox: &self.sandbox,
                draft: &view,
                task,
                allowed: &allowed,
                stop: &stop,
                usage: &mut self.usage,
                effort: if number == 1 && !eye {
                    Effort::Low
                } else {
                    Effort::Medium
                },
                show: &mut |name, arguments| {
                    if let Some(file) = &journal {
                        log(file, &json!({"tool": name, "arguments": arguments}));
                    }
                    voice(Event::Tool {
                        name: name.into(),
                        subject: subject(name, arguments),
                    });
                },
                shown: &mut |sight| voice(Event::Sight(sight)),
                note: &mut |line| {
                    if let Some(turn) = line.get("turn") {
                        voice(Event::Context(
                            ["input", "output"]
                                .iter()
                                .filter_map(|part| turn[part].as_u64())
                                .sum(),
                        ));
                    }
                    if let Some(file) = &journal {
                        log(file, &line);
                    }
                },
            };
            let end = attempt.run(model, &report, talk, &mut judge);
            let (used, conflict) = (judge.usage, judge.conflict.take());
            self.usage += used;
            let usage = self.usage;
            self.out.event(Event::Usage(usage));
            match end {
                End::Again(why) => report = why,
                End::Stuck(error, _) if stuck.as_ref() == Some(&error) => {
                    return Outcome::Stop(Failure::Stuck(error));
                }
                End::Stuck(error, why) => (stuck, report) = (Some(error), why),
                End::Stop(_) if conflict.is_some() => {
                    // The version of the user is the new start.
                    let list = conflict.unwrap_or_default().join(", ");
                    let started = self.start();
                    match started {
                        Ok(next) => *draft = next,
                        Err(failure) => return Outcome::Stop(failure),
                    }
                    report = format!(
                        "The user changed {list} during the work. Their version is in the game now, and the task starts again from it."
                    );
                }
                End::Stop(failure) => return Outcome::Stop(failure),
                End::Done(summary, images, warnings) => {
                    if let Err(e) = tidy(draft) {
                        return Outcome::Stop(Failure::Other(e));
                    }
                    let decision = (!task.decision.trim().is_empty()).then(|| {
                        format!(
                            "{}: {}",
                            task.scope().into_iter().collect::<Vec<_>>().join(", "),
                            task.decision
                        )
                    });
                    let design = task
                        .design
                        .starts_with(crate::plan::WHOLE)
                        .then(|| task.design.clone());
                    let note = Note {
                        request: work.request.clone(),
                        summary: summary.clone(),
                        decision,
                        design,
                        images: images.clone(),
                    };
                    return match draft.accept(note) {
                        // The user moved a value at the last moment. Same work, checked again.
                        Ok(None) => {
                            report = "The work was accepted, but the user changed the game at the same moment. Check it and call finish.".into();
                            number -= 1;
                            continue;
                        }
                        Ok(Some(id)) => {
                            self.out.event(Event::Accepted {
                                id,
                                index: work.index,
                                summary,
                                images,
                                warnings,
                            });
                            Outcome::Done
                        }
                        Err(e) => {
                            Outcome::Stop(Failure::Other(format!("cannot write the game: {e}")))
                        }
                    };
                }
            }
        }
        Outcome::Failed(report)
    }
}

/// R5: what only its module uses becomes `private`. Names of
/// the scenarios stay public. The result must still compile.
fn tidy(draft: &Draft) -> Result<(), String> {
    use crate::items::Kind;
    let world = World::load(&draft.root);
    let mut tests = String::new();
    for (name, bytes) in draft.files().map_err(|e| e.to_string())? {
        if name.ends_with(".play") {
            tests += &String::from_utf8_lossy(&bytes);
        }
    }
    let named = |name: &str| {
        tests
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == name)
    };
    let changed = crate::worker::changed(draft, &world);
    let mut places: HashMap<usize, Vec<usize>> = HashMap::new();
    for address in &changed {
        let Ok(id) = world.resolve(address) else {
            continue;
        };
        let decl = &world.decls[id];
        let item = &decl.item;
        let module = &world.modules[decl.module];
        let old = draft
            .base()
            .get(&format!("{}.ecs", module.name))
            .is_some_and(|bytes| {
                crate::items::scan(&String::from_utf8_lossy(bytes))
                    .unwrap_or_default()
                    .iter()
                    .any(|old| old.name == item.name)
            });
        let can = matches!(
            item.kind,
            Kind::Struct
                | Kind::Tag
                | Kind::Resource
                | Kind::Relation
                | Kind::Event
                | Kind::Const
                | Kind::Global
                | Kind::Function
                | Kind::Query
                | Kind::Derive
                | Kind::Enum
        );
        let own = world
            .users(id)
            .iter()
            .all(|&user| world.decls[user].module == decl.module);
        if can
            && own
            && !old
            && !item.private
            && !item.name.contains(['#', ' '])
            && !named(&item.name)
        {
            places.entry(decl.module).or_default().push(item.head.start);
        }
    }
    let mut saved = Vec::new();
    for (module, mut at) in places {
        let module = &world.modules[module];
        let mut text = module.text.clone();
        at.sort();
        for at in at.into_iter().rev() {
            text.insert_str(at, "private ");
        }
        let file = format!("{}.ecs", module.name);
        draft.write(&file, Some(&text)).map_err(|e| e.to_string())?;
        saved.push((file, &module.text));
    }
    if !saved.is_empty() && !World::load(&draft.root).ok() {
        for (file, text) in saved {
            draft.write(&file, Some(text)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// What a tool works on, in a few words.
fn subject(name: &str, arguments: &Value) -> String {
    let word = |key: &str| arguments[key].as_str().unwrap_or("").to_owned();
    let list = |key: &str| {
        arguments[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    match name {
        "map" => word("module"),
        "view" => list("names"),
        "uses" | "mesh" => word("name"),
        "doc" => word("topic"),
        "draw" => arguments["icons"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|icon| icon["name"].as_str())
            .collect::<Vec<_>>()
            .join(", "),
        "play" => word("scenario"),
        "finish" => word("summary"),
        "edit" => {
            let operations = arguments["operations"].as_array().into_iter().flatten();
            let (mut modules, mut tests) = (BTreeSet::new(), BTreeSet::new());
            for operation in operations {
                let address = operation["address"].as_str().unwrap_or("");
                if operation["op"] == "test" || address.starts_with("tests.") {
                    tests.insert(address.trim_start_matches("tests."));
                } else {
                    modules.extend(operation["module"].as_str().or(address.split('.').next()));
                }
            }
            // The scenario that comes with some code goes without saying.
            let names = if modules.is_empty() { tests } else { modules };
            names
                .into_iter()
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        }
        _ => String::new(),
    }
}
