//! An open game: what the session, the running game and the disk say, and what
//! the user asks. `chat.rs` and `side.rs` draw it.
use super::picker::Picker;
use super::side::Dial;
use super::steps::{Phase, Planning};
use super::theme::{self, IconName};
use super::{
    Approve, Export, Fix, Hold, Import, Jobs, KEYS, Lang, Message, Pick, Play, Redo, Resume, Shelf,
    ShowAssets, ShowHistory, ShowTasks, ShowTuning, Step, Stop, Undo, choose, picture,
};
use crate::draft::{Entry, Files, History};
use crate::export::{self, Target};
use crate::model::{Failure, Quota, Usage};
use crate::plan::Plan;
use crate::player::{Player, Said};
use crate::sandbox::Sandbox;
use crate::session::{Attachment, Command, Event, Session};
use crate::tuning::{self, Part};
use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::diff::{DiffFile, DiffState};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, ExternalPaths, FocusHandle, Image, Subscription, Task, Window, px,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A value goes to the disk when the user stops moving it.
const SETTLE: Duration = Duration::from_millis(300);

/// An image of the conversation.
pub enum Shot {
    /// In the history, read when it comes on the screen.
    Kept(String),
    New(Arc<Image>),
}

pub enum Item {
    User(String, usize),
    Reply(String),
    Done {
        id: usize,
        summary: String,
        images: Vec<Shot>,
        warnings: Vec<String>,
    },
    Failed {
        works: Vec<String>,
        fails: Vec<String>,
        proposals: Vec<String>,
    },
    Note(String),
    /// The plan or a task, while the agent works on it and after.
    Phase(Phase),
}

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Waiting,
    Attempt(usize),
    Done,
    Skipped,
    Failed,
}

/// Module, constant and position of a value.
pub type Place = (String, String, usize);

/// A plan that waits for the user.
pub struct Review {
    pub keep: Vec<bool>,
    pub goals: Vec<Entity<TextareaState>>,
    /// The tasks whose goal is shown.
    pub open: Vec<bool>,
}

pub struct Project {
    pub root: PathBuf,
    pub(super) lang: Lang,
    pub(super) jobs: Jobs,
    pub(super) session: Session,
    pub(super) picker: Entity<Picker>,
    pub(super) shelf: Shelf,
    pub(super) items: Vec<Item>,
    pub(super) scroll: Entity<MessageScrollerState>,
    pub(super) busy: bool,
    pub(super) status: String,
    /// The answer of the planner while it arrives. The conversation keeps only its result.
    pub(super) planning: Option<Planning>,
    /// When the work began, with what redraws its time.
    pub(super) since: Option<(Instant, Task<()>)>,
    /// The next try, when the service does not answer.
    pub(super) retry: Option<Instant>,
    pub(super) usage: Usage,
    /// The plan at the first answer of the request, and now.
    pub(super) quota: Option<(Vec<Quota>, Vec<Quota>)>,
    /// Tokens of the conversation that writes the code.
    pub(super) context: u64,
    pub(super) plan: Plan,
    pub(super) states: Vec<State>,
    /// The tasks that show their requirements.
    pub(super) unfolded: BTreeSet<usize>,
    pub(super) review: Option<Review>,
    pub(super) questions: Vec<(String, String, Entity<InputState>)>,
    pub(super) look: Option<(String, Arc<Image>)>,
    pub(super) paused: Option<Failure>,
    pub(super) unfinished: bool,
    last: Option<(String, Vec<Attachment>)>,
    pub(super) input: Entity<TextareaState>,
    pub(super) attached: Vec<(Attachment, Option<Arc<Image>>)>,
    /// The open panel of the side.
    pub(super) tab: Option<usize>,
    pub(super) dials: HashMap<Place, Dial>,
    /// Tables of settings that the user unfolded, and the settings without a name.
    pub(super) drawers: BTreeSet<String>,
    moved: BTreeMap<Place, Part>,
    settling: Option<Task<()>>,
    pub(super) codes: HashMap<usize, Entity<DiffState>>,
    pub(super) open_codes: BTreeSet<usize>,
    pictures: HashMap<(String, u32), Option<Arc<Image>>>,
    player: Option<Player>,
    /// The scenario that the running game started from.
    given: Option<String>,
    ready: bool,
    still: bool,
    pub(super) picking: bool,
    old: bool,
    pub(super) crash: Option<String>,
    export: Option<Arc<AtomicBool>>,
    /// A click beside a field keeps the shortcuts of the game.
    pub(super) focus: FocusHandle,
    _events: [Subscription; 2],
}

impl Drop for Project {
    fn drop(&mut self) {
        self.session.stop();
        if let Some(stop) = &self.export {
            stop.store(true, Ordering::Relaxed);
        }
        // What the user just moved is not lost.
        self.settle();
    }
}

impl Project {
    pub fn new(
        root: PathBuf,
        session: Session,
        shelf: Shelf,
        jobs: Jobs,
        picker: Entity<Picker>,
        lang: Lang,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hint = lang.t(
            "A feature, a fix, a look…",
            "Une fonction, une correction, un style…",
        );
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 9)
                .submit_on_enter(true)
                .placeholder(hint)
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe_in(
            &input,
            window,
            |project: &mut Self, _, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => project.submit(window, cx),
                _ => {}
            },
        );
        session.send(Command::Choose(picker.read(cx).choice.clone()));
        let choice = cx.observe(&picker, |project: &mut Self, picker, cx| {
            project
                .session
                .send(Command::Choose(picker.read(cx).choice.clone()));
            cx.notify();
        });
        // The conversation of the earlier sessions, from the tasks they left.
        let entries: Vec<_> = shelf
            .history
            .entries
            .iter()
            .filter(|entry| entry.kind == "task")
            .collect();
        let (mut items, mut request) = (Vec::new(), "");
        for entry in entries.iter().skip(entries.len().saturating_sub(100)) {
            if entry.request != request {
                request = &entry.request;
                items.push(Item::User(request.into(), 0));
            }
            let images = entry.images.iter().cloned().map(Shot::Kept).collect();
            items.push(Item::Done {
                id: entry.id,
                summary: entry.summary.clone(),
                images,
                warnings: Vec::new(),
            });
        }
        let count = items.len();
        let mut project = Self {
            root,
            lang,
            jobs,
            session,
            picker,
            shelf,
            items,
            scroll: cx.new(|cx| MessageScrollerState::new(count, cx)),
            busy: true,
            status: String::new(),
            planning: None,
            since: None,
            retry: None,
            usage: Usage::default(),
            quota: None,
            context: 0,
            plan: Plan::default(),
            states: Vec::new(),
            unfolded: BTreeSet::new(),
            review: None,
            questions: Vec::new(),
            look: None,
            paused: None,
            unfinished: false,
            last: None,
            input,
            attached: Vec::new(),
            tab: Some(1),
            dials: HashMap::new(),
            drawers: BTreeSet::new(),
            moved: BTreeMap::new(),
            settling: None,
            codes: HashMap::new(),
            open_codes: BTreeSet::new(),
            pictures: HashMap::new(),
            player: None,
            given: None,
            ready: false,
            still: false,
            picking: false,
            old: false,
            crash: None,
            export: None,
            focus: cx.focus_handle(),
            _events: [events, choice],
        };
        project.dial(window, cx);
        project
    }

    pub fn name(&self) -> String {
        self.root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub(super) fn say(&mut self, item: Item, cx: &mut Context<Self>) {
        self.items.push(item);
        self.scroll.update(cx, |scroll, cx| scroll.append(1, cx));
        cx.notify();
    }

    /// An image of the history. It arrives later the first time.
    pub(super) fn picture(&mut self, hash: &str, width: u32) -> Option<Arc<Image>> {
        let key = (hash.to_owned(), width);
        if let Some(known) = self.pictures.get(&key) {
            return known.clone();
        }
        self.pictures.insert(key, None);
        let (root, hash) = (self.root.clone(), hash.to_owned());
        self.jobs.queue(move || {
            let png = History::open(&root).image(&hash).ok();
            Message::Picture(hash, width, png.and_then(|png| picture(&png, width)))
        });
        None
    }

    fn refresh(&self) {
        let root = self.root.clone();
        self.jobs
            .queue(move || Message::Shelf(Box::new(Shelf::read(&root))));
    }

    pub(super) fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        self.settle();
        self.busy = true;
        self.status = self
            .lang
            .t("Contacting OpenAI", "Je contacte OpenAI")
            .into();
        let tick = cx.spawn(async move |project, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if project.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        self.since = Some((Instant::now(), tick));
        self.paused = None;
        self.session.send(command);
        cx.notify();
    }

    pub fn request(&mut self, text: String, cx: &mut Context<Self>) {
        let attached: Vec<_> = self.attached.drain(..).map(|(object, _)| object).collect();
        self.say(Item::User(text.clone(), attached.len()), cx);
        self.scroll
            .update(cx, |scroll, cx| scroll.scroll_to_end(cx));
        self.last = Some((text.clone(), attached.clone()));
        self.unfinished = false;
        self.plan = Plan::default();
        self.states.clear();
        self.unfolded.clear();
        // The work shows beside the conversation, unless the panel is closed.
        self.tab = self.tab.map(|_| 0);
        (self.usage, self.context, self.quota) = (Usage::default(), 0, None);
        self.send(Command::Request(text, attached), cx);
    }

    pub(super) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_owned();
        if self.busy || text.is_empty() {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.request(text, cx);
    }

    pub(super) fn resume(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.paused.is_none() && !self.unfinished {
            return;
        }
        if self.unfinished || self.root.join(".forge/work.json").is_file() {
            self.unfinished = false;
            self.send(Command::Resume, cx);
        } else if let Some((text, attached)) = self.last.clone() {
            // It stopped before a plan existed.
            self.send(Command::Request(text, attached), cx);
        }
    }

    pub(super) fn fix(&mut self, cx: &mut Context<Self>) {
        if !self.busy
            && let Some(error) = self.crash.take()
        {
            let ask = self.lang.t(
                "Fix this error of the running game:",
                "Corrige cette erreur du jeu en marche :",
            );
            self.request(format!("{ask}\n{}", error.trim()), cx);
        }
    }

    pub(super) fn travel(&mut self, redo: bool, cx: &mut Context<Self>) {
        if !self.busy && self.shelf.history.can(redo) {
            self.send(if redo { Command::Redo } else { Command::Undo }, cx);
        }
    }

    /// Say yes to what Forge waits for.
    pub(super) fn approve(&mut self, cx: &mut Context<Self>) {
        if !self.questions.is_empty() {
            let answers = self.questions.drain(..).map(|(_, default, answer)| {
                let answer = answer.read(cx).value();
                if answer.trim().is_empty() {
                    default
                } else {
                    answer.to_string()
                }
            });
            let answers = answers.collect();
            self.session.send(Command::Answers(answers));
        } else if self
            .review
            .as_ref()
            .is_some_and(|review| review.keep.contains(&true))
        {
            let review = self.review.take().unwrap();
            for (task, goal) in self.plan.tasks.iter_mut().zip(&review.goals) {
                task.goal = goal.read(cx).value().to_string();
            }
            let mut plan = self.plan.clone();
            let mut keep = review.keep.into_iter();
            plan.tasks.retain(|_| keep.next() == Some(true));
            self.session.send(Command::Approve(Box::new(plan)));
        } else if self.look.is_some() {
            self.decide(true);
        }
        cx.notify();
    }

    pub(super) fn decide(&mut self, yes: bool) {
        self.look = None;
        self.session.send(Command::Decide(yes));
    }

    pub fn import(&mut self, files: Vec<PathBuf>) {
        let root = self.root.clone();
        self.jobs.queue(move || {
            let results = files
                .iter()
                .map(|file| crate::assets::import(&root, file))
                .collect();
            Message::Imported(results, Box::new(Shelf::read(&root)))
        });
    }

    pub(super) fn ask_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        choose(true, window, cx, |project, files, _, _| {
            project.import(files)
        });
    }

    fn ask_export(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.export.is_none() {
            choose(
                false,
                window,
                cx,
                move |project: &mut Self, folders, _, cx| {
                    project.export(folders.into_iter().next().unwrap_or_default(), target);
                    cx.notify();
                },
            );
        }
    }

    pub fn export(&mut self, folder: PathBuf, target: Target) {
        self.settle();
        let stop = Arc::new(AtomicBool::new(false));
        self.export = Some(stop.clone());
        let root = self.root.clone();
        // Values that still wait for the disk come first.
        let (send, wait) = std::sync::mpsc::channel::<()>();
        self.jobs.queue(move || {
            drop(send);
            Message::Shelf(Box::new(Shelf::read(&root)))
        });
        let root = self.root.clone();
        self.jobs.thread(move |_| {
            let _ = wait.recv();
            Message::Exported(
                Sandbox::new()
                    .and_then(|sandbox| export::export(&sandbox, &root, &folder, target, &stop)),
            )
        });
    }

    pub fn receive(&mut self, message: Message, window: &mut Window, cx: &mut Context<Self>) {
        match message {
            Message::Shelf(shelf) => self.put(*shelf, window, cx),
            Message::Tuned(result, shelf) => {
                self.put(*shelf, window, cx);
                match result {
                    Err(why) => self.say(Item::Note(why), cx),
                    Ok(()) if self.player.is_some() => self.play(self.given.clone()),
                    Ok(()) => {}
                }
            }
            Message::Imported(results, shelf) => {
                self.put(*shelf, window, cx);
                for result in results {
                    let text = match result {
                        Ok(name) => format!("{} {name}", self.lang.t("Imported:", "Importé :")),
                        Err(why) => why,
                    };
                    self.say(Item::Note(text), cx);
                }
            }
            Message::Code(id, patch) => {
                let files = DiffFile::parse(&patch).unwrap_or_default();
                self.codes
                    .insert(id, cx.new(|cx| DiffState::new(files, cx)));
                self.measure(id, cx);
            }
            Message::Picture(hash, width, image) => {
                self.pictures.insert((hash, width), image);
            }
            Message::Exported(result) => {
                self.export = None;
                let text = match result {
                    Ok(path) => format!(
                        "{} {}",
                        self.lang.t("Exported to", "Exporté dans"),
                        path.display()
                    ),
                    Err(why) => why,
                };
                self.say(Item::Note(text), cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn put(&mut self, shelf: Shelf, window: &mut Window, cx: &mut Context<Self>) {
        self.shelf = shelf;
        self.dial(window, cx);
    }

    /// The controls follow the disk, except those that the user is moving.
    fn dial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut old = std::mem::take(&mut self.dials);
        for item in &self.shelf.tuning {
            for (index, tuning::Value { part, .. }) in item.parts.iter().enumerate() {
                let place = (item.module.clone(), item.name.clone(), index);
                let kept = old.remove(&place).filter(|dial| dial.fits(part));
                let dial = match kept {
                    Some(mut dial) => {
                        if !self.moved.contains_key(&place) {
                            dial.set(part, window, cx);
                        }
                        dial
                    }
                    None => Dial::new(&place, part, window, cx),
                };
                self.dials.insert(place, dial);
            }
        }
    }

    /// The user moved a value.
    pub(super) fn turn(&mut self, place: Place, part: Part, cx: &mut Context<Self>) {
        self.moved.insert(place, part);
        self.settling = Some(cx.spawn(async move |project, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = project.update(cx, |project, _| project.settle());
        }));
        cx.notify();
    }

    /// Write the values that the user moved.
    fn settle(&mut self) {
        let list = std::mem::take(&mut self.moved);
        if list.is_empty() {
            return;
        }
        let root = self.root.clone();
        self.jobs.queue(move || {
            let results = list.iter().map(|((module, name, index), part)| {
                tuning::set(&root, module, name, *index, part)
            });
            let result = results.fold(Ok(()), |all, one| all.and(one));
            Message::Tuned(result, Box::new(Shelf::read(&root)))
        });
    }

    fn event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.lang;
        match event {
            Event::Status(text) => {
                self.retry = None;
                match &*text {
                    "planning" => {
                        self.end(true, cx);
                        self.planning = Some(Planning::default());
                    }
                    "reviewing" => self.begin(
                        None,
                        lang.t("Look at the whole game", "Regard sur tout le jeu")
                            .into(),
                        cx,
                    ),
                    _ => {}
                }
                self.status = match &*text {
                    "planning" => lang.t("Thinking", "Je réfléchis").into(),
                    "reviewing" => lang
                        .t("Looking at the whole game", "Je regarde tout le jeu")
                        .into(),
                    "checking" => lang
                        .t("Checking the result", "Je vérifie le résultat")
                        .into(),
                    _ => text,
                }
            }
            Event::Reply(text) => {
                self.end(true, cx);
                self.say(Item::Reply(text), cx);
            }
            Event::Live(crate::model::Live::Cost(usage)) => self.usage += usage,
            Event::Live(crate::model::Live::Quota(now)) => {
                let first = self
                    .quota
                    .take()
                    .map_or_else(|| now.clone(), |(first, _)| first);
                self.quota = Some((first, now));
            }
            Event::Context(tokens) => self.context = tokens,
            Event::Live(live) => self.live(live, cx),
            Event::Sight(sight) => self.sight(sight, cx),
            Event::Questions(list) => {
                self.end(true, cx);
                let ask = |(question, default): (String, String)| {
                    let answer =
                        cx.new(|cx| InputState::new(window, cx).placeholder(default.clone()));
                    (question, default, answer)
                };
                self.questions = list.into_iter().map(ask).collect();
                if let Some((_, _, first)) = self.questions.first() {
                    first.update(cx, |first, cx| first.focus(window, cx));
                }
            }
            Event::Plan { plan, waiting } => {
                self.end(true, cx);
                if !waiting && !plan.reply.is_empty() && self.plan.reply != plan.reply {
                    self.say(Item::Reply(plan.reply.clone()), cx);
                }
                self.states = vec![State::Waiting; plan.tasks.len()];
                self.unfolded.clear();
                self.review = waiting.then(|| Review {
                    keep: vec![true; plan.tasks.len()],
                    open: vec![false; plan.tasks.len()],
                    goals: plan
                        .tasks
                        .iter()
                        .map(|task| {
                            cx.new(|cx| {
                                TextareaState::new(window, cx)
                                    .auto_grow(1, 12)
                                    .default_value(task.goal.clone())
                            })
                        })
                        .collect(),
                });
                self.plan = plan;
            }
            Event::Task { index, attempt } => {
                for state in self
                    .states
                    .iter_mut()
                    .take(index)
                    .filter(|state| **state == State::Waiting)
                {
                    *state = State::Done;
                }
                if let Some(state) = self.states.get_mut(index) {
                    *state = State::Attempt(attempt);
                }
                if attempt == 1 {
                    self.unfolded = BTreeSet::from([index]);
                }
                self.begin_task(index, attempt, cx);
                self.status = lang.t("Thinking", "Je réfléchis").into();
            }
            Event::Tool { name, subject } => self.tool(name, subject, cx),
            Event::Usage(usage) => self.usage = usage,
            Event::Accepted {
                id,
                index,
                summary,
                images,
                warnings,
            } => {
                self.end(true, cx);
                if let Some(state) = self.states.get_mut(index) {
                    *state = State::Done;
                }
                let images = images
                    .iter()
                    .filter_map(|png| picture(png, 1400))
                    .map(Shot::New)
                    .collect();
                self.say(
                    Item::Done {
                        id,
                        summary,
                        images,
                        warnings,
                    },
                    cx,
                );
                self.old = self.player.is_some();
                self.refresh();
            }
            Event::Failed {
                works,
                fails,
                proposals,
            } => {
                self.end(false, cx);
                if let Some(state) = self
                    .states
                    .iter_mut()
                    .find(|state| matches!(state, State::Attempt(_)))
                {
                    *state = State::Failed;
                }
                self.say(
                    Item::Failed {
                        works,
                        fails,
                        proposals,
                    },
                    cx,
                );
            }
            Event::Paused(failure) => {
                self.end(false, cx);
                self.paused = Some(failure);
            }
            Event::Interrupted(request) => {
                self.unfinished = true;
                self.say(
                    Item::Note(format!(
                        "{} {request}",
                        lang.t("Unfinished work:", "Travail interrompu :")
                    )),
                    cx,
                );
            }
            Event::Look { sentence, image } => {
                self.look = picture(&image, 1400).map(|image| (sentence, image))
            }
            Event::Moved(summary) => {
                let state = if summary.is_empty() {
                    lang.t("an earlier state", "un état précédent").into()
                } else {
                    summary
                };
                self.say(
                    Item::Note(format!(
                        "{} {state}",
                        lang.t("The game is back at:", "Le jeu est revenu à :")
                    )),
                    cx,
                );
                self.old = self.player.is_some();
                self.refresh();
            }
            Event::Error(why) => self.say(Item::Note(why), cx),
            Event::Idle => {
                self.end(true, cx);
                self.busy = false;
                (self.since, self.retry) = (None, None);
                self.status.clear();
                self.questions.clear();
                self.review = None;
                self.look = None;
            }
        }
    }

    pub(super) fn play(&mut self, given: Option<String>) {
        self.player = None;
        (self.ready, self.still, self.picking, self.old, self.crash) =
            (false, false, false, false, None);
        let bell = self.jobs.clone();
        let started = Sandbox::new().and_then(|sandbox| {
            Player::start(&sandbox, &self.root, given.as_deref(), move || bell.wake())
        });
        self.given = given;
        match started {
            Ok(player) => self.player = Some(player),
            Err(why) => self.crash = Some(why),
        }
    }

    fn start(&mut self, given: Option<String>, cx: &mut Context<Self>) {
        self.settle();
        self.play(given);
        cx.notify();
    }

    fn hold(&mut self, cx: &mut Context<Self>) {
        if self.ready
            && let Some(player) = &mut self.player
        {
            self.still = !self.still;
            player.pause(self.still);
            cx.notify();
        }
    }

    fn step(&mut self) {
        if self.still
            && let Some(player) = &mut self.player
        {
            player.step();
        }
    }

    pub(super) fn can_pick(&self) -> bool {
        self.ready && self.player.is_some()
    }

    pub(super) fn pick(&mut self, cx: &mut Context<Self>) {
        if self.ready
            && let Some(player) = &mut self.player
        {
            self.picking = !self.picking;
            player.pick(self.picking);
            cx.notify();
        }
    }

    /// Hear what the session and the running game say.
    pub fn listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Ok(event) = self.session.events.try_recv() {
            self.event(event, window, cx);
        }
        while let Some(said) = self.player.as_mut().and_then(Player::poll) {
            match said {
                Said::Ready => self.ready = true,
                Said::Picked(object) => {
                    self.picking = false;
                    let image = object.image.as_deref().and_then(|png| picture(png, 160));
                    self.attached.push((object, image));
                    window.activate_window();
                    self.input.update(cx, |input, cx| input.focus(window, cx));
                }
                Said::Unpicked => self.picking = false,
                Said::Closed(error) => {
                    self.player = None;
                    self.crash = error;
                }
            }
        }
        cx.notify();
    }

    pub(super) fn show_code(&mut self, id: usize, cx: &mut Context<Self>) {
        if !self.open_codes.remove(&id) {
            self.open_codes.insert(id);
            let root = self.root.clone();
            self.jobs
                .queue(move || Message::Code(id, difference(&History::open(&root), id)));
        }
        self.measure(id, cx);
        cx.notify();
    }

    /// The row of a task changed its height.
    fn measure(&mut self, task: usize, cx: &mut Context<Self>) {
        if let Some(row) = self
            .items
            .iter()
            .position(|item| matches!(item, Item::Done { id, .. } if *id == task))
        {
            self.resize(row, cx);
        }
    }

    pub(super) fn show_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.tab = if self.tab == Some(tab) {
            None
        } else {
            Some(tab)
        };
        cx.notify();
    }

    /// The controls of the running game, for the title bar.
    pub fn transport(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let scenarios = self.shelf.scenarios.clone();
        let project = cx.weak_entity();
        // The same menu starts the game from the state of a scenario.
        let menu = move |menu: gpui_kit::component::menu::PopupMenu,
                         _: &mut Window,
                         _: &mut Context<gpui_kit::component::menu::PopupMenu>| {
            scenarios.iter().fold(
                menu.label(lang.t("Play from", "Jouer depuis")),
                |menu, name| {
                    let (project, given) = (project.clone(), name.clone());
                    menu.item(PopupMenuItem::new(name.replace('_', " ")).on_click(
                        move |_, _, cx| {
                            let _ = project
                                .update(cx, |project, cx| project.start(Some(given.clone()), cx));
                        },
                    ))
                },
            )
        };
        let more = !self.shelf.scenarios.is_empty();
        if self.player.is_none() {
            let play = Button::new("play")
                .primary()
                .small()
                .icon(Icon::new(IconName::Play))
                .label(lang.t("Play", "Jouer"))
                .tooltip_with_action(lang.t("Run the game", "Lancer le jeu"), &Play, KEYS);
            let play = play.on_click(cx.listener(|project, _, _, cx| project.start(None, cx)));
            return if more {
                DropdownButton::new("play-from")
                    .primary()
                    .small()
                    .button(play)
                    .dropdown_menu(menu)
                    .into_any_element()
            } else {
                play.into_any_element()
            };
        }
        let again = if self.old {
            lang.t("Load the new version", "Charger la nouvelle version")
        } else {
            lang.t("Restart", "Relancer")
        };
        let restart = theme::tool("restart", IconName::RotateCw, "")
            .small()
            .tooltip_with_action(again, &Play, KEYS)
            .accessibility_label(again);
        let restart = restart.on_click(cx.listener(|project, _, _, cx| {
            let given = project.given.clone();
            project.start(given, cx);
        }));
        let row = h_flex()
            .h(px(34.0))
            .px_1()
            .gap_0p5()
            .rounded(cx.theme().radius_lg)
            .bg(cx.theme().accent);
        let row = row.child(if self.old {
            restart
                .primary()
                .label(lang.t("New version", "Nouvelle version"))
        } else {
            restart
        });
        let row = match self.ready {
            false => row.child(h_flex().px_2().child(Spinner::new().small())),
            true => {
                let (icon, text) = if self.still {
                    (IconName::Play, lang.t("Continue", "Continuer"))
                } else {
                    (IconName::Pause, "Pause")
                };
                let hold = theme::tool("hold", icon, "")
                    .small()
                    .tooltip_with_action(text, &Hold, KEYS)
                    .accessibility_label(text);
                let step = theme::tool("step", IconName::StepForward, "")
                    .small()
                    .tooltip_with_action(lang.t("One tick", "Un pas"), &Step, KEYS);
                let pick = theme::tool("pick", IconName::Crosshair, "")
                    .small()
                    .selected(self.picking);
                let pick = pick.tooltip_with_action(
                    lang.t("Point at an object of the game", "Désigner un objet du jeu"),
                    &Pick,
                    KEYS,
                );
                row.child(hold.on_click(cx.listener(|project, _, _, cx| project.hold(cx))))
                    .when(self.still, |row| {
                        row.child(step.on_click(cx.listener(|project, _, _, _| project.step())))
                    })
                    .child(pick.on_click(cx.listener(|project, _, _, cx| project.pick(cx))))
            }
        };
        let row = row.when(more, |row| {
            row.child(
                theme::tool(
                    "from",
                    IconName::Gamepad2,
                    lang.t("Play from", "Jouer depuis"),
                )
                .small()
                .dropdown_menu(menu),
            )
        });
        let quit = theme::tool(
            "quit",
            IconName::X,
            lang.t("Close the game", "Fermer le jeu"),
        )
        .small();
        row.child(quit.on_click(cx.listener(|project, _, _, _| {
            if let Some(player) = &mut project.player {
                player.quit()
            }
        })))
        .into_any_element()
    }

    pub fn exporter(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        if let Some(stop) = self.export.clone() {
            let cancel = theme::tool(
                "cancel-export",
                IconName::X,
                lang.t("Cancel the export", "Annuler l'export"),
            )
            .small();
            let cancel = cancel.on_click(move |_, _, _| stop.store(true, Ordering::Relaxed));
            return h_flex()
                .gap_1()
                .child(Spinner::new().small())
                .child(theme::muted("Export", cx))
                .child(cancel)
                .into_any_element();
        }
        let button = theme::tool("export", IconName::Download, "").tooltip_with_action(
            lang.t("Export", "Exporter"),
            &Export,
            KEYS,
        );
        if !export::web() {
            return button
                .on_click(cx.listener(|project, _, window, cx| {
                    project.ask_export(Target::Linux, window, cx)
                }))
                .into_any_element();
        }
        let project = cx.weak_entity();
        button
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                [
                    ("Linux", IconName::Monitor, Target::Linux),
                    ("Web", IconName::Globe, Target::Web),
                ]
                .into_iter()
                .fold(menu, |menu, (name, icon, target)| {
                    let project = project.clone();
                    menu.item(PopupMenuItem::new(name).icon(Icon::new(icon)).on_click(
                        move |_, window, cx| {
                            let _ = project
                                .update(cx, |project, cx| project.ask_export(target, window, cx));
                        },
                    ))
                })
            })
            .into_any_element()
    }
}

impl Render for Project {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drop = cx.theme().drop_target;
        h_flex()
            .size_full()
            .items_start()
            .track_focus(&self.focus)
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop))
            .on_action(cx.listener(|project, _: &Play, _, cx| project.start(None, cx)))
            .on_action(cx.listener(|project, _: &Hold, _, cx| project.hold(cx)))
            .on_action(cx.listener(|project, _: &Step, _, _| project.step()))
            .on_action(cx.listener(|project, _: &Pick, _, cx| project.pick(cx)))
            .on_action(cx.listener(|project, _: &Stop, _, _| {
                if project.busy {
                    project.session.stop()
                }
            }))
            .on_action(cx.listener(|project, _: &Undo, _, cx| project.travel(false, cx)))
            .on_action(cx.listener(|project, _: &Redo, _, cx| project.travel(true, cx)))
            .on_action(cx.listener(|project, _: &Approve, _, cx| project.approve(cx)))
            .on_action(cx.listener(|project, _: &Resume, _, cx| project.resume(cx)))
            .on_action(cx.listener(|project, _: &Fix, _, cx| project.fix(cx)))
            .on_action(
                cx.listener(|project, _: &Import, window, cx| project.ask_import(window, cx)),
            )
            .on_action(cx.listener(|project, _: &Export, window, cx| {
                project.ask_export(Target::Linux, window, cx)
            }))
            .on_action(cx.listener(|project, _: &ShowTasks, _, cx| project.show_tab(0, cx)))
            .on_action(cx.listener(|project, _: &ShowTuning, _, cx| project.show_tab(1, cx)))
            .on_action(cx.listener(|project, _: &ShowHistory, _, cx| project.show_tab(2, cx)))
            .on_action(cx.listener(|project, _: &ShowAssets, _, cx| project.show_tab(3, cx)))
            .child(self.rail(cx))
            .child(self.body(window, cx))
    }
}

/// What a task changed in the code of the game, as a patch.
fn difference(history: &History, id: usize) -> String {
    let files = |entry: Option<&Entry>| -> Files {
        entry
            .and_then(|entry| history.files(entry).ok())
            .unwrap_or_default()
    };
    crate::patch::patch(
        &files(id.checked_sub(1).and_then(|id| history.entries.get(id))),
        &files(history.entries.get(id)),
    )
}
