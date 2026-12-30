//! What a library offers, written from its declarations and their comments: the
//! components to place, the events to emit and to hear, the functions to call.
//! Its own systems, handlers and private names never appear.
use super::names::items;
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Place,
    Emit,
    Hear,
    Call,
    Read,
}

impl Use {
    fn word(self) -> &'static str {
        match self {
            Use::Place => "place",
            Use::Emit => "emit",
            Use::Hear => "hear",
            Use::Call => "call",
            Use::Read => "read",
        }
    }
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The comment lines that touch the start of a declaration.
fn comment(text: &str, start: usize) -> String {
    let mut lines: Vec<_> = (text[..start]
        .trim_end_matches([' ', '\t'])
        .strip_suffix('\n')
        .unwrap_or("")
        .lines()
        .rev())
    .map_while(|line| line.trim().strip_prefix("//").map(str::trim))
    .collect();
    lines.reverse();
    lines.join(" ")
}

/// The guide of one file of a library, empty when it offers nothing. `brief`
/// leaves the comments out.
pub fn guide(text: &str, brief: bool) -> Result<String, Diagnostic> {
    let source = Source::new(FileId(0), "library", text)?;
    let found = items(&source, 0..text.len());
    // `emit Name(` and `on Name` in the file tell who acts first.
    let code: Vec<_> = (text
        .lines()
        .map(|line| line.split("//").next().unwrap_or("")))
    .collect();
    let follows = |keyword: &str, name: &str| {
        code.iter().any(|line| {
            line.match_indices(keyword).any(|(at, _)| {
                let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
                edge(line[..at].chars().next_back())
                    && line[at + keyword.len()..]
                        .trim_start()
                        .strip_prefix(name)
                        .is_some_and(|rest| edge(rest.chars().next()))
            })
        })
    };
    let mut lines: Vec<String> = Vec::new();
    for item in found {
        let whole = &text[item.whole.clone()];
        let Some(name) = item.name.clone().map(|name| &text[name]) else {
            continue;
        };
        if whole.starts_with("private") || name.starts_with("__") {
            continue;
        }
        let head = || whole.split('{').next().unwrap_or(whole);
        let (uses, shown) = match (item.kind, &text[item.word.clone()]) {
            (Some(Kind::Struct | Kind::Tag | Kind::Relation), _) => (Use::Place, whole),
            (Some(Kind::Prefab), _) => {
                // A default value can hold braces: the head ends after the parameters.
                let end = body(whole);
                (Use::Place, &whole[..end])
            }
            (Some(Kind::Event), _) if follows("emit", name) => (Use::Hear, whole),
            (Some(Kind::Event), _) => (Use::Emit, whole),
            (Some(Kind::Fn | Kind::Inline), _) => (Use::Call, &whole[..body(whole)]),
            (Some(Kind::Const), _) if head().contains("fn ") => (Use::Call, &whole[..body(whole)]),
            (
                Some(
                    Kind::Const | Kind::Mut | Kind::Derive | Kind::Enum | Kind::State | Kind::Phase,
                ),
                _,
            ) => (Use::Read, whole),
            (Some(Kind::Name), "mesh") => (Use::Place, &whole[..body(whole)]),
            (Some(Kind::Name), "machine") => (Use::Place, whole),
            _ => continue,
        };
        let shown: Vec<_> = shown
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect();
        let mut line = format!(
            "{} {}",
            uses.word(),
            squeeze(&shown.join("\n")).trim_end_matches([';', ' '])
        );
        let about = if brief {
            String::new()
        } else {
            comment(text, item.whole.start)
        };
        // `place mesh PineModel, BushModel`: names alone share a line.
        let family = format!("{} {} ", uses.word(), &text[item.word.clone()]);
        if about.is_empty()
            && let Some(alone) = line
                .strip_prefix(&family)
                .filter(|rest| rest.trim_end_matches("()") == name)
            && let Some(last) = lines.last_mut()
            && last.starts_with(&family)
            && !last.contains(" // ")
            && last[family.len()..]
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | ',' | '(' | ')' | '_'))
            && !last.contains(": ")
        {
            *last += &format!(", {alone}");
            continue;
        }
        if !about.is_empty() {
            line += &format!(" // {about}");
        }
        lines.push(line);
    }
    if brief {
        // One line per use: `emit: event Harm(...); event Heal(...)`.
        let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
        for line in &lines {
            let Some((word, rest)) = line.split_once(' ') else {
                continue;
            };
            match groups.iter_mut().find(|(other, _)| *other == word) {
                Some((_, all)) => all.push(rest),
                None => groups.push((word, vec![rest])),
            }
        }
        lines = groups
            .into_iter()
            .map(|(word, all)| format!("{word}: {}", all.join("; ")))
            .collect();
    }
    if lines.is_empty() {
        return Ok(String::new());
    }
    let title = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("//"))
        .unwrap_or("")
        .trim();
    Ok(format!("{title}\n{}\n", lines.join("\n")))
}

/// Where the body opens: the first brace outside the parameters.
fn body(whole: &str) -> usize {
    let mut depth = 0usize;
    for (at, c) in whole.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '{' if depth == 0 => return at,
            _ => {}
        }
    }
    whole.len()
}
