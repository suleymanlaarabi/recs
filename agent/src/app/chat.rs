//! The conversation, what Forge waits for, and the box where the user writes.
use super::project::{Item, Project, Shot};
use super::theme::{self, BAR, COLUMN, IconName};
use super::{Accounts, Approve, Fix, Import, KEYS, Lang, Pick, Resume, Stop};
use crate::model::Failure;
use crate::session::Command;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::attachment::{
    self as piece, AttachmentContent, AttachmentMedia, AttachmentTitle,
};
use gpui_kit::component::bubble::{Bubble, BubbleContent, BubbleVariant};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::message::{Message, MessageAlignment, MessageContent};
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
    window_corner_radii,
};
use gpui_kit::prelude::{FluentBuilder, *};
use gpui_kit::{
    AnyElement, Context, Div, Image, ObjectFit, Role, SharedString, Window, div, img, px,
};
use std::sync::Arc;

impl Project {
    pub(super) fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .rounded_tl(cx.theme().radius_lg)
            .rounded_br(window_corner_radii(window, cx).bottom_right)
            .border_t_1()
            .border_l_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background);
        let chat = self.chat(cx).into_any_element();
        let Some(tab) = self.tab else {
            return frame.child(chat);
        };
        let side = self.side(tab, window, cx);
        frame.child(
            h_resizable("body")
                .child(
                    resizable_panel()
                        .size(px(316.0))
                        .size_range(px(240.0)..px(620.0))
                        .child(side),
                )
                .child(resizable_panel().child(chat)),
        )
    }

    fn chat(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let project = cx.entity();
        let talk = if self.items.is_empty() {
            self.welcome(cx).into_any_element()
        } else {
            MessageScroller::new("talk", self.scroll.clone(), move |index, _, cx| {
                project.update(cx, |project, cx| project.row(index, cx))
            })
            .with_row_style(gpui_kit::StyleRefinement::default().pb(px(14.0)))
            .with_bottom_fade(cx.theme().background)
            .with_jump_button_label(self.lang.t("Latest", "Derniers messages"))
            .size_full()
            .into_any_element()
        };
        let waits = self.waits(cx);
        v_flex()
            .size_full()
            .child(div().flex_1().min_h_0().w_full().child(talk))
            .child(
                column().flex_none().px_6().pb_5().child(
                    v_flex()
                        .w_full()
                        .max_w(px(COLUMN))
                        .gap_3()
                        .children(waits)
                        .children(self.busy.then(|| self.progress(cx)))
                        .child(self.composer(cx)),
                ),
            )
    }

    /// An empty conversation: what the game holds, and first ideas.
    fn welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let facts = [
            (
                1,
                IconName::SlidersHorizontal,
                self.shelf.tuning.len(),
                ["setting", "réglage"],
            ),
            (
                2,
                IconName::RotateCcwClock,
                self.shelf.history.entries.len(),
                ["version", "version"],
            ),
            (
                3,
                IconName::Package,
                self.shelf.assets.len(),
                ["asset", "fichier"],
            ),
        ];
        let facts = facts.into_iter().map(|(tab, icon, count, [en, fr])| {
            // Zero is plural in English and singular in French.
            let many = if lang == Lang::Fr {
                count > 1
            } else {
                count != 1
            };
            let name = format!("{}{}", lang.t(en, fr), if many { "s" } else { "" });
            v_flex()
                .id(("fact", tab))
                .flex_1()
                .p_4()
                .gap_3()
                .cursor_pointer()
                .rounded(cx.theme().radius_lg)
                .border_1()
                .border_color(cx.theme().border)
                .hover(|fact| fact.bg(cx.theme().muted))
                .child(theme::icon(icon, cx.theme().muted_foreground))
                .child(
                    h_flex()
                        .items_baseline()
                        .gap_1p5()
                        .child(theme::title(count.to_string(), 22.0))
                        .child(theme::muted(name, cx)),
                )
                .on_click(cx.listener(move |project, _, _, cx| {
                    project.tab = Some(tab);
                    cx.notify();
                }))
        });
        let facts: Vec<_> = facts.collect();
        let ideas = [
            (
                IconName::Sparkles,
                lang.t(
                    "Add an enemy that chases the player",
                    "Ajoute un ennemi qui poursuit le joueur",
                ),
            ),
            (
                IconName::ListChecks,
                lang.t(
                    "Add a second level, harder than the first",
                    "Ajoute un deuxième niveau, plus dur que le premier",
                ),
            ),
            (
                IconName::Music,
                lang.t(
                    "Add sounds to the main actions",
                    "Ajoute des sons aux actions principales",
                ),
            ),
            (
                IconName::Gamepad2,
                lang.t(
                    "Add a title screen and a pause menu",
                    "Ajoute un écran titre et un menu pause",
                ),
            ),
        ];
        let count = ideas.len();
        let ideas = ideas.into_iter().enumerate().map(|(index, (icon, text))| {
            h_flex()
                .id(("idea", index))
                .role(Role::Button)
                .aria_label(text)
                .test_support()
                .h(px(46.0))
                .px_4()
                .gap_3()
                .cursor_pointer()
                .when(index + 1 < count, |row| {
                    row.border_b_1().border_color(cx.theme().border)
                })
                .hover(|row| row.bg(cx.theme().muted))
                .child(theme::icon(icon, cx.theme().muted_foreground))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .on_click(cx.listener(move |project, _, window, cx| {
                    // The user can still change the text before sending it.
                    project.input.update(cx, |input, cx| {
                        input.set_value(text, window, cx);
                        input.focus(window, cx);
                    });
                    cx.notify();
                }))
        });
        let ideas = v_flex()
            .w_full()
            .overflow_hidden()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .children(ideas);
        column()
            .id("welcome")
            .size_full()
            .overflow_y_scroll()
            .px_6()
            .py_10()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(COLUMN))
                    .gap_6()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(theme::title(self.name(), 26.0))
                            .child(theme::muted(
                                lang.t(
                                    "Ask for a change, or play and adjust the settings.",
                                    "Demande un changement, ou joue et ajuste les réglages.",
                                ),
                                cx,
                            )),
                    )
                    .child(h_flex().gap_3().children(facts))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(theme::muted(lang.t("To start", "Pour commencer"), cx))
                            .child(ideas),
                    ),
            )
    }

    fn row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let top = if index == 0 { 28.0 } else { 0.0 };
        // The words of the row, for a screen reader and the tests.
        let words = match self.items.get(index) {
            Some(
                Item::User(text, _)
                | Item::Reply(text)
                | Item::Note(text)
                | Item::Done { summary: text, .. },
            ) => text.clone(),
            Some(Item::Phase(phase)) => phase.title.clone(),
            Some(Item::Failed { fails, .. }) => fails.join(", "),
            None => String::new(),
        };
        column()
            .id(("row", index))
            .role(Role::Article)
            .aria_label(words)
            .test_support()
            .px_6()
            .pt(px(top))
            .pb_2()
            .child(div().w_full().max_w(px(COLUMN)).child(self.item(index, cx)))
            .into_any_element()
    }

    fn item(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let (green, red, yellow, muted) = (
            cx.theme().green,
            cx.theme().red,
            cx.theme().yellow,
            cx.theme().muted_foreground,
        );
        let Some(item) = self.items.get(index) else {
            return div().into_any_element();
        };
        match item {
            Item::User(text, objects) => {
                let text = v_flex()
                    .gap_1()
                    .child(text.clone())
                    .when(*objects > 0, |text| {
                        text.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(muted)
                                .child(Icon::new(IconName::Crosshair).xsmall())
                                .child(objects.to_string()),
                        )
                    });
                let bubble = Bubble::new()
                    .with_variant(BubbleVariant::Secondary)
                    .content(BubbleContent::new().child(text));
                Message::new()
                    .alignment(MessageAlignment::End)
                    .content(MessageContent::new().bubble(bubble))
                    .into_any_element()
            }
            Item::Phase(phase) => self.steps(index, phase, cx),
            Item::Reply(text) => TextView::markdown(("reply", index), text.clone())
                .selectable(true)
                .into_any_element(),
            Item::Note(text) => div()
                .text_sm()
                .text_color(muted)
                .child(TextView::markdown(("note", index), text.clone()).selectable(true))
                .into_any_element(),
            Item::Failed {
                works,
                fails,
                proposals,
            } => {
                let head = lang.t(
                    "I could not finish this. Your game did not change.",
                    "Je n'ai pas réussi. Ton jeu n'a pas changé.",
                );
                let mut out = v_flex().gap_2().child(theme::title(head, 17.0));
                out = out.children(
                    works
                        .iter()
                        .map(|line| theme::line(IconName::Check, green, line.clone())),
                );
                out = out.children(
                    fails
                        .iter()
                        .map(|line| theme::line(IconName::X, red, line.clone())),
                );
                let asks = proposals.iter().cloned().enumerate().map(|(number, text)| {
                    let ask = text.clone();
                    Button::new(("ask", index * 100 + number))
                        .outline()
                        .small()
                        .label(text)
                        .disabled(self.busy)
                        .on_click(
                            cx.listener(move |project, _, _, cx| project.request(ask.clone(), cx)),
                        )
                });
                out.child(h_flex().flex_wrap().gap_2().pt_1().children(asks))
                    .into_any_element()
            }
            Item::Done {
                id,
                summary,
                images,
                warnings,
            } => {
                let (id, summary, warnings) = (*id, summary.clone(), warnings.clone());
                let shots: Vec<Result<Arc<Image>, String>> = images
                    .iter()
                    .map(|shot| match shot {
                        Shot::New(image) => Ok(image.clone()),
                        Shot::Kept(hash) => Err(hash.clone()),
                    })
                    .collect();
                let count = shots.len();
                let shots = shots.into_iter().map(|shot| {
                    let image = shot.or_else(|hash| self.picture(&hash, 1400).ok_or(()));
                    let frame = div()
                        .flex_1()
                        .min_w(px(220.0))
                        .aspect_ratio(16.0 / 9.0)
                        .rounded(cx.theme().radius_lg)
                        .overflow_hidden()
                        .bg(cx.theme().muted);
                    frame.children(image.ok().map(|image| {
                        img(image)
                            .size_full()
                            .rounded(cx.theme().radius_lg)
                            .object_fit(ObjectFit::Cover)
                    }))
                });
                let shots: Vec<_> = shots.collect();
                let open = self.open_codes.contains(&id);
                let code = theme::tool(
                    ("code", id),
                    IconName::CodeXml,
                    if open {
                        lang.t("Hide code", "Cacher le code")
                    } else {
                        lang.t("Show code", "Voir le code")
                    },
                );
                let undo = theme::tool(("undo", id), IconName::Undo2, lang.t("Undo", "Annuler"))
                    .small()
                    .disabled(self.busy);
                let undo = undo.on_click(
                    cx.listener(move |project, _, _, cx| project.send(Command::Before(id), cx)),
                );
                let code = code
                    .small()
                    .selected(open)
                    .on_click(cx.listener(move |project, _, _, cx| project.show_code(id, cx)));
                let diff = self
                    .codes
                    .get(&id)
                    .filter(|_| open)
                    .map(|state| super::steps::code(state, cx));
                v_flex()
                    .gap_3()
                    .when(count > 0, |out| {
                        out.child(h_flex().flex_wrap().gap_3().children(shots))
                    })
                    .child(
                        h_flex()
                            .items_start()
                            .gap_2()
                            .child(
                                theme::line(IconName::CircleCheck, green, summary)
                                    .flex_1()
                                    .min_w_0(),
                            )
                            .child(h_flex().flex_none().child(code).child(undo)),
                    )
                    .children(
                        warnings.into_iter().map(|text| {
                            theme::line(IconName::TriangleAlert, yellow, text).text_sm()
                        }),
                    )
                    .children(diff)
                    .into_any_element()
            }
        }
    }

    /// The questions, the plan, the image or the error that waits.
    fn waits(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let lang = self.lang;
        let mut out = Vec::new();
        if let Some(error) = &self.crash {
            let fix = Button::new("fix")
                .primary()
                .small()
                .icon(Icon::new(IconName::Wrench))
                .label(lang.t("Fix", "Corriger"))
                .disabled(self.busy);
            let fix = fix
                .tooltip_with_action(lang.t("Ask the agent", "Demander à l'agent"), &Fix, KEYS)
                .on_click(cx.listener(|project, _, _, cx| project.fix(cx)));
            let close = theme::tool("close-crash", IconName::X, lang.t("Close", "Fermer"))
                .small()
                .on_click(cx.listener(|project, _, _, cx| {
                    project.crash = None;
                    cx.notify();
                }));
            let head = theme::line(
                IconName::TriangleAlert,
                cx.theme().red,
                lang.t("The game stopped", "Le jeu s'est arrêté"),
            )
            .flex_1();
            let text = div()
                .id("crash")
                .max_h(px(130.0))
                .overflow_y_scroll()
                .p_3()
                .rounded(cx.theme().radius)
                .bg(cx.theme().title_bar)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(cx.theme().mono_font_size)
                .child(error.trim().to_owned());
            out.push(
                card("crash-card", error.trim().to_owned(), cx)
                    .child(h_flex().gap_2().child(head).child(fix).child(close))
                    .child(text)
                    .into_any_element(),
            );
        }
        if !self.questions.is_empty() {
            let asks = self
                .questions
                .iter()
                .enumerate()
                .map(|(index, (question, _, answer))| {
                    v_flex()
                        .gap_1p5()
                        .child(question.clone())
                        .child(Input::new(answer).id(("answer", index)))
                });
            let answer = self.yes("answer", lang.t("Answer", "Répondre"), cx);
            out.push(
                card("questions", self.questions[0].0.clone(), cx)
                    .children(asks)
                    .child(h_flex().justify_end().child(answer))
                    .into_any_element(),
            );
        }
        if let Some(review) = &self.review {
            let tasks = review
                .goals
                .iter()
                .enumerate()
                .map(|(index, goal)| {
                    let keep = review.keep[index];
                    let check = Checkbox::new(("keep", index))
                        .checked(keep)
                        .accessibility_label(lang.t("Keep this task", "Garder cette tâche"));
                    let check = check.on_change(cx.listener(move |project, keep: &bool, _, cx| {
                        if let Some(review) = &mut project.review {
                            review.keep[index] = *keep;
                        }
                        cx.notify();
                    }));
                    let (open, title) = (review.open[index], self.plan.tasks[index].title.clone());
                    let arrow = if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    };
                    let head = h_flex()
                        .id(("goal", index))
                        .role(Role::Button)
                        .aria_label(title.clone())
                        .test_support()
                        .w_full()
                        .gap_2()
                        .cursor_pointer()
                        .child(div().flex_1().min_w_0().child(title))
                        .child(theme::icon(arrow, cx.theme().muted_foreground))
                        .on_click(cx.listener(move |project, _, _, cx| {
                            if let Some(review) = &mut project.review {
                                review.open[index] = !review.open[index];
                            }
                            cx.notify();
                        }));
                    let goal = open.then(|| {
                        Textarea::new(goal)
                            .aria_label(lang.t("Details of the task", "Détails de la tâche"))
                            .appearance(false)
                    });
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(div().pt(px(3.0)).child(check))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .when(!keep, |task| task.opacity(0.45))
                                .child(head)
                                .children(goal),
                        )
                })
                .collect::<Vec<_>>();
            let start = self
                .yes("start", lang.t("Start", "Lancer"), cx)
                .disabled(!review.keep.contains(&true));
            let stop = Button::new("no-plan")
                .ghost()
                .small()
                .label(lang.t("Cancel", "Annuler"))
                .on_click(cx.listener(|project, _, _, _| project.session.stop()));
            out.push(
                card(
                    "review",
                    self.plan
                        .tasks
                        .iter()
                        .map(|task| &*task.title)
                        .collect::<Vec<_>>()
                        .join(", "),
                    cx,
                )
                .when(!self.plan.reply.is_empty(), |card| {
                    card.child(self.plan.reply.clone())
                })
                .child(
                    v_flex()
                        .id("plan")
                        .max_h(px(320.0))
                        .overflow_y_scroll()
                        .gap_2()
                        .children(tasks),
                )
                .child(h_flex().justify_end().gap_2().child(stop).child(start))
                .into_any_element(),
            );
        }
        if let Some((sentence, image)) = &self.look {
            let no = Button::new("no")
                .small()
                .label(lang.t("No", "Non"))
                .on_click(cx.listener(|project, _, _, cx| {
                    project.decide(false);
                    cx.notify();
                }));
            let row = h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(sentence.clone()))
                .child(no)
                .child(self.yes("yes", lang.t("Yes", "Oui"), cx));
            let image = img(image.clone())
                .w_full()
                .h(px(320.0))
                .rounded(cx.theme().radius)
                .object_fit(ObjectFit::Contain);
            out.push(
                card("look", sentence.clone(), cx)
                    .child(theme::muted(
                        lang.t("Is this true in the picture?", "Est-ce vrai sur l'image ?"),
                        cx,
                    ))
                    .child(image)
                    .child(row)
                    .into_any_element(),
            );
        }
        if !self.busy && (self.paused.is_some() || self.unfinished) {
            let why: String = self.paused.as_ref().map_or_else(
                || lang.t("Unfinished work", "Travail interrompu").into(),
                |failure| lang.failure(failure),
            );
            let resume = Button::new("resume")
                .primary()
                .small()
                .icon(Icon::new(IconName::Play))
                .label(lang.t("Resume", "Reprendre"));
            let resume = resume.tooltip_with_action(
                lang.t("Continue the work", "Continuer le travail"),
                &Resume,
                KEYS,
            );
            let forget = Button::new("discard")
                .ghost()
                .small()
                .label(lang.t("Give up", "Abandonner"))
                .on_click(cx.listener(|project, _, _, cx| {
                    project.unfinished = false;
                    project.send(Command::Discard, cx);
                }));
            let usage = (self.paused == Some(Failure::PlanLimit)).then(|| {
                Button::new("usage")
                    .link()
                    .small()
                    .label(lang.t("My usage", "Ma consommation"))
                    .on_click(|_, _, cx| cx.open_url("https://chatgpt.com/settings/usage"))
            });
            let account = matches!(
                self.paused,
                Some(Failure::PlanLimit | Failure::SignIn | Failure::Codex | Failure::NotEligible)
            )
            .then(|| {
                Button::new("other-account")
                    .small()
                    .label(lang.t("Change account", "Changer de compte"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(Accounts), cx))
            });
            let row = h_flex()
                .gap_2()
                .justify_end()
                .children(usage)
                .children(account)
                .child(forget)
                .child(resume.on_click(cx.listener(|project, _, _, cx| project.resume(cx))));
            out.push(
                card("paused", why.clone(), cx)
                    .child(
                        v_flex()
                            .gap_3()
                            .child(theme::line(
                                IconName::Pause,
                                cx.theme().yellow,
                                capital(&why),
                            ))
                            .child(row),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn yes(&self, id: &'static str, text: &'static str, cx: &mut Context<Self>) -> Button {
        let yes = Button::new(id)
            .primary()
            .small()
            .label(text)
            .tooltip_with_action(text, &Approve, KEYS);
        yes.on_click(cx.listener(|project, _, _, cx| project.approve(cx)))
    }

    /// What the agent does now.
    fn progress(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let retry = self.patience();
        let status = match retry {
            None => self.status.clone(),
            Some(0) => lang
                .t(
                    "OpenAI does not answer, trying again…",
                    "OpenAI ne répond pas, nouvel essai…",
                )
                .into(),
            Some(left) => format!(
                "{} {left} s",
                lang.t(
                    "OpenAI does not answer, next try in",
                    "OpenAI ne répond pas, nouvel essai dans"
                )
            ),
        };
        let color = if retry.is_some() {
            cx.theme().yellow
        } else {
            cx.theme().blue
        };
        let time = self
            .since
            .as_ref()
            .map(|(start, _)| super::steps::time(start.elapsed()));
        let titles = self
            .planning
            .as_ref()
            .map(|planning| planning.titles())
            .unwrap_or_default();
        let words = std::iter::once(&status)
            .chain(&titles)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let tasks = titles.into_iter().map(|title| {
            h_flex()
                .h(px(26.0))
                .pl_1()
                .gap_3()
                .child(theme::icon(IconName::Circle, cx.theme().muted_foreground))
                .child(theme::muted(title, cx).min_w_0().truncate())
        });
        let line = h_flex()
            .h(px(32.0))
            .px_1()
            .gap_3()
            .child(Spinner::new().small().color(color))
            .child(div().flex_1().min_w_0().truncate().text_sm().child(status))
            .children(time.map(|time| theme::muted(time, cx).flex_none().text_xs()));
        v_flex()
            .id("progress")
            .role(Role::Status)
            .aria_label(words)
            .test_support()
            .child(line)
            .children(tasks)
    }

    fn composer(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.lang;
        let ready = !self.busy && !self.input.read(cx).value().trim().is_empty();
        let pick = theme::tool("attach", IconName::Crosshair, "")
            .small()
            .selected(self.picking)
            .disabled(!self.can_pick());
        let pick = pick.tooltip_with_action(
            lang.t(
                "Point at an object of the running game",
                "Désigner un objet du jeu lancé",
            ),
            &Pick,
            KEYS,
        );
        let import = theme::tool("import", IconName::Image, "")
            .small()
            .tooltip_with_action(
                lang.t(
                    "Import a WAV, PNG or MZ2 file",
                    "Importer un fichier WAV, PNG ou MZ2",
                ),
                &Import,
                KEYS,
            );
        let send = if self.busy {
            Button::new("stop")
                .small()
                .icon(Icon::new(IconName::Square))
                .accessibility_label("Stop")
                .tooltip_with_action("Stop", &Stop, KEYS)
                .on_click(cx.listener(|project, _, _, _| project.session.stop()))
        } else {
            let name = lang.t("Send", "Envoyer");
            Button::new("send")
                .primary()
                .small()
                .icon(Icon::new(IconName::ArrowUp))
                .accessibility_label(name)
                .tooltip(name)
                .disabled(!ready)
                .on_click(cx.listener(|project, _, window, cx| project.submit(window, cx)))
        };
        let objects = self
            .attached
            .iter()
            .enumerate()
            .map(|(index, (object, image))| {
                let name = object.text.lines().next().unwrap_or("").to_owned();
                let media = AttachmentMedia::new();
                let media = match image {
                    Some(image) => media.src(image.clone()),
                    None => media.child(Icon::new(IconName::Crosshair)),
                };
                piece::Attachment::new()
                    .id(("object", index))
                    .small()
                    .tooltip(object.text.clone())
                    .media(media)
                    .content(AttachmentContent::new().title(AttachmentTitle::new(name)))
                    .on_remove(cx.listener(move |project, _, _, cx| {
                        project.attached.remove(index);
                        cx.notify();
                    }))
            });
        let objects: Vec<_> = objects.collect();
        v_flex()
            .w_full()
            .p_2()
            .gap_1()
            .rounded(cx.theme().radius_lg)
            .bg(cx.theme().muted)
            .border_1()
            .border_color(cx.theme().border)
            .when(!objects.is_empty(), |composer| {
                composer.child(h_flex().flex_wrap().gap_2().p_1().children(objects))
            })
            .child(
                Textarea::new(&self.input)
                    .aria_label(lang.t("Request", "Demande"))
                    .appearance(false),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(pick.on_click(cx.listener(|project, _, _, cx| project.pick(cx))))
                    .child(import.on_click(
                        cx.listener(|project, _, window, cx| project.ask_import(window, cx)),
                    ))
                    .child(div().flex_1())
                    .children((self.usage.input > 0).then(|| {
                        super::meter::view(self.context, self.usage, self.quota.as_ref(), lang, cx)
                    }))
                    .child(super::picker::view(&self.picker, self.busy, lang, cx))
                    .child(send),
            )
    }

    /// The four panels, as icons.
    pub(super) fn rail(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = super::side::tabs(self.lang).into_iter().enumerate().map(
            |(index, (icon, name, action))| {
                theme::tool(("tab", index), icon, "")
                    .accessibility_label(name)
                    .selected(self.tab == Some(index))
                    .tooltip_with_action(name, &*action, KEYS)
                    .tooltip_placement(gpui_kit::component::Placement::Right)
                    .on_click(cx.listener(move |project, _, _, cx| project.show_tab(index, cx)))
            },
        );
        v_flex()
            .w(px(theme::RAIL))
            .h_full()
            .flex_none()
            .items_center()
            .pt((px(BAR) - px(40.0)) / 2.0)
            .gap_1()
            .children(tabs)
    }
}

/// A row that keeps its child in the middle.
fn column() -> Div {
    h_flex().w_full().items_start().justify_center()
}

/// Something that waits for the user. `words` names it for a screen reader.
fn card(
    id: &'static str,
    words: impl Into<SharedString>,
    cx: &Context<Project>,
) -> impl ParentElement + Styled + IntoElement + FluentBuilder {
    v_flex()
        .id(id)
        .role(Role::Group)
        .aria_label(words.into())
        .test_support()
        .w_full()
        .p_4()
        .gap_3()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().muted)
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}
