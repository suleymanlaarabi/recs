//! What the agent does, while it does it: the plan in the status line, then one
//! phase for each task, with a row for each action and its details behind a click.
use super::project::{Item, Project};
use super::theme::{self, IconName};
use super::{Lang, picture};
use crate::model::Live;
use crate::worker::{Fault, Sight};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::diff::{Diff, DiffFile, DiffState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::{FluentBuilder, *};
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, FontWeight, Image, ObjectFit, Role, div, img, px,
};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the planner thinks and writes.
#[derive(Default)]
pub struct Planning {
    thought: String,
    text: String,
}

impl Planning {
    /// The tasks of the latest plan, even if it is not complete.
    pub fn titles(&self) -> Vec<String> {
        titles(self.text.rsplit("\"tasks\"").next().unwrap_or_default())
    }
}

#[derive(PartialEq)]
enum Kind {
    Think,
    /// An answer that is not complete.
    Write,
    Tool(String),
}

struct Step {
    kind: Kind,
    subject: String,
    text: String,
    start: Instant,
    took: Option<Duration>,
    fault: Option<Fault>,
    /// Lines that came and went.
    lines: (usize, usize),
    image: Option<Arc<Image>>,
    diff: Option<Entity<DiffState>>,
    open: bool,
}

pub struct Phase {
    /// The place of the task in the plan. The look at the whole game has none.
    task: Option<usize>,
    pub title: String,
    start: Instant,
    took: Option<Duration>,
    /// The end of the last step: what follows began there.
    mark: Instant,
    good: bool,
    open: bool,
    steps: Vec<Step>,
}

impl Phase {
    fn add(&mut self, kind: Kind, subject: String, start: Instant) -> &mut Step {
        self.steps.push(Step {
            kind,
            subject,
            text: String::new(),
            start,
            took: None,
            fault: None,
            lines: (0, 0),
            image: None,
            diff: None,
            open: false,
        });
        self.steps.last_mut().unwrap()
    }

    /// The thought is over, and what was written becomes an action.
    fn rest(&mut self) {
        self.steps.retain(|step| step.kind != Kind::Write);
        if let Some(step) = self.steps.last_mut().filter(|step| step.took.is_none()) {
            step.took = Some(step.start.elapsed());
            self.mark = Instant::now();
        }
    }

    fn uses_tool(&self) -> bool {
        self.steps
            .iter()
            .any(|step| step.took.is_none() && matches!(step.kind, Kind::Tool(_)))
    }
}

pub fn time(time: Duration) -> String {
    match time.as_secs() {
        seconds @ 0..60 => format!("{seconds} s"),
        seconds => format!("{} min {:02}", seconds / 60, seconds % 60),
    }
}

/// The titles of the tasks that an unfinished plan already holds.
fn titles(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in text.split("\"title\"").skip(1) {
        let Some(start) = part.find('"') else { break };
        let mut raw = String::new();
        let mut escaped = false;
        for letter in part[start + 1..].chars() {
            if letter == '"' && !escaped {
                break;
            }
            escaped = letter == '\\' && !escaped;
            raw.push(letter);
        }
        // The end can cut an escape.
        let text = serde_json::from_str(&format!("\"{raw}\""))
            .unwrap_or_else(|_| raw.trim_end_matches('\\').to_owned());
        out.extend(text.lines().next().map(str::to_owned));
    }
    out
}

/// The latest title of a thought, and the words under it.
fn thought(text: &str) -> (&str, &str) {
    let mut parts = text.rsplitn(3, "**");
    match (parts.next(), parts.next(), parts.next()) {
        // An open title is not complete yet.
        (Some(body), Some(title), Some(before)) if before.matches("**").count() % 2 == 0 => {
            (title.trim(), body.trim())
        }
        _ => ("", text.trim().trim_matches('*').trim()),
    }
}

/// A change of the code, as high as its lines and never the whole screen.
pub fn code(state: &Entity<DiffState>, cx: &App) -> Div {
    let rows: usize = state
        .read(cx)
        .files()
        .iter()
        .map(|file| file.source_lines().count() + 3)
        .sum();
    // The diff draws its own border. The space below keeps colored lines out of its round corners.
    div()
        .w_full()
        .h(px((rows as f32 * 20.0).clamp(80.0, 460.0)))
        .child(
            Diff::new(state)
                .size_full()
                .pb_1()
                .rounded(cx.theme().radius),
        )
}

impl Project {
    /// The phase in progress.
    fn phase(&mut self) -> Option<(usize, &mut Phase)> {
        self.items
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(index, item)| match item {
                Item::Phase(phase) if phase.took.is_none() => Some((index, phase)),
                _ => None,
            })
    }

    pub(super) fn begin(&mut self, task: Option<usize>, title: String, cx: &mut Context<Self>) {
        self.end(true, cx);
        let now = Instant::now();
        self.say(
            Item::Phase(Phase {
                task,
                title,
                start: now,
                took: None,
                mark: now,
                good: true,
                open: true,
                steps: Vec::new(),
            }),
            cx,
        );
    }

    /// A new attempt stays in the phase of its task.
    pub(super) fn begin_task(&mut self, task: usize, attempt: usize, cx: &mut Context<Self>) {
        if attempt > 1
            && self
                .phase()
                .is_some_and(|(_, phase)| phase.task == Some(task))
        {
            return;
        }
        let title = self
            .plan
            .tasks
            .get(task)
            .map_or("", |task| &task.title)
            .to_owned();
        let count = self.plan.tasks.len();
        self.begin(
            Some(task),
            if count > 1 {
                format!("{}/{count}  {title}", task + 1)
            } else {
                title
            },
            cx,
        );
    }

    /// Good work folds, the rest stays readable.
    pub(super) fn end(&mut self, good: bool, cx: &mut Context<Self>) {
        self.planning = None;
        let Some((index, phase)) = self.phase() else {
            return;
        };
        phase.rest();
        (phase.took, phase.good, phase.open) = (
            Some(phase.start.elapsed()),
            good,
            !good && !phase.steps.is_empty(),
        );
        self.resize(index, cx);
    }

    /// A row changed its height.
    pub(super) fn resize(&mut self, row: usize, cx: &mut Context<Self>) {
        self.scroll
            .update(cx, |scroll, cx| scroll.remeasure_items(row..row + 1, cx));
        cx.notify();
    }

    pub(super) fn live(&mut self, live: Live, cx: &mut Context<Self>) {
        let lang = self.lang;
        self.retry = None;
        let (kind, delta) = match live {
            Live::Wait(delay) => {
                self.retry = Some(Instant::now() + delay);
                // The answer starts again from nothing.
                self.planning = self.planning.take().map(|_| Planning::default());
                if let Some((index, phase)) = self.phase() {
                    phase
                        .steps
                        .retain(|step| step.took.is_some() || matches!(step.kind, Kind::Tool(_)));
                    self.resize(index, cx);
                }
                cx.notify();
                return;
            }
            Live::Cost(_) | Live::Quota(_) => return,
            Live::Thought(delta) => (Kind::Think, delta),
            Live::Text(delta) => (Kind::Write, delta),
        };
        if let Some(planning) = &mut self.planning {
            if kind == Kind::Write {
                planning.text += &delta;
            } else {
                planning.thought += &delta;
            }
            // A question has an answer and no plan.
            self.status = match thought(&planning.thought).0 {
                _ if !planning.titles().is_empty() => {
                    lang.t("Writing the plan", "J'écris le plan").into()
                }
                "" => lang.t("Thinking", "Je réfléchis").into(),
                title => format!("{} · {title}", lang.t("Thinking", "Je réfléchis")),
            };
            cx.notify();
            return;
        }
        let Some((index, phase)) = self.phase() else {
            return;
        };
        // The final check asks its own questions: its row is enough.
        if phase.uses_tool() {
            return;
        }
        let reviewing = phase.task.is_none();
        let writing = kind == Kind::Write;
        match phase
            .steps
            .last_mut()
            .filter(|step| step.took.is_none() && step.kind == kind)
        {
            Some(step) => step.text += &delta,
            None if delta.trim().is_empty() => return,
            None => {
                phase.rest();
                let start = phase.mark;
                phase.add(kind, String::new(), start).text = delta;
            }
        }
        self.status = match (writing, reviewing) {
            (false, _) => lang.t("Thinking", "Je réfléchis"),
            (true, true) => lang.t("Writing what to improve", "J'écris quoi améliorer"),
            (true, false) => lang.t("Writing the code", "J'écris le code"),
        }
        .into();
        self.resize(index, cx);
    }

    pub(super) fn tool(&mut self, name: String, subject: String, cx: &mut Context<Self>) {
        self.retry = None;
        let (_, now, _) = verb(&name, self.lang);
        // The summary comes with the finished work.
        let subject = if name == "finish" {
            String::new()
        } else {
            subject
        };
        self.status = format!("{now} {subject}");
        if let Some((index, phase)) = self.phase() {
            phase.rest();
            phase.add(Kind::Tool(name), subject, Instant::now());
            self.resize(index, cx);
        }
    }

    pub(super) fn sight(&mut self, sight: Sight, cx: &mut Context<Self>) {
        self.status = self.lang.t("Thinking", "Je réfléchis").into();
        let count = |mark: &str, head: &str| {
            sight
                .patch
                .lines()
                .filter(|line| line.starts_with(mark) && !line.starts_with(head))
                .count()
        };
        let lines = (count("+", "+++ "), count("-", "--- "));
        let diff = (!sight.patch.is_empty()).then(|| {
            cx.new(|cx| DiffState::new(DiffFile::parse(&sight.patch).unwrap_or_default(), cx))
        });
        let Some((index, phase)) = self.phase() else {
            return;
        };
        phase.mark = Instant::now();
        let Some(step) = phase
            .steps
            .iter_mut()
            .rev()
            .find(|step| step.took.is_none())
        else {
            return;
        };
        (step.took, step.fault, step.lines, step.diff) =
            (Some(step.start.elapsed()), sight.fault, lines, diff);
        step.image = sight.image.and_then(|png| picture(&png, 1400));
        step.text = sight.text;
        self.resize(index, cx);
    }

    /// Seconds before the next try, when the service does not answer.
    pub(super) fn patience(&self) -> Option<u64> {
        self.retry.map(|at| {
            at.saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil() as u64
        })
    }

    pub(super) fn steps(&self, index: usize, phase: &Phase, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.lang;
        let muted = cx.theme().muted_foreground;
        let files: BTreeSet<_> = phase
            .steps
            .iter()
            .filter(|step| step.diff.is_some())
            .flat_map(|step| step.subject.split(", "))
            .collect();
        let mut facts = time(phase.took.unwrap_or_else(|| phase.start.elapsed()));
        if !files.is_empty() {
            facts += &format!(
                " · {} {}{}",
                files.len(),
                lang.t("file", "fichier"),
                if files.len() > 1 { "s" } else { "" }
            );
        }
        let full = !phase.steps.is_empty();
        let arrow = if phase.open && full {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let head = h_flex()
            .id(("phase", index))
            .role(Role::Button)
            .aria_label(phase.title.clone())
            .test_support()
            .h(px(32.0))
            .gap_2()
            .child(
                div()
                    .size_4()
                    .flex_none()
                    .when(full, |place| place.child(theme::icon(arrow, muted))),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(phase.title.clone()),
            )
            .when(!phase.good, |head| {
                head.child(theme::icon(IconName::X, cx.theme().red))
            })
            .child(div().flex_1())
            .child(theme::muted(facts, cx).flex_none().text_xs())
            .when(full, |head| {
                head.cursor_pointer()
                    .on_click(cx.listener(move |project, _, _, cx| {
                        if let Some(Item::Phase(phase)) = project.items.get_mut(index) {
                            phase.open = !phase.open;
                        }
                        project.resize(index, cx);
                    }))
            });
        let rows: Vec<_> = if phase.open {
            phase
                .steps
                .iter()
                .enumerate()
                .map(|(number, step)| self.step_row(index, number, step, phase.task.is_none(), cx))
                .collect()
        } else {
            Vec::new()
        };
        v_flex()
            .w_full()
            .child(head)
            .when(!rows.is_empty(), |out| {
                out.child(
                    v_flex()
                        .ml(px(7.5))
                        .pl(px(16.5))
                        .border_l_1()
                        .border_color(cx.theme().border)
                        .children(rows),
                )
            })
            .into_any_element()
    }

    fn step_row(
        &self,
        index: usize,
        number: usize,
        step: &Step,
        reviewing: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.lang;
        let (muted, red, green, blue) = (
            cx.theme().muted_foreground,
            cx.theme().red,
            cx.theme().green,
            cx.theme().blue,
        );
        let running = step.took.is_none();
        let (icon, word, subject) = match &step.kind {
            Kind::Think => (
                IconName::Brain,
                if running {
                    lang.t("Thinking", "Je réfléchis")
                } else {
                    lang.t("Thought", "Réflexion")
                },
                thought(&step.text).0.to_owned(),
            ),
            Kind::Write if reviewing => (
                IconName::ListChecks,
                lang.t("Writing what to improve", "J'écris quoi améliorer"),
                String::new(),
            ),
            Kind::Write => match step.text.matches("\\n").count() {
                0 => return div().into_any_element(),
                lines => (
                    IconName::Pencil,
                    lang.t("Writing the code", "J'écris le code"),
                    format!("{lines} {}", lang.t("lines", "lignes")),
                ),
            },
            Kind::Tool(name) => {
                let (icon, now, done) = verb(name, lang);
                (icon, if running { now } else { done }, step.subject.clone())
            }
        };
        let full = !running && !step.text.trim().is_empty();
        let took = step.took.unwrap_or_else(|| step.start.elapsed());
        let fault = step.fault.map(|fault| match fault {
            Fault::Build => lang.t("does not compile yet", "ne compile pas encore"),
            Fault::Test => lang.t("test fails", "test raté"),
            Fault::Refused => lang.t("to correct", "à corriger"),
        });
        let mono = cx.theme().mono_font_family.clone();
        let count = move |mark: char, count: usize, color| {
            (count > 0).then(|| {
                div()
                    .flex_none()
                    .text_xs()
                    .font_family(mono.clone())
                    .text_color(color)
                    .child(format!("{mark}{count}"))
            })
        };
        let color = if step.fault.is_some() {
            red
        } else if running {
            blue
        } else {
            muted
        };
        let row = h_flex()
            .id(("step", index * 1000 + number))
            .role(Role::Button)
            .aria_label(format!(
                "{word} {subject}{}",
                fault.map(|fault| format!(", {fault}")).unwrap_or_default()
            ))
            .test_support()
            .h(px(30.0))
            .px_2()
            .gap_2()
            .text_sm()
            .rounded(cx.theme().radius)
            .child(theme::icon(icon, color))
            .child(
                div()
                    .flex_none()
                    .when(!running, |word| word.text_color(muted))
                    .child(word),
            )
            .child(div().flex_1().min_w_0().truncate().child(subject))
            .children(fault.map(|text| div().flex_none().text_xs().text_color(red).child(text)))
            .children(count('+', step.lines.0, green))
            .children(count('−', step.lines.1, red))
            .when(took.as_secs() > 0, |row| {
                row.child(theme::muted(time(took), cx).flex_none().text_xs())
            })
            .child(div().size_4().flex_none().when(full, |place| {
                place.child(theme::icon(
                    if step.open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    muted,
                ))
            }))
            .when(full, |row| {
                row.cursor_pointer()
                    .hover(|row| row.bg(cx.theme().muted))
                    .on_click(cx.listener(move |project, _, _, cx| {
                        if let Some(Item::Phase(phase)) = project.items.get_mut(index)
                            && let Some(step) = phase.steps.get_mut(number)
                        {
                            step.open = !step.open;
                        }
                        project.resize(index, cx);
                    }))
            });
        let words = |text: String| {
            div()
                .pl(px(32.0))
                .pr_2()
                .pb_2()
                .text_sm()
                .text_color(muted)
                .child(text)
        };
        let detail: Vec<AnyElement> = match &step.kind {
            Kind::Think if running => {
                vec![words(thought(&step.text).1.to_owned()).into_any_element()]
            }
            _ if !step.open => Vec::new(),
            Kind::Think => {
                let text = TextView::markdown(
                    ("thought", index * 1000 + number),
                    step.text.trim().to_owned(),
                )
                .selectable(true);
                vec![
                    div()
                        .pl(px(32.0))
                        .pr_2()
                        .pb_2()
                        .text_sm()
                        .text_color(muted)
                        .child(text)
                        .into_any_element(),
                ]
            }
            _ => {
                let image = step.image.clone().map(|image| {
                    img(image)
                        .w_full()
                        .h(px(280.0))
                        .rounded(cx.theme().radius)
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                });
                let diff = step
                    .diff
                    .as_ref()
                    .map(|state| code(state, cx).into_any_element());
                // The answer of a good change only repeats the change.
                let text = (image.is_none() && diff.is_none() || step.fault.is_some()).then(|| {
                    div()
                        .id(("answer", index * 1000 + number))
                        .max_h(px(260.0))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().title_bar)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(cx.theme().mono_font_size)
                        .text_color(muted)
                        .child(step.text.trim().to_owned())
                        .into_any_element()
                });
                let all: Vec<_> = image.into_iter().chain(diff).chain(text).collect();
                vec![
                    v_flex()
                        .pl(px(32.0))
                        .pt_1()
                        .pb_3()
                        .gap_2()
                        .children(all)
                        .into_any_element(),
                ]
            }
        };
        v_flex()
            .w_full()
            .child(row)
            .children(detail)
            .into_any_element()
    }
}

/// The icon of a tool, what it does now and what it did.
fn verb(name: &str, lang: Lang) -> (IconName, &'static str, &'static str) {
    let (icon, [en, fr], [en_done, fr_done]) = match name {
        "map" | "view" | "uses" => (IconName::FileText, ["Reading", "Je lis"], ["Read", "Lu"]),
        "doc" => (
            IconName::BookOpen,
            ["Reading the guide", "Je lis le guide"],
            ["Read the guide", "Guide lu"],
        ),
        "edit" => (
            IconName::Pencil,
            ["Changing", "Je modifie"],
            ["Changed", "Modifié"],
        ),
        "play" => (
            IconName::Gamepad2,
            ["Playing", "Je joue"],
            ["Played", "Joué"],
        ),
        "look" => (
            IconName::Eye,
            ["Looking at the game", "Je regarde le jeu"],
            ["Looked at the game", "Jeu regardé"],
        ),
        "draw" => (
            IconName::Palette,
            ["Painting", "Je dessine"],
            ["Painted", "Dessiné"],
        ),
        "mesh" => (
            IconName::Eye,
            ["Looking at", "Je regarde"],
            ["Looked at", "Regardé"],
        ),
        "finish" => (
            IconName::ShieldCheck,
            ["Checking everything", "Je vérifie tout"],
            ["Checked everything", "Tout vérifié"],
        ),
        _ => (
            IconName::Wrench,
            ["Working", "Je travaille"],
            ["Done", "Fait"],
        ),
    };
    (icon, lang.t(en, fr), lang.t(en_done, fr_done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfinished_answer_already_speaks() {
        assert_eq!(
            titles(r#"{"tasks":[{"title":"Add \"red\" coins","goal":"x"},{"title":"Lose a li"#),
            ["Add \"red\" coins", "Lose a li"]
        );
        assert!(titles(r#"{"reply":"ok","tasks":[{"title"#).is_empty());
        assert_eq!(
            thought("**First**\n\na\n\n**Second**\n\nb"),
            ("Second", "b")
        );
        assert_eq!(thought("**Fir"), ("", "Fir"));
        assert_eq!(thought("plain"), ("", "plain"));
        assert_eq!(
            (time(Duration::from_secs(9)), time(Duration::from_secs(65))),
            ("9 s".into(), "1 min 05".into())
        );
    }
}
