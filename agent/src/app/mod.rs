//! The desktop app. It draws and sends commands: the compiler, the model, the
//! disk and the game work in other threads.
mod account;
mod chat;
mod home;
mod meter;
mod picker;
mod project;
mod side;
mod steps;
mod theme;

use crate::auth::{self, Auth, AuthError, Endpoints, open_browser, state_folder};
use crate::draft::History;
use crate::model::{Choice, Client, Effort, Failure, Model};
use crate::session::{Connect, Session};
use crate::trash::{self, Trashed};
use crate::tuning::{self, Tuning};
use crate::world::World;
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, TitleBar, WindowExt as _, h_flex, v_flex, window_corner_radii,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyWindowHandle, ClipboardItem, Context, Decorations, Entity, ExternalPaths,
    FocusHandle, Image, ImageFormat, KeyBinding, PathPromptOptions, Task, Window, WindowBounds,
    WindowButton, WindowButtonLayout, WindowDecorations, WindowOptions, actions, div, px, size,
};
use picker::Picker;
use project::Project;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use theme::IconName;

pub use theme::Assets;

/// The language of the interface. Both texts stand side by side in the code.
#[derive(Clone, Copy, PartialEq)]
pub enum Lang {
    En,
    Fr,
}

impl Lang {
    pub fn system() -> Self {
        let set = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty());
        if set.is_some_and(|value| value.starts_with("fr")) {
            Self::Fr
        } else {
            Self::En
        }
    }

    pub fn t(self, en: &'static str, fr: &'static str) -> &'static str {
        if self == Self::Fr { fr } else { en }
    }

    pub fn failure(self, failure: &Failure) -> String {
        // The journal keeps the technical reason.
        if let Failure::Network(_) = failure {
            return self
                .t(
                    "OpenAI does not answer. Check your connection, then try again.",
                    "OpenAI ne répond pas. Vérifie ta connexion, puis réessaie.",
                )
                .into();
        }
        if self == Self::En {
            return failure.to_string();
        }
        match failure {
            Failure::PlanLimit => "la limite de ton abonnement ChatGPT est atteinte. Le travail reprendra où il s'est arrêté".into(),
            Failure::SignIn => "connecte-toi de nouveau avec ChatGPT".into(),
            Failure::Codex => "la session de Codex est terminée : utilise Codex une fois pour la renouveler, ou choisis un autre compte".into(),
            Failure::NotEligible => "ce compte ChatGPT ne peut pas prêter son abonnement à une application : il faut une offre payante éligible, et un espace de travail peut l'interdire".into(),
            Failure::Cancelled => "arrêté".into(),
            Failure::TooLong => "la réponse du modèle était trop longue".into(),
            Failure::Compiler(why) => format!("le compilateur RECS a un bug et a planté sur ce jeu. Le travail est gardé : répare RECS, puis reprends. {why}"),
            Failure::Stuck(why) => format!("deux essais de suite ont fini sur la même erreur, un troisième ne ferait que consommer. Le travail est gardé. {why}"),
            Failure::Network(why) | Failure::Other(why) => why.clone(),
        }
    }
}

actions!(
    forge,
    [
        Play,
        Hold,
        Step,
        Pick,
        Stop,
        Undo,
        Redo,
        Approve,
        Resume,
        Fix,
        Import,
        Export,
        Open,
        Games,
        ShowTasks,
        ShowTuning,
        ShowHistory,
        ShowAssets,
        Accounts
    ]
);

/// Where the shortcuts work. The tooltips read them from here.
pub const KEYS: Option<&str> = Some("Forge");

/// Call it once, after `gpui_kit::init`.
pub fn init(cx: &mut gpui_kit::App) {
    theme::init(cx);
    cx.bind_keys([
        KeyBinding::new("f5", Play, KEYS),
        KeyBinding::new("f6", Hold, KEYS),
        KeyBinding::new("f7", Step, KEYS),
        KeyBinding::new("f8", Pick, KEYS),
        KeyBinding::new("escape", Stop, KEYS),
        // Ctrl+Z stays with the text that the user writes.
        KeyBinding::new("ctrl-alt-z", Undo, KEYS),
        KeyBinding::new("ctrl-alt-y", Redo, KEYS),
        KeyBinding::new("ctrl-enter", Approve, KEYS),
        KeyBinding::new("ctrl-r", Resume, KEYS),
        KeyBinding::new("ctrl-f", Fix, KEYS),
        KeyBinding::new("ctrl-i", Import, KEYS),
        KeyBinding::new("ctrl-e", Export, KEYS),
        KeyBinding::new("ctrl-o", Open, KEYS),
        KeyBinding::new("ctrl-h", Games, KEYS),
        KeyBinding::new("ctrl-1", ShowTasks, KEYS),
        KeyBinding::new("ctrl-2", ShowTuning, KEYS),
        KeyBinding::new("ctrl-3", ShowHistory, KEYS),
        KeyBinding::new("ctrl-4", ShowAssets, KEYS),
    ]);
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
    /// What a task changed, as a patch.
    Code(usize, String),
    /// An image of the history, at a width.
    Picture(String, u32, Option<Arc<Image>>),
    Exported(Result<PathBuf, String>),
    /// The latest image of a recent game, and when it changed.
    Cover(PathBuf, u64, Option<Arc<Image>>),
    /// A game went to the trash, or came back to its place in the list.
    Trashed(PathBuf, Result<Trashed, String>),
    Restored(PathBuf, usize, Result<(), String>),
    Address(String),
    SignedIn(Result<(), AuthError>),
    SignedOut(Result<bool, AuthError>),
    /// What the account can use.
    Models(Result<Vec<String>, Failure>),
}

/// Work outside the drawing thread.
#[derive(Clone)]
pub struct Jobs {
    out: Sender<(u64, Message)>,
    queue: Sender<Box<dyn FnOnce() + Send>>,
    /// Holds one wake at most: many answers cost one frame.
    bell: async_channel::Sender<()>,
    /// Answers for a game that was closed are dropped.
    pub serial: u64,
}

impl Jobs {
    fn new() -> (Self, Receiver<(u64, Message)>, async_channel::Receiver<()>) {
        let (out, inbox) = channel();
        let (queue, jobs) = channel::<Box<dyn FnOnce() + Send>>();
        let (bell, rings) = async_channel::bounded(1);
        std::thread::spawn(move || jobs.iter().for_each(|job| job()));
        (
            Self {
                out,
                queue,
                bell,
                serial: 0,
            },
            inbox,
            rings,
        )
    }

    /// Something waits for the drawing thread.
    pub fn wake(&self) {
        let _ = self.bell.try_send(());
    }

    pub fn say(&self, message: Message) {
        let _ = self.out.send((self.serial, message));
        self.wake();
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

/// A game that the user opened before.
struct Recent {
    path: PathBuf,
    name: String,
    there: bool,
    time: u64,
    cover: Option<Arc<Image>>,
}

impl Recent {
    fn new(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        Self {
            there: path.join(crate::world::ENTRY).is_file(),
            path,
            name,
            time: 0,
            cover: None,
        }
    }
}

pub struct App {
    lang: Lang,
    state: PathBuf,
    source: Source,
    jobs: Jobs,
    inbox: Receiver<(u64, Message)>,
    focus: FocusHandle,
    accounts: Vec<auth::Account>,
    /// The one that answers.
    active: Option<auth::Source>,
    /// The list of accounts is open.
    choosing: bool,
    login: Option<Login>,
    picker: Entity<Picker>,
    recent: Vec<Recent>,
    home: home::Home,
    opening: Option<PathBuf>,
    /// The first request of a new game.
    first: Option<String>,
    project: Option<Entity<Project>>,
    _listen: Task<()>,
}

fn session(state: &Path) -> Auth {
    Auth::new(state.to_owned(), Endpoints::default())
}

/// A PNG that the drawing thread decodes in the background. `width`: in
/// pixels, so that a small view does not keep a large image.
pub fn picture(png: &[u8], width: u32) -> Option<Arc<Image>> {
    let png = crate::tools::run::shrink(png, width).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

/// Ask the desktop for files or a folder.
pub fn choose<V: 'static>(
    files: bool,
    window: &Window,
    cx: &mut Context<V>,
    then: impl FnOnce(&mut V, Vec<PathBuf>, &mut Window, &mut Context<V>) + 'static,
) {
    let answer = cx.prompt_for_paths(PathPromptOptions {
        files,
        directories: !files,
        multiple: files,
        prompt: None,
    });
    cx.spawn_in(window, async move |view, cx| {
        let Ok(answer) = answer.await else { return };
        let _ = view.update_in(cx, |view, window, cx| match answer {
            Ok(Some(paths)) if !paths.is_empty() => then(view, paths, window, cx),
            Ok(_) => {}
            Err(why) => window.push_notification(Notification::error(why.to_string()), cx),
        });
    })
    .detach();
}

impl App {
    pub fn new(
        lang: Lang,
        state: PathBuf,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (jobs, inbox, rings) = Jobs::new();
        let listen = cx.spawn_in(window, async move |app, cx| {
            while rings.recv().await.is_ok() {
                if app
                    .update_in(cx, |app: &mut Self, window, cx| app.receive(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        let saved: Value = std::fs::read(state.join("app.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null);
        let recent = saved["recent"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|path| Recent::new(path.into()))
            .collect();
        let picker = cx.new(|_| {
            Picker::new(Choice {
                model: saved["model"].as_str().map(str::to_owned),
                effort: saved["effort"].as_str().and_then(Effort::read),
            })
        });
        cx.observe_in(&picker, window, |app, _, window, cx| {
            app.save(window, cx);
            cx.notify();
        })
        .detach();
        // The user may come back from Codex or from a browser.
        cx.observe_window_activation(window, |app, window, cx| {
            if window.is_window_active() {
                let before = app.active.clone();
                app.account();
                if app.active != before {
                    app.models();
                }
                cx.notify();
            }
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut app = Self {
            lang,
            source,
            jobs,
            inbox,
            focus,
            accounts: Vec::new(),
            active: None,
            choosing: false,
            login: None,
            picker,
            recent,
            home: home::Home::new(lang, window, cx),
            opening: None,
            first: None,
            project: None,
            state,
            _listen: listen,
        };
        app.account();
        app.covers();
        app.models();
        app
    }

    /// Ask what the account can use.
    fn models(&self) {
        if self.active.is_some() {
            let state = self.state.clone();
            self.jobs.thread(move |_| {
                let client =
                    Client::connect(session(&state), &AtomicBool::new(false), Arc::new(|_| {}));
                Message::Models(client.map(|client| client.models))
            });
        }
    }

    /// Read the images of the recent games.
    fn covers(&self) {
        let games: Vec<_> = self
            .recent
            .iter()
            .filter(|game| game.there)
            .map(|game| game.path.clone())
            .collect();
        self.jobs.thread(move |jobs| {
            let mut last = None;
            for game in games {
                let history = History::open(&game);
                let time = history.entries.last().map_or(0, |entry| entry.time);
                let image = history
                    .entries
                    .iter()
                    .rev()
                    .find_map(|entry| history.image(entry.images.first()?).ok());
                if let Some(message) = last.replace(Message::Cover(
                    game,
                    time,
                    image.and_then(|png| picture(&png, 640)),
                )) {
                    jobs.say(message);
                }
            }
            last.unwrap_or(Message::Cover(PathBuf::new(), 0, None))
        });
    }

    fn fail(
        &self,
        why: impl Into<gpui_kit::SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.push_notification(Notification::error(why).autohide(false), cx);
    }

    pub fn open(&mut self, game: &Path, cx: &mut Context<Self>) {
        self.close(cx);
        self.opening = Some(game.to_owned());
        let (game, connect) = (game.to_owned(), (self.source)());
        self.jobs.thread(move |jobs| {
            let bell = jobs.clone();
            let opened = Session::open(&game, connect, false, move || bell.wake());
            let root = game.canonicalize().unwrap_or(game);
            Message::Opened(Box::new(opened.map(|session| {
                let shelf = Shelf::read(&root);
                (root, session, shelf)
            })))
        });
        cx.notify();
    }

    /// The work of the agent stops and can resume later.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.jobs.serial += 1;
        self.opening = None;
        if self.project.take().is_some() {
            self.covers();
        }
        cx.notify();
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        self.login = Some(Login {
            stop: stop.clone(),
            address: String::new(),
        });
        let state = self.state.clone();
        self.jobs.thread(move |jobs| {
            let show = |url: &str| {
                jobs.say(Message::Address(url.into()));
                open_browser(url);
            };
            Message::SignedIn(session(&state).login(show, &stop))
        });
        cx.notify();
    }

    /// Use another session from the next request.
    fn switch(&mut self, source: &auth::Source, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(why) = session(&self.state).choose(source) {
            self.fail(why.to_string(), window, cx);
        }
        self.account();
        self.models();
        cx.notify();
    }

    fn sign_out(&mut self) {
        let state = self.state.clone();
        self.jobs
            .thread(move |_| Message::SignedOut(session(&state).logout()));
    }

    fn receive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Ok((serial, message)) = self.inbox.try_recv() {
            match message {
                // The account and the covers do not depend on the game.
                Message::Address(url) => {
                    if let Some(login) = &mut self.login {
                        login.address = url;
                    }
                }
                Message::SignedIn(result) => {
                    self.login = None;
                    match result {
                        Ok(()) | Err(AuthError::Cancelled) => {}
                        Err(AuthError::Network(why)) => {
                            self.fail(self.lang.failure(&Failure::Network(why)), window, cx)
                        }
                        Err(why) => self.fail(why.to_string(), window, cx),
                    }
                    self.account();
                    self.models();
                }
                // Without an answer, the known models stay. The next request says what is wrong.
                Message::Models(Err(_)) => {}
                Message::Models(Ok(models)) => self.picker.update(cx, |picker, cx| {
                    picker.learn(models);
                    cx.notify();
                }),
                Message::SignedOut(result) => {
                    self.account();
                    self.models();
                    match result {
                        Ok(true) => {}
                        Ok(false) => self.fail(self.lang.t(
                            "Signed out here, but OpenAI did not confirm. You can disconnect RECS Forge in the settings of ChatGPT.",
                            "Déconnecté ici, mais OpenAI n'a pas confirmé. Tu peux déconnecter RECS Forge dans les réglages de ChatGPT.",
                        ), window, cx),
                        Err(why) => self.fail(why.to_string(), window, cx),
                    }
                }
                Message::Cover(path, time, cover) => {
                    if let Some(game) = self.recent.iter_mut().find(|game| game.path == path) {
                        (game.time, game.cover) = (time, cover);
                    }
                }
                Message::Trashed(path, result) => match result {
                    Ok(trashed) => {
                        let place = self
                            .recent
                            .iter()
                            .position(|game| game.path == path)
                            .unwrap_or(0);
                        self.forget(&path, window, cx);
                        self.offer_return(trashed, place, window, cx);
                    }
                    Err(why) => self.fail(
                        format!(
                            "{} {why}",
                            self.lang
                                .t("The game stays where it is:", "Le jeu reste à sa place :")
                        ),
                        window,
                        cx,
                    ),
                },
                Message::Restored(path, place, result) => match result {
                    Ok(()) => {
                        self.recent.retain(|game| game.path != path);
                        self.recent
                            .insert(place.min(self.recent.len()), Recent::new(path));
                        self.save(window, cx);
                        self.covers();
                    }
                    Err(why) => self.fail(
                        format!(
                            "{} {why}",
                            self.lang.t(
                                "The game stays in the trash:",
                                "Le jeu reste dans la corbeille :"
                            )
                        ),
                        window,
                        cx,
                    ),
                },
                _ if serial != self.jobs.serial => {}
                Message::Opened(result) => {
                    self.opening = None;
                    match *result {
                        Ok((root, session, shelf)) => {
                            self.remember(&root, window, cx);
                            let (jobs, picker, lang, first) = (
                                self.jobs.clone(),
                                self.picker.clone(),
                                self.lang,
                                self.first.take(),
                            );
                            let project = cx.new(|cx| {
                                Project::new(root, session, shelf, jobs, picker, lang, window, cx)
                            });
                            // The title bar shows the state of the game.
                            cx.observe(&project, |_, _, cx| cx.notify()).detach();
                            if let Some(first) = first {
                                project.update(cx, |project, cx| project.request(first, cx));
                            }
                            self.project = Some(project);
                        }
                        Err(why) => {
                            self.first = None;
                            self.fail(why, window, cx);
                        }
                    }
                }
                message => {
                    if let Some(project) = &self.project {
                        project.update(cx, |project, cx| project.receive(message, window, cx));
                    }
                }
            }
        }
        if let Some(project) = &self.project {
            project.update(cx, |project, cx| project.listen(window, cx));
        }
        cx.notify();
    }

    fn account(&mut self) {
        let auth = session(&self.state);
        (self.accounts, self.active) = (auth.accounts(), auth.source());
    }

    fn remember(&mut self, game: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.recent.retain(|recent| recent.path != game);
        self.recent.insert(0, Recent::new(game.to_owned()));
        self.save(window, cx);
    }

    /// Leave the list. The files stay.
    fn forget(&mut self, game: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.recent.retain(|recent| recent.path != game);
        self.save(window, cx);
        cx.notify();
    }

    fn trash(&mut self, game: &Path) {
        // A game that opens is in use.
        if self.opening.is_none() {
            let game = game.to_owned();
            self.jobs.thread(move |_| {
                let result = trash::put(&game).map_err(|e| e.to_string());
                Message::Trashed(game, result)
            });
        }
    }

    /// No question before, a way back after.
    fn offer_return(
        &self,
        trashed: Trashed,
        place: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (lang, app) = (self.lang, cx.weak_entity());
        let name = trashed
            .from
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let note = Notification::new()
            .icon(gpui_kit::component::Icon::new(IconName::Trash))
            .message(format!(
                "{name} {}",
                lang.t("is in the trash", "est dans la corbeille")
            ));
        let note = note.action(move |_, _, cx| {
            let (app, trashed) = (app.clone(), trashed.clone());
            Button::new("untrash")
                .small()
                .label(lang.t("Undo", "Annuler"))
                .on_click(cx.listener(move |note, _, window, cx| {
                    let trashed = trashed.clone();
                    let _ = app.update(cx, |app, _| {
                        app.jobs.thread(move |_| {
                            let result = trashed.restore().map_err(|e| e.to_string());
                            Message::Restored(trashed.from, place, result)
                        })
                    });
                    note.dismiss(window, cx);
                }))
        });
        window.push_notification(note.timeout(Some(std::time::Duration::from_secs(10))), cx);
    }

    fn save(&self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = &self.picker.read(cx).choice;
        let list: Vec<_> = self
            .recent
            .iter()
            .filter_map(|recent| recent.path.to_str())
            .collect();
        if let Err(e) = crate::draft::write(&self.state.join("app.json"), json!({"recent": list, "model": choice.model, "effort": choice.effort.map(Effort::name)}).to_string().as_bytes()) {
            self.fail(e.to_string(), window, cx);
        }
    }

    fn ask_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        choose(false, window, cx, |app, paths, _, cx| {
            app.open(&paths[0], cx)
        });
    }

    fn bar(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let open = theme::tool("open", IconName::FolderOpen, "").tooltip_with_action(
            lang.t("Open a game", "Ouvrir un jeu"),
            &Open,
            KEYS,
        );
        let open = open.on_click(cx.listener(|app, _, window, cx| app.ask_open(window, cx)));
        let (left, center, right) = match &self.project {
            None => (h_flex(), None, h_flex().child(open)),
            Some(project) => {
                let games = theme::tool("games", IconName::House, "").tooltip_with_action(
                    lang.t("Games", "Jeux"),
                    &Games,
                    KEYS,
                );
                let name = project.read(cx).name();
                let left = h_flex()
                    .gap_2()
                    .child(games.on_click(cx.listener(|app, _, _, cx| app.close(cx))));
                let left = left.child(theme::title(name, 14.0));
                let (transport, export) = project.update(cx, |project, cx| {
                    (project.transport(cx), project.exporter(cx))
                });
                (left, Some(transport), h_flex().child(export))
            }
        };
        // The bar takes its height from here, and the frame of the window its color.
        TitleBar::new()
            .window_controls(false)
            .h(px(theme::BAR))
            .pl_3()
            .bg(cx.theme().title_bar)
            .border_0()
            .child(
                h_flex()
                    .size_full()
                    .gap_3()
                    .pr_2()
                    .child(left.flex_1().min_w_0())
                    .children(center)
                    .child(
                        right
                            .flex_1()
                            .justify_end()
                            .gap_1()
                            .child(self.person(cx))
                            .children(controls(self.lang, window, cx)),
                    ),
            )
    }

    fn person(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        if let Some(login) = &self.login {
            let (stop, address) = (login.stop.clone(), login.address.clone());
            let row = h_flex()
                .gap_1()
                .child(gpui_kit::component::spinner::Spinner::new().small())
                .child(theme::muted(
                    lang.t("In your browser", "Dans ton navigateur"),
                    cx,
                ));
            let copy = theme::tool(
                "copy-address",
                IconName::Copy,
                lang.t("Copy the address", "Copier l'adresse"),
            )
            .small();
            let row = row.when(!address.is_empty(), |row| {
                row.child(copy.on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(address.clone()))
                }))
            });
            let cancel =
                theme::tool("cancel-login", IconName::X, lang.t("Cancel", "Annuler")).small();
            return row
                .child(cancel.on_click(move |_, _, _| stop.store(true, Ordering::Relaxed)))
                .into_any_element();
        }
        account::view(self, cx)
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Without a focus, no shortcut would reach the app.
        if window.focused(cx).is_none() {
            let focus = self
                .project
                .as_ref()
                .map_or(&self.focus, |project| &project.read(cx).focus)
                .clone();
            window.focus(&focus, cx);
        }
        let corners = window_corner_radii(window, cx);
        let body = match &self.project {
            Some(project) => project.clone().into_any_element(),
            None => self.home(window, cx).into_any_element(),
        };
        v_flex()
            .size_full()
            .key_context("Forge")
            .track_focus(&self.focus)
            .on_action(cx.listener(|app, _: &Open, window, cx| app.ask_open(window, cx)))
            .on_action(cx.listener(|app, _: &Accounts, _, cx| {
                app.account();
                app.choosing = true;
                cx.notify();
            }))
            .on_action(cx.listener(|app, _: &Games, _, cx| {
                if app.project.is_some() {
                    app.close(cx)
                }
            }))
            .on_drop(cx.listener(|app, files: &ExternalPaths, _, cx| {
                if let Some(project) = &app.project {
                    project.update(cx, |project, _| project.import(files.paths().to_vec()));
                }
            }))
            .bg(cx.theme().title_bar)
            .rounded_tl(corners.top_left)
            .rounded_tr(corners.top_right)
            .rounded_bl(corners.bottom_left)
            .rounded_br(corners.bottom_right)
            .text_color(cx.theme().foreground)
            .child(self.bar(window, cx))
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}

/// The buttons of the window, those that the desktop wants. They look like the
/// other icons of the bar.
fn controls(lang: Lang, window: &Window, cx: &Context<App>) -> Option<AnyElement> {
    let Decorations::Client { .. } = window.window_decorations() else {
        return None;
    };
    let layout = cx
        .button_layout()
        .unwrap_or_else(WindowButtonLayout::linux_default);
    let can = window.window_controls();
    let buttons = layout
        .left
        .into_iter()
        .chain(layout.right)
        .flatten()
        .filter_map(|button| match button {
            WindowButton::Minimize => can.minimize.then(|| {
                theme::tool("minimize", IconName::Minus, lang.t("Minimize", "Réduire"))
                    .small()
                    .on_click(|_, window, _| window.minimize_window())
            }),
            WindowButton::Maximize => can.maximize.then(|| {
                let (icon, name) = if window.is_maximized() {
                    (IconName::Minimize2, lang.t("Restore", "Restaurer"))
                } else {
                    (IconName::Maximize2, lang.t("Maximize", "Agrandir"))
                };
                theme::tool("maximize", icon, name)
                    .small()
                    .on_click(|_, window, _| window.zoom_window())
            }),
            WindowButton::Close => Some(
                theme::tool(
                    "close-window",
                    IconName::X,
                    lang.t("Close the window", "Fermer la fenêtre"),
                )
                .small()
                .on_click(|_, window, _| window.remove_window()),
            ),
        });
    let rule = div().w(px(1.0)).h(px(16.0)).mx_1().bg(cx.theme().border);
    Some(
        h_flex()
            .flex_none()
            .gap_1()
            .child(rule)
            .children(buttons)
            .into_any_element(),
    )
}

/// Open the window. Tests open the same one without a screen.
pub fn window(
    game: Option<PathBuf>,
    lang: Lang,
    state: PathBuf,
    source: Source,
    cx: &mut gpui_kit::App,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<App>)>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(
            None,
            size(px(1240.0), px(820.0)),
            cx,
        )),
        window_min_size: Some(size(px(860.0), px(560.0))),
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("recs-forge".into()),
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("RECS Forge");
        cx.new(|cx| {
            let mut app = App::new(lang, state, source, window, cx);
            if let Some(game) = game {
                app.open(&game, cx);
            }
            app
        })
    })
}

pub fn run(game: Option<&Path>) -> Result<(), String> {
    let game = game.map(Path::to_owned);
    gpui_kit::application().with_assets(Assets).run(move |cx| {
        gpui_kit::init(cx);
        init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        let source: Source = Box::new(|| {
            Box::new(|stop, ear| {
                Ok(
                    Box::new(Client::connect(session(&state_folder()), stop, ear)?)
                        as Box<dyn Model>,
                )
            })
        });
        window(game, Lang::system(), state_folder(), source, cx).detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}
