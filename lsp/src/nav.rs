//! Definitions, references, rename, symbols and folding.

use recs::ir::Type;

use crate::model::*;

/// The symbol at `offset`, if it resolves to a declaration or a local.
pub fn symbol_at(ix: &Index, offset: u32) -> Option<(Target, Span)> {
    let reference = &ix.refs[ix.ref_at(offset)?];
    matches!(reference.target, Target::Def(_) | Target::Local(_))
        .then_some((reference.target, reference.span))
}

pub enum Destination {
    Source(Span),
    Engine(Option<DefId>),
    /// A name in an imported file, in that file's offsets.
    Import(std::path::PathBuf, Span),
}

pub fn definition(ix: &Index, offset: u32) -> Option<Destination> {
    if ix.engine_import.is_some_and(|span| span.contains(offset)) {
        return Some(Destination::Engine(None));
    }
    if let Some((_, path)) = ix
        .direct_imports
        .iter()
        .find(|(span, _)| span.contains(offset))
    {
        return Some(Destination::Import(path.clone(), Span { start: 0, end: 0 }));
    }
    match symbol_at(ix, offset)?.0 {
        Target::Def(def) => Some(location(ix, def)),
        Target::Local(local) => Some(Destination::Source(ix.local(local).span)),
        _ => None,
    }
}

pub fn type_definition(ix: &Index, offset: u32) -> Option<Destination> {
    let ty = match symbol_at(ix, offset)?.0 {
        Target::Local(local) => ix.local(local).ty,
        Target::Def(def) => match ix.def(def).kind {
            DefKind::Variant => return ix.def(def).parent.map(|p| location(ix, p)),
            DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection => {
                return Some(location(ix, def));
            }
            DefKind::Entity | DefKind::Prefab => {
                return ix.scene_bases.get(&def).map(|&base| location(ix, base));
            }
            _ => ix.def(def).ty,
        },
        _ => Type::Error,
    };
    ix.record(ty).map(|def| location(ix, def))
}

fn location(ix: &Index, def: DefId) -> Destination {
    let d = ix.def(def);
    match &d.origin {
        Some(origin) => Destination::Import(ix.imports[origin.file as usize].clone(), origin.name),
        None if d.library => Destination::Engine(Some(def)),
        None => Destination::Source(d.name_span),
    }
}

/// Every occurrence of the symbol at `offset`, declaration included.
pub fn occurrences(ix: &Index, offset: u32) -> Vec<(Span, Access)> {
    let Some((target, _)) = symbol_at(ix, offset) else {
        return Vec::new();
    };
    let mut out: Vec<(Span, Access)> = ix
        .refs
        .iter()
        .filter(|r| r.target == target)
        .map(|r| (r.span, r.access))
        .collect();
    out.sort_by_key(|(s, _)| (s.start, s.end));
    out.dedup_by_key(|(s, _)| *s);
    out
}

pub enum RenameError {
    NotRenamable,
    Invalid(&'static str),
    Conflict(String),
}

pub fn prepare_rename(ix: &Index, offset: u32) -> Option<Span> {
    let (target, span) = symbol_at(ix, offset)?;
    let name = match target {
        Target::Def(def) if !ix.def(def).external() => &ix.def(def).name,
        Target::Local(local) => &ix.local(local).name,
        _ => return None,
    };
    (!name.is_empty()).then_some(span)
}

pub fn rename(ix: &Index, offset: u32, new_name: &str) -> Result<Vec<Span>, RenameError> {
    let Some((target, _)) = symbol_at(ix, offset) else {
        return Err(RenameError::NotRenamable);
    };
    if matches!(target, Target::Def(def) if ix.def(def).external()) {
        return Err(RenameError::NotRenamable);
    }
    if !is_identifier(new_name) {
        return Err(RenameError::Invalid("not a valid identifier"));
    }
    if crate::docs::keyword(new_name).is_some() {
        return Err(RenameError::Invalid("this name is a reserved keyword"));
    }
    if primitive(new_name).is_some()
        || Builtin::value(new_name).is_some()
        || Builtin::phase(new_name).is_some()
    {
        return Err(RenameError::Invalid(
            "this name is reserved by the language",
        ));
    }
    match target {
        Target::Def(def) => {
            let d = ix.def(def);
            let conflict = match d.parent {
                // Members share a namespace with their siblings only.
                Some(parent) => ix.member(parent, new_name).filter(|&m| m != def),
                None => ix.lookup(new_name).filter(|&g| g != def),
            };
            if let Some(other) = conflict {
                return Err(RenameError::Conflict(format!(
                    "`{new_name}` already names the {} declared here",
                    ix.def(other).kind.describe()
                )));
            }
        }
        Target::Local(local) => {
            let l = ix.local(local);
            let clash = ix.locals.iter().enumerate().any(|(i, other)| {
                i as LocalId != local
                    && other.owner == l.owner
                    && other.name == new_name
                    && (other.scope.contains(l.span.start) || l.scope.contains(other.span.start))
            });
            if clash {
                return Err(RenameError::Conflict(format!(
                    "`{new_name}` is already visible in this scope"
                )));
            }
        }
        _ => return Err(RenameError::NotRenamable),
    }
    Ok(occurrences(ix, offset)
        .into_iter()
        .map(|(s, _)| s)
        .collect())
}

fn is_identifier(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

pub struct Symbol {
    pub name: String,
    pub detail: Option<String>,
    pub kind: DefKind,
    pub full: Span,
    pub selection: Span,
    pub children: Vec<Symbol>,
}

pub fn symbols(ix: &Index, text: &str) -> Vec<Symbol> {
    ix.source_declarations()
        .map(|(id, d)| {
            let name = if d.name.is_empty() {
                // Anonymous handlers and hooks: show their trigger.
                let head = &text[d.head.start as usize..d.head.end as usize];
                head.split_whitespace()
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                d.name.clone()
            };
            let detail = match d.kind {
                DefKind::Const | DefKind::Mut | DefKind::Derive if d.ty != Type::Error => {
                    Some(ix.display(d.ty))
                }
                DefKind::Function => Some(
                    crate::hover::signature(ix, text, id)
                        .trim_start_matches("fn ")
                        .trim_start_matches(&d.name)
                        .to_owned(),
                ),
                _ => Some(d.kind.describe().to_owned()),
            };
            let children = d
                .members
                .iter()
                .map(|&m| {
                    let member = ix.def(m);
                    Symbol {
                        name: member.name.clone(),
                        detail: (member.ty != Type::Error).then(|| ix.display(member.ty)),
                        kind: member.kind,
                        full: member.full,
                        selection: member.name_span,
                        children: Vec::new(),
                    }
                })
                .collect();
            let selection = if d.name.is_empty() {
                d.head
            } else {
                d.name_span
            };
            Symbol {
                name,
                detail,
                kind: d.kind,
                full: d.full,
                selection,
                children,
            }
        })
        .collect()
}
