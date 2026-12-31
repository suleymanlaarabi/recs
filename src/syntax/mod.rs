//! From text to AST.
pub mod ast;
pub(crate) mod engine;
mod lexer;
mod parser;

pub use lexer::{Import, Kind as TokenKind, Token, imports, token_iter, tokens};
pub(crate) use lexer::{escape, is_name};
pub(crate) use parser::{PlaceType, parse_selected};
pub use parser::{
    Scene, SceneAlias, SceneItem, SceneIteration, Scenes, guide, parse, parse_compact,
    parse_partial,
};

/// Source for the public built-in engine declarations.
pub const ENGINE_SOURCE: &str = engine::BASE;
/// Every library that the compiler adds to a program.
pub const LIBRARY_SOURCE: &str = engine::SOURCE;
pub use engine::{MESH_PARTS, PART_PROPERTIES, TRANSFORM_PROPERTIES, scene_properties};

pub(crate) fn duration_literal(text: &str, number: ast::Number) -> Option<u64> {
    use ast::Number::*;
    let (suffix, power) = match number {
        Seconds => (1, 9),
        Milliseconds => (2, 6),
        Microseconds => (2, 3),
        Nanoseconds => (2, 0),
        Integer | Decimal => (0, 0),
        _ => return None,
    };
    duration(&text[..text.len() - suffix], power)
}

pub(crate) fn duration(text: &str, power: i64) -> Option<u64> {
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = whole.bytes().chain(fraction.bytes());
    let first = digits.clone().position(|digit| digit != b'0');
    let Some(first) = first else {
        return Some(0);
    };
    let last = whole.len() + fraction.len()
        - 1
        - fraction
            .bytes()
            .rev()
            .chain(whole.bytes().rev())
            .position(|digit| digit != b'0')?;
    let scale = exponent
        .parse::<i64>()
        .ok()?
        .checked_add(power)?
        .checked_sub(fraction.len() as i64)?
        .checked_add((whole.len() + fraction.len() - 1 - last) as i64)?;
    if !(0..=20).contains(&scale) || last - first + 1 > 20 - scale as usize {
        return None;
    }
    let value = digits
        .skip(first)
        .take(last - first + 1)
        .try_fold(0u64, |value, digit| {
            value.checked_mul(10)?.checked_add(u64::from(digit - b'0'))
        })?;
    value.checked_mul(10u64.checked_pow(scale as u32)?)
}
