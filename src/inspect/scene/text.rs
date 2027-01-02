//! The values of a scene as text: which ones the source writes itself, and how
//! the changed part of one is written again.
use crate::inspect::editor::Shape;
use crate::source::{FileId, Source};
use crate::syntax::{Token, TokenKind as Kind, tokens};
use std::collections::HashSet;
use std::ops::Range;

pub(super) fn lex(text: &str) -> Vec<Token> {
    Source::new(FileId(0), "", text).map_or(Vec::new(), |source| tokens(&source))
}

/// The names that stand for a value in a scene, not for code.
pub(super) struct Names<'a> {
    pub entities: HashSet<&'a str>,
    pub types: HashSet<&'a str>,
    pub variants: HashSet<&'a str>,
}

impl Names<'_> {
    /// Whether a value is written out, so that another can take its place.
    pub fn literal(&self, text: &str) -> bool {
        let list = lex(text);
        let word = |i: usize| &text[list[i].start as usize..list[i].end as usize];
        (0..list.len()).all(|i| match list[i].kind {
            Kind::Name => {
                let name = word(i);
                match list.get(i + 1).map(|next| next.kind) {
                    Some(Kind::Colon) => true,
                    Some(Kind::Dot) => self.types.contains(name),
                    Some(Kind::LBrace) => self.types.contains(name) || self.variants.contains(name),
                    _ => self.variants.contains(name) || self.entities.contains(name),
                }
            }
            Kind::Number(_) | Kind::Hex | Kind::Quote | Kind::Text | Kind::True | Kind::False => {
                true
            }
            Kind::LBrace | Kind::RBrace | Kind::LBracket | Kind::RBracket | Kind::Comma => true,
            Kind::Colon | Kind::Semicolon | Kind::Dot | Kind::Eof => true,
            Kind::Plus | Kind::Minus | Kind::Star | Kind::Slash => true,
            Kind::LParen | Kind::RParen => true,
            _ => false,
        })
    }
}

/// A part of `{1, 2}` or `Name {x: 1}`: its name, and the place of its value.
pub(super) type Part = (Option<String>, Range<usize>);

/// The parts between the brackets that end a value.
pub(super) fn parts(text: &str, open: Kind) -> Option<(Range<usize>, Vec<Part>)> {
    let list = lex(text);
    let first = match list.first()?.kind {
        Kind::Name if open == Kind::LBrace => 1,
        _ => 0,
    };
    if list.get(first)?.kind != open {
        return None;
    }
    let inside = list[first].end as usize;
    let mut depth = 0;
    let mut start = first + 1;
    let mut found = Vec::new();
    for (i, token) in list.iter().enumerate().skip(first + 1) {
        let closes = matches!(token.kind, Kind::RBrace | Kind::RBracket | Kind::RParen);
        if depth == 0 && (closes || token.kind == Kind::Comma) {
            if i > start {
                let named = list[start].kind == Kind::Name && list[start + 1].kind == Kind::Colon;
                let name = named
                    .then(|| text[list[start].start as usize..list[start].end as usize].to_owned());
                let from = list[if named { start + 2 } else { start }].start as usize;
                found.push((name, from..list[i - 1].end as usize));
            }
            if closes {
                let end = list.get(i + 1).is_none_or(|next| next.kind == Kind::Eof);
                return end.then(|| (inside..token.start as usize, found));
            }
            start = i + 1;
            continue;
        }
        match token.kind {
            Kind::LBrace | Kind::LBracket | Kind::LParen => depth += 1,
            Kind::RBrace | Kind::RBracket | Kind::RParen => depth -= 1,
            // `[0; 3]`.
            Kind::Semicolon if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

impl Shape {
    /// How many values the editor prints for it.
    pub fn size(&self) -> usize {
        match self {
            Shape::Color => 3,
            Shape::Record(fields, _) => fields.iter().map(|(_, shape)| shape.size()).sum(),
            Shape::List(items) => items.iter().map(Shape::size).sum(),
            Shape::State(_, variants) => {
                let fields = variants.iter().map(|(_, shape)| shape.size());
                1 + fields.sum::<usize>()
            }
            _ => 1,
        }
    }

    /// The source of a value.
    pub fn text(&self, values: &[String]) -> Result<String, String> {
        let value = || values.first().map_or("", |value| value);
        Ok(match self {
            Shape::Number => number(value())?,
            Shape::Plain => value().into(),
            Shape::Duration => format!("{}s", number(value())?),
            // The sine and the cosine behind it leave a trace.
            Shape::Angle => format!("{}deg", round(value())?),
            Shape::Text => {
                let mut out = String::from("\"");
                for c in value().chars() {
                    match c {
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        '\\' | '"' | '{' | '}' => out.extend(['\\', c]),
                        _ => out.push(c),
                    }
                }
                out.push('"');
                out
            }
            Shape::Enum(name) if name.is_empty() => value().into(),
            Shape::Enum(name) => format!("{name}.{}", value()),
            Shape::Entity if value().is_empty() => {
                return Err("the chosen entity has no name in the source".into());
            }
            Shape::Entity => value().into(),
            Shape::Color => {
                let mut out = String::from("#");
                for value in values.iter().take(3) {
                    let byte: u8 = value.parse().map_err(|_| "a color has three bytes")?;
                    out.push_str(&format!("{byte:02x}"));
                }
                out
            }
            Shape::Record(fields, named) => {
                let mut at = 0;
                let mut out = Vec::new();
                for (name, shape) in fields {
                    let text = shape.text(&values[at..at + shape.size()])?;
                    at += shape.size();
                    out.push(if *named {
                        format!("{name}: {text}")
                    } else {
                        text
                    });
                }
                format!("{{{}}}", out.join(", "))
            }
            Shape::List(items) => {
                let mut at = 0;
                let mut out = Vec::new();
                for shape in items {
                    out.push(shape.text(&values[at..at + shape.size()])?);
                    at += shape.size();
                }
                format!("[{}]", out.join(", "))
            }
            Shape::State(name, variants) => {
                let (shape, range) = held(variants, values).ok_or("unknown variant")?;
                match shape.size() {
                    0 => value().into(),
                    _ => format!("{name}.{} {}", value(), shape.text(&values[range])?),
                }
            }
        })
    }

    /// The source of a value that had `old` for text. What did not change keeps
    /// its writing.
    pub fn again(&self, old: &str, was: &[String], now: &[String]) -> Result<String, String> {
        if was == now {
            return Ok(old.into());
        }
        if let Shape::State(_, variants) = self
            && was[0] == now[0]
            && let Some((shape, range)) = held(variants, now)
            && let Some(open) = old.find('{')
        {
            let fields = shape.again(&old[open..], &was[range.clone()], &now[range])?;
            return Ok(format!("{}{fields}", &old[..open]));
        }
        let (items, open): (Vec<(&str, &Shape)>, _) = match self {
            Shape::Record(fields, _) => (
                (fields.iter().map(|(name, shape)| (&**name, shape))).collect(),
                Kind::LBrace,
            ),
            Shape::List(items) => (
                items.iter().map(|shape| ("", shape)).collect(),
                Kind::LBracket,
            ),
            Shape::Color => (
                ["r", "g", "b"].map(|name| (name, &Shape::Number)).to_vec(),
                Kind::LBrace,
            ),
            _ => return self.text(now),
        };
        let Some((inside, list)) = parts(old, open) else {
            // `scale: 2` gives the three axes.
            let same = now.iter().all(|value| *value == now[0]);
            if same && matches!(self, Shape::Record(..)) && lex(old)[0].kind != Kind::LBrace {
                return items[0].1.text(now);
            }
            return self.text(now);
        };
        // A rotation has several writings. Mixing two would turn it elsewhere.
        if matches!(items.first(), Some((_, Shape::Angle)))
            && !(list.iter().zip(was)).all(|((_, at), was)| same_angle(&old[at.clone()], was))
        {
            return self.text(now);
        }
        let named = list.iter().any(|(name, _)| name.is_some());
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        let mut added = Vec::new();
        let mut at = 0;
        for (i, (name, shape)) in items.iter().enumerate() {
            let range = at..at + shape.size();
            at = range.end;
            let (was, now) = (&was[range.clone()], &now[range]);
            let part = if named {
                list.iter()
                    .find(|(given, _)| given.as_deref() == Some(name))
            } else {
                list.get(i)
            };
            match part {
                Some((_, part)) => {
                    edits.push((part.clone(), shape.again(&old[part.clone()], was, now)?));
                }
                None if was == now && (named || list.is_empty()) => {}
                None if named || list.is_empty() && !name.is_empty() => {
                    added.push(format!("{name}: {}", shape.text(now)?));
                }
                // The fields written in order have no gap.
                None => added.push(shape.text(now)?),
            }
        }
        if !added.is_empty() {
            let end = list.last().map_or(inside.start, |(_, part)| part.end);
            let comma = if list.is_empty() { "" } else { ", " };
            edits.push((end..end, format!("{comma}{}", added.join(", "))));
        }
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        let mut out = old.to_owned();
        for (range, part) in edits.into_iter().rev() {
            out.replace_range(range, &part);
        }
        Ok(out)
    }
}

/// The fields of the variant that a state has, and the place of their values.
fn held<'a>(
    variants: &'a [(String, Shape)],
    values: &[String],
) -> Option<(&'a Shape, Range<usize>)> {
    let mut at = 1;
    for (name, shape) in variants {
        let range = at..at + shape.size();
        if *name == values[0] {
            return Some((shape, range));
        }
        at = range.end;
    }
    None
}

fn number(text: &str) -> Result<String, String> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(text.into());
    }
    match text.parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(format!("{value}")),
        _ => Err(format!("{text} cannot be written")),
    }
}

fn round(text: &str) -> Result<String, String> {
    let value: f64 = text.parse().map_err(|_| format!("{text} is no angle"))?;
    Ok(format!("{}", (value * 1000.).round() / 1000. + 0.))
}

/// Whether an angle of the source is this number of degrees.
fn same_angle(text: &str, degrees: &str) -> bool {
    let (number, turn) = match text.strip_suffix("deg") {
        Some(number) => (number, 1.),
        None => (text, 180. / std::f64::consts::PI),
    };
    match (
        number.replace(' ', "").parse::<f64>(),
        degrees.parse::<f64>(),
    ) {
        (Ok(a), Ok(b)) => (a * turn - b).abs() < 0.01,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_keeps_the_writing_of_the_rest() {
        let values = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let of = |shape: Shape| move |name: &str| (name.to_owned(), shape.clone());
        let vector = Shape::Record(["x", "y", "z"].map(of(Shape::Number)).into(), false);
        let again = |old: &str, was: &str, now: &str| {
            vector.again(old, &values(was), &values(now)).unwrap()
        };
        assert_eq!(
            again("Vec3 {1.50, 0, -2}", "1.5 0 -2", "1.5 3 -2"),
            "Vec3 {1.50, 3, -2}"
        );
        assert_eq!(again("{z: 2}", "0 0 2", "0 4 2"), "{z: 2, y: 4}");
        assert_eq!(again("{1}", "1 0 0", "1 0 4"), "{1, 0, 4}");
        assert_eq!(again("2", "2 2 2", "3 3 3"), "3");
        assert_eq!(again("2", "2 2 2", "2 3 2"), "{2, 3, 2}");
        let turn = Shape::Record(["", "", ""].map(of(Shape::Angle)).into(), false);
        let again =
            |old: &str, was: &str, now: &str| turn.again(old, &values(was), &values(now)).unwrap();
        assert_eq!(
            again("{0, 90deg, 0}", "0 90 0", "0 90 10"),
            "{0, 90deg, 10deg}"
        );
        assert_eq!(
            again("{100deg, 0, 0}", "80 180 180", "80 170 180"),
            "{80deg, 170deg, 180deg}"
        );
        assert_eq!(
            Shape::Color
                .again("#FFF", &values("255 255 255"), &values("255 0 10"))
                .unwrap(),
            "#ff000a"
        );
        assert_eq!(
            Shape::Text.text(&["a \"{b}\"".into()]).unwrap(),
            r#""a \"\{b\}\"""#
        );
    }
}
