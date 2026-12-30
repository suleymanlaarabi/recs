//! The constants of a game, which the user changes without the model.
use crate::items::Kind;
use crate::world::World;
use recs::source::{FileId, Source};
use recs::syntax::tokens;
use std::ops::Range;
use std::path::Path;

/// One value inside a constant.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Number {
        value: f64,
        whole: bool,
        suffix: String,
    },
    Color([u8; 3]),
    Switch(bool),
}

#[derive(Clone, Debug)]
pub struct Tuning {
    pub module: String,
    pub name: String,
    pub comment: String,
    pub parts: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct Value {
    /// Offsets inside the module.
    pub range: Range<usize>,
    pub part: Part,
    /// What it is inside its constant: the row, then the field.
    pub path: Vec<String>,
}

impl Tuning {
    /// What the user reads: the comment when it is a label, else the name.
    pub fn label(&self) -> String {
        if self.named() {
            self.comment.trim_end_matches('.').into()
        } else {
            readable(&self.name)
        }
    }

    /// The author meant it as a setting of the game.
    pub fn named(&self) -> bool {
        !self.comment.is_empty() && self.comment.chars().count() <= 60
    }
}

/// `MOVE_SPEED` or `moveSpeed` as `Move speed`.
pub fn readable(name: &str) -> String {
    let mut out = String::new();
    let mut last = '_';
    for c in name.chars() {
        if c == '_' || c.is_uppercase() && last.is_lowercase() {
            out.push(' ');
        }
        if c != '_' {
            out.extend(c.to_lowercase());
        }
        last = c;
    }
    let mut letters = out.trim().chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// Names in the order of the source, between the outer brackets of a `struct`
/// or an `enum`. A comment at the end of its line is the name to show.
fn members(code: &str, open: char, close: char) -> Vec<(String, String, String)> {
    let Some(start) = code.find(open) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String, String)> = Vec::new();
    let (mut depth, mut word, mut fresh) = (0, String::new(), true);
    let mut rest = code[start + 1..].char_indices();
    let mut done = |word: &mut String| {
        let (name, kind) = word.split_once(':').unwrap_or((word, ""));
        let kind = kind.split('=').next().unwrap_or("").trim().to_owned();
        if !name.trim().is_empty() {
            out.push((name.trim().to_owned(), readable(name.trim()), kind));
        }
        word.clear();
        out.len()
    };
    let mut notes = Vec::new();
    let mut count = 0;
    while let Some((at, c)) = rest.next() {
        let text = &code[start + 1 + at..];
        if text.starts_with("//") {
            let line = text.lines().next().unwrap_or("");
            // After the comma or before it, on the line of the name.
            if !fresh {
                notes.push((
                    if word.trim().is_empty() {
                        count
                    } else {
                        count + 1
                    },
                    line.trim_start_matches('/').trim().to_owned(),
                ));
            }
            for _ in 1..line.chars().count() {
                rest.next();
            }
            continue;
        }
        match c {
            _ if c == close && depth == 0 => break,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '\n' => {
                fresh = true;
                continue;
            }
            ',' if depth == 0 => {
                count = done(&mut word);
                continue;
            }
            _ => {}
        }
        fresh &= c.is_whitespace();
        word.push(c);
    }
    done(&mut word);
    for (index, note) in notes {
        if let Some(entry) = index
            .checked_sub(1)
            .and_then(|index| out.get_mut(index))
            .filter(|_| !note.is_empty())
        {
            entry.1 = note;
        }
    }
    out
}

/// Reads the value of a constant with the names of its types.
struct Reader<'a> {
    world: &'a World,
    text: &'a str,
    /// Offset of the text in the module.
    start: usize,
    tokens: Vec<Range<usize>>,
    at: usize,
    out: Vec<Value>,
}

impl Reader<'_> {
    fn shown(&self) -> &str {
        self.tokens
            .get(self.at)
            .and_then(|range| self.text.get(range.clone()))
            .unwrap_or("")
    }

    fn next(&self) -> &str {
        self.tokens
            .get(self.at + 1)
            .and_then(|range| self.text.get(range.clone()))
            .unwrap_or("")
    }

    fn members(
        &self,
        name: &str,
        kind: Kind,
        open: char,
        close: char,
    ) -> Vec<(String, String, String)> {
        let own = self
            .world
            .names
            .get(name)
            .into_iter()
            .flatten()
            .find(|&&id| self.world.decls[id].item.kind == kind);
        let code = own
            .map(|&id| self.world.code(id).to_owned())
            .or_else(|| crate::context::api().signature(name))
            .unwrap_or_default();
        members(&code, open, close)
    }

    /// One value, up to the comma or the bracket that ends it. `kind` is its type.
    fn value(&mut self, kind: &str, path: &[String]) {
        let kind = kind.trim();
        while self.at < self.tokens.len() {
            let shown = self.shown().to_owned();
            match &*shown {
                "," | "]" | "}" | ")" | ";" => return,
                "[" => {
                    let (item, size) = kind
                        .strip_prefix('[')
                        .and_then(|kind| kind.strip_suffix(']')?.rsplit_once(';'))
                        .unwrap_or(("", ""));
                    let rows = self.members(size.trim(), Kind::Enum, '{', '}');
                    self.list("]", |reader, index| {
                        // A text of the row is its best name.
                        let text = reader.title();
                        let row = text
                            .or_else(|| rows.get(index).map(|row| row.1.clone()))
                            .unwrap_or_else(|| (index + 1).to_string());
                        reader.value(item, &[path, &[row]].concat());
                    });
                }
                "{" => self.record(kind, path),
                "(" => self.list(")", |reader, _| reader.value("", path)),
                _ if self.next() == "{" => {
                    self.at += 1;
                    self.record(&shown, path);
                }
                _ => {
                    self.plain(path);
                    self.at += 1;
                }
            }
        }
    }

    fn list(&mut self, close: &str, mut each: impl FnMut(&mut Self, usize)) {
        self.at += 1;
        let mut index = 0;
        while self.at < self.tokens.len() && self.shown() != close {
            let before = self.at;
            each(self, index);
            index += 1;
            if self.shown() == "," || self.at == before {
                self.at += 1;
            }
        }
        self.at += 1;
    }

    fn record(&mut self, kind: &str, path: &[String]) {
        let fields = self.members(kind, Kind::Struct, '(', ')');
        self.list("}", |reader, index| {
            let name = reader.shown().to_owned();
            let field = if reader.next() == ":" {
                reader.at += 2;
                fields
                    .iter()
                    .find(|field| field.0 == name)
                    .cloned()
                    .unwrap_or((name.clone(), readable(&name), String::new()))
            } else {
                fields
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| (String::new(), (index + 1).to_string(), String::new()))
            };
            reader.value(&field.2, &[path, &[field.1]].concat());
        });
    }

    /// The first text of a record that starts here.
    fn title(&self) -> Option<String> {
        let mut depth = 0;
        for range in &self.tokens[self.at..] {
            match self.text.get(range.clone())? {
                "{" | "[" | "(" => depth += 1,
                "}" | "]" | ")" if depth <= 1 => return None,
                "}" | "]" | ")" => depth -= 1,
                "," if depth == 0 => return None,
                text if text.starts_with('"') && text.len() > 2 => {
                    return Some(text.trim_matches('"').into());
                }
                _ => {}
            }
        }
        None
    }

    fn plain(&mut self, path: &[String]) {
        let mut range = self.tokens[self.at].clone();
        let shown = self.shown();
        let part = match shown {
            "true" | "false" => Some(Part::Switch(shown == "true")),
            _ if shown.starts_with('#') => color(shown),
            _ if shown.starts_with(|c: char| c.is_ascii_digit()) => number(shown),
            _ => None,
        };
        let Some(mut part) = part else { return };
        let minus = self
            .at
            .checked_sub(1)
            .map(|at| self.tokens[at].clone())
            .filter(|minus| {
                &self.text[minus.clone()] == "-"
                    && minus.end == range.start
                    && before(self.text, minus.start)
            });
        if let (Part::Number { value, .. }, Some(minus)) = (&mut part, minus) {
            *value = -*value;
            range.start = minus.start;
        }
        self.out.push(Value {
            range: self.start + range.start..self.start + range.end,
            part,
            path: path.to_vec(),
        });
    }
}

/// Every constant whose value is written with numbers, colors and switches.
/// Those that their author named for the user come first.
pub fn list(world: &World) -> Vec<Tuning> {
    let mut out = Vec::new();
    for (_, module) in world.own() {
        for decl in &world.decls[module.items.clone()] {
            let item = &decl.item;
            let code = &module.text[item.span.clone()];
            let Some(equal) = code.find('=').filter(|_| item.kind == Kind::Const) else {
                continue;
            };
            let start = item.span.start + equal + 1;
            let text = &module.text[start..item.span.end];
            // A calculation is code, not a setting.
            if text.contains(" for ")
                || text.contains("if ")
                || text.lines().any(|line| {
                    line.split("//")
                        .next()
                        .unwrap_or("")
                        .contains(['*', '/', '+'])
                })
            {
                continue;
            }
            let Ok(source) = Source::new(FileId(0), "", text) else {
                continue;
            };
            let tokens = tokens(&source)
                .iter()
                .map(|token| token.start as usize..token.end as usize)
                .filter(|range| !range.is_empty())
                .collect();
            let kind = code[..equal]
                .split_once(':')
                .map_or("", |(_, kind)| kind.trim());
            let mut reader = Reader {
                world,
                text,
                start,
                tokens,
                at: 0,
                out: Vec::new(),
            };
            reader.value(kind, &[]);
            let parts = reader.out;
            if !parts.is_empty() && parts.len() <= 160 {
                let comment = module.text[item.comment..item.span.start]
                    .lines()
                    .map(|line| line.trim().trim_start_matches('/').trim())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_owned();
                out.push(Tuning {
                    module: module.name.clone(),
                    name: item.name.clone(),
                    comment,
                    parts,
                });
            }
        }
    }
    out.sort_by_key(|tuning| !tuning.named());
    out
}

/// A minus sign that belongs to the number after it.
fn before(text: &str, at: usize) -> bool {
    text[..at].trim_end().is_empty() || text[..at].trim_end().ends_with(['{', '[', '(', ',', '='])
}

fn number(text: &str) -> Option<Part> {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '_')
        .unwrap_or(text.len());
    let digits = text[..end].replace('_', "");
    Some(Part::Number {
        value: digits.parse().ok()?,
        whole: !digits.contains('.'),
        suffix: text[end..].into(),
    })
}

fn color(text: &str) -> Option<Part> {
    let hex = u32::from_str_radix(text.strip_prefix('#')?, 16)
        .ok()
        .filter(|_| text.len() == 7)?;
    Some(Part::Color([
        (hex >> 16) as u8,
        (hex >> 8) as u8,
        hex as u8,
    ]))
}

impl Part {
    /// The same value in RECS.
    pub fn code(&self) -> String {
        match self {
            Self::Number {
                value,
                whole,
                suffix,
            } => {
                let text = if *whole && value.fract() == 0.0 {
                    format!("{value:.0}")
                } else {
                    let short = format!("{value:.4}");
                    let short = short.trim_end_matches('0').trim_end_matches('.');
                    // A very small value keeps its digits.
                    if short == "0" || short == "-0" {
                        format!("{value}")
                    } else {
                        short.to_owned()
                    }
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
        history
            .keep_current(&format!("{name} {}", part.code()))
            .map_err(|e| e.to_string())
    })
}

fn put(game: &Path, module: &str, name: &str, index: usize, part: &Part) -> Result<(), String> {
    let world = World::load(game);
    let found = list(&world)
        .into_iter()
        .find(|tuning| tuning.module == module && tuning.name == name);
    let range = found
        .and_then(|tuning| tuning.parts.get(index).map(|value| value.range.clone()))
        .ok_or("this constant changed in the meantime")?;
    let path = game.join(format!("{module}.ecs"));
    let old = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut text = old.clone();
    text.replace_range(range, &part.code());
    crate::draft::write(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    let after = World::load(game);
    if world.ok() && !after.ok() {
        crate::draft::write(&path, old.as_bytes()).map_err(|e| e.to_string())?;
        return Err(after.errors[0]["message"]
            .as_str()
            .unwrap_or("this value is refused")
            .into());
    }
    Ok(())
}
