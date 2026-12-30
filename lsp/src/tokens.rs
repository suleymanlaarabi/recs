//! Semantic tokens: each name colored by what it resolves to. Keywords,
//! literals and comments come from the tree-sitter grammar.

use lsp_types::{SemanticToken, SemanticTokenModifier, SemanticTokenType, SemanticTokensLegend};

use crate::model::*;
use crate::text::Lines;

pub const TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::NAMESPACE,      // 0 phase
    SemanticTokenType::TYPE,           // 1 primitive, prefab
    SemanticTokenType::CLASS,          // 2 relation
    SemanticTokenType::ENUM,           // 3 state
    SemanticTokenType::INTERFACE,      // 4 tag
    SemanticTokenType::STRUCT,         // 5 component, projection
    SemanticTokenType::TYPE_PARAMETER, // 6 query
    SemanticTokenType::PARAMETER,      // 7
    SemanticTokenType::VARIABLE,       // 8
    SemanticTokenType::PROPERTY,       // 9 field
    SemanticTokenType::ENUM_MEMBER,    // 10 variant
    SemanticTokenType::EVENT,          // 11
    SemanticTokenType::FUNCTION,       // 12
    SemanticTokenType::METHOD,         // 13 system, handler, built-in method
];

pub const MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,     // 1
    SemanticTokenModifier::READONLY,        // 2
    SemanticTokenModifier::STATIC,          // 4
    SemanticTokenModifier::DEFAULT_LIBRARY, // 8
    SemanticTokenModifier::MODIFICATION,    // 16
];

const DECLARATION: u32 = 1;
const READONLY: u32 = 2;
const STATIC: u32 = 4;
const LIBRARY: u32 = 8;
const MODIFICATION: u32 = 16;

pub fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: TYPES.to_vec(),
        token_modifiers: MODIFIERS.to_vec(),
    }
}

fn classify(ix: &Index, reference: &Ref) -> Option<(u32, u32)> {
    let (ty, mut modifiers) = match reference.target {
        Target::Def(def) => match ix.def(def).kind {
            DefKind::Phase => (0, 0),
            DefKind::Prefab => (1, 0),
            DefKind::Relation => (2, 0),
            DefKind::State | DefKind::Enum => (3, 0),
            DefKind::Tag => (4, 0),
            DefKind::Struct | DefKind::Projection => (5, 0),
            DefKind::Query => (6, 0),
            DefKind::Const => (8, READONLY | STATIC),
            DefKind::Entity => (8, READONLY | STATIC),
            DefKind::Mut => (8, STATIC),
            DefKind::Derive => (8, READONLY | STATIC),
            DefKind::Field => (9, 0),
            DefKind::Variant => (10, 0),
            DefKind::Event => (11, 0),
            DefKind::Animation | DefKind::Function => (12, 0),
            DefKind::System | DefKind::Handler => (13, 0),
        },
        Target::Local(local) => match ix.local(local).kind {
            LocalKind::Param | LocalKind::ParamRef => (7, READONLY),
            LocalKind::ParamMut => (7, 0),
            LocalKind::Let | LocalKind::SceneIteration => (8, READONLY),
            _ => (8, 0),
        },
        Target::Builtin(builtin) => match builtin {
            Builtin::Startup | Builtin::Update | Builtin::Shutdown => (0, LIBRARY),
            Builtin::Engine => (0, LIBRARY),
            Builtin::WindowSize | Builtin::LookAtProperty => (9, LIBRARY),
            Builtin::SurfaceAxis => (8, LIBRARY | READONLY),
            Builtin::Type => (1, LIBRARY),
            Builtin::Time => (8, LIBRARY | READONLY),
            Builtin::Delta | Builtin::Elapsed | Builtin::Spent | Builtin::Dt => {
                (9, LIBRARY | READONLY)
            }
            Builtin::Seconds | Builtin::Add | Builtin::Remove => (13, LIBRARY),
            _ => (12, LIBRARY),
        },
        Target::Unresolved if reference.access == Access::Decl => (8, 0),
        Target::Unresolved => return None,
    };
    if matches!(reference.target, Target::Def(def) if ix.def(def).library) {
        modifiers |= LIBRARY;
    }
    match reference.access {
        Access::Decl => modifiers |= DECLARATION,
        Access::Write => modifiers |= MODIFICATION,
        Access::Read => {}
    }
    Some((ty, modifiers))
}

pub fn encode(ix: &Index, text: &str, lines: &Lines, range: Option<Span>) -> Vec<SemanticToken> {
    let mut out = Vec::with_capacity(ix.refs.len());
    let (mut line, mut column) = (0u32, 0u32);
    let mut previous: Option<Span> = None;
    for (index, reference) in ix.refs.iter().enumerate() {
        if reference.span.is_empty() || previous == Some(reference.span) {
            continue;
        }
        if let Some(range) = range
            && (reference.span.end < range.start || reference.span.start > range.end)
        {
            continue;
        }
        // References sharing a span are adjacent: the best resolved one wins.
        let best = ix.refs[index..]
            .iter()
            .take_while(|r| r.span == reference.span)
            .max_by_key(|r| r.rank())
            .unwrap_or(reference);
        let Some((ty, modifiers)) = classify(ix, best) else {
            continue;
        };
        previous = Some(reference.span);
        let start = lines.position(text, reference.span.start);
        let end = lines.position(text, reference.span.end);
        if start.line != end.line {
            continue;
        }
        let delta_line = start.line - line;
        let delta_start = if delta_line == 0 {
            start.character - column
        } else {
            start.character
        };
        out.push(SemanticToken {
            delta_line,
            delta_start,
            length: end.character - start.character,
            token_type: ty,
            token_modifiers_bitset: modifiers,
        });
        line = start.line;
        column = start.character;
    }
    out
}
