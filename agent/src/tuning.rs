//! The constants of a game, which the user changes without the model.
use crate::items::Kind;
use crate::world::World;
use recs::source::{FileId, Source};
use recs::syntax::{TokenKind, tokens};
use std::ops::Range;
use std::path::Path;

/// One value inside a constant.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Number { value: f64, whole: bool, suffix: String },
    Color([u8; 3]),
    Switch(bool),
}

#[derive(Clone, Debug)]
pub struct Tuning {
    pub module: String,
    pub name: String,
    pub comment: String,
    /// Offsets inside the module.
    pub parts: Vec<(Range<usize>, Part)>,
}

/// Every constant whose value is written with numbers, colors and switches.
pub fn list(world: &World) -> Vec<Tuning> {
    let mut out = Vec::new();
    for (_, module) in world.own() {
        for decl in &world.decls[module.items.clone()] {
            let item = &decl.item;
            let code = &module.text[item.span.clone()];
            let Some(equal) = code.find('=').filter(|_| item.kind == Kind::Const) else { continue };
            let start = item.span.start + equal + 1;
            let text = &module.text[start..item.span.end];
            let Ok(source) = Source::new(FileId(0), "", text) else { continue };
            let all = tokens(&source);
            let mut parts = Vec::new();
            let mut minus = None;
            for token in &all {
                let range = token.start as usize..token.end as usize;
                let shown = text.get(range.clone()).unwrap_or("");
                let part = match token.kind {
                    TokenKind::Minus => {
                        minus = Some(range.start);
                        continue;
                    }
                    TokenKind::Number(_) => number(shown),
                    _ if shown == "true" || shown == "false" => Some(Part::Switch(shown == "true")),
                    _ if shown.starts_with('#') => color(shown),
                    // Digits with a unit, such as `16ms`.
                    _ if shown.starts_with(|c: char| c.is_ascii_digit()) => number(shown),
                    _ => None,
                };
                let negative = minus.take().filter(|at| at + 1 == range.start && before(text, *at));
                if let Some(mut part) = part {
                    let mut range = range;
                    if let (Part::Number { value, .. }, Some(at)) = (&mut part, negative) {
                        *value = -*value;
                        range.start = at;
                    }
                    parts.push((start + range.start..start + range.end, part));
                }
            }
            // A calculation or a long table is code, not a setting.
            let plain = !text.contains(" for ") && !text.contains(['*', '/', '+']) && !text.contains("if ");
            if plain && !parts.is_empty() && parts.len() <= 32 {
                let comment = module.text[item.comment..item.span.start].lines().map(|line| line.trim().trim_start_matches('/').trim()).collect::<Vec<_>>().join(" ");
                out.push(Tuning { module: module.name.clone(), name: item.name.clone(), comment, parts });
            }
        }
    }
    out
}

/// A minus sign that belongs to the number after it.
fn before(text: &str, at: usize) -> bool {
    text[..at].trim_end().is_empty() || text[..at].trim_end().ends_with(['{', '[', '(', ',', '='])
}

fn number(text: &str) -> Option<Part> {
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '_').unwrap_or(text.len());
    let digits = text[..end].replace('_', "");
    Some(Part::Number { value: digits.parse().ok()?, whole: !digits.contains('.'), suffix: text[end..].into() })
}

fn color(text: &str) -> Option<Part> {
    let hex = u32::from_str_radix(text.strip_prefix('#')?, 16).ok().filter(|_| text.len() == 7)?;
    Some(Part::Color([(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]))
}

impl Part {
    /// The same value in RECS.
    pub fn code(&self) -> String {
        match self {
            Self::Number { value, whole, suffix } => {
                let text = if *whole && value.fract() == 0.0 {
                    format!("{value:.0}")
                } else {
                    let short = format!("{value:.4}");
                    let short = short.trim_end_matches('0').trim_end_matches('.');
                    // A very small value keeps its digits.
                    if short == "0" || short == "-0" { format!("{value}") } else { short.to_owned() }
                };
                format!("{text}{suffix}")
            }
            Self::Color([r, g, b]) => format!("#{r:02x}{g:02x}{b:02x}"),
            Self::Switch(on) => on.to_string(),
        }
    }
}

/// Write one value in the game, as a state that undo knows. A value that the
/// compiler refuses changes nothing.
pub fn set(game: &Path, module: &str, name: &str, index: usize, part: &Part) -> Result<(), String> {
    crate::draft::change(game, |history| {
        history.keep_current("").map_err(|e| e.to_string())?;
        put(game, module, name, index, part)?;
        history.keep_current(&format!("{name} {}", part.code())).map_err(|e| e.to_string())
    })
}

fn put(game: &Path, module: &str, name: &str, index: usize, part: &Part) -> Result<(), String> {
    let world = World::load(game);
    let found = list(&world).into_iter().find(|tuning| tuning.module == module && tuning.name == name);
    let range = found.and_then(|tuning| tuning.parts.get(index).map(|part| part.0.clone())).ok_or("this constant changed in the meantime")?;
    let path = game.join(format!("{module}.ecs"));
    let old = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut text = old.clone();
    text.replace_range(range, &part.code());
    crate::draft::write(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    let after = World::load(game);
    if world.ok() && !after.ok() {
        crate::draft::write(&path, old.as_bytes()).map_err(|e| e.to_string())?;
        return Err(after.errors[0]["message"].as_str().unwrap_or("this value is refused").into());
    }
    Ok(())
}
