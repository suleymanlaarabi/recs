//! The first screen: a new game beside the recent ones.
use super::theme::{self, IconName};
use super::{App, Lang, Recent, choose};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex, window_corner_radii,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, ObjectFit, Pixels, Role, Subscription, Window, div, img, px};
use std::path::{Path, PathBuf};

/// The width of the page.
const PAGE: f32 = 1040.0;

pub struct Home {
    name: Entity<InputState>,
    wish: Entity<TextareaState>,
    place: PathBuf,
    _name: Subscription,
}

impl Home {
    pub fn new(lang: Lang, window: &mut Window, cx: &mut Context<App>) -> Self {
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder(lang.t("Name", "Nom du jeu")));
        let wish = cx.new(|cx| {
            TextareaState::new(window, cx).rows(3).placeholder(lang.t(
                "Your idea, in a sentence or not at all",
                "Ton idée, en une phrase ou pas du tout",
            ))
        });
        let events = cx.subscribe_in(&name, window, |app, _, event, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => app.create(window, cx),
            _ => {}
        });
        Self {
            name,
            wish,
            place: user_folder().join("Games"),
            _name: events,
        }
    }
}

fn user_folder() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

/// The name of the folder of a game.
fn folder(title: &str) -> String {
    let words: Vec<_> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    if words.is_empty() {
        "game".into()
    } else {
        words.join("-")
    }
}

fn shown(path: &Path) -> String {
    match path.strip_prefix(user_folder()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

impl App {
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.home.name.read(cx).value().trim().to_owned();
        if title.is_empty() || self.opening.is_some() {
            return;
        }
        let path = self.home.place.join(folder(&title));
        if let Err(why) = crate::game::create(&path, &title) {
            return self.fail(why, window, cx);
        }
        let wish = self.home.wish.read(cx).value().trim().to_owned();
        self.home
            .name
            .update(cx, |name, cx| name.set_value("", window, cx));
        self.home
            .wish
            .update(cx, |wish, cx| wish.set_value("", window, cx));
        self.open(&path, cx);
        self.first = Some(wish).filter(|wish| !wish.is_empty());
    }

    pub(super) fn home(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let corners = window_corner_radii(window, cx);
        let start = self.new_game(cx).into_any_element();
        let games = (!self.recent.is_empty()).then(|| self.games(cx).into_any_element());
        h_flex()
            .id("home")
            .size_full()
            .items_start()
            .justify_center()
            .overflow_y_scroll()
            .bg(cx.theme().background)
            .rounded_bl(corners.bottom_left)
            .rounded_br(corners.bottom_right)
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(PAGE))
                    .px_8()
                    .py_10()
                    .gap_12()
                    .child(start)
                    .children(games),
            )
    }

    fn new_game(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let title = self.home.name.read(cx).value().trim().to_owned();
        let path = self.home.place.join(folder(&title));
        let ready = !title.is_empty() && self.opening.is_none();
        let place = Button::new("place")
            .ghost()
            .small()
            .icon(Icon::new(IconName::FolderOpen))
            .label(shown(&path))
            .tooltip(lang.t("Change the folder", "Changer de dossier"));
        let place = place.on_click(cx.listener(|_, _, window, cx| {
            choose(false, window, cx, |app: &mut App, paths, _, cx| {
                app.home.place = paths.into_iter().next().unwrap_or_default();
                cx.notify();
            })
        }));
        let create = Button::new("create")
            .primary()
            .icon(Icon::new(IconName::Plus))
            .label(lang.t("Create", "Créer"))
            .disabled(!ready);
        let form = v_flex()
            .w_full()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().input)
            .bg(cx.theme().muted)
            .child(
                div().px_2().pt_2().child(
                    Input::new(&self.home.name)
                        .id("name")
                        .appearance(false)
                        .h(px(44.0))
                        .text_size(px(18.0))
                        .line_height(px(28.0)),
                ),
            )
            .child(
                div().px_2().child(
                    Textarea::new(&self.home.wish)
                        .aria_label(lang.t("Your idea", "Ton idée"))
                        .appearance(false),
                ),
            )
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(h_flex().flex_1().min_w_0().overflow_hidden().child(place))
                    .child(super::picker::view(&self.picker, false, lang, cx))
                    .child(
                        create.on_click(cx.listener(|app, _, window, cx| app.create(window, cx))),
                    ),
            );
        v_flex()
            .w_full()
            .gap_4()
            .child(theme::title(lang.t("New game", "Nouveau jeu"), 22.0))
            .child(form)
    }

    fn games(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let cards: Vec<_> = self
            .recent
            .iter()
            .enumerate()
            .map(|(index, game)| self.card(index, game, cx).into_any_element())
            .collect();
        v_flex()
            .w_full()
            .gap_4()
            .child(theme::title(self.lang.t("Your games", "Tes jeux"), 22.0))
            .child(h_flex().flex_wrap().items_start().gap_4().children(cards))
    }

    fn card(&self, index: usize, game: &Recent, cx: &mut Context<Self>) -> impl IntoElement {
        let cover = match &game.cover {
            Some(image) => frame(cx).h(px(132.0)).child(
                img(image.clone())
                    .size_full()
                    .rounded_t(inner(cx))
                    .object_fit(ObjectFit::Cover),
            ),
            None => frame(cx).h(px(132.0)).child(
                Icon::new(IconName::Gamepad2)
                    .size(px(28.0))
                    .text_color(cx.theme().muted_foreground),
            ),
        };
        let opening = self.opening.as_ref() == Some(&game.path);
        let when = if game.there {
            ago(self.lang, game.time)
        } else {
            self.lang.t("missing", "introuvable").into()
        };
        let path = shown(&game.path);
        let target = game.path.clone();
        let menu = {
            let (app, game, there, lang) =
                (cx.weak_entity(), game.path.clone(), game.there, self.lang);
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let (forget, trash) = ((app.clone(), game.clone()), (app.clone(), game.clone()));
                let leave =
                    PopupMenuItem::new(lang.t("Remove from the list", "Retirer de la liste"))
                        .icon(Icon::new(IconName::ListX));
                let menu = menu.item(leave.on_click(move |_, window, cx| {
                    drop(
                        forget
                            .0
                            .update(cx, |app, cx| app.forget(&forget.1, window, cx)),
                    )
                }));
                if !there {
                    return menu;
                }
                let put = PopupMenuItem::new(lang.t("Move to the trash", "Mettre à la corbeille"))
                    .icon(Icon::new(IconName::Trash))
                    .danger();
                menu.separator().item(put.on_click(move |_, _, cx| {
                    drop(trash.0.update(cx, |app, _| app.trash(&trash.1)))
                }))
            }
        };
        let more = theme::tool(
            ("more", index),
            IconName::Ellipsis,
            format!(
                "{} {}",
                self.lang.t("Actions for", "Actions pour"),
                game.name
            ),
        )
        .xsmall()
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, menu.clone());
        // A click on the menu does not open the game.
        let more = div()
            .id(("actions", index))
            .flex_none()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(more);
        v_flex()
            .id(("game", index))
            .role(Role::Button)
            .aria_label(game.name.clone())
            .test_support()
            .w(px(232.0))
            .overflow_hidden()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
            .child(cover)
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .child(
                        theme::title(game.name.clone(), 14.0)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(if opening {
                        Spinner::new().small().into_any_element()
                    } else {
                        theme::muted(when, cx).text_xs().into_any_element()
                    })
                    .child(more),
            )
            .map(|card| match game.there {
                false => card.opacity(0.4),
                true => card
                    .cursor_pointer()
                    .hover(|card| card.bg(cx.theme().muted))
                    .on_click(cx.listener(move |app, _, _, cx| app.open(&target, cx))),
            })
            .context_menu(menu)
    }
}

/// The radius inside the border of a card.
fn inner(cx: &Context<App>) -> Pixels {
    cx.theme().radius_lg - px(1.0)
}

/// The place of an image at the top of a card.
fn frame(cx: &Context<App>) -> Div {
    h_flex()
        .w_full()
        .justify_center()
        .overflow_hidden()
        .rounded_t(inner(cx))
        .bg(cx.theme().accent)
}

pub fn ago(lang: Lang, time: u64) -> String {
    if time == 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_secs());
    let (count, unit) = match now.saturating_sub(time) {
        0..60 => return lang.t("just now", "à l'instant").into(),
        s @ 60..3600 => (s / 60, "min"),
        s @ 3600..86400 => (s / 3600, "h"),
        s => (s / 86400, lang.t("d", "j")),
    };
    if lang == Lang::Fr {
        format!("il y a {count} {unit}")
    } else {
        format!("{count} {unit} ago")
    }
}
