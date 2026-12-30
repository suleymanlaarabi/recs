//! What the work costs: a quiet ring for the size of the conversation, and the
//! detail of the tokens under the pointer.
use super::Lang;
use crate::model::Usage;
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
    h_flex().w_full().h(px(6.0)).gap(px(2.0)).rounded_full().overflow_hidden().bg(back)
        .children(parts.map(|(share, color)| div().h_full().min_w(px(3.0)).flex_basis(relative(share)).bg(color)))
}

/// `context`: tokens of the conversation that writes the code. `usage`: all the calls of the request.
pub fn view(context: u64, usage: Usage, lang: Lang, cx: &App) -> HoverCard {
    let theme = cx.theme();
    let share = context as f32 / RENEW as f32;
    let color = if share >= 1.0 { theme.yellow } else { theme.blue };
    let (muted, back, hover, line) = (theme.muted_foreground, theme.secondary_hover, theme.accent, theme.border);
    let size = format!("{} / {}", k(context), k(RENEW as u64));
    let parts = [
        (lang.t("Read again from the cache", "Relus depuis le cache"), usage.cached, muted.opacity(0.6)),
        (lang.t("New", "Nouveaux"), usage.input.saturating_sub(usage.cached), theme.blue),
        (lang.t("Written", "Écrits"), usage.output, theme.magenta),
    ];
    let all = (usage.input + usage.output).max(1) as f32;
    let words = format!("{} {size}", lang.t("Context", "Contexte"));
    let ring = h_flex().id("meter").role(Role::Group).aria_label(words).test_support().h(px(28.0)).px_2().gap_1p5()
        .rounded(theme.radius).text_xs().text_color(muted).hover(move |ring| ring.bg(hover))
        .child(ProgressCircle::new("context").with_size(Size::Size(px(20.0))).color(color).value(share * 100.0))
        .child(format!("{:.0} %", share * 100.0));
    HoverCard::new("cost").anchor(Anchor::BottomRight).open_delay(Duration::from_millis(120)).trigger(ring).content(move |_, _, _| {
        let head = |name: &'static str, value: String| {
            h_flex().justify_between().text_sm().child(div().font_weight(FontWeight::MEDIUM).child(name)).child(div().text_color(muted).child(value))
        };
        let note = if share >= 1.0 {
            lang.t("Full: the next task starts a new conversation.", "Plein : la prochaine tâche ouvre une nouvelle conversation.")
        } else {
            lang.t("When it is full, the next task starts a new conversation.", "Une fois plein, la tâche suivante ouvre une nouvelle conversation.")
        };
        let rows = parts.map(|(name, tokens, color)| {
            h_flex().gap_2().text_sm().child(div().size(px(8.0)).flex_none().rounded_full().bg(color))
                .child(div().flex_1().text_color(muted).child(name)).child(k(tokens))
        });
        v_flex().id("meter-detail").role(Role::Group).aria_label(lang.t("Tokens of this request", "Tokens de cette demande")).test_support().w(px(280.0)).p_1().gap_4()
            .child(v_flex().gap_2().child(head(lang.t("Context", "Contexte"), size.clone()))
                .child(bar([(share.min(1.0), color)], back))
                .child(div().text_xs().text_color(muted).child(note)))
            .child(div().h(px(1.0)).w_full().bg(line))
            .child(v_flex().gap_2().child(head(lang.t("Tokens of this request", "Tokens de cette demande"), k(usage.input + usage.output)))
                .child(bar(parts.map(|(_, tokens, color)| (tokens as f32 / all, color)), back))
                .children(rows))
    })
}
