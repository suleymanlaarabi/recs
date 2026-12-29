//! An open game: conversation, tasks, tuning, history, assets and play.
use super::browser::Purpose;
use super::{ACCENT, APPROVE, BAD, EXPORT, FIX, GOOD, IMPORT, Jobs, Lang, Message, PAUSE, PICK, PLAY, REDO, RESUME, STEP, STOP, Shelf, TABS, UNDO, action, picture};
use crate::draft::{Entry, Files, History};
use crate::export::{self, Target};
use crate::model::{Failure, Usage};
use crate::plan::Plan;
use crate::player::{Player, Said};
use crate::sandbox::Sandbox;
use crate::session::{Attachment, Command, Event, Session};
use crate::tuning::{self, Part};
use eframe::egui::{self, Key, Modifiers, RichText, TextureHandle};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A value goes to the disk when the user stops moving it.
const SETTLE: Duration = Duration::from_millis(300);

enum Item {
    User(String, usize),
    Reply(String),
    Done { id: usize, summary: String, images: Vec<TextureHandle>, warnings: Vec<String> },
    Failed { works: Vec<String>, fails: Vec<String>, proposals: Vec<String> },
    Note(String),
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Waiting,
    Attempt(usize),
    Done,
    Skipped,
    Failed,
}

struct Moved {
    module: String,
    name: String,
    index: usize,
    part: Part,
    at: Instant,
}

pub struct Project {
    pub root: PathBuf,
    lang: Lang,
    jobs: Jobs,
    session: Session,
    shelf: Shelf,
    /// The app opens the browser of files for this.
    pub browse: Option<Purpose>,
    items: Vec<Item>,
    busy: bool,
    status: String,
    usage: Usage,
    plan: Plan,
    states: Vec<State>,
    /// The plan waits, with the tasks to keep.
    review: Option<Vec<bool>>,
    questions: Vec<(String, String, String)>,
    look: Option<(String, TextureHandle)>,
    paused: Option<Failure>,
    unfinished: bool,
    last: Option<(String, Vec<Attachment>)>,
    input: String,
    attached: Vec<(Attachment, Option<TextureHandle>)>,
    tab: usize,
    moved: Vec<Moved>,
    codes: HashMap<usize, Vec<(char, String)>>,
    open_codes: BTreeSet<usize>,
    pictures: HashMap<String, Option<TextureHandle>>,
    player: Option<Player>,
    /// The scenario that the running game started from.
    given: Option<String>,
    ready: bool,
    still: bool,
    picking: bool,
    old: bool,
    crash: Option<String>,
    export: Option<Arc<AtomicBool>>,
}

impl Drop for Project {
    fn drop(&mut self) {
        self.session.stop();
        if let Some(stop) = &self.export {
            stop.store(true, Ordering::Relaxed);
        }
        // What the user just moved is not lost.
        self.settle(true);
    }
}

impl Project {
    pub fn new(root: PathBuf, session: Session, shelf: Shelf, jobs: Jobs, lang: Lang) -> Self {
        let mut project = Self {
            root, lang, jobs, session, shelf, browse: None, items: Vec::new(), busy: true, status: String::new(), usage: Usage::default(),
            plan: Plan::default(), states: Vec::new(), review: None, questions: Vec::new(), look: None, paused: None, unfinished: false,
            last: None, input: String::new(), attached: Vec::new(), tab: 0, moved: Vec::new(), codes: HashMap::new(),
            open_codes: BTreeSet::new(), pictures: HashMap::new(), player: None, given: None, ready: false, still: false, picking: false,
            old: false, crash: None, export: None,
        };
        // The conversation of the earlier sessions, from the tasks they left.
        let entries: Vec<_> = project.shelf.history.entries.iter().filter(|entry| entry.kind == "task").cloned().collect();
        let mut request = String::new();
        for entry in entries.iter().skip(entries.len().saturating_sub(30)) {
            if entry.request != request {
                request.clone_from(&entry.request);
                project.items.push(Item::User(request.clone(), 0));
            }
            let images = entry.images.iter().filter_map(|hash| project.shelf.history.image(hash).ok());
            let images = images.filter_map(|png| project.texture(&png)).collect();
            project.items.push(Item::Done { id: entry.id, summary: entry.summary.clone(), images, warnings: Vec::new() });
        }
        project
    }

    pub fn name(&self) -> String {
        self.root.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn texture(&self, png: &[u8]) -> Option<TextureHandle> {
        Some(self.jobs.ctx.load_texture("picture", picture(png)?, egui::TextureOptions::LINEAR))
    }

    fn refresh(&self) {
        let root = self.root.clone();
        self.jobs.queue(move || Message::Shelf(Box::new(Shelf::read(&root))));
    }

    fn send(&mut self, command: Command) {
        self.settle(true);
        self.busy = true;
        self.paused = None;
        self.session.send(command);
    }

    pub fn request(&mut self, text: String) {
        let attached: Vec<_> = self.attached.drain(..).map(|(object, _)| object).collect();
        self.items.push(Item::User(text.clone(), attached.len()));
        self.last = Some((text.clone(), attached.clone()));
        self.unfinished = false;
        self.plan = Plan::default();
        self.states.clear();
        self.usage = Usage::default();
        self.send(Command::Request(text, attached));
    }

    fn resume(&mut self) {
        if self.unfinished || self.root.join(".forge/work.json").is_file() {
            self.unfinished = false;
            self.send(Command::Resume);
        } else if let Some((text, attached)) = self.last.clone() {
            // It stopped before a plan existed.
            self.send(Command::Request(text, attached));
        }
    }

    pub fn import(&mut self, files: Vec<PathBuf>) {
        let root = self.root.clone();
        self.jobs.queue(move || {
            let results = files.iter().map(|file| crate::assets::import(&root, file)).collect();
            Message::Imported(results, Box::new(Shelf::read(&root)))
        });
    }

    pub fn export(&mut self, folder: PathBuf, target: Target) {
        self.settle(true);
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
            Message::Exported(Sandbox::new().and_then(|sandbox| export::export(&sandbox, &root, &folder, target, &stop)))
        });
    }

    pub fn receive(&mut self, message: Message) {
        match message {
            Message::Shelf(shelf) => self.put(*shelf),
            Message::Tuned(result, shelf) => {
                self.put(*shelf);
                match result {
                    Err(why) => self.items.push(Item::Note(why)),
                    Ok(()) if self.player.is_some() => self.play(self.given.clone()),
                    Ok(()) => {}
                }
            }
            Message::Imported(results, shelf) => {
                self.put(*shelf);
                for result in results {
                    self.items.push(Item::Note(match result {
                        Ok(name) => format!("{} {name}", self.lang.t("Imported:", "Importé :")),
                        Err(why) => why,
                    }));
                }
            }
            Message::Code(id, lines) => drop(self.codes.insert(id, lines)),
            Message::Picture(hash, image) => {
                let handle = image.map(|image| self.jobs.ctx.load_texture("picture", image, egui::TextureOptions::LINEAR));
                self.pictures.insert(hash, handle);
            }
            Message::Exported(result) => {
                self.export = None;
                self.items.push(Item::Note(match result {
                    Ok(path) => format!("{} {}", self.lang.t("Exported to", "Exporté dans"), path.display()),
                    Err(why) => why,
                }));
            }
            _ => {}
        }
    }

    fn put(&mut self, shelf: Shelf) {
        let tuning = std::mem::take(&mut self.shelf.tuning);
        self.shelf = shelf;
        // The value under the mouse is newer than the disk.
        if !self.moved.is_empty() {
            self.shelf.tuning = tuning;
        }
    }

    fn event(&mut self, event: Event) {
        let lang = self.lang;
        match event {
            Event::Status(text) => {
                self.status = match &*text {
                    "planning" => lang.t("Planning", "Je prépare le plan").into(),
                    "checking" => lang.t("Checking the result", "Je vérifie le résultat").into(),
                    _ => text,
                }
            }
            Event::Reply(text) => self.items.push(Item::Reply(text)),
            Event::Questions(list) => self.questions = list.into_iter().map(|(question, default)| (question, default, String::new())).collect(),
            Event::Plan { plan, waiting } => {
                if !waiting && !plan.reply.is_empty() && self.plan.reply != plan.reply {
                    self.items.push(Item::Reply(plan.reply.clone()));
                }
                self.states = vec![State::Waiting; plan.tasks.len()];
                self.review = waiting.then(|| vec![true; plan.tasks.len()]);
                self.plan = plan;
            }
            Event::Task { index, attempt } => {
                for state in self.states.iter_mut().take(index).filter(|state| **state == State::Waiting) {
                    *state = State::Done;
                }
                if let Some(state) = self.states.get_mut(index) {
                    *state = State::Attempt(attempt);
                }
                self.status = lang.t("Working", "Je travaille").into();
            }
            Event::Tool { name, subject } => {
                let what = match &*name {
                    "map" | "view" | "uses" => lang.t("Reading", "Je lis"),
                    "doc" => lang.t("Reading the guide", "Je lis le guide"),
                    "edit" => lang.t("Changing", "Je modifie"),
                    "play" => lang.t("Playing", "Je joue"),
                    "mesh" => lang.t("Looking at", "Je regarde"),
                    "dispute" => lang.t("Discussing the test", "Je conteste le test"),
                    // The check that follows says so.
                    _ => return,
                };
                self.status = format!("{what} {subject}");
            }
            Event::Usage(usage) => self.usage = usage,
            Event::Accepted { id, index, summary, images, warnings } => {
                if let Some(state) = self.states.get_mut(index) {
                    *state = State::Done;
                }
                let images = images.iter().filter_map(|png| self.texture(png)).collect();
                self.items.push(Item::Done { id, summary, images, warnings });
                self.old = self.player.is_some();
                self.refresh();
            }
            Event::Failed { works, fails, proposals } => {
                if let Some(state) = self.states.iter_mut().find(|state| matches!(state, State::Attempt(_))) {
                    *state = State::Failed;
                }
                self.items.push(Item::Failed { works, fails, proposals });
            }
            Event::Paused(failure) => self.paused = Some(failure),
            Event::Interrupted(request) => {
                self.unfinished = true;
                self.items.push(Item::Note(format!("{} {request}", lang.t("Unfinished work:", "Travail interrompu :"))));
            }
            Event::Look { sentence, image } => self.look = self.texture(&image).map(|image| (sentence, image)),
            Event::Moved(summary) => {
                let state = if summary.is_empty() { lang.t("an earlier state", "un état précédent").into() } else { summary };
                self.items.push(Item::Note(format!("{} {state}", lang.t("The game is back at:", "Le jeu est revenu à :"))));
                self.old = self.player.is_some();
                self.refresh();
            }
            Event::Error(why) => self.items.push(Item::Note(why)),
            Event::Idle => {
                self.busy = false;
                self.status.clear();
                self.questions.clear();
                self.review = None;
                self.look = None;
            }
        }
    }

    fn play(&mut self, given: Option<String>) {
        self.player = None;
        (self.ready, self.still, self.picking, self.old, self.crash) = (false, false, false, false, None);
        let ctx = self.jobs.ctx.clone();
        let started = Sandbox::new().and_then(|sandbox| Player::start(&sandbox, &self.root, given.as_deref(), move || ctx.request_repaint()));
        self.given = given;
        match started {
            Ok(player) => self.player = Some(player),
            Err(why) => self.crash = Some(why),
        }
    }

    fn watch(&mut self) {
        while let Some(said) = self.player.as_mut().and_then(Player::poll) {
            match said {
                Said::Ready => self.ready = true,
                Said::Picked(object) => {
                    self.picking = false;
                    let image = object.image.as_deref().and_then(|png| self.texture(png));
                    self.attached.push((object, image));
                    self.jobs.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Said::Unpicked => self.picking = false,
                Said::Closed(error) => {
                    self.player = None;
                    self.crash = error;
                }
            }
        }
    }

    /// Write the values that the user finished moving, or all of them.
    fn settle(&mut self, now: bool) {
        let ready = |moved: &Moved| now || moved.at.elapsed() >= SETTLE;
        let list: Vec<_> = self.moved.extract_if(.., |moved| ready(moved)).collect();
        if !self.moved.is_empty() {
            self.jobs.ctx.request_repaint_after(SETTLE);
        }
        if list.is_empty() {
            return;
        }
        let root = self.root.clone();
        self.jobs.queue(move || {
            let results = list.iter().map(|moved| tuning::set(&root, &moved.module, &moved.name, moved.index, &moved.part));
            let result = results.fold(Ok(()), |all, one| all.and(one));
            Message::Tuned(result, Box::new(Shelf::read(&root)))
        });
    }

    pub fn show(&mut self, ctx: &egui::Context, blocked: bool) {
        while let Ok(event) = self.session.events.try_recv() {
            self.event(event);
        }
        self.watch();
        self.settle(false);
        egui::SidePanel::left("side").default_width(350.0).show(ctx, |ui| {
            // A dialog in front keeps the shortcuts for itself.
            if blocked {
                ui.disable();
            }
            self.side(ui);
        });
        egui::TopBottomPanel::bottom("input").resizable(true).show(ctx, |ui| {
            if blocked {
                ui.disable();
            }
            self.bottom(ui, blocked);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| self.center(ui, blocked));
        });
    }

    fn side(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.horizontal_wrapped(|ui| {
            let names = [lang.t("Tasks", "Tâches"), lang.t("Tuning", "Réglages"), lang.t("History", "Historique"), lang.t("Assets", "Fichiers")];
            for (index, name) in names.into_iter().enumerate() {
                let label = ui.selectable_label(self.tab == index, name).on_hover_text(ui.ctx().format_shortcut(&TABS[index]));
                if label.clicked() || ui.input_mut(|input| input.consume_shortcut(&TABS[index])) {
                    self.tab = index;
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt(self.tab).auto_shrink([false, false]).show(ui, |ui| match self.tab {
            0 => self.tasks(ui),
            1 => self.tuning(ui),
            2 => self.history(ui),
            _ => self.assets(ui),
        });
    }

    fn tasks(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        if self.plan.tasks.is_empty() {
            ui.weak(lang.t("The tasks of your next request appear here.", "Les tâches de ta prochaine demande s'affichent ici."));
        }
        let running = self.states.iter().position(|state| matches!(state, State::Attempt(_)));
        let mut skip = None;
        for (index, task) in self.plan.tasks.iter_mut().enumerate() {
            let state = self.states.get(index).copied().unwrap_or(State::Waiting);
            let (mark, color) = match state {
                State::Waiting => ("○", ui.visuals().weak_text_color()),
                State::Attempt(_) => ("▶", ACCENT),
                State::Done => ("✔", GOOD),
                State::Skipped => ("–", ui.visuals().weak_text_color()),
                State::Failed => ("✖", BAD),
            };
            ui.horizontal_top(|ui| {
                match &mut self.review {
                    Some(keep) => {
                        ui.checkbox(&mut keep[index], "");
                        ui.add(egui::TextEdit::multiline(&mut task.goal).desired_rows(2).desired_width(f32::INFINITY));
                    }
                    None => {
                        ui.colored_label(color, mark);
                        ui.vertical(|ui| {
                            ui.label(&task.goal);
                            if let State::Attempt(attempt @ 2..) = state {
                                ui.weak(format!("{} {attempt}", lang.t("Attempt", "Essai")));
                            }
                            let later = self.busy && state == State::Waiting && running.is_some_and(|running| index > running);
                            if later && ui.small_button(lang.t("Leave out", "Retirer")).clicked() {
                                skip = Some(index);
                            }
                        });
                    }
                }
            });
            for requirement in task.requirements.iter().filter_map(|number| self.plan.requirements.get(*number)) {
                ui.indent((index, requirement), |ui| ui.weak(requirement));
            }
            ui.add_space(4.0);
        }
        if let Some(index) = skip {
            self.states[index] = State::Skipped;
            self.session.send(Command::Skip(index));
        }
    }

    fn tuning(&mut self, ui: &mut egui::Ui) {
        let mut module = "";
        for item in &mut self.shelf.tuning {
            if item.module != module {
                module = &item.module;
                ui.add_space(6.0);
                ui.strong(module);
            }
            ui.label(&item.name);
            if !item.comment.is_empty() {
                ui.weak(&item.comment);
            }
            ui.horizontal_wrapped(|ui| {
                for (index, (_, part)) in item.parts.iter_mut().enumerate() {
                    let id = ui.id().with((&item.module, &item.name, index));
                    let changed = match part {
                        Part::Number { value, whole, suffix } => {
                            // The ends follow the value once the user lets go. They never limit it.
                            let end = ui.data_mut(|data| *data.get_temp_mut_or(id, usual(*value)));
                            let mut slider = egui::Slider::new(value, end.0..=end.1).clamping(egui::SliderClamping::Never).suffix(&*suffix).update_while_editing(false);
                            slider = if *whole { slider.integer() } else { slider.max_decimals(6) };
                            let answer = ui.add(slider);
                            if !answer.dragged() && !answer.has_focus() && (*value < end.0 || *value > end.1) {
                                ui.data_mut(|data| data.insert_temp(id, usual(*value)));
                            }
                            answer.changed()
                        }
                        Part::Color(color) => ui.color_edit_button_srgb(color).changed(),
                        Part::Switch(on) => ui.checkbox(on, "").changed(),
                    };
                    if changed {
                        let same = |moved: &&mut Moved| moved.module == item.module && moved.name == item.name && moved.index == index;
                        let next = Moved { module: item.module.clone(), name: item.name.clone(), index, part: part.clone(), at: Instant::now() };
                        match self.moved.iter_mut().find(same) {
                            Some(moved) => *moved = next,
                            None => self.moved.push(next),
                        }
                        ui.ctx().request_repaint_after(SETTLE);
                    }
                }
            });
        }
    }

    fn history(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.horizontal(|ui| {
            if action(ui, !self.busy && self.shelf.history.can(false), lang.t("Undo", "Annuler"), UNDO) {
                self.send(Command::Undo);
            }
            if action(ui, !self.busy && self.shelf.history.can(true), lang.t("Redo", "Rétablir"), REDO) {
                self.send(Command::Redo);
            }
        });
        for entry in self.shelf.history.entries.iter().rev().take(200) {
            let kind = match &*entry.kind {
                "start" => lang.t("Start", "Départ"),
                "manual" => lang.t("Changed by hand", "Modifié à la main"),
                "undo" => lang.t("Undo, back to:", "Annulé, retour à :"),
                "redo" => lang.t("Redo:", "Rétabli :"),
                _ => "",
            };
            ui.separator();
            ui.weak(ago(lang, entry.time));
            ui.label(format!("{kind} {}", entry.summary).trim());
            let Some(hash) = entry.images.first() else { continue };
            match self.pictures.get(hash) {
                Some(Some(image)) => drop(ui.add(egui::Image::new(image).max_width(180.0))),
                Some(None) => {}
                None => {
                    self.pictures.insert(hash.clone(), None);
                    let (root, hash) = (self.root.clone(), hash.clone());
                    self.jobs.queue(move || {
                        let png = History::open(&root).image(&hash).ok();
                        Message::Picture(hash, png.and_then(|png| picture(&png)))
                    });
                }
            }
        }
    }

    fn assets(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        ui.weak(lang.t("Drop WAV, PNG or MZ2 files on the window, or import them.", "Dépose des fichiers WAV, PNG ou MZ2 sur la fenêtre, ou importe-les."));
        if action(ui, true, lang.t("Import…", "Importer…"), IMPORT) {
            self.browse = Some(Purpose::Import);
        }
        for asset in &self.shelf.assets {
            ui.label(asset);
        }
    }

    fn center(&mut self, ui: &mut egui::Ui, blocked: bool) {
        let lang = self.lang;
        if self.items.is_empty() {
            ui.weak(lang.t("Describe what you want in the game.", "Décris ce que tu veux dans le jeu."));
        }
        let (mut undo, mut ask, mut code) = (None, None, None);
        for (index, item) in self.items.iter().enumerate() {
            ui.push_id(index, |ui| match item {
                Item::User(text, objects) => {
                    egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8).inner_margin(10).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.strong(text);
                        if *objects > 0 {
                            ui.weak(format!("{objects} {}", lang.t("attached objects", "objets joints")));
                        }
                    });
                }
                Item::Reply(text) | Item::Note(text) => drop(ui.label(text)),
                Item::Done { id, summary, images, warnings } => {
                    ui.horizontal_top(|ui| {
                        ui.colored_label(GOOD, "✔");
                        ui.add(egui::Label::new(summary).wrap());
                    });
                    for warning in warnings {
                        ui.colored_label(ACCENT, warning);
                    }
                    ui.horizontal_wrapped(|ui| {
                        for image in images {
                            ui.add(egui::Image::new(image).max_width(360.0).corner_radius(6));
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!self.busy, egui::Button::new(lang.t("Undo", "Annuler")).small()).clicked() {
                            undo = Some(*id);
                        }
                        let open = self.open_codes.contains(id);
                        if ui.small_button(if open { lang.t("Hide code", "Cacher le code") } else { lang.t("Show code", "Voir le code") }).clicked() {
                            code = Some(*id);
                        }
                    });
                    if self.open_codes.contains(id) {
                        for (mark, line) in self.codes.get(id).into_iter().flatten() {
                            let color = match mark {
                                '+' => GOOD,
                                '-' => BAD,
                                '@' => ACCENT,
                                _ => ui.visuals().weak_text_color(),
                            };
                            ui.add(egui::Label::new(RichText::new(format!("{mark} {line}")).monospace().color(color)).wrap());
                        }
                    }
                }
                Item::Failed { works, fails, proposals } => {
                    ui.colored_label(BAD, lang.t("I could not finish this. Your game did not change.", "Je n'ai pas réussi. Ton jeu n'a pas changé."));
                    for line in works {
                        ui.label(format!("✔ {line}"));
                    }
                    for line in fails {
                        ui.label(format!("✖ {line}"));
                    }
                    ui.weak(lang.t("You can ask for a part:", "Tu peux demander une partie :"));
                    for proposal in proposals {
                        if ui.add_enabled(!self.busy, egui::Button::new(proposal).wrap()).clicked() {
                            ask = Some(proposal.clone());
                        }
                    }
                }
            });
            ui.add_space(6.0);
        }
        if let Some(id) = undo {
            self.send(Command::Before(id));
        }
        if let Some(text) = ask {
            self.request(text);
        }
        if let Some(id) = code && !self.open_codes.remove(&id) {
            self.open_codes.insert(id);
            let root = self.root.clone();
            self.jobs.queue(move || Message::Code(id, difference(&History::open(&root), id)));
        }
        if !blocked {
            self.dialog(ui);
        }
    }

    /// What Forge waits for.
    fn dialog(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        if !self.questions.is_empty() {
            for (question, default, answer) in &mut self.questions {
                ui.strong(&*question);
                ui.add(egui::TextEdit::singleline(answer).hint_text(&*default).desired_width(f32::INFINITY));
            }
            if action(ui, true, lang.t("Answer", "Répondre"), APPROVE) {
                let answers = self.questions.drain(..).map(|(_, default, answer)| if answer.trim().is_empty() { default } else { answer }).collect();
                self.session.send(Command::Answers(answers));
            }
        }
        if let Some(keep) = self.review.clone() {
            ui.label(&self.plan.reply);
            ui.label(lang.t("Read the tasks on the left, change or leave out what you want, then start.", "Lis les tâches à gauche, change ou retire ce que tu veux, puis lance."));
            if action(ui, keep.contains(&true), lang.t("Start", "Lancer"), APPROVE) {
                self.tab = 0;
                self.review = None;
                let mut plan = self.plan.clone();
                let mut keep = keep.into_iter();
                plan.tasks.retain(|_| keep.next() == Some(true));
                self.session.send(Command::Approve(Box::new(plan)));
            }
        }
        if let Some((sentence, image)) = &self.look {
            ui.strong(format!("{} {sentence}", lang.t("Is this true in the picture?", "Est-ce vrai sur l'image ?")));
            ui.add(egui::Image::new(image).max_width(560.0));
            let mut answer = None;
            ui.horizontal(|ui| {
                if action(ui, true, lang.t("Yes", "Oui"), APPROVE) {
                    answer = Some(true);
                }
                if ui.button(lang.t("No", "Non")).clicked() {
                    answer = Some(false);
                }
            });
            if let Some(yes) = answer {
                self.look = None;
                self.session.send(Command::Decide(yes));
            }
        }
        let paused = self.paused.as_ref().map(|failure| lang.failure(failure));
        if !self.busy && (paused.is_some() || self.unfinished) {
            if let Some(why) = paused {
                ui.colored_label(ACCENT, format!("{} {why}", lang.t("Paused:", "En pause :")));
            }
            if self.paused == Some(Failure::PlanLimit) {
                ui.hyperlink("https://chatgpt.com/settings/usage");
            }
            ui.horizontal(|ui| {
                if action(ui, true, lang.t("Resume", "Reprendre"), RESUME) {
                    self.resume();
                }
                if ui.button(lang.t("Give up this work", "Abandonner ce travail")).clicked() {
                    self.unfinished = false;
                    self.send(Command::Discard);
                }
            });
        }
    }

    fn bottom(&mut self, ui: &mut egui::Ui, blocked: bool) {
        let lang = self.lang;
        ui.add_space(4.0);
        if let Some(error) = self.crash.clone() {
            ui.colored_label(BAD, lang.t("The game stopped:", "Le jeu s'est arrêté :"));
            egui::ScrollArea::vertical().id_salt("crash").max_height(120.0).show(ui, |ui| ui.monospace(error.trim()));
            ui.horizontal(|ui| {
                if action(ui, !self.busy && !blocked, lang.t("Fix", "Corriger"), FIX) {
                    self.crash = None;
                    self.request(format!("{}\n{}", lang.t("Fix this error of the running game:", "Corrige cette erreur du jeu en marche :"), error.trim()));
                }
                if ui.button(lang.t("Close", "Fermer")).clicked() {
                    self.crash = None;
                }
            });
        }
        if self.old {
            ui.horizontal(|ui| {
                ui.colored_label(ACCENT, lang.t("The game changed.", "Le jeu a changé."));
                if ui.button(lang.t("Reload", "Recharger")).clicked() {
                    self.play(self.given.clone());
                }
            });
        }
        self.controls(ui, blocked);
        if !self.attached.is_empty() {
            ui.horizontal_wrapped(|ui| {
                self.attached.retain(|(object, image)| {
                    let name = object.text.lines().next().unwrap_or("");
                    if let Some(image) = image {
                        ui.add(egui::Image::new(image).max_height(48.0));
                    }
                    !ui.button(format!("{name} ✖")).on_hover_text(&object.text).clicked()
                });
            });
        }
        // Enter sends, Shift+Enter starts a line.
        let id = ui.id().with("request");
        let ready = !self.busy && !blocked && !self.input.trim().is_empty();
        let enter = ready && ui.memory(|memory| memory.has_focus(id)) && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        let hint = lang.t("A feature, a fix, a look…", "Une fonction, une correction, un style…");
        egui::ScrollArea::vertical().id_salt("text").max_height(180.0).show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut self.input).id(id).hint_text(hint).desired_rows(2).desired_width(f32::INFINITY));
        });
        ui.horizontal(|ui| {
            if self.busy {
                if action(ui, !blocked, "■ Stop", STOP) {
                    self.session.stop();
                }
                ui.spinner();
                ui.add(egui::Label::new(&self.status).truncate());
            } else if ui.add_enabled(ready, egui::Button::new(RichText::new(lang.t("Send", "Envoyer")).strong())).clicked() || enter {
                let text = std::mem::take(&mut self.input).trim().to_owned();
                self.request(text);
            }
            if self.usage.input > 0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(format!("{}k tokens", (self.usage.input + self.usage.output).div_ceil(1000)));
                });
            }
        });
        ui.add_space(4.0);
    }

    fn controls(&mut self, ui: &mut egui::Ui, blocked: bool) {
        let lang = self.lang;
        ui.horizontal_wrapped(|ui| {
            let playing = self.player.is_some();
            if action(ui, !blocked, if playing { lang.t("↻ Restart", "↻ Relancer") } else { lang.t("▶ Play", "▶ Jouer") }, PLAY) {
                self.settle(true);
                self.play(None);
            }
            let mut from = None;
            if !self.shelf.scenarios.is_empty() {
                ui.menu_button(lang.t("Play from…", "Jouer depuis…"), |ui| {
                    for name in &self.shelf.scenarios {
                        if ui.button(name.replace('_', " ")).clicked() {
                            from = Some(name.clone());
                            ui.close();
                        }
                    }
                });
            }
            if from.is_some() {
                self.settle(true);
                self.play(from);
            }
            if playing && !self.ready {
                ui.spinner();
            }
            let on = playing && self.ready && !blocked;
            if on && action(ui, true, if self.still { lang.t("Continue", "Continuer") } else { lang.t("Pause", "Pause") }, PAUSE) {
                self.still = !self.still;
                self.player.as_mut().unwrap().pause(self.still);
            }
            if on && self.still && action(ui, true, lang.t("One tick", "Un pas"), STEP) {
                self.player.as_mut().unwrap().step();
            }
            let text = if self.picking { lang.t("Click in the game…", "Clique dans le jeu…") } else { lang.t("⌖ Pick", "⌖ Désigner") };
            if on && action(ui, true, text, PICK) {
                self.picking = !self.picking;
                self.player.as_mut().unwrap().pick(self.picking);
            }
            if on && ui.button(lang.t("Close the game", "Fermer le jeu")).clicked() {
                self.player.as_mut().unwrap().quit();
            }
            if let Some(stop) = &self.export {
                ui.spinner();
                if ui.button(lang.t("Cancel the export", "Annuler l'export")).clicked() {
                    stop.store(true, Ordering::Relaxed);
                }
            } else {
                if action(ui, !blocked, lang.t("Export…", "Exporter…"), EXPORT) {
                    self.browse = Some(Purpose::Linux);
                }
                if export::web() && ui.button(lang.t("Export for the web…", "Exporter pour le web…")).clicked() {
                    self.browse = Some(Purpose::Web);
                }
            }
        });
    }
}

/// The usual range of a slider, around the present value.
fn usual(value: f64) -> (f64, f64) {
    match value {
        0.0 => (-1.0, 1.0),
        value if value > 0.0 => (0.0, value * 2.0),
        value => (value * 2.0, 0.0),
    }
}

fn ago(lang: Lang, time: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs());
    let (count, unit) = match now.saturating_sub(time) {
        0..60 => return lang.t("just now", "à l'instant").into(),
        s @ 60..3600 => (s / 60, "min"),
        s @ 3600..86400 => (s / 3600, "h"),
        s => (s / 86400, lang.t("d", "j")),
    };
    if lang == Lang::Fr { format!("il y a {count} {unit}") } else { format!("{count} {unit} ago") }
}

/// What a task changed in the text files of the game.
fn difference(history: &History, id: usize) -> Vec<(char, String)> {
    let files = |entry: Option<&Entry>| -> Files { entry.and_then(|entry| history.files(entry).ok()).unwrap_or_default() };
    let old = files(id.checked_sub(1).and_then(|id| history.entries.get(id)));
    let new = files(history.entries.get(id));
    let mut out = Vec::new();
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        if old.get(name) == new.get(name) || !name.ends_with(".ecs") {
            continue;
        }
        let text = |files: &Files| files.get(name).map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default();
        out.push(('@', name.clone()));
        out.extend(lines(&text(&old), &text(&new)));
    }
    out
}

/// Removed and added lines, with two lines around them.
fn lines(old: &str, new: &str) -> Vec<(char, String)> {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    let mut all: Vec<(char, &str)> = old[..start].iter().map(|line| (' ', *line)).collect();
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        // Too long to align: show both whole.
        all.extend(a.iter().map(|line| ('-', *line)).chain(b.iter().map(|line| ('+', *line))));
    } else {
        // Longest common subsequence, from the end.
        let width = b.len() + 1;
        let mut best = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                best[i * width + j] = if a[i] == b[j] { best[(i + 1) * width + j + 1] + 1 } else { best[(i + 1) * width + j].max(best[i * width + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                all.push((' ', a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j == b.len() || i < a.len() && best[(i + 1) * width + j] >= best[i * width + j + 1] {
                all.push(('-', a[i]));
                i += 1;
            } else {
                all.push(('+', b[j]));
                j += 1;
            }
        }
    }
    all.extend(old[old.len() - end..].iter().map(|line| (' ', *line)));
    let near = |index: usize| all[index.saturating_sub(2)..(index + 3).min(all.len())].iter().any(|(mark, _)| *mark != ' ');
    (0..all.len()).filter(|&index| near(index)).map(|index| (all[index].0, all[index].1.to_owned())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_difference_shows_the_changed_lines_and_their_surroundings() {
        let shown: String = lines("a\nb\nc\nd\ne\nf\n", "a\nb\nc\nD\ne\nf\ng\n").iter().map(|(mark, line)| format!("{mark}{line}|")).collect();
        assert_eq!(shown, " b| c|-d|+D| e| f|+g|");
        assert!(lines("same", "same").is_empty());
    }

    #[test]
    fn the_range_of_a_slider_contains_any_value() {
        for value in [0.0, 1e-9, -3.0, 5000.0] {
            let (low, high) = usual(value);
            assert!(low <= value && value <= high && low < high);
        }
    }
}
