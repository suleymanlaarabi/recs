//! Inlay hints and signature help.

use recs::ir::Type;

use crate::docs;
use crate::model::*;

pub struct Hint {
    pub offset: u32,
    pub label: String,
    pub parameter: bool,
}

pub fn inlay_hints(ix: &Index, text: &str, range: Span) -> Vec<Hint> {
    let mut out = Vec::new();
    let annotated = |end: u32| text[end as usize..].trim_start().starts_with(':');
    // Inferred types of locals and globals.
    for local in &ix.locals {
        if local.span.is_empty() || !range.contains(local.span.start) || local.ty == Type::Error {
            continue;
        }
        let show = match local.kind {
            LocalKind::Let | LocalKind::Mut | LocalKind::Alias => true,
            // Named query loops: `for pos, vel in Movable`.
            LocalKind::Binding => !annotated(local.span.end) && !is_pair_target(ix, local),
            _ => false,
        };
        if show && !annotated(local.span.end) {
            out.push(Hint {
                offset: local.span.end,
                label: format!(": {}", ix.display(local.ty)),
                parameter: false,
            });
        }
    }
    for (_, d) in ix.source_declarations() {
        if matches!(d.kind, DefKind::Mut | DefKind::Const | DefKind::Derive)
            && range.contains(d.name_span.start)
            && d.ty != Type::Error
            && !annotated(d.name_span.end)
        {
            out.push(Hint {
                offset: d.name_span.end,
                label: format!(": {}", ix.display(d.ty)),
                parameter: false,
            });
        }
    }
    // Parameter and field names at call sites and positional initializers.
    for call in &ix.calls {
        if call.span.end < range.start || call.span.start > range.end {
            continue;
        }
        let names = parameter_names(ix, &call.callee);
        if names.len() < 2 && !matches!(call.callee, Callee::Record(_)) {
            continue;
        }
        for (arg, name) in call.args.iter().zip(&names) {
            if arg.name.is_some() || arg.plain.as_deref() == Some(name.as_str()) || name.is_empty()
            {
                continue;
            }
            out.push(Hint {
                offset: arg.span.start,
                label: format!("{name}:"),
                parameter: true,
            });
        }
    }
    out.sort_by_key(|h| h.offset);
    out
}

fn is_pair_target(ix: &Index, local: &Local) -> bool {
    let first = ix.refs.partition_point(|r| r.span.start < local.span.start);
    local.ty == Type::Entity
        && ix.refs[first..]
            .iter()
            .take_while(|r| r.span.start == local.span.start)
            .any(|r| r.span == local.span && r.want == Want::PairTarget)
}

fn parameter_names(ix: &Index, callee: &Callee) -> Vec<String> {
    match callee {
        Callee::Function { signature, .. } => ix
            .def(*signature)
            .params
            .iter()
            .map(|&p| ix.local(p).name.clone())
            .collect(),
        Callee::Record(def) => ix
            .def(*def)
            .members
            .iter()
            .map(|&m| ix.def(m).name.clone())
            .collect(),
        Callee::Builtin(_) | Callee::Add | Callee::Remove => Vec::new(),
    }
}

pub struct Signature {
    pub label: String,
    pub doc: Option<String>,
    /// Byte ranges of each parameter inside `label`.
    pub params: Vec<(u32, u32)>,
    pub active: u32,
}

pub fn signature_help(ix: &Index, text: &str, offset: u32) -> Option<Signature> {
    // The innermost call whose delimiters surround the cursor.
    let Some(call) = ix
        .calls
        .iter()
        .filter(|c| c.span.start < offset && offset < c.span.end.max(c.span.start + 1))
        .min_by_key(|c| c.span.len())
    else {
        return crate::complete::animation::signature(ix, text, offset);
    };
    let (prefix, params, suffix, doc): (String, Vec<String>, String, Option<String>) =
        match &call.callee {
            Callee::Function { def, signature } => {
                let d = ix.def(*def);
                let params = ix
                    .def(*signature)
                    .params
                    .iter()
                    .map(|&id| ix.parameter_label(id))
                    .collect();
                let result = ix.function_result(d.ty);
                (
                    format!("fn {}(", d.name),
                    params,
                    format!("){result}"),
                    d.doc.clone(),
                )
            }
            Callee::Record(def) => {
                let d = ix.def(*def);
                let params = d
                    .members
                    .iter()
                    .map(|&m| {
                        let f = ix.def(m);
                        let default = if f.default { " = …" } else { "" };
                        format!("{}: {}{default}", f.name, ix.display(f.ty))
                    })
                    .collect();
                let brace = text.as_bytes().get(call.span.start as usize) == Some(&b'{');
                if brace {
                    (format!("{} {{", d.name), params, "}".into(), d.doc.clone())
                } else {
                    (format!("{}(", d.name), params, ")".into(), d.doc.clone())
                }
            }
            Callee::Builtin(builtin) => {
                let (signature, doc) = docs::builtin(*builtin);
                let open = signature.find('(')?;
                let close = signature.rfind(')')?;
                let params = signature[open + 1..close]
                    .split(", ")
                    .map(str::to_owned)
                    .collect();
                (
                    signature[..=open].to_owned(),
                    params,
                    signature[close..].to_owned(),
                    Some(doc.to_owned()),
                )
            }
            Callee::Add => (
                "add(".into(),
                vec![
                    "component | (Relation, target)".into(),
                    "data: {fields}".into(),
                ],
                ")".into(),
                Some(docs::builtin(Builtin::Add).1.into()),
            ),
            Callee::Remove => (
                "remove(".into(),
                vec!["component | (Relation, target)".into()],
                ")".into(),
                Some(docs::builtin(Builtin::Remove).1.into()),
            ),
        };
    let active = active_argument(text, call, offset, &params);
    Some(make_signature(prefix, params, suffix, doc, active))
}

pub(crate) fn make_signature(
    prefix: String,
    params: Vec<String>,
    suffix: String,
    doc: Option<String>,
    active: u32,
) -> Signature {
    let mut label = prefix;
    let mut ranges = Vec::new();
    for (i, param) in params.iter().enumerate() {
        if i > 0 {
            label.push_str(", ");
        }
        let start = label.len() as u32;
        label.push_str(param);
        ranges.push((start, label.len() as u32));
    }
    label.push_str(&suffix);
    Signature {
        label,
        doc,
        params: ranges,
        active,
    }
}

fn active_argument(text: &str, call: &CallSite, offset: u32, params: &[String]) -> u32 {
    let start = call.span.start as usize + 1;
    let end = (offset as usize).min(text.len());
    let mut depth = 0i32;
    let mut commas = 0u32;
    let mut in_string = false;
    let mut segment_start = start;
    let bytes = text.as_bytes();
    let mut i = start;
    while i < end {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            b'(' | b'[' | b'{' if !in_string => depth += 1,
            b')' | b']' | b'}' if !in_string => depth -= 1,
            b',' if !in_string && depth == 0 => {
                commas += 1;
                segment_start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    // `name: value` selects the parameter by name.
    let segment = text[segment_start..end].trim_start();
    if let Some((name, _)) = segment.split_once(':')
        && let Some(position) = params
            .iter()
            .position(|p| p.split(':').next() == Some(name.trim()))
    {
        return position as u32;
    }
    commas
}
