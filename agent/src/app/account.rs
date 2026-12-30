//! The accounts of this computer: a quiet button of the bar that opens the list.
use super::theme::{self, IconName};
use super::{App, Lang};
use crate::auth::{Account, Source};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::{FluentBuilder, *};
use gpui_kit::{Anchor, AnyElement, Context, Div, FontWeight, Hsla, Role, div, px};

/// The first letter of the account.
fn face(name: &str, size: f32, back: Hsla) -> Div {
    let letter = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    h_flex()
        .flex_none()
        .size(px(size))
        .justify_center()
        .rounded_full()
        .bg(back)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(letter)
}

/// `Codex · Plus`
fn detail(account: &Account) -> String {
    let plan = account.plan.as_deref().map(|plan| {
        let mut letters = plan.chars();
        letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect::<String>())
            .unwrap_or_default()
    });
    std::iter::once(account.origin())
        .chain(plan)
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let lang = app.lang;
    if app.accounts.is_empty() {
        let button = Button::new("sign-in")
            .small()
            .icon(Icon::new(IconName::LogIn))
            .label(lang.t("Sign in with ChatGPT", "Se connecter avec ChatGPT"));
        return button
            .on_click(cx.listener(|app, _, _, cx| app.sign_in(cx)))
            .into_any_element();
    }
    let active = app
        .accounts
        .iter()
        .find(|account| app.active.as_ref() == Some(&account.source));
    let muted = cx.theme().muted_foreground;
    let label = match active {
        Some(account) => h_flex()
            .gap_2()
            .text_sm()
            .child(face(&account.name(), 22.0, cx.theme().accent))
            .child(div().text_color(muted).child(account.origin())),
        None => h_flex()
            .gap_2()
            .text_sm()
            .child(theme::icon(IconName::TriangleAlert, cx.theme().yellow))
            .child(lang.t("Choose an account", "Choisir un compte")),
    };
    let name = active.map_or_else(
        || lang.t("Choose an account", "Choisir un compte").into(),
        |account| {
            format!(
                "{} {}, {}",
                lang.t("Account", "Compte"),
                account.name(),
                account.origin()
            )
        },
    );
    let button = Button::new("account")
        .ghost()
        .small()
        .accessibility_label(name)
        .child(label.child(theme::icon(IconName::ChevronDown, muted)));
    let later = app
        .project
        .as_ref()
        .is_some_and(|project| project.read(cx).busy);
    let (accounts, now, owner) = (app.accounts.clone(), app.active.clone(), cx.weak_entity());
    let changed = owner.clone();
    Popover::new("accounts")
        .anchor(Anchor::TopRight)
        .trigger(button)
        .open(app.choosing)
        .on_open_change(move |open, _, cx| {
            let _ = changed.update(cx, |app, cx| {
                app.choosing = *open;
                // Codex may have changed since.
                app.account();
                cx.notify();
            });
        })
        .content(move |_, _, cx| list(&accounts, now.as_ref(), later, lang, &owner, cx))
        .into_any_element()
}

fn list(
    accounts: &[Account],
    now: Option<&Source>,
    later: bool,
    lang: Lang,
    owner: &gpui_kit::WeakEntity<App>,
    cx: &gpui_kit::App,
) -> Div {
    let theme = cx.theme();
    let (muted, hover, raised, yellow, radius) = (
        theme.muted_foreground,
        theme.accent,
        theme.secondary_hover,
        theme.yellow,
        theme.radius,
    );
    let rows = accounts
        .iter()
        .enumerate()
        .map(|(index, account)| {
            let (on, source, app) = (
                now == Some(&account.source),
                account.source.clone(),
                owner.clone(),
            );
            let under = match account.expired {
                true => div().text_color(yellow).child(format!(
                    "{} · {}",
                    account.origin(),
                    lang.t("expired, open Codex once", "expirée, ouvre Codex une fois")
                )),
                false => div().text_color(muted).child(detail(account)),
            };
            let text = v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .when(on, |name| name.font_weight(FontWeight::MEDIUM))
                        .child(account.name()),
                )
                .child(under.truncate().text_xs());
            let out = (account.source == Source::ChatGpt).then(|| {
                let app = owner.clone();
                theme::tool(
                    "sign-out",
                    IconName::LogOut,
                    lang.t(
                        "Sign Forge out of this account",
                        "Déconnecter Forge de ce compte",
                    ),
                )
                .small()
                .on_click(move |_, _, cx| {
                    // The row under it would choose the account.
                    cx.stop_propagation();
                    let _ = app.update(cx, |app, _| app.sign_out());
                })
            });
            h_flex()
                .id(("account", index))
                .role(Role::RadioButton)
                .aria_label(format!("{}, {}", account.name(), detail(account)))
                .test_support()
                .h(px(52.0))
                .px_2()
                .gap_3()
                .rounded(radius)
                .cursor_pointer()
                .hover(|row| row.bg(hover))
                .child(face(&account.name(), 30.0, raised))
                .child(text)
                .children(out)
                .child(div().size_4().flex_none().when(on, |place| {
                    place.child(theme::icon(IconName::Check, cx.theme().foreground))
                }))
                .on_click(move |_, window, cx| {
                    let _ = app.update(cx, |app, cx| app.switch(&source, window, cx));
                })
        })
        .collect::<Vec<_>>();
    let own = accounts
        .iter()
        .any(|account| account.source == Source::ChatGpt);
    let add = if own {
        lang.t(
            "Sign in with another ChatGPT account",
            "Se connecter avec un autre compte ChatGPT",
        )
    } else {
        lang.t("Sign in with ChatGPT", "Se connecter avec ChatGPT")
    };
    let app = owner.clone();
    let add = h_flex()
        .id("add-account")
        .role(Role::Button)
        .aria_label(add)
        .test_support()
        .h(px(40.0))
        .px_2()
        .gap_3()
        .rounded(radius)
        .cursor_pointer()
        .text_sm()
        .hover(|row| row.bg(hover))
        .child(
            h_flex()
                .w(px(30.0))
                .flex_none()
                .justify_center()
                .child(theme::icon(IconName::Plus, muted)),
        )
        .child(add)
        .on_click(move |_, _, cx| {
            let _ = app.update(cx, |app, cx| {
                app.choosing = false;
                app.sign_in(cx);
            });
        });
    let codex = accounts
        .iter()
        .any(|account| account.source != Source::ChatGpt);
    let note = |text: &'static str| div().px_2().text_xs().text_color(muted).child(text);
    v_flex().w(px(340.0)).gap_2()
        .child(note(lang.t("Account", "Compte")))
        .child(v_flex().id("accounts-list").gap_0p5().max_h(px(320.0)).overflow_y_scroll().children(rows))
        .child(div().h(px(1.0)).bg(cx.theme().border))
        .child(add)
        .when(later, |all| all.child(note(lang.t("The current work keeps its account. A change applies to your next request.", "Le travail en cours garde son compte. Le changement s'applique à ta prochaine demande."))))
        .when(codex, |all| all.child(note(lang.t("Forge only reads the session of Codex, which stays signed in.", "Forge lit seulement la session de Codex, qui reste connecté."))))
}
