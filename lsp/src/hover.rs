//! Hover: signatures, compiler types, documentation and usage counts.

use recs::ir::Type;
use recs::source::{FileId, Source};
use recs::syntax::TokenKind as K;

use crate::model::*;
use crate::{colors, docs};

pub struct Hover {
    pub markdown: String,
    pub span: Span,
}

pub fn hover(ix: &Index, text: &str, offset: u32) -> Option<Hover> {
    if let Some(span) = ix.engine_import.filter(|span| span.contains(offset)) {
        let (signature, doc) = docs::builtin(Builtin::Engine);
        return Some(Hover {
            markdown: format!("{}\n\n{doc}", code(signature)),
            span,
        });
    }
    if let Some(index) = ix.ref_at(offset) {
        let reference = &ix.refs[index];
        let markdown = match reference.target {
            Target::Def(def) => def_markdown(ix, text, def),
            Target::Local(local) => local_markdown(ix, text, local),
            Target::Builtin(Builtin::Type) => {
                let name = slice(text, reference.span);
                let doc = docs::primitive(name).unwrap_or("A built-in type.");
                format!("```recs\n{name}\n```\n\n{doc}")
            }
            Target::Builtin(builtin) => {
                let (signature, doc) = docs::builtin(builtin);
                format!("```recs\n{signature}\n```\n\n{doc}")
            }
            Target::Unresolved => unresolved_markdown(reference, slice(text, reference.span)),
        };
        return Some(Hover {
            markdown,
            span: reference.span,
        });
    }
    if let Some(&span) = ix.scene_ranges.iter().find(|span| span.contains(offset)) {
        let header = code(slice(text, span));
        return Some(Hover {
            markdown: format!(
                "{header}\n\nCompile-time range with constant `u32` bounds. The lower bound is included and the upper bound is excluded. Equal or reversed bounds give an empty range."
            ),
            span,
        });
    }
    token_hover(text, offset)
}

fn slice(text: &str, span: Span) -> &str {
    text.get(span.start as usize..span.end as usize)
        .unwrap_or("")
}

fn code(text: &str) -> String {
    format!("```recs\n{text}\n```")
}

/// The declaration header, compacted when it spans a few lines.
pub fn signature(ix: &Index, text: &str, def: DefId) -> String {
    let d = ix.def(def);
    if d.library {
        return library_signature(ix, d);
    }
    let head = d.head_text(text);
    let head = if head.contains('\n') && head.len() < 240 {
        head.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        head.to_owned()
    };
    match d.kind {
        DefKind::Field => {
            let owner = d.parent.map_or("", |p| ix.def(p).name.as_str());
            let ty = ix.display(d.ty);
            let field = head.trim_end_matches(';');
            if field.contains(':') || ty == "_" {
                format!("{owner}.{field}")
            } else {
                // Projection fields: `label = expr` gets its inferred type.
                let (name, value) = field
                    .split_once('=')
                    .map_or((field, ""), |(n, v)| (n.trim(), v.trim()));
                if value.is_empty() {
                    format!("{owner}.{name}: {ty}")
                } else {
                    format!("{owner}.{name}: {ty} = {value}")
                }
            }
        }
        DefKind::Variant => {
            let owner = d.parent.map_or("", |p| ix.def(p).name.as_str());
            format!("{owner}.{}", d.name)
        }
        DefKind::State => {
            let variants: Vec<&str> = d.members.iter().map(|&m| ix.def(m).name.as_str()).collect();
            format!("{head} {{ {} }}", variants.join(", "))
        }
        DefKind::Function if !head.contains("->") && d.ty != Type::Error && d.ty != Type::Unit => {
            format!("{head} -> {}", ix.display(d.ty))
        }
        DefKind::Mut | DefKind::Const | DefKind::Derive
            if !head.contains(':') || d.kind == DefKind::Derive =>
        {
            // Show the inferred type before the initializer.
            let name_end = d.name_end() as usize;
            let raw = d.head_text(text);
            if d.ty != Type::Error
                && name_end <= raw.len()
                && !raw[name_end..].trim_start().starts_with(':')
            {
                let rest = raw[name_end..].trim_start();
                let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("{}: {} {}", &raw[..name_end], ix.display(d.ty), rest)
            } else {
                head
            }
        }
        _ => head,
    }
}

fn library_signature(ix: &Index, def: &Def) -> String {
    match def.kind {
        DefKind::Function => {
            let params: Vec<_> = def
                .params
                .iter()
                .map(|&id| ix.parameter_label(id))
                .collect();
            format!(
                "fn {}({}){}",
                def.name,
                params.join(", "),
                ix.function_result(def.ty)
            )
        }
        DefKind::Field => {
            let owner = def.parent.map_or("", |id| ix.def(id).name.as_str());
            format!("{owner}.{}: {}", def.name, ix.display(def.ty))
        }
        DefKind::Const => format!("const {}: {}", def.name, ix.display(def.ty)),
        _ => format!("{} {}", def.kind.describe(), def.name),
    }
}

fn def_markdown(ix: &Index, text: &str, def: DefId) -> String {
    let d = ix.def(def);
    let mut out = code(&signature(ix, text, def));
    let mut facts: Vec<String> = Vec::new();
    if let Some(summary) = ix.clips.get(&def) {
        facts.push(format!("{summary}\n\n`play(entity, {});`", d.name));
    }
    if let Some(summary) = ix.meshes.get(&def) {
        facts.push(format!("**Mesh**: {summary}"));
    }
    match d.kind {
        DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection
            if !d.members.is_empty() =>
        {
            let fields: Vec<String> = d
                .members
                .iter()
                .map(|&m| {
                    let f = ix.def(m);
                    let default = if f.default { " (default)" } else { "" };
                    format!("- `{}: {}`{default}", f.name, ix.display(f.ty))
                })
                .collect();
            facts.push(format!("**Fields**\n{}", fields.join("\n")));
        }
        DefKind::Query if !d.bindings.is_empty() => {
            let names: Vec<&str> = d.bindings.iter().map(|(n, _)| n.as_str()).collect();
            let typed: Vec<String> = d
                .bindings
                .iter()
                .map(|(n, t)| format!("`{n}: {}`", ix.display(*t)))
                .collect();
            facts.push(format!(
                "**Loop**: `for {} in {} {{ … }}`\n\nBindings: {}",
                names.join(", "),
                d.name,
                typed.join(", ")
            ));
        }
        DefKind::Variant => {
            if let Some(parent) = d.parent {
                let members = &ix.def(parent).members;
                let position = members.iter().position(|&m| m == def).unwrap_or(0);
                let initial = if position == 0 {
                    " · initial state"
                } else {
                    ""
                };
                facts.push(format!(
                    "Variant {} of {}{initial}. Reads as `bool`.",
                    position + 1,
                    members.len()
                ));
            }
        }
        DefKind::Entity | DefKind::Prefab if !d.listed.is_empty() => {
            facts.push(format!(
                "**Components**: {}",
                d.listed
                    .iter()
                    .map(|c| format!("`{c}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        _ => {}
    }
    if let Some(doc) = d
        .doc
        .as_deref()
        .or_else(|| d.library.then(|| docs::engine(&d.name)).flatten())
    {
        out.push_str("\n\n");
        out.push_str(doc);
    }
    for fact in facts {
        out.push_str("\n\n");
        out.push_str(&fact);
    }
    let uses = ix
        .refs
        .iter()
        .filter(|r| r.target == Target::Def(def) && r.access != Access::Decl)
        .count();
    let writes = ix
        .refs
        .iter()
        .filter(|r| r.target == Target::Def(def) && r.access == Access::Write)
        .count();
    out.push_str(&format!(
        "\n\n---\n{} · {}",
        d.kind.describe(),
        plural(uses, "reference")
    ));
    if writes > 0 {
        out.push_str(&format!(" · {}", plural(writes, "write")));
    }
    out
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn local_markdown(ix: &Index, text: &str, local: LocalId) -> String {
    let l = ix.local(local);
    let ty = ix.display(l.ty);
    let borrow = match l.kind {
        LocalKind::ParamRef => "&",
        LocalKind::ParamMut => "&mut ",
        _ => "",
    };
    let keyword = match l.kind {
        LocalKind::Let => "let ",
        LocalKind::Mut => "mut ",
        _ => "",
    };
    let mut out = code(&format!("{keyword}{}: {borrow}{ty}", l.name));
    let note = match l.kind {
        LocalKind::Let => "Immutable local.",
        LocalKind::Mut => "Mutable local.",
        LocalKind::Param => "Parameter passed by value.",
        LocalKind::ParamRef => "Parameter borrowed for reading.",
        LocalKind::ParamMut => "Parameter borrowed exclusively for writing.",
        LocalKind::Alias => "Borrowed alias, without copy. The block runs only when it is present.",
        LocalKind::Binding => "Query binding: an alias to the row's data, without copy.",
        LocalKind::SceneIteration => "Iteration variable in a compile-time scene loop.",
        LocalKind::Event => "The event being handled.",
    };
    out.push_str("\n\n");
    out.push_str(note);
    if let Some(record) = ix.record(l.ty) {
        out.push_str("\n\n");
        out.push_str(&code(&signature(ix, text, record)));
    }
    let uses = ix
        .refs
        .iter()
        .filter(|r| r.target == Target::Local(local) && r.access != Access::Decl)
        .count();
    out.push_str(&format!(
        "\n\n---\n{} · {}",
        l.kind.describe(),
        plural(uses, "use")
    ));
    out
}

fn unresolved_markdown(reference: &Ref, name: &str) -> String {
    match (reference.access, reference.want) {
        (Access::Decl, Want::PairTarget) => format!(
            "{}\n\nPair target binding: each row binds the target entity.",
            code(&format!("{name}: entity"))
        ),
        (Access::Decl, _) => format!("{}\n\nQuery binding name.", code(name)),
        _ => format!("{}\n\nUnknown name.", code(name)),
    }
}

/// Hover on keywords and literals, which carry no reference.
fn token_hover(text: &str, offset: u32) -> Option<Hover> {
    let source = Source::new(FileId(0), "", text).ok()?;
    let tokens = recs::syntax::tokens(&source);
    let index = tokens.partition_point(|t| t.end <= offset);
    let token = *tokens.get(index)?;
    if token.start > offset {
        return None;
    }
    let span = Span::new(token.start, token.end);
    let word = slice(text, span);
    let markdown = match token.kind {
        K::Hex => {
            let [r, g, b] = colors::rgb(word)?;
            format!("{}\n\n`Color` · RGB `({r}, {g}, {b})`", code(word))
        }
        K::Number(number) => number_markdown(word, number),
        K::Name => format!("{}\n\n{}", code(word), docs::animation(word)?),
        K::Text | K::Quote | K::Eof | K::Invalid => return None,
        _ => format!("{}\n\n{}", code(word), docs::keyword(word)?),
    };
    Some(Hover { markdown, span })
}

fn number_markdown(word: &str, number: recs::syntax::ast::Number) -> String {
    use recs::syntax::ast::Number as N;
    let ty = match number {
        N::Integer | N::Generated(_) | N::Iteration { .. } => {
            "i32 (or the type the context requires)"
        }
        N::Decimal => "f64 (or the float type the context requires)",
        N::I8 => "i8",
        N::I16 => "i16",
        N::I32 => "i32",
        N::I64 => "i64",
        N::U8 => "u8",
        N::U16 => "u16",
        N::U32 => "u32",
        N::U64 => "u64",
        N::Degrees | N::F32 | N::GeneratedF32(_) => "f32",
        N::F64 => "f64",
        N::GeneratedDuration(_)
        | N::Nanoseconds
        | N::Microseconds
        | N::Milliseconds
        | N::Seconds => "duration",
    };
    let mut out = format!("{}\n\nType: `{ty}`", code(word));
    let scale = match number {
        N::Nanoseconds => Some((2, 1.0)),
        N::Microseconds => Some((2, 1e3)),
        N::Milliseconds => Some((2, 1e6)),
        N::Seconds => Some((1, 1e9)),
        _ => None,
    };
    if let Some((suffix, factor)) = scale {
        let digits = &word[..word.len() - suffix];
        if let Ok(value) = digits.parse::<f64>() {
            let ns = value * factor;
            let hz = if ns > 0.0 {
                format!(" · {:.2} Hz", 1e9 / ns)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "\n\n= {} ns · {} s{hz}",
                group(ns),
                trim_float(ns / 1e9)
            ));
        }
    }
    out
}

fn group(value: f64) -> String {
    if value.fract() != 0.0 {
        return format!("{value}");
    }
    let digits = format!("{}", value as u128);
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(ch);
    }
    out
}

fn trim_float(value: f64) -> String {
    let text = format!("{value:.9}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
