//! The model that works and how long it thinks: a quiet button that opens both choices.
use super::Lang;
use super::theme::{self, IconName};
use crate::model::{Choice, Effort, MODEL, SECOND, preferred};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::{FluentBuilder, *};
use gpui_kit::{Anchor, App, Entity, FontWeight, Role, div, px};

const EFFORTS: [Option<Effort>; 4] = [
    None,
    Some(Effort::Low),
    Some(Effort::Medium),
    Some(Effort::High),
];

/// The same choice for every game.
pub struct Picker {
    /// What the account can use. Before the service answers, the models that Forge knows.
    pub models: Vec<String>,
    pub choice: Choice,
}

impl Picker {
    pub fn new(choice: Choice) -> Self {
        let mut models: Vec<String> = [MODEL, SECOND].map(str::to_owned).into();
        models.extend(
            choice
                .model
                .clone()
                .filter(|name| *name != MODEL && *name != SECOND),
        );
        Self { models, choice }
    }

    /// The account no longer has a model that is not in the list.
    pub fn learn(&mut self, models: Vec<String>) {
        self.choice.model = self
            .choice
            .model
            .take()
            .filter(|name| models.contains(name));
        self.models = models;
    }

    fn model(&self) -> &str {
        self.choice
            .model
            .as_deref()
            .or_else(|| preferred(&self.models))
            .unwrap_or(MODEL)
    }
}

/// `gpt-6.1-terra` reads `GPT-6.1 Terra`.
fn readable(slug: &str) -> String {
    let mut out = String::new();
    for part in slug.split('-') {
        let number = part.starts_with(|c: char| c.is_ascii_digit());
        if !out.is_empty() {
            out.push(if number { '-' } else { ' ' });
        }
        let mut letters = part.chars();
        match letters.next() {
            _ if part == "gpt" => out += "GPT",
            Some(first) => out.extend(first.to_uppercase().chain(letters)),
            None => {}
        }
    }
    out
}

/// The name of an effort, and what it changes.
fn effort(effort: Option<Effort>, lang: Lang) -> (&'static str, &'static str) {
    match effort {
        None => (
            "Auto",
            lang.t(
                "Thinks more to plan, less to write code.",
                "Réfléchit plus pour planifier, moins pour coder.",
            ),
        ),
        Some(Effort::Low) => (
            lang.t("Low", "Léger"),
            lang.t(
                "The fastest, for simple changes.",
                "Le plus rapide, pour les changements simples.",
            ),
        ),
        Some(Effort::Medium) => (
            lang.t("Medium", "Moyen"),
            lang.t("Thinks at every step.", "Réfléchit à chaque étape."),
        ),
        Some(Effort::High) => (
            lang.t("High", "Élevé"),
            lang.t(
                "For hard work. Slower, and uses more of your plan.",
                "Pour le travail difficile. Plus lent, et consomme plus ton abonnement.",
            ),
        ),
    }
}

/// `later`: the current work keeps its model.
pub fn view(picker: &Entity<Picker>, later: bool, lang: Lang, cx: &App) -> Popover {
    let now = picker.read(cx);
    let (name, level) = (readable(now.model()), effort(now.choice.effort, lang).0);
    let muted = cx.theme().muted_foreground;
    let label = h_flex()
        .gap_1p5()
        .text_sm()
        .child(name.clone())
        .child(div().text_color(muted).child(level))
        .child(theme::icon(IconName::ChevronDown, muted));
    let button = Button::new("model")
        .ghost()
        .small()
        .accessibility_label(format!("{} {name}, {level}", lang.t("Model", "Modèle")))
        .child(label);
    let picker = picker.clone();
    Popover::new("models")
        .anchor(Anchor::BottomRight)
        .trigger(button)
        .content(move |_, _, cx| {
            let now = picker.read(cx);
            let (current, chosen) = (now.model().to_owned(), now.choice.effort);
            let theme = cx.theme();
            let (muted, hover, back, raised, radius) = (
                theme.muted_foreground,
                theme.accent,
                theme.background,
                theme.secondary_hover,
                theme.radius,
            );
            let models = now
                .models
                .iter()
                .enumerate()
                .map(|(index, slug)| {
                    let (on, name, slug, picker) = (
                        *slug == current,
                        readable(slug),
                        slug.clone(),
                        picker.clone(),
                    );
                    h_flex()
                        .id(("model", index))
                        .role(Role::RadioButton)
                        .aria_label(name.clone())
                        .test_support()
                        .h(px(34.0))
                        .px_2()
                        .gap_2()
                        .rounded(radius)
                        .cursor_pointer()
                        .hover(|row| row.bg(hover))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(on, |name| name.font_weight(FontWeight::MEDIUM))
                                .child(name),
                        )
                        .when(slug == MODEL, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(lang.t("Recommended", "Recommandé")),
                            )
                        })
                        .child(div().size_4().flex_none().when(on, |place| {
                            place.child(theme::icon(IconName::Check, cx.theme().foreground))
                        }))
                        .on_click(move |_, _, cx| {
                            picker.update(cx, |picker, cx| {
                                picker.choice.model = Some(slug.clone());
                                cx.notify();
                            })
                        })
                })
                .collect::<Vec<_>>();
            let efforts = EFFORTS
                .into_iter()
                .enumerate()
                .map(|(index, level)| {
                    let (on, name, picker) =
                        (level == chosen, effort(level, lang).0, picker.clone());
                    h_flex()
                        .id(("effort", index))
                        .role(Role::RadioButton)
                        .aria_label(name)
                        .test_support()
                        .flex_1()
                        .h(px(28.0))
                        .justify_center()
                        .rounded(radius)
                        .text_sm()
                        .cursor_pointer()
                        .map(|part| {
                            if on {
                                part.bg(raised).font_weight(FontWeight::MEDIUM)
                            } else {
                                part.text_color(muted).hover(|part| part.bg(hover))
                            }
                        })
                        .child(name)
                        .on_click(move |_, _, cx| {
                            picker.update(cx, |picker, cx| {
                                picker.choice.effort = level;
                                cx.notify();
                            })
                        })
                })
                .collect::<Vec<_>>();
            let head = |text: &'static str| div().px_2().text_xs().text_color(muted).child(text);
            v_flex()
                .w(px(320.0))
                .gap_4()
                .child(
                    v_flex()
                        .gap_1()
                        .child(head(lang.t("Model", "Modèle")))
                        .child(
                            v_flex()
                                .id("list")
                                .max_h(px(280.0))
                                .overflow_y_scroll()
                                .children(models),
                        ),
                )
                .child(
                    v_flex()
                        .gap_2()
                        .child(head(lang.t("Effort", "Effort")))
                        .child(
                            h_flex()
                                .p_0p5()
                                .gap_0p5()
                                .rounded(radius)
                                .bg(back)
                                .children(efforts),
                        )
                        .child(head(effort(chosen, lang).1)),
                )
                .when(later, |all| {
                    all.child(head(lang.t(
                        "Applies to your next request.",
                        "S'applique à ta prochaine demande.",
                    )))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_has_a_readable_name_and_can_leave_the_account() {
        assert_eq!(
            (readable("gpt-6.1-terra"), readable("gpt-7")),
            ("GPT-6.1 Terra".into(), "GPT-7".into())
        );
        let mut picker = Picker::new(Choice {
            model: Some(SECOND.into()),
            effort: Some(Effort::High),
        });
        picker.learn(vec!["gpt-7".into(), MODEL.into()]);
        assert_eq!(
            (picker.model(), picker.choice.effort),
            (MODEL, Some(Effort::High))
        );
        picker.learn(vec!["gpt-7".into()]);
        assert_eq!(picker.model(), "gpt-7");
    }
}
