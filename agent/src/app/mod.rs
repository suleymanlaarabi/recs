//! The desktop app. It draws and sends commands: the compiler, the model, the
//! disk and the game work in other threads.
mod browser;
mod home;
mod project;

use crate::auth::{Auth, AuthError, Endpoints, open_browser, state_folder};
use crate::draft::History;
use crate::export::Target;
use crate::model::{Client, Failure, Model};
use crate::session::{Connect, Session};
use crate::tuning::{self, Tuning};
use crate::world::World;
use browser::{Browser, Purpose};
use eframe::egui::{self, Color32, ColorImage, Key, KeyboardShortcut, Modifiers, RichText};
use project::Project;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

pub const GOOD: Color32 = Color32::from_rgb(0x4a, 0xc2, 0x7a);
pub const BAD: Color32 = Color32::from_rgb(0xe8, 0x5d, 0x5d);
pub const ACCENT: Color32 = Color32::from_rgb(0xf0, 0xa0, 0x3c);

/// The language of the interface. Both texts stand side by side in the code.
#[derive(Clone, Copy, PartialEq)]
pub enum Lang {
    En,
    Fr,
}

impl Lang {
    pub fn system() -> Self {
        let set = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|name| std::env::var(name).ok()).find(|value| !value.is_empty());
        if set.is_some_and(|value| value.starts_with("fr")) { Self::Fr } else { Self::En }
    }

    pub fn t(self, en: &'static str, fr: &'static str) -> &'static str {
        if self == Self::Fr { fr } else { en }
    }

    pub fn failure(self, failure: &Failure) -> String {
        if self == Self::En {
            return failure.to_string();
        }
        match failure {
            Failure::Network(why) => format!("OpenAI est injoignable : {why}"),
            Failure::PlanLimit => "la limite de ton abonnement ChatGPT est atteinte. Le travail reprendra où il s'est arrêté".into(),
            Failure::SignIn => "connecte-toi de nouveau avec ChatGPT".into(),
            Failure::NotEligible => "ce compte ChatGPT ne peut pas prêter son abonnement à une application : il faut une offre payante éligible, et un espace de travail peut l'interdire".into(),
            Failure::Cancelled => "arrêté".into(),
            Failure::TooLong => "la réponse du modèle était trop longue".into(),
            Failure::Other(why) => why.clone(),
        }
    }
}

const fn keys(modifiers: Modifiers, key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(modifiers, key)
}

pub const PLAY: KeyboardShortcut = keys(Modifiers::NONE, Key::F5);
pub const PAUSE: KeyboardShortcut = keys(Modifiers::NONE, Key::F6);
pub const STEP: KeyboardShortcut = keys(Modifiers::NONE, Key::F7);
pub const PICK: KeyboardShortcut = keys(Modifiers::NONE, Key::F8);
pub const STOP: KeyboardShortcut = keys(Modifiers::NONE, Key::Escape);
// Ctrl+Z stays with the text that the user writes.
pub const UNDO: KeyboardShortcut = keys(Modifiers::COMMAND.plus(Modifiers::ALT), Key::Z);
pub const REDO: KeyboardShortcut = keys(Modifiers::COMMAND.plus(Modifiers::ALT), Key::Y);
pub const APPROVE: KeyboardShortcut = keys(Modifiers::COMMAND, Key::Enter);
pub const RESUME: KeyboardShortcut = keys(Modifiers::COMMAND, Key::R);
pub const FIX: KeyboardShortcut = keys(Modifiers::COMMAND, Key::F);
pub const IMPORT: KeyboardShortcut = keys(Modifiers::COMMAND, Key::I);
pub const EXPORT: KeyboardShortcut = keys(Modifiers::COMMAND, Key::E);
pub const OPEN: KeyboardShortcut = keys(Modifiers::COMMAND, Key::O);
pub const HOME: KeyboardShortcut = keys(Modifiers::COMMAND, Key::H);
pub const TABS: [KeyboardShortcut; 4] =
    [keys(Modifiers::COMMAND, Key::Num1), keys(Modifiers::COMMAND, Key::Num2), keys(Modifiers::COMMAND, Key::Num3), keys(Modifiers::COMMAND, Key::Num4)];

/// A button with its shortcut in the tooltip. The shortcut works when the
/// button is enabled.
pub fn action(ui: &mut egui::Ui, on: bool, text: impl Into<egui::WidgetText>, shortcut: KeyboardShortcut) -> bool {
    let on = on && ui.is_enabled();
    let button = ui.add_enabled(on, egui::Button::new(text)).on_hover_text(ui.ctx().format_shortcut(&shortcut));
    button.clicked() || on && ui.input_mut(|input| input.consume_shortcut(&shortcut))
}

/// What the disk knows about a game.
pub struct Shelf {
    pub history: History,
    pub tuning: Vec<Tuning>,
    pub assets: Vec<String>,
    pub scenarios: Vec<String>,
}

impl Shelf {
    fn read(game: &Path) -> Self {
        Self {
            history: History::open(game),
            tuning: tuning::list(&World::load(game)),
            assets: crate::plan::assets(game),
            scenarios: crate::tools::run::scenarios(game),
        }
    }
}

pub enum Message {
    Opened(Box<Result<(PathBuf, Session, Shelf), String>>),
    Shelf(Box<Shelf>),
    Tuned(Result<(), String>, Box<Shelf>),
    Imported(Vec<Result<String, String>>, Box<Shelf>),
    /// Lines of the difference of a task, with their mark.
    Code(usize, Vec<(char, String)>),
    Picture(String, Option<ColorImage>),
    Exported(Result<PathBuf, String>),
    Address(String),
    SignedIn(Result<(), AuthError>),
    SignedOut(Result<bool, AuthError>),
}

/// Work outside the drawing thread.
#[derive(Clone)]
pub struct Jobs {
    out: Sender<(u64, Message)>,
    queue: Sender<Box<dyn FnOnce() + Send>>,
    pub ctx: egui::Context,
    /// Answers for a game that was closed are dropped.
    pub serial: u64,
}

impl Jobs {
    fn new(ctx: egui::Context) -> (Self, Receiver<(u64, Message)>) {
        let (out, inbox) = channel();
        let (queue, jobs) = channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || jobs.iter().for_each(|job| job()));
        (Self { out, queue, ctx, serial: 0 }, inbox)
    }

    pub fn say(&self, message: Message) {
        let _ = self.out.send((self.serial, message));
        self.ctx.request_repaint();
    }

    /// One after the other, in the order of the calls.
    pub fn queue(&self, job: impl FnOnce() -> Message + Send + 'static) {
        let jobs = self.clone();
        let _ = self.queue.send(Box::new(move || jobs.say(job())));
    }

    pub fn thread(&self, job: impl FnOnce(&Jobs) -> Message + Send + 'static) {
        let jobs = self.clone();
        std::thread::spawn(move || {
            let message = job(&jobs);
            jobs.say(message);
        });
    }
}

/// How sessions reach the model. Tests give an actor.
pub type Source = Box<dyn Fn() -> Connect>;

struct Login {
    stop: Arc<AtomicBool>,
    address: String,
}

pub struct App {
    lang: Lang,
    state: PathBuf,
    source: Source,
    jobs: Jobs,
    inbox: Receiver<(u64, Message)>,
    signed_in: bool,
    account: Option<String>,
    login: Option<Login>,
    recent: Vec<PathBuf>,
    home: home::Home,
    browser: Option<Browser>,
    opening: bool,
    /// The first request of a new game.
    first: Option<String>,
    project: Option<Project>,
    notice: Option<String>,
}

fn auth(state: &Path) -> Auth {
    Auth::new(state.to_owned(), Endpoints::default())
}

pub fn picture(png: &[u8]) -> Option<ColorImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    let size = [info.width as usize, info.height as usize];
    pixels.truncate(info.buffer_size());
    if info.color_type.samples() == 2 {
        pixels = pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect();
    }
    Some(ColorImage::from_rgba_unmultiplied(size, &pixels))
}

impl App {
    pub fn new(ctx: &egui::Context, lang: Lang, state: PathBuf, source: Source) -> Self {
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            for (_, font) in &mut style.text_styles {
                font.size *= 1.1;
            }
            style.visuals.selection.bg_fill = Color32::from_rgb(0x8a, 0x55, 0x12);
            style.visuals.hyperlink_color = ACCENT;
        });
        let (jobs, inbox) = Jobs::new(ctx.clone());
        let saved: Value = std::fs::read(state.join("app.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null);
        let recent = saved["recent"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
        let auth = auth(&state);
        Self {
            lang, source, jobs, inbox, signed_in: auth.signed_in(), account: auth.account(), login: None, recent,
            home: home::Home::default(), browser: None, opening: false, first: None, project: None, notice: None, state,
        }
    }

    pub fn open(&mut self, game: &Path) {
        self.close();
        self.opening = true;
        let (game, connect) = (game.to_owned(), (self.source)());
        self.jobs.thread(move |jobs| {
            let ctx = jobs.ctx.clone();
            let opened = Session::open(&game, connect, false, move || ctx.request_repaint());
            let root = game.canonicalize().unwrap_or(game);
            Message::Opened(Box::new(opened.map(|session| {
                let shelf = Shelf::read(&root);
                (root, session, shelf)
            })))
        });
    }

    /// The work of the agent stops and can resume later.
    fn close(&mut self) {
        self.jobs.serial += 1;
        self.opening = false;
        self.project = None;
    }

    fn sign_in(&mut self) {
        let stop = Arc::new(AtomicBool::new(false));
        self.login = Some(Login { stop: stop.clone(), address: String::new() });
        let state = self.state.clone();
        self.jobs.thread(move |jobs| {
            let show = |url: &str| {
                jobs.say(Message::Address(url.into()));
                open_browser(url);
            };
            Message::SignedIn(auth(&state).login(show, &stop))
        });
    }

    fn receive(&mut self) {
        while let Ok((serial, message)) = self.inbox.try_recv() {
            match message {
                // The account does not depend on the game.
                Message::Address(url) => {
                    if let Some(login) = &mut self.login {
                        login.address = url;
                    }
                }
                Message::SignedIn(result) => {
                    self.login = None;
                    match result {
                        Ok(()) => self.notice = None,
                        Err(AuthError::Cancelled) => {}
                        Err(why) => self.notice = Some(self.lang.failure(&match why {
                            AuthError::Network(why) => Failure::Network(why),
                            why => Failure::Other(why.to_string()),
                        })),
                    }
                    self.account();
                }
                Message::SignedOut(result) => {
                    self.account();
                    self.notice = match result {
                        Ok(true) => None,
                        Ok(false) => Some(self.lang.t(
                            "Signed out here, but OpenAI did not confirm. You can disconnect RECS Forge in the settings of ChatGPT.",
                            "Déconnecté ici, mais OpenAI n'a pas confirmé. Tu peux déconnecter RECS Forge dans les réglages de ChatGPT.",
                        ).into()),
                        Err(why) => Some(why.to_string()),
                    };
                }
                _ if serial != self.jobs.serial => {}
                Message::Opened(result) => {
                    self.opening = false;
                    match *result {
                        Ok((root, session, shelf)) => {
                            self.remember(&root);
                            let mut project = Project::new(root, session, shelf, self.jobs.clone(), self.lang);
                            if let Some(first) = self.first.take() {
                                project.request(first);
                            }
                            self.project = Some(project);
                        }
                        Err(why) => {
                            self.first = None;
                            self.notice = Some(why);
                        }
                    }
                }
                message => {
                    if let Some(project) = &mut self.project {
                        project.receive(message);
                    }
                }
            }
        }
    }

    fn account(&mut self) {
        let auth = auth(&self.state);
        self.signed_in = auth.signed_in();
        self.account = auth.account();
    }

    fn remember(&mut self, game: &Path) {
        self.recent.retain(|path| path != game);
        self.recent.insert(0, game.to_owned());
        let list: Vec<_> = self.recent.iter().filter_map(|path| path.to_str()).collect();
        if let Err(e) = crate::draft::write(&self.state.join("app.json"), json!({"recent": list}).to_string().as_bytes()) {
            self.notice = Some(e.to_string());
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        self.receive();
        self.bar(ctx);
        if let Some(text) = self.notice.clone() {
            egui::TopBottomPanel::top("notice").show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("✖").clicked() {
                        self.notice = None;
                    }
                    ui.label(text);
                });
            });
        }
        let blocked = self.browser.is_some();
        match &mut self.project {
            Some(project) => {
                let asked = ctx.input(|input| input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect::<Vec<_>>());
                if !asked.is_empty() {
                    project.import(asked);
                }
                project.show(ctx, blocked);
                if let Some(purpose) = project.browse.take() {
                    self.browser = Some(Browser::new(purpose));
                }
            }
            None => self.home(ctx),
        }
        self.browse(ctx);
    }

    fn bar(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        egui::TopBottomPanel::top("bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("RECS Forge").strong().color(ACCENT));
                if self.project.is_some() && action(ui, true, lang.t("Games", "Jeux"), HOME) {
                    self.close();
                }
                if action(ui, true, lang.t("Open…", "Ouvrir…"), OPEN) {
                    self.browser = Some(Browser::new(Purpose::Open));
                }
                if let Some(project) = &self.project {
                    ui.label(RichText::new(project.name()).strong()).on_hover_text(project.root.display().to_string());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(login) = &self.login {
                        if ui.button(lang.t("Cancel", "Annuler")).clicked() {
                            login.stop.store(true, Ordering::Relaxed);
                        }
                        if !login.address.is_empty() && ui.button(lang.t("Copy the address", "Copier l'adresse")).clicked() {
                            ui.ctx().copy_text(login.address.clone());
                        }
                        ui.label(lang.t("Finish in your browser", "Termine dans ton navigateur"));
                        ui.spinner();
                    } else if self.signed_in {
                        let name = self.account.clone().unwrap_or_else(|| "ChatGPT".into());
                        ui.menu_button(name, |ui| {
                            if ui.button(lang.t("Sign out", "Se déconnecter")).clicked() {
                                let state = self.state.clone();
                                self.jobs.thread(move |_| Message::SignedOut(auth(&state).logout()));
                                ui.close();
                            }
                        });
                    } else if ui.button(RichText::new(lang.t("Sign in with ChatGPT", "Se connecter avec ChatGPT")).strong()).clicked() {
                        self.sign_in();
                    }
                });
            });
        });
    }

    fn browse(&mut self, ctx: &egui::Context) {
        let Some(browser) = &mut self.browser else { return };
        let Some(choice) = browser.show(ctx, self.lang) else { return };
        let purpose = browser.purpose;
        self.browser = None;
        let Some(path) = choice else { return };
        match purpose {
            Purpose::Open => self.open(&path),
            Purpose::Place => self.home.place = path.display().to_string(),
            Purpose::Import => {
                if let Some(project) = &mut self.project {
                    project.import(vec![path]);
                }
            }
            Purpose::Linux | Purpose::Web => {
                if let Some(project) = &mut self.project {
                    project.export(path, if purpose == Purpose::Web { Target::Web } else { Target::Linux });
                }
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.show(ctx);
    }
}

pub fn run(game: Option<&Path>) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("RECS Forge").with_app_id("recs-forge").with_inner_size([1200.0, 800.0]),
        ..Default::default()
    };
    let game = game.map(Path::to_owned);
    eframe::run_native("RECS Forge", options, Box::new(move |cc| {
        let source: Source = Box::new(|| {
            Box::new(|| Ok(Box::new(Client::connect(auth(&state_folder()), Endpoints::default())?) as Box<dyn Model>))
        });
        let mut app = App::new(&cc.egui_ctx, Lang::system(), state_folder(), source);
        if let Some(game) = &game {
            app.open(game);
        }
        Ok(Box::new(app))
    }))
    .map_err(|e| format!("cannot open the window: {e}"))
}
