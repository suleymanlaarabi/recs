//! What the work costs: a quiet ring for the size of the conversation, and the
//! detail of the tokens under the pointer.
use super::Lang;
use crate::model::{Quota, Usage};
use crate::worker::RENEW;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::progress::ProgressCircle;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, App, FontWeight, Hsla, Role, div, px, relative};
use std::time::Duration;

fn k(tokens: u64) -> String {
    format!("{}k", tokens.div_ceil(1000))
}

/// A bar cut in parts, each with its share of the width and its color.
fn bar(parts: impl IntoIterator<Item = (f32, Hsla)>, back: Hsla) -> impl IntoElement {
    let parts = parts.into_iter().filter(|(share, _)| *share > 0.0);
    h_flex()
        .w_full()
        .h(px(6.0))
        .gap(px(2.0))
        .rounded_full()
        .overflow_hidden()
        .bg(back)
        .children(parts.map(|(share, color)| {
            div()
                .h_full()
                .min_w(px(3.0))
                .flex_basis(relative(share))
                .bg(color)
        }))
}

/// `5 heures`, `7 jours`.
fn span(minutes: u64, lang: Lang) -> String {
    let (count, one, many) = match minutes {
        0..60 => (minutes, "minute", "minutes"),
        60..1440 => (
            minutes / 60,
            lang.t("hour", "heure"),
            lang.t("hours", "heures"),
        ),
        _ => (
            minutes / 1440,
            lang.t("day", "jour"),
            lang.t("days", "jours"),
        ),
    };
    format!("{count} {}", if count == 1 { one } else { many })
}

/// `context`: tokens of the conversation that writes the code. `usage`: all the calls of the request.
pub fn view(
    context: u64,
    usage: Usage,
    quota: Option<&(Vec<Quota>, Vec<Quota>)>,
    lang: Lang,
    cx: &App,
) -> HoverCard {
    let theme = cx.theme();
    let share = context as f32 / RENEW as f32;
    let color = if share >= 1.0 {
        theme.yellow
    } else {
        theme.blue
    };
    let (muted, back, hover, line, calm, alert) = (
        theme.muted_foreground,
        theme.secondary_hover,
        theme.accent,
        theme.border,
        theme.blue,
        theme.yellow,
    );
    let size = format!("{} / {}", k(context), k(RENEW as u64));
    let parts = [
        (
            lang.t("Read again from the cache", "Relus depuis le cache"),
            usage.cached,
            muted.opacity(0.6),
        ),
        (
            lang.t("New", "Nouveaux"),
            usage.input.saturating_sub(usage.cached),
            theme.blue,
        ),
        (lang.t("Written", "Écrits"), usage.output, theme.magenta),
    ];
    let all = (usage.input + usage.output).max(1) as f32;
    let words = format!("{} {size}", lang.t("Context", "Contexte"));
    let ring = h_flex()
        .id("meter")
        .role(Role::Group)
        .aria_label(words)
        .test_support()
        .h(px(28.0))
        .px_2()
        .gap_1p5()
        .rounded(theme.radius)
        .text_xs()
        .text_color(muted)
        .hover(move |ring| ring.bg(hover))
        .child(
            ProgressCircle::new("context")
                .with_size(Size::Size(px(20.0)))
                .color(color)
                .value(share * 100.0),
        )
        .child(format!("{:.0} %", share * 100.0));
    // The share of the plan that this request took, unless its time started again.
    let quotas: Vec<_> = quota
        .into_iter()
        .flat_map(|(first, now)| {
            now.iter().map(|now| {
                let taken = first
                    .iter()
                    .find(|first| first.minutes == now.minutes)
                    .map_or(0.0, |first| (now.used - first.used).max(0.0));
                (*now, taken)
            })
        })
        .collect();
    HoverCard::new("cost")
        .anchor(Anchor::BottomRight)
        .open_delay(Duration::from_millis(120))
        .trigger(ring)
        .content(move |_, _, _| {
            let head = |name: &'static str, value: String| {
                h_flex()
                    .justify_between()
                    .text_sm()
                    .child(div().font_weight(FontWeight::MEDIUM).child(name))
                    .child(div().text_color(muted).child(value))
            };
            let note = lang.t(
                "Each step of the work starts a new conversation.",
                "Chaque étape du travail ouvre une nouvelle conversation.",
            );
            let plan = quotas
                .iter()
                .map(|(quota, taken)| {
                    let color = if quota.used >= 80.0 { alert } else { calm };
                    let taken = (*taken >= 1.0).then(|| {
                        format!(
                            "{} {taken:.0} %",
                            lang.t("This request:", "Cette demande :")
                        )
                    });
                    v_flex()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .justify_between()
                                .text_sm()
                                .child(div().text_color(muted).child(span(quota.minutes, lang)))
                                .child(format!("{:.0} %", quota.used)),
                        )
                        .child(bar([(quota.used / 100.0, color)], back))
                        .children(taken.map(|taken| div().text_xs().text_color(muted).child(taken)))
                })
                .collect::<Vec<_>>();
            let rows = parts.map(|(name, tokens, color)| {
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().size(px(8.0)).flex_none().rounded_full().bg(color))
                    .child(div().flex_1().text_color(muted).child(name))
                    .child(k(tokens))
            });
            v_flex()
                .id("meter-detail")
                .role(Role::Group)
                .aria_label(lang.t("Tokens of this request", "Tokens de cette demande"))
                .test_support()
                .w(px(280.0))
                .p_1()
                .gap_4()
                .child(
                    v_flex()
                        .gap_2()
                        .child(head(lang.t("Context", "Contexte"), size.clone()))
                        .child(bar([(share.min(1.0), color)], back))
                        .child(div().text_xs().text_color(muted).child(note)),
                )
                .child(div().h(px(1.0)).w_full().bg(line))
                .child(
                    v_flex()
                        .gap_2()
                        .child(head(
                            lang.t("Tokens of this request", "Tokens de cette demande"),
                            k(usage.input + usage.output),
                        ))
                        .child(bar(
                            parts.map(|(_, tokens, color)| (tokens as f32 / all, color)),
                            back,
                        ))
                        .children(rows),
                )
                .children((!plan.is_empty()).then(|| div().h(px(1.0)).w_full().bg(line)))
                .children((!plan.is_empty()).then(|| {
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(lang.t("Your plan", "Ton abonnement")),
                        )
                        .children(plan)
                }))
        })
}
