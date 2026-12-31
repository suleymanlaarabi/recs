//! Quick fixes for unresolved names and a whitespace-only formatter.

use recs::ir::Type;
use recs::source::{FileId, Source};
use recs::syntax::TokenKind as K;

use crate::model::*;

pub struct Fix {
    pub title: String,
    pub edits: Vec<(Span, String)>,
    pub preferred: bool,
}

pub fn fixes(ix: &Index, text: &str, range: Span) -> Vec<Fix> {
    let mut out = Vec::new();
    for reference in &ix.refs {
        if reference.target != Target::Unresolved
            || reference.access == Access::Decl
            || reference.span.end < range.start
            || reference.span.start > range.end
        {
            continue;
        }
        let name = &text[reference.span.start as usize..reference.span.end as usize];
        let mut first = true;
        for candidate in similar(ix, reference, name) {
            out.push(Fix {
                title: format!("Replace with `{candidate}`"),
                edits: vec![(reference.span, candidate)],
                preferred: std::mem::take(&mut first),
            });
        }
        out.extend(declare(ix, text, reference, name));
    }
    out
}

/// Names of the right kind within a small edit distance.
fn similar(ix: &Index, reference: &Ref, name: &str) -> Vec<String> {
    let accepts = |kind: DefKind| match reference.want {
        Want::Value => kind.is_value() || kind == DefKind::State,
        Want::Function => kind == DefKind::Function,
        Want::Type => matches!(
            kind,
            DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection
        ),
        Want::Component => matches!(kind, DefKind::Struct | DefKind::Tag | DefKind::Projection),
        Want::Relation => kind == DefKind::Relation,
        Want::Event => kind == DefKind::Event,
        Want::State => kind == DefKind::State,
        Want::Phase => kind == DefKind::Phase,
        Want::Schedulable => kind.is_schedulable(),
        Want::Prefab => kind == DefKind::Prefab,
        Want::Query => kind == DefKind::Query,
        Want::Member => matches!(kind, DefKind::Field | DefKind::Variant),
        Want::PairTarget => kind == DefKind::Entity,
    };
    let mut candidates: Vec<(usize, String)> = Vec::new();
    let mut consider = |candidate: &str| {
        if candidate == name || candidate.is_empty() {
            return;
        }
        let distance = edit_distance(&name.to_ascii_lowercase(), &candidate.to_ascii_lowercase());
        let limit = (name.len().max(candidate.len()) / 3).clamp(1, 3);
        if distance <= limit && !candidates.iter().any(|(_, c)| c == candidate) {
            candidates.push((distance, candidate.to_owned()));
        }
    };
    for def in &ix.defs {
        if accepts(def.kind) {
            consider(&def.name);
        }
    }
    if matches!(reference.want, Want::Value | Want::Function) {
        for local in &ix.locals {
            if local.scope.contains(reference.span.start) && local.span.end <= reference.span.start
            {
                consider(&local.name);
            }
        }
        for builtin in ["min", "max", "sqrt", "copy", "print", "println", "time"] {
            consider(builtin);
        }
    }
    if matches!(reference.want, Want::Type | Want::Component) {
        for primitive in PRIMITIVES {
            consider(primitive);
        }
    }
    if matches!(reference.want, Want::Phase | Want::Schedulable) {
        for phase in ["Startup", "Update", "Shutdown"] {
            consider(phase);
        }
    }
    candidates.sort();
    candidates.into_iter().take(3).map(|(_, c)| c).collect()
}

/// Optimal string alignment distance: a transposition counts as one edit.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let width = b.len() + 1;
    let mut d = vec![0usize; (a.len() + 1) * width];
    for i in 0..=a.len() {
        d[i * width] = i;
    }
    for (j, cell) in d.iter_mut().enumerate().take(width) {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[(i - 1) * width + j] + 1)
                .min(d[i * width + j - 1] + 1)
                .min(d[(i - 1) * width + j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[(i - 2) * width + j - 2] + 1);
            }
            d[i * width + j] = best;
        }
    }
    d[a.len() * width + b.len()]
}

/// Declarations that would make an unresolved name valid.
fn declare(ix: &Index, text: &str, reference: &Ref, name: &str) -> Vec<Fix> {
    let starts_upper = name.starts_with(|c: char| c.is_ascii_uppercase());
    let mut declarations: Vec<(String, DefKind)> = Vec::new();
    match reference.want {
        Want::Component if starts_upper => {
            declarations.push((format!("tag {name}()"), DefKind::Tag));
            declarations.push((format!("struct {name}(value: f32)"), DefKind::Struct));
        }
        Want::Type if starts_upper => {
            declarations.push((format!("struct {name}(value: f32)"), DefKind::Struct))
        }
        Want::Relation => declarations.push((format!("relation {name}()"), DefKind::Relation)),
        Want::Event => {
            let fields = event_fields(ix, text, reference);
            declarations.push((format!("event {name}({fields})"), DefKind::Event));
        }
        Want::Query => declarations.push((format!("query {name}()"), DefKind::Query)),
        Want::Phase | Want::Schedulable if starts_upper && reference.want == Want::Phase => {
            declarations.push((format!("phase {name} after Update"), DefKind::Phase));
        }
        Want::Prefab => declarations.push((format!("prefab {name} {{\n}}"), DefKind::Prefab)),
        Want::Function => {
            let params = event_fields(ix, text, reference);
            declarations.push((format!("fn {name}({params}) {{\n}}"), DefKind::Function));
        }
        Want::Value if !starts_upper && is_global_context(ix, reference) => {
            let group = name[..1].to_uppercase() + &name[1..];
            declarations.push((format!("resource {group}(value: i32 = 0)"), DefKind::Mut));
        }
        _ => {}
    }
    declarations
        .into_iter()
        .map(|(declaration, kind)| {
            let (at, prefix, suffix) = insertion_point(ix, text, kind);
            let first_line = declaration
                .lines()
                .next()
                .unwrap_or("")
                .trim_end_matches(" {")
                .to_owned();
            Fix {
                title: format!("Declare `{first_line}`"),
                edits: vec![(Span::new(at, at), format!("{prefix}{declaration}{suffix}"))],
                preferred: false,
            }
        })
        .collect()
}

fn is_global_context(ix: &Index, reference: &Ref) -> bool {
    ix.def_at(reference.span.start).is_some_and(|d| {
        matches!(
            ix.def(d).kind,
            DefKind::System | DefKind::Handler | DefKind::Function | DefKind::Derive
        )
    })
}

/// `name: type` fields inferred from the values of `emit Name {...}` or `name(...)`.
fn event_fields(ix: &Index, text: &str, reference: &Ref) -> String {
    let Some(rest) = text.get(reference.span.end as usize..) else {
        return String::new();
    };
    if !rest.trim_start().starts_with(['(', '{']) {
        return String::new();
    }
    let open = reference.span.end + rest.find(['(', '{']).unwrap() as u32;
    let mut fields = Vec::new();
    let mut depth = 0;
    let mut start = open + 1;
    let mut index = 0;
    for (i, ch) in text[open as usize..].char_indices() {
        let at = open + i as u32;
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 1 => {
                push_field(ix, text, Span::new(start, at), &mut fields, &mut index);
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 1 => {
                push_field(ix, text, Span::new(start, at), &mut fields, &mut index);
                start = at + 1;
            }
            '\n' if depth == 0 => break,
            _ => {}
        }
    }
    fields.join(", ")
}

fn push_field(ix: &Index, text: &str, span: Span, fields: &mut Vec<String>, index: &mut usize) {
    let raw = &text[span.start as usize..span.end as usize];
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let lead = (raw.len() - raw.trim_start().len()) as u32;
    let span = Span::new(span.start + lead, span.start + lead + trimmed.len() as u32);
    let mut ty = ix.type_at(span);
    if ty == Type::Error
        && let Some(reference) = ix.ref_at(span.end)
    {
        // The call failed to check: fall back to the argument's own type.
        ty = match ix.refs[reference].target {
            Target::Local(local) => ix.local(local).ty,
            Target::Def(def) if ix.def(def).kind == DefKind::Entity => Type::Entity,
            Target::Def(def) => ix.def(def).ty,
            _ => Type::Error,
        };
    }
    let ty = if ty == Type::Error {
        "i32".to_owned()
    } else {
        ix.display(ty)
    };
    let last = trimmed.rsplit(['.', ' ']).next().unwrap_or("");
    let name = if crate::model::primitive(last).is_none()
        && last.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && last.starts_with(|c: char| c.is_ascii_lowercase())
    {
        last.to_owned()
    } else {
        format!("value{index}")
    };
    *index += 1;
    fields.push(format!("{name}: {ty}"));
}

/// After the last declaration of the same kind, else before the first system.
fn insertion_point(ix: &Index, text: &str, kind: DefKind) -> (u32, &'static str, &'static str) {
    if let Some((_, last)) = ix
        .source_declarations()
        .filter(|(_, d)| d.kind == kind)
        .last()
    {
        return (line_end(text, last.full.end), "\n", "");
    }
    let order = |k: DefKind| match k {
        DefKind::Struct
        | DefKind::Tag
        | DefKind::Relation
        | DefKind::Event
        | DefKind::State
        | DefKind::Phase => 0,
        DefKind::Const | DefKind::Mut | DefKind::Derive | DefKind::Projection | DefKind::Query => 1,
        DefKind::Prefab | DefKind::Entity => 2,
        _ => 3,
    };
    let rank = order(kind);
    if let Some((_, before)) = ix
        .source_declarations()
        .filter(|(_, d)| order(d.kind) <= rank)
        .last()
    {
        return (line_end(text, before.full.end), "\n", "");
    }
    match ix.source_declarations().next() {
        Some((_, first)) => (first.full.start, "", "\n\n"),
        None => (text.len() as u32, "", "\n"),
    }
}

fn line_end(text: &str, offset: u32) -> u32 {
    text[offset as usize..]
        .find('\n')
        .map_or(text.len() as u32, |i| offset + i as u32)
}

/// Re-indent lines by bracket depth and trim trailing whitespace. Text inside
/// strings and block comments is left untouched.
pub fn format(text: &str, indent: &str) -> Vec<(Span, String)> {
    let Ok(source) = Source::new(FileId(0), "", text) else {
        return Vec::new();
    };
    let tokens = recs::syntax::tokens(&source);
    if tokens.iter().any(|t| t.kind == K::Invalid) {
        return Vec::new();
    }
    let mut edits = Vec::new();
    let mut token = 0;
    let mut depth = 0i32;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        // Tokens that start before this line update the depth.
        while token < tokens.len() && (tokens[token].start as usize) < start {
            depth += delta(tokens[token].kind);
            token += 1;
        }
        let trimmed_end = content.trim_end();
        let trailing = Span::new(
            (start + trimmed_end.len()) as u32,
            (start + content.len()) as u32,
        );
        if !trailing.is_empty() && !opaque(text, &tokens, trailing.start as usize) {
            edits.push((trailing, String::new()));
        }
        // A line that starts inside a string or a comment keeps its indentation.
        if opaque(text, &tokens, start) {
            continue;
        }
        let body = trimmed_end.trim_start();
        if body.is_empty() {
            continue;
        }
        let closers = body
            .bytes()
            .take_while(|b| matches!(b, b'}' | b')' | b']'))
            .count() as i32;
        let level = (depth - closers.min(depth)).max(0) as usize;
        let leading = trimmed_end.len() - body.len();
        let wanted = indent.repeat(level);
        if trimmed_end[..leading] != wanted {
            edits.push((Span::new(start as u32, (start + leading) as u32), wanted));
        }
    }
    edits.sort_by_key(|(s, _)| s.start);
    edits
}

/// Whether `at` lies inside a token (a multi-line string) or a block comment.
/// Comments are not tokens: the gap since the previous token is scanned.
fn opaque(text: &str, tokens: &[recs::syntax::Token], at: usize) -> bool {
    let index = tokens.partition_point(|t| (t.start as usize) < at);
    let gap_start = match index.checked_sub(1).map(|i| tokens[i]) {
        Some(previous) if previous.end as usize > at => return true,
        Some(previous) => previous.end as usize,
        None => 0,
    };
    let gap = &text.as_bytes()[gap_start..at];
    let mut i = 0;
    while i + 1 < gap.len() {
        match (gap[i], gap[i + 1]) {
            (b'/', b'/') => match gap[i..].iter().position(|&b| b == b'\n') {
                Some(end) => i += end,
                None => return false,
            },
            (b'/', b'*') => match gap[i + 2..].windows(2).position(|w| w == b"*/") {
                Some(end) => i += end + 4,
                None => return true,
            },
            _ => i += 1,
        }
    }
    false
}

fn delta(kind: K) -> i32 {
    match kind {
        K::LBrace | K::LParen | K::LBracket | K::Interpolate => 1,
        K::RBrace | K::RParen | K::RBracket | K::InterpolationEnd => -1,
        _ => 0,
    }
}
