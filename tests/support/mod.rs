// Shared by several test crates; each crate uses a different subset.
#![allow(dead_code)]

use recs::ir::Hir;
use recs::source::{Diagnostic, FileId, Source};

pub const FILE: FileId = FileId(7);

pub fn source(text: &str) -> Source<'_> {
    Source::new(FILE, "test.ecs", text).unwrap()
}

/// Lowers a program that must be accepted.
pub fn valid(text: &str) -> Hir {
    recs::lower(&source(text)).unwrap_or_else(|errors| panic!("{text}\n{errors:?}"))
}

/// Lowers a program that must be rejected and returns the `code` diagnostic
/// whose primary span starts at the first occurrence of `token`.
pub fn rejects(text: &str, code: &str, token: &str) -> Diagnostic {
    let start = text
        .find(token)
        .unwrap_or_else(|| panic!("{token:?} is not in {text}")) as u32;
    let mut errors = recs::lower(&source(text))
        .err()
        .unwrap_or_else(|| panic!("accepted {text}"));
    let index = errors
        .iter()
        .position(|error| {
            error.code == code && error.primary.file == FILE && error.primary.start == start
        })
        .unwrap_or_else(|| panic!("{text}\nexpected {code} at {token:?}, got {errors:?}"));
    errors.swap_remove(index)
}

// Keep the RFC bodies intact. Each fragment gets its own declarations and ordering context.
pub fn fragment_context(first_line: &str) -> &'static [&'static str] {
    const HEALTH: &str = "struct Health(value: u32)";
    const HEALTHY_PLAYER: &str = "player { Health: {100} }";
    const POSITION: &str = "struct Position(x: f32, y: f32)";
    const VELOCITY: &str = "struct Velocity(x: f32, y: f32)";
    const PLAYER: &str = "tag Player()";
    const ENEMY: &str = "tag Enemy()";
    const NO_INTEGRATE: &str = "tag NoIntegrate()";
    const MOVABLE: &str = "query Movable(pos: Position, vel: Velocity)";
    const GRAVITY: &str = "mut gravity: f32 = 9.81;";
    const PLAYING: &str = "state Game { Playing }";
    const SCORE: &str = "mut score: u32 = 0;";
    match first_line {
        "fn capped_damage(hp: u32, damage: u32) -> u32 {"
        | "system HealPlayer {"
        | "system HealTwice {" => &[HEALTH, HEALTHY_PLAYER],
        "player {" => &[POSITION, VELOCITY, PLAYER, NO_INTEGRATE],
        "prefab ZeroPositioned {" => &[POSITION, VELOCITY, HEALTH, ENEMY],
        "query Movable(pos: Position, vel: Velocity, !NoIntegrate)" => {
            &[POSITION, VELOCITY, PLAYER, ENEMY, NO_INTEGRATE, HEALTH]
        }
        "system Move {" => &[
            POSITION,
            VELOCITY,
            MOVABLE,
            GRAVITY,
            "const DELTA_TIME: f32 = 0.016;",
        ],
        "on enter Game.Menu as BuildMenu {" => &["state Game { Menu }"],
        "on enter Game.Menu as SkipMenu {" => &["state Game { Menu, Playing }"],
        "system Physics every 16ms when Game.Playing {" => &[POSITION, VELOCITY, MOVABLE, PLAYING],
        "system Refresh every 100ms when Game.Playing && changed score {" => &[PLAYING, SCORE],
        "system Stop {" => &[VELOCITY, NO_INTEGRATE],
        "fn length(v: &Velocity) {" => &[VELOCITY],
        "relation ChildOf()" => &[POSITION, "prefab Monster {}", "player {}"],
        "relation Damages(amount: u32)" => &[HEALTH, HEALTHY_PLAYER],
        "system ConfigureTrap {" => &[
            "relation Damages(amount: u32)",
            "relation Targeting()",
            "player {}",
            "trap {}",
        ],
        "system Spawn {" => &[POSITION, VELOCITY, "prefab Monster {}"],
        "system Freeze {" => &[HEALTH, VELOCITY, NO_INTEGRATE],
        "query ChangedPositions(pos: changed Position)" => &[POSITION],
        "mut selected = player;" => &[HEALTH, HEALTHY_PLAYER, "struct Title(text: string)"],
        "system Restock for (item: Item, view: ItemView) before UpdateRow {" => &[
            "struct Item(name: string, count: u32)",
            "struct Text(value: string)",
            r#"derive ItemView for (item: Item) { label = "{item.name} ×{item.count}"; empty = item.count == 0; }"#,
            "system UpdateRow for (view: ItemView, text: Text) when changed view { text.value = view.label; }",
        ],
        "phase Physics every 16ms after Update" => &[
            POSITION,
            VELOCITY,
            MOVABLE,
            GRAVITY,
            "query AllPositions(pos: Position)",
        ],
        "system Sample every 10ms before UpdateTitle { /* ... */ }" => &[SCORE],
        "system MoveX {" | "system Accelerate {" => &[POSITION, VELOCITY, MOVABLE],
        "system MovePlayers {" => &[POSITION, PLAYER],
        "mut total: u64 = 0;" => &[HEALTH],
        _ => &[],
    }
}
