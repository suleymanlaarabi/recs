//! The panels beside the conversation: tasks, tuning, history and assets.
use super::home::ago;
use super::project::{Place, Project, State};
use super::theme::{self, IconName};
use super::{Import, KEYS, Lang, Redo, ShowAssets, ShowHistory, ShowTasks, ShowTuning, Undo};
use crate::session::Command;
use crate::tuning::{Part, Tuning, readable};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, AnyElement, Context, Entity, Hsla, ObjectFit, Rgba, Role, SharedString, Subscription,
    Window, div, img, px, uniform_list,
};

pub fn tabs(lang: Lang) -> [(IconName, &'static str, Box<dyn Action>); 4] {
    [
        (
            IconName::ListChecks,
            lang.t("Tasks", "Tâches"),
            Box::new(ShowTasks),
        ),
        (
            IconName::SlidersHorizontal,
            lang.t("Tuning", "Réglages"),
            Box::new(ShowTuning),
        ),
        (
            IconName::RotateCcwClock,
            lang.t("History", "Historique"),
            Box::new(ShowHistory),
        ),
        (
            IconName::Package,
            lang.t("Assets", "Fichiers"),
            Box::new(ShowAssets),
        ),
    ]
}

/// The control of one value.
pub struct Dial {
    part: Part,
    control: Control,
    _events: Vec<Subscription>,
}

enum Control {
    Number {
        slider: Entity<SliderState>,
        text: Entity<InputState>,
    },
    Color(Entity<ColorPickerState>),
    Switch,
}

impl Dial {
    pub fn new(place: &Place, part: &Part, window: &mut Window, cx: &mut Context<Project>) -> Self {
        let mut events = Vec::new();
        let control = match part {
            Part::Number { value, whole, .. } => {
                let slider = cx.new(|_| SliderState::new().default_value(*value as f32));
                range(&slider, *value, *whole, window, cx);
                let text = cx.new(|cx| InputState::new(window, cx).default_value(written(part)));
                let at = place.clone();
                events.push(cx.subscribe_in(
                    &slider,
                    window,
                    move |project, _, event: &SliderEvent, window, cx| match event {
                        SliderEvent::Change(value) => {
                            project.number(&at, f64::from(value.start()), false, window, cx)
                        }
                        SliderEvent::Release(value) => {
                            project.number(&at, f64::from(value.start()), true, window, cx)
                        }
                    },
                ));
                let at = place.clone();
                events.push(cx.subscribe_in(
                    &text,
                    window,
                    move |project, text, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                            let typed = text
                                .read(cx)
                                .value()
                                .trim()
                                .replace(',', ".")
                                .parse::<f64>();
                            project.typed(
                                &at,
                                typed.ok().filter(|value| value.is_finite()),
                                window,
                                cx,
                            );
                        }
                    },
                ));
                Control::Number { slider, text }
            }
            Part::Color(color) => {
                let picker =
                    cx.new(|cx| ColorPickerState::new(window, cx).default_value(shade(*color)));
                let at = place.clone();
                events.push(cx.subscribe_in(
                    &picker,
                    window,
                    move |project, _, event: &ColorPickerEvent, _, cx| {
                        let ColorPickerEvent::Change(Some(color)) = event else {
                            return;
                        };
                        let color = Rgba::from(*color);
                        let part = Part::Color(
                            [color.r, color.g, color.b].map(|c| (c * 255.0).round() as u8),
                        );
                        if let Some(dial) = project.dials.get_mut(&at)
                            && dial.part != part
                        {
                            dial.part = part.clone();
                            project.turn(at.clone(), part, cx);
                        }
                    },
                ));
                Control::Color(picker)
            }
            Part::Switch(_) => Control::Switch,
        };
        Self {
            part: part.clone(),
            control,
            _events: events,
        }
    }

    /// The same control can show this value.
    pub fn fits(&self, part: &Part) -> bool {
        match (&self.part, part) {
            (
                Part::Number { whole, suffix, .. },
                Part::Number {
                    whole: other,
                    suffix: unit,
                    ..
                },
            ) => whole == other && suffix == unit,
            (Part::Color(_), Part::Color(_)) | (Part::Switch(_), Part::Switch(_)) => true,
            _ => false,
        }
    }

    pub fn set(&mut self, part: &Part, window: &mut Window, cx: &mut Context<Project>) {
        if self.part == *part {
            return;
        }
        self.part = part.clone();
        match (&self.control, part) {
            (Control::Number { slider, text }, Part::Number { value, whole, .. }) => {
                slider.update(cx, |slider, cx| slider.set_value(*value as f32, window, cx));
                range(slider, *value, *whole, window, cx);
                text.update(cx, |text, cx| text.set_value(written(part), window, cx));
            }
            (Control::Color(picker), Part::Color(color)) => {
                picker.update(cx, |picker, cx| picker.set_value(shade(*color), window, cx))
            }
            _ => {}
        }
    }
}

fn shade([r, g, b]: [u8; 3]) -> Hsla {
    gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// The number as the source has it, without its unit.
fn written(part: &Part) -> SharedString {
    let code = part.code();
    match part {
        Part::Number { suffix, .. } => code
            .strip_suffix(&**suffix)
            .unwrap_or(&code)
            .to_owned()
            .into(),
        _ => code.into(),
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

/// Steps that the eye can follow and that give short numbers.
fn stride(low: f64, high: f64, whole: bool) -> f64 {
    let step = 10f64.powf(((high - low) / 100.0).log10().floor());
    if whole { step.max(1.0) } else { step }
}

/// The ends follow the value. They never limit it.
fn range(
    slider: &Entity<SliderState>,
    value: f64,
    whole: bool,
    window: &mut Window,
    cx: &mut Context<Project>,
) {
    let (low, high) = usual(value);
    slider.update(cx, |slider, cx| {
        slider.set_min(low as f32, window, cx);
        slider.set_max(high as f32, window, cx);
        slider.set_step(stride(low, high, whole) as f32, window, cx);
    });
}

impl Project {
    /// The slider moved. `end`: the user let it go.
    fn number(
        &mut self,
        place: &Place,
        moved: f64,
        end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dial) = self.dials.get_mut(place) else {
            return;
        };
        let (Part::Number { value, whole, .. }, Control::Number { slider, text }) =
            (&mut dial.part, &dial.control)
        else {
            return;
        };
        let limits = slider.read(cx);
        let (low, high) = (f64::from(limits.min_value()), f64::from(limits.max_value()));
        // The slider works in single precision: keep the digits of its step.
        let digits = (-stride(low, high, *whole).log10()).ceil().clamp(0.0, 12.0) as i32;
        let moved = (moved * 10f64.powi(digits)).round() / 10f64.powi(digits);
        let changed = *value != moved;
        *value = moved;
        let whole = *whole;
        if end && (moved <= low || moved >= high) {
            range(slider, moved, whole, window, cx);
        }
        if changed {
            let part = dial.part.clone();
            text.update(cx, |text, cx| text.set_value(written(&part), window, cx));
            self.turn(place.clone(), part, cx);
        }
    }

    /// The user wrote a number, or something else.
    fn typed(
        &mut self,
        place: &Place,
        typed: Option<f64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dial) = self.dials.get_mut(place) else {
            return;
        };
        let Part::Number {
            value,
            whole,
            suffix,
        } = dial.part.clone()
        else {
            return;
        };
        let next = typed.map_or(value, |typed| if whole { typed.round() } else { typed });
        let part = Part::Number {
            value: next,
            whole,
            suffix,
        };
        if next == value {
            if let Control::Number { text, .. } = &dial.control {
                text.update(cx, |text, cx| text.set_value(written(&part), window, cx));
            }
            return;
        }
        dial.set(&part, window, cx);
        self.turn(place.clone(), part, cx);
    }

    pub(super) fn side(
        &mut self,
        tab: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let lang = self.lang;
        let tools = match tab {
            0 if self.plan.tasks.len() > 1 => {
                let done = self
                    .states
                    .iter()
                    .filter(|state| **state == State::Done)
                    .count();
                h_flex().pr_2().child(theme::muted(
                    format!("{done}/{}", self.plan.tasks.len()),
                    cx,
                ))
            }
            2 => {
                let can = |redo| !self.busy && self.shelf.history.can(redo);
                let undo = theme::tool("undo", IconName::Undo2, "")
                    .small()
                    .disabled(!can(false))
                    .tooltip_with_action(lang.t("Undo", "Annuler"), &Undo, KEYS);
                let redo = theme::tool("redo", IconName::Redo2, "")
                    .small()
                    .disabled(!can(true))
                    .tooltip_with_action(lang.t("Redo", "Rétablir"), &Redo, KEYS);
                h_flex()
                    .child(
                        undo.on_click(cx.listener(|project, _, _, cx| project.travel(false, cx))),
                    )
                    .child(redo.on_click(cx.listener(|project, _, _, cx| project.travel(true, cx))))
            }
            3 => {
                let add = theme::tool("add-asset", IconName::Plus, "")
                    .small()
                    .tooltip_with_action(
                        lang.t(
                            "Import, or drop files on the window",
                            "Importer, ou déposer des fichiers sur la fenêtre",
                        ),
                        &Import,
                        KEYS,
                    );
                h_flex().child(
                    add.on_click(
                        cx.listener(|project, _, window, cx| project.ask_import(window, cx)),
                    ),
                )
            }
            _ => h_flex(),
        };
        let list = match tab {
            0 => self.tasks(cx),
            1 => self.tuning(cx),
            2 => self.history(cx),
            _ => self.assets(cx),
        };
        let name = tabs(lang)[tab].1;
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(48.0))
                    .pl_5()
                    .pr_3()
                    .child(theme::title(name, 15.0).flex_1())
                    .child(tools),
            )
            .child(div().flex_1().min_h_0().w_full().child(list))
    }

    fn tasks(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        if self.plan.tasks.is_empty() {
            return empty(
                IconName::ListChecks,
                lang.t("Nothing in progress", "Rien en cours"),
                cx,
            );
        }
        let running = self
            .states
            .iter()
            .position(|state| matches!(state, State::Attempt(_)));
        let theme = cx.theme();
        let (muted, green, red, pink) = (
            theme.muted_foreground,
            theme.green,
            theme.red,
            theme.primary,
        );
        let rows = self.plan.tasks.iter().enumerate().map(|(index, task)| {
            let state = self.states.get(index).copied().unwrap_or(State::Waiting);
            let (icon, color) = match state {
                State::Waiting => (IconName::Circle, muted),
                State::Attempt(_) => (IconName::CircleDashed, pink),
                State::Done => (IconName::CircleCheck, green),
                State::Skipped => (IconName::CircleX, muted),
                State::Failed => (IconName::CircleX, red),
            };
            let later = self.busy
                && state == State::Waiting
                && running.is_some_and(|running| index > running);
            let skip = later.then(|| {
                theme::tool(("skip", index), IconName::X, lang.t("Leave out", "Retirer"))
                    .xsmall()
                    .on_click(cx.listener(move |project, _, _, cx| {
                        project.states[index] = State::Skipped;
                        project.session.send(Command::Skip(index));
                        cx.notify();
                    }))
            });
            let mut facts: Vec<String> = match state {
                State::Attempt(attempt @ 2..) => {
                    vec![format!("{} {attempt}", lang.t("Attempt", "Essai"))]
                }
                _ => Vec::new(),
            };
            facts.extend(
                task.requirements
                    .iter()
                    .filter_map(|number| self.plan.requirements.get(*number))
                    .cloned(),
            );
            let full = !facts.is_empty();
            let open = full && self.unfolded.contains(&index);
            let arrow = if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            let head = h_flex()
                .id(("task", index))
                .role(Role::Button)
                .aria_label(task.title.clone())
                .test_support()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap_2()
                .child(
                    theme::line(icon, color, task.title.clone())
                        .flex_1()
                        .min_w_0(),
                )
                .when(full, |head| {
                    head.child(div().pt(px(3.0)).child(theme::icon(arrow, muted)))
                        .cursor_pointer()
                        .on_click(cx.listener(move |project, _, _, cx| {
                            if !project.unfolded.remove(&index) {
                                project.unfolded.insert(index);
                            }
                            cx.notify();
                        }))
                });
            let facts = open.then(|| {
                v_flex().pl_6().gap_1().children(
                    facts
                        .into_iter()
                        .map(|text| div().text_sm().text_color(muted).child(text)),
                )
            });
            v_flex()
                .gap_1p5()
                .when(state == State::Skipped, |row| row.opacity(0.5))
                .child(h_flex().items_start().gap_1().child(head).children(skip))
                .children(facts)
        });
        v_flex()
            .id("tasks")
            .size_full()
            .overflow_y_scroll()
            .px_5()
            .pb_5()
            .gap_3()
            .children(rows)
            .into_any_element()
    }

    /// The control of one value, under its name.
    fn setting(
        &self,
        item: &Tuning,
        index: usize,
        label: String,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let place = (item.module.clone(), item.name.clone(), index);
        let dial = self.dials.get(&place)?;
        let id = SharedString::from(format!("{}.{}.{index}", item.module, item.name));
        let muted = cx.theme().muted_foreground;
        let name = div()
            .flex_1()
            .min_w_0()
            .text_sm()
            .text_color(muted)
            .child(label.clone());
        Some(match (&dial.control, &dial.part) {
            (Control::Number { slider, text }, Part::Number { suffix, .. }) => {
                let unit = (!suffix.is_empty())
                    .then(|| div().text_xs().text_color(muted).child(suffix.clone()));
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        h_flex().gap_3().child(name).child(
                            Input::new(text)
                                .id(id)
                                .small()
                                .w(px(88.0))
                                .when_some(unit, |input, unit| input.suffix(unit)),
                        ),
                    )
                    .child(Slider::new(slider).accessibility_label(label).w_full())
                    .into_any_element()
            }
            (Control::Color(picker), _) => h_flex()
                .gap_3()
                .child(name)
                .child(ColorPicker::new(picker).small().accessibility_label(label))
                .into_any_element(),
            (_, Part::Switch(on)) => {
                let switch = Switch::new(id)
                    .checked(*on)
                    .accessibility_label(label)
                    .on_change(cx.listener(move |project, on: &bool, _, cx| {
                        if let Some(dial) = project.dials.get_mut(&place) {
                            dial.part = Part::Switch(*on);
                            project.turn(place.clone(), Part::Switch(*on), cx);
                        }
                    }));
                h_flex()
                    .gap_3()
                    .child(name)
                    .child(switch)
                    .into_any_element()
            }
            _ => return None,
        })
    }

    /// A line that shows or hides what follows it.
    fn fold(&self, key: String, label: String, cx: &mut Context<Self>) -> AnyElement {
        let open = self.drawers.contains(&key);
        let icon = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        h_flex()
            .id(SharedString::from(key.clone()))
            .role(Role::Button)
            .aria_label(label.clone())
            .test_support()
            .h(px(28.0))
            .gap_1()
            .cursor_pointer()
            .child(theme::icon(icon, cx.theme().muted_foreground))
            .child(div().text_sm().child(label))
            .on_click(cx.listener(move |project, _, _, cx| {
                if !project.drawers.remove(&key) {
                    project.drawers.insert(key.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// One value, or a table with a card for each of its rows.
    fn settings(&self, item: &Tuning, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let [value] = &item.parts[..]
            && value.path.is_empty()
        {
            return self
                .setting(item, 0, item.label(), cx)
                .into_iter()
                .collect();
        }
        let key = format!("{}.{}", item.module, item.name);
        let mut out = vec![self.fold(key.clone(), item.label(), cx)];
        if !self.drawers.contains(&key) {
            return out;
        }
        let mut rows: Vec<(String, Vec<AnyElement>)> = Vec::new();
        for (index, value) in item.parts.iter().enumerate() {
            // A record alone has fields and no row.
            let (row, field) = match &value.path[..] {
                [] => (String::new(), item.label()),
                [field] => (String::new(), field.clone()),
                [row, rest @ ..] => (row.clone(), rest.join(" · ")),
            };
            let Some(control) = self.setting(item, index, field, cx) else {
                continue;
            };
            match rows.last_mut().filter(|last| last.0 == row) {
                Some((_, controls)) => controls.push(control),
                None => rows.push((row, vec![control])),
            }
        }
        out.extend(rows.into_iter().map(|(row, controls)| {
            let title = (!row.is_empty()).then(|| {
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(row)
            });
            v_flex()
                .w_full()
                .p_3()
                .gap_2p5()
                .rounded(cx.theme().radius)
                .bg(cx.theme().muted.opacity(0.4))
                .children(title)
                .children(controls)
                .into_any_element()
        }));
        out
    }

    fn tuning(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.shelf.tuning.is_empty() {
            return empty(
                IconName::SlidersHorizontal,
                self.lang.t("No setting yet", "Aucun réglage"),
                cx,
            );
        }
        const MORE: &str = "more-settings";
        let (named, rest): (Vec<_>, Vec<_>) =
            self.shelf.tuning.iter().partition(|item| item.named());
        let mut list = v_flex()
            .id("tuning")
            .size_full()
            .overflow_y_scroll()
            .px_5()
            .pb_6()
            .gap_3();
        let show = |items: &[&Tuning], cx: &mut Context<Self>| {
            let mut module = "";
            let mut out = Vec::new();
            for item in items {
                if item.module != module {
                    out.push(
                        theme::title(readable(&item.module), 13.0)
                            .when(!module.is_empty(), |title| title.pt_3())
                            .into_any_element(),
                    );
                    module = &item.module;
                }
                out.extend(self.settings(item, cx));
            }
            out
        };
        list = list.children(show(&named, cx));
        if !rest.is_empty() {
            let open = named.is_empty() || self.drawers.contains(MORE);
            if !named.is_empty() {
                list = list.child(self.fold(
                    MORE.into(),
                    self.lang.t("Details", "Détails").into(),
                    cx,
                ));
            }
            if open {
                list = list.children(show(&rest, cx));
            }
        }
        list.into_any_element()
    }

    fn history(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.shelf.history.entries.len();
        let project = cx.entity();
        uniform_list("history", count, move |rows, _, cx| {
            project.update(cx, |project, cx| {
                rows.map(|row| project.entry(count - 1 - row, cx))
                    .collect::<Vec<_>>()
            })
        })
        .size_full()
        .px_3()
        .pb_4()
        .into_any_element()
    }

    fn entry(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let Some(entry) = self.shelf.history.entries.get(index) else {
            return div().h(px(68.0)).into_any_element();
        };
        let (icon, kind) = match &*entry.kind {
            "start" => (IconName::Gamepad2, lang.t("Start", "Départ")),
            "manual" => (
                IconName::SlidersHorizontal,
                lang.t("Changed by hand", "Modifié à la main"),
            ),
            "undo" => (IconName::Undo2, lang.t("Undo", "Annulé")),
            "redo" => (IconName::Redo2, lang.t("Redo", "Rétabli")),
            _ => (IconName::Check, ""),
        };
        let text: SharedString = if entry.summary.is_empty() {
            kind.into()
        } else {
            entry.summary.clone().into()
        };
        let when = [kind, &*ago(lang, entry.time)]
            .into_iter()
            .filter(|part| !part.is_empty() && *part != text.as_ref())
            .collect::<Vec<_>>()
            .join(" · ");
        let hash = entry.images.first().cloned();
        let image = hash.and_then(|hash| self.picture(&hash, 200));
        let view = h_flex()
            .w(px(76.0))
            .h(px(50.0))
            .flex_none()
            .justify_center()
            .rounded(cx.theme().radius)
            .overflow_hidden()
            .bg(cx.theme().muted);
        let view = match image {
            Some(image) => view.child(
                img(image)
                    .size_full()
                    .rounded(cx.theme().radius)
                    .object_fit(ObjectFit::Cover),
            ),
            None => view.child(theme::icon(icon, cx.theme().muted_foreground)),
        };
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .child(div().text_sm().truncate().child(text.clone()))
            .child(theme::muted(when, cx).text_xs().truncate());
        h_flex()
            .id(("entry", index))
            .role(Role::ListItem)
            .aria_label(text.clone())
            .test_support()
            .h(px(68.0))
            .w_full()
            .px_2()
            .gap_3()
            .child(view)
            .child(words)
            .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            .into_any_element()
    }

    fn assets(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        if self.shelf.assets.is_empty() {
            let import = Button::new("import-first")
                .small()
                .icon(Icon::new(IconName::Plus))
                .label(lang.t("Import", "Importer"));
            let import = import
                .on_click(cx.listener(|project, _, window, cx| project.ask_import(window, cx)));
            return v_flex()
                .size_full()
                .child(empty(IconName::Package, "WAV · PNG · MZ2", cx))
                .child(h_flex().flex_none().justify_center().pb_8().child(import))
                .into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let rows = self.shelf.assets.iter().map(|asset| {
            // `path: what it is`
            let (path, what) = asset.split_once(": ").unwrap_or((asset, ""));
            let icon = match path.rsplit('.').next() {
                Some("wav") => IconName::Music,
                Some("mz2") => IconName::PersonStanding,
                _ => IconName::Image,
            };
            let name = path.strip_prefix("assets/").unwrap_or(path).to_owned();
            h_flex()
                .id(SharedString::from(name.clone()))
                .role(Role::ListItem)
                .aria_label(asset.clone())
                .test_support()
                .h(px(48.0))
                .gap_3()
                .child(theme::icon(icon, muted))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(name))
                        .child(theme::muted(what.to_owned(), cx).text_xs().truncate()),
                )
        });
        v_flex()
            .id("assets")
            .size_full()
            .overflow_y_scroll()
            .px_5()
            .pb_5()
            .children(rows)
            .into_any_element()
    }
}

fn empty(icon: IconName, text: &'static str, cx: &Context<Project>) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .child(Icon::new(icon).size(px(28.0)).text_color(cx.theme().border))
        .child(theme::muted(text, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_range_of_a_slider_contains_any_value() {
        for value in [0.0, 1e-9, -3.0, 5000.0] {
            let (low, high) = usual(value);
            assert!(low <= value && value <= high && low < high);
            assert!(stride(low, high, false) <= (high - low) / 50.0);
        }
    }
}
