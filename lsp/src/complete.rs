//! Context-aware completion.
//!
//! The cursor gets a placeholder identifier and the text is indexed again: the
//! role recorded for the placeholder says what may appear there. Tokens before
//! the cursor provide context when the parser cannot recover a declaration.

pub(crate) mod animation;
mod imports;

use std::collections::HashMap;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionItemLabelDetails, CompletionTextEdit,
    Documentation, InsertTextFormat, MarkupContent, MarkupKind, TextEdit,
};
use recs::ir::Type;
use recs::source::{FileId, Source};
use recs::syntax::TokenKind as K;

use crate::docs;
use crate::index::{self, CURSOR};
use crate::model::*;
use crate::text::Lines;

pub struct Request<'a> {
    pub text: &'a str,
    pub offset: u32,
    pub lines: &'a Lines,
    pub snippets: bool,
    /// The file on disk, which places the buffer in its program.
    pub path: Option<&'a std::path::Path>,
}

pub fn complete(request: &Request<'_>) -> Vec<CompletionItem> {
    let text = request.text;
    let offset = (request.offset as usize).min(text.len()) as u32;
    let Ok(source) = Source::new(FileId(0), "", text) else {
        return Vec::new();
    };
    if !text.is_char_boundary(offset as usize) {
        return Vec::new();
    }
    if let Some(items) = imports::complete(request, &source, offset) {
        return items;
    }
    let tokens = recs::syntax::tokens(&source);
    if in_comment_or_string(text, offset, &tokens) {
        return Vec::new();
    }
    // A module name needs no analysis of the program.
    let (ix, patched) = match fallback(text, offset, &tokens, &Index::default()) {
        Some(completion) if matches!(completion.role, Role::Import) => (
            Index {
                completion: Some(completion),
                ..Index::default()
            },
            text.to_owned(),
        ),
        _ => context(request.path, text, offset, &tokens),
    };
    let Some(completion) = &ix.completion else {
        return Vec::new();
    };
    let animation = ix
        .engine_import
        .and_then(|_| animation::context(text, &tokens, completion.span.start));
    let edit_end = if animation.is_some()
        || matches!(completion.role, Role::Import | Role::EntityChildren(_))
    {
        let index = tokens.partition_point(|token| token.end <= offset && token.kind != K::Eof);
        tokens
            .get(index)
            .filter(|token| token.kind == K::Name && token.start == completion.span.start)
            .map_or(offset, |token| token.end)
    } else {
        offset
    };
    let mut c = Collector {
        ix: &ix,
        text: &patched,
        offset,
        completion,
        items: Vec::new(),
        snippets: request.snippets,
        after: text[edit_end as usize..].trim_start_matches([' ', '\t']),
    };
    if animation.is_some_and(|words| c.animation(&words)) {
        // The animation collector owns bracket insertion and replacement.
        return c.finish(request, &tokens, edit_end, false);
    }
    if ix.persist
        && let Some(prefix) = text[..completion.span.start as usize]
            .trim_end()
            .strip_suffix('.')
    {
        let group = prefix
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        let methods: &[&str] = match group {
            "settings" => &["begin", "apply", "cancel", "reset", "reset_all", "flush"],
            "profile" => &["create", "select", "delete", "flush", "at"],
            "save" => &[
                "create", "load", "commit", "close", "discard", "delete", "autosave", "at",
                "exists", "copy", "mark", "undo", "redo", "forget",
            ],
            _ => &[],
        };
        let properties: &[&str] = match group {
            "settings" => &["dirty", "editing"],
            "profile" => &["ready", "current", "dirty", "count"],
            "save" => &[
                "active",
                "current",
                "dirty",
                "saving",
                "progress",
                "count",
                "undo_count",
                "redo_count",
            ],
            _ => &[],
        };
        for property in properties {
            c.add(*property, CompletionItemKind::FIELD, 990);
        }
        for method in methods {
            c.add(*method, CompletionItemKind::METHOD, 990);
        }
        let mut matched = !methods.is_empty();
        for (&id, key) in &ix.persistent {
            if let Some((owner, name)) = key.split_once('.')
                && owner == group
            {
                c.add(name, CompletionItemKind::FIELD, 990).detail =
                    Some(ix.display(ix.def(id).ty));
                matched = true;
            }
        }
        if matched {
            return c.finish(request, &tokens, edit_end, true);
        }
    }
    c.collect();
    c.finish(request, &tokens, edit_end, true)
}

/// Index the text with the cursor placeholder and return the context.
fn context(
    path: Option<&std::path::Path>,
    text: &str,
    offset: u32,
    tokens: &[recs::syntax::Token],
) -> (Index, String) {
    let at = offset as usize;
    let patched = format!("{}{CURSOR}{}", &text[..at], &text[at..]);
    let mut ix = index::build(path, &patched, Some(offset));
    if ix.completion.is_none() {
        ix.completion = fallback(text, offset, tokens, &ix);
    }
    (ix, patched)
}

fn in_comment_or_string(text: &str, offset: u32, tokens: &[recs::syntax::Token]) -> bool {
    let index = tokens.partition_point(|t| t.end < offset);
    if let Some(token) = tokens.get(index)
        && token.kind == K::Text
        && token.start < offset
        && offset <= token.end
    {
        return true;
    }
    // Comments live between tokens.
    let gap_start = if index == 0 {
        0
    } else {
        tokens[index - 1].end.min(offset) as usize
    };
    let mut gap = text[gap_start..offset as usize].trim_start();
    while let Some(comment) = gap.strip_prefix("//").or_else(|| gap.strip_prefix("/*")) {
        let end = if gap.starts_with("//") {
            comment.find(['\r', '\n']).map(|end| end + 1)
        } else {
            comment.find("*/").map(|end| end + 2)
        };
        let Some(end) = end else {
            return true;
        };
        gap = comment[end..].trim_start();
    }
    false
}

// ----- token fallback --------------------------------------------------------------

fn fallback(
    text: &str,
    offset: u32,
    tokens: &[recs::syntax::Token],
    ix: &Index,
) -> Option<Completion> {
    // The lexer always appends a zero-width EOF token.
    let tokens = &tokens[..tokens.len() - 1];
    let mut end = tokens.partition_point(|t| t.end <= offset);
    let mut start = offset;
    if end > 0 {
        let last = tokens[end - 1];
        let word = &text[last.start as usize..last.end as usize];
        if last.end == offset
            && word
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            start = last.start;
            end -= 1;
        }
    }
    if let Some(token) = tokens.get(end)
        && token.kind == K::Name
        && token.start < offset
        && offset < token.end
    {
        start = token.start;
    }
    let before = &tokens[..end];
    let kind = |i: usize| before.get(before.len().wrapping_sub(i + 1)).map(|t| t.kind);
    // Structure: bracket depth and the declaration keyword at depth zero.
    let mut depth = 0i32;
    let mut parens: Vec<usize> = Vec::new();
    let mut decl: Option<(usize, K)> = None;
    for (i, token) in before.iter().enumerate() {
        match token.kind {
            K::LBrace | K::Interpolate => depth += 1,
            K::RBrace | K::InterpolationEnd => depth -= 1,
            K::LParen => parens.push(i),
            K::RParen => {
                parens.pop();
            }
            k if depth == 0 && is_decl_keyword(k) => {
                decl = Some((i, k));
                parens.clear();
            }
            K::Name
                if depth == 0
                    && i + 1 < before.len()
                    && matches!(before[i + 1].kind, K::LBrace | K::Colon)
                    && decl.is_none_or(|(d, _)| d + 1 != i) =>
            {
                decl = Some((i, K::Name));
            }
            _ => {}
        }
    }
    let header = depth == 0 && decl.is_some_and(|(_, k)| matches!(k, K::System | K::On | K::Phase));
    let paren_owner = parens.last().map(|&p| {
        (
            p,
            before.get(p.wrapping_sub(1)).map(|t| t.kind),
            before.get(p.wrapping_sub(2)).map(|t| t.kind),
        )
    });
    let in_terms = paren_owner.is_some_and(|(_, k1, k2)| {
        k1 == Some(K::For)
            || (k1 == Some(K::Name) && matches!(k2, Some(K::Query)))
            || (k1 == Some(K::For) && k2 == Some(K::Name))
    });
    let in_body =
        depth > 0 && decl.is_some_and(|(_, k)| matches!(k, K::System | K::On | K::Fn | K::Derive));
    let expr = |statement: bool| Role::Expr {
        expect: Type::Error,
        statement,
        condition: false,
    };
    let role = match kind(0) {
        None => Role::DeclStart,
        Some(K::Name)
            if depth == 0
                && paren_owner.is_none()
                && before.last().is_some_and(|token| {
                    &text[token.start as usize..token.end as usize] == "use" && token.end < start
                }) =>
        {
            Role::Import
        }
        Some(K::Dot) => member_role(text, before, ix),
        Some(K::In) if header => Role::Phase,
        Some(K::In) => Role::Query,
        Some(K::Before | K::After) => Role::OrderTarget,
        Some(K::On) if depth > 0 => Role::EntityTrigger,
        Some(K::On) => Role::OnTrigger,
        Some(K::Enter | K::Exit | K::Transition) => Role::State,
        Some(K::Emit) => Role::Event,
        Some(K::Spawn) => Role::Prefab,
        Some(K::As) if header => Role::NewName,
        Some(K::As) => Role::Type {
            cast: true,
            borrow: false,
        },
        Some(K::Colon) if in_terms => Role::Term,
        Some(K::Colon) if depth == 0 && matches!(decl, Some((_, K::Name | K::Prefab))) => {
            Role::Prefab
        }
        Some(K::LParen) if kind(1) == Some(K::Name) && kind(2) == Some(K::On) => {
            let event = before[before.len() - 2];
            Role::EventBinding {
                event: text[event.start as usize..event.end as usize].to_owned(),
            }
        }
        Some(K::Colon)
            if depth > 0 && !in_body || matches!(decl, Some((_, K::Name | K::Prefab))) =>
        {
            Role::Expr {
                expect: Type::Error,
                statement: false,
                condition: false,
            }
        }
        Some(K::Colon) => Role::Type {
            cast: false,
            borrow: paren_owner.is_some_and(|(_, _, k2)| k2 == Some(K::Fn)),
        },
        Some(K::Amp) if paren_owner.is_some_and(|(_, _, k2)| k2 == Some(K::Fn)) => Role::Type {
            cast: false,
            borrow: true,
        },
        Some(K::Mut)
            if kind(1) == Some(K::Amp)
                && paren_owner.is_some_and(|(_, _, k2)| k2 == Some(K::Fn)) =>
        {
            Role::Type {
                cast: false,
                borrow: true,
            }
        }
        Some(K::Arrow) => Role::Type {
            cast: false,
            borrow: false,
        },
        Some(K::LBracket) => Role::AccessKey,
        Some(K::When | K::And | K::Or | K::Bang) if header || !in_body => Role::Expr {
            expect: Type::Bool,
            statement: false,
            condition: true,
        },
        Some(K::Changed) => Role::ChangedPath,
        Some(K::If | K::While) => Role::Expr {
            expect: Type::Bool,
            statement: false,
            condition: true,
        },
        Some(K::Let) if kind(1) == Some(K::If) => Role::NewName,
        Some(K::Equal) if kind(2) == Some(K::Let) && kind(3) == Some(K::If) => expr(false),
        Some(
            K::Return
            | K::Despawn
            | K::Equal
            | K::PlusEq
            | K::MinusEq
            | K::StarEq
            | K::SlashEq
            | K::PercentEq,
        ) => expr(false),
        Some(K::Every) => return None,
        Some(K::For) if in_body => Role::LoopStart,
        Some(K::For) => return None,
        Some(K::Let | K::Mut) if in_body => Role::NewName,
        Some(k) if is_decl_keyword(k) => Role::NewName,
        Some(K::Exclusive | K::Acyclic) => Role::RelationModifier,
        Some(K::RParen) if decl.is_some_and(|(_, k)| k == K::Relation) && depth == 0 => {
            Role::RelationModifier
        }
        Some(K::LParen | K::Comma) if in_terms => Role::Term,
        Some(K::Name | K::RParen | K::Number(_)) if header => {
            let (index, decl_kind) = decl.unwrap();
            let kind = match decl_kind {
                K::System => HeaderKind::System,
                K::Phase => HeaderKind::Phase,
                _ if matches!(
                    before.get(index + 1).map(|t| t.kind),
                    Some(K::Enter | K::Exit)
                ) =>
                {
                    HeaderKind::Hook
                }
                _ => HeaderKind::Handler,
            };
            let mut next = 0;
            for token in &before[index..] {
                next = match token.kind {
                    K::As => 1,
                    K::In => 2,
                    K::For => 3,
                    K::Every => 4,
                    K::When => 5,
                    K::Before | K::After => 5,
                    _ => next,
                };
            }
            Role::Clause { kind, next }
        }
        Some(K::LBrace)
            if kind(1) == Some(K::Spawn)
                || (kind(1) == Some(K::Name) && kind(2) == Some(K::Spawn)) =>
        {
            Role::WorldKey {
                listed: Vec::new(),
                properties: Vec::new(),
            }
        }
        Some(K::LBrace) if matches!(decl, Some((_, K::Name | K::Prefab))) && depth == 1 => {
            Role::WorldKey {
                listed: Vec::new(),
                properties: Vec::new(),
            }
        }
        Some(K::LBrace | K::RBrace | K::Semicolon) if depth == 0 => Role::DeclStart,
        Some(K::LBrace | K::RBrace | K::Semicolon) if in_body => expr(true),
        Some(_) if depth == 0 && !header && paren_owner.is_none() => Role::DeclStart,
        Some(_) => expr(false),
    };
    let def = ix.def_at(offset);
    let locals = ix
        .locals
        .iter()
        .enumerate()
        .filter(|(_, l)| l.span.end <= offset && l.scope.start <= offset && offset <= l.scope.end)
        .filter(|(_, l)| def.is_none() || l.owner == def)
        .map(|(i, _)| i as LocalId)
        .collect();
    Some(Completion {
        role,
        span: Span::new(start, offset),
        locals,
        def,
        in_loop: true,
        in_function: def.is_some_and(|d| ix.def(d).kind == DefKind::Function),
    })
}

fn is_decl_keyword(kind: K) -> bool {
    matches!(
        kind,
        K::Struct
            | K::Tag
            | K::Relation
            | K::Event
            | K::Const
            | K::Prefab
            | K::Fn
            | K::Query
            | K::State
            | K::Phase
            | K::System
            | K::On
            | K::Derive
    )
}

fn member_role(text: &str, before: &[recs::syntax::Token], ix: &Index) -> Role {
    let unknown = Role::Member {
        base: Type::Error,
        state: None,
        time: false,
    };
    let Some(receiver) = before.len().checked_sub(2).map(|i| before[i]) else {
        return unknown;
    };
    if receiver.kind != K::Name {
        return unknown;
    }
    // A half-written statement can be absent from the partial AST.
    let mut first = before.len() - 2;
    while first >= 2 && before[first - 1].kind == K::Dot && before[first - 2].kind == K::Name {
        first -= 2;
    }
    let spelling = |i: usize| &text[before[i].start as usize..before[i].end as usize];
    if let Some(root) = ix.lookup(spelling(first))
        && ix.def(root).kind == DefKind::Entity
        && !ix.locals.iter().any(|l| {
            l.name == spelling(first)
                && l.scope.start <= receiver.start
                && receiver.end <= l.scope.end
        })
        && let Some(owner) = (first + 2..before.len() - 1)
            .step_by(2)
            .try_fold(root, |owner, i| {
                ix.scene_children.get(&owner)?.get(spelling(i)).copied()
            })
    {
        return Role::EntityChildren(owner);
    }
    let name = &text[receiver.start as usize..receiver.end as usize];
    let span = Span::new(receiver.start, receiver.end);
    if let Some(r) = ix.refs.iter().find(|r| r.span == span) {
        let base = match r.target {
            Target::Local(l) => ix.local(l).ty,
            Target::Def(d) if ix.def(d).kind == DefKind::Query => return Role::QueryMember,
            Target::Def(d) if ix.def(d).kind == DefKind::State => {
                return Role::Member {
                    base: Type::Error,
                    state: Some(d),
                    time: false,
                };
            }
            Target::Def(d) => match ix.def(d).kind {
                DefKind::Entity => Type::Entity,
                _ => ix.def(d).ty,
            },
            Target::Builtin(Builtin::Time) => {
                return Role::Member {
                    base: Type::Error,
                    state: None,
                    time: true,
                };
            }
            Target::Builtin(Builtin::Delta | Builtin::Elapsed | Builtin::Spent | Builtin::Step) => {
                Type::Duration
            }
            _ => Type::Error,
        };
        return Role::Member {
            base,
            state: None,
            time: false,
        };
    }
    match name {
        "time" => Role::Member {
            base: Type::Error,
            state: None,
            time: true,
        },
        _ => match ix.lookup(name) {
            Some(d) if ix.def(d).kind == DefKind::Query => Role::QueryMember,
            Some(d) if ix.def(d).kind == DefKind::State => Role::Member {
                base: Type::Error,
                state: Some(d),
                time: false,
            },
            Some(d) if ix.def(d).kind == DefKind::Entity => Role::Member {
                base: Type::Entity,
                state: None,
                time: false,
            },
            Some(d) => Role::Member {
                base: ix.def(d).ty,
                state: None,
                time: false,
            },
            None => unknown,
        },
    }
}

// ----- items ------------------------------------------------------------------------

struct Item {
    label: String,
    kind: CompletionItemKind,
    detail: Option<String>,
    description: Option<String>,
    doc: Option<String>,
    insert: Option<String>,
    snippet: bool,
    score: i32,
    filter: Option<String>,
}

struct Collector<'a> {
    ix: &'a Index,
    text: &'a str,
    offset: u32,
    completion: &'a Completion,
    items: Vec<Item>,
    snippets: bool,
    after: &'a str,
}

impl Collector<'_> {
    fn add(&mut self, label: impl Into<String>, kind: CompletionItemKind, score: i32) -> &mut Item {
        self.items.push(Item {
            label: label.into(),
            kind,
            detail: None,
            description: None,
            doc: None,
            insert: None,
            snippet: false,
            score,
            filter: None,
        });
        self.items.last_mut().unwrap()
    }

    /// Code block with the declaration header, plus its documentation.
    fn def_doc(&self, def: DefId) -> String {
        let d = self.ix.def(def);
        let head = squeeze(d.head_text(self.text));
        let mut out = format!("```recs\n{head}\n```");
        if let Some(doc) = &d.doc {
            out.push_str("\n\n");
            out.push_str(doc);
        }
        out
    }

    fn def_item(&mut self, def: DefId, score: i32) -> &mut Item {
        let d = self.ix.def(def);
        let kind = item_kind(d.kind);
        let description = Some(d.kind.describe().to_owned());
        let detail = self.def_detail(def);
        let doc = Some(self.def_doc(def));
        let name = d.name.clone();
        let item = self.add(name, kind, score);
        item.description = description;
        item.detail = detail;
        item.doc = doc;
        item
    }

    /// Short detail shown next to the label.
    fn def_detail(&self, def: DefId) -> Option<String> {
        let d = self.ix.def(def);
        match d.kind {
            DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection => {
                let fields: Vec<String> = d
                    .members
                    .iter()
                    .map(|&m| {
                        format!(
                            "{}: {}",
                            self.ix.def(m).name,
                            self.ix.display(self.ix.def(m).ty)
                        )
                    })
                    .collect();
                Some(format!("({})", fields.join(", ")))
            }
            DefKind::Animation => self.ix.clips.get(&def).map(|s| format!(" · {s}")),
            DefKind::Function => {
                let params: Vec<_> = d
                    .params
                    .iter()
                    .map(|&id| self.ix.parameter_label(id))
                    .collect();
                let result = self.ix.function_result(d.ty);
                Some(format!("({}){result}", params.join(", ")))
            }
            DefKind::Query => {
                let names: Vec<String> = d
                    .bindings
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", self.ix.display(*t)))
                    .collect();
                Some(format!("({})", names.join(", ")))
            }
            DefKind::State => {
                let variants: Vec<&str> = d
                    .members
                    .iter()
                    .map(|&m| self.ix.def(m).name.as_str())
                    .collect();
                Some(format!(" {{ {} }}", variants.join(", ")))
            }
            DefKind::Const | DefKind::Mut | DefKind::Derive | DefKind::Field
                if d.ty != Type::Error =>
            {
                Some(format!(": {}", self.ix.display(d.ty)))
            }
            DefKind::Entity if d.parent.is_some() => self
                .ix
                .scene_bases
                .get(&def)
                .map(|&base| format!(": {}", self.ix.def(base).name)),
            DefKind::Entity | DefKind::Prefab if !d.listed.is_empty() => {
                Some(format!(" {{ {} }}", d.listed.join(" ")))
            }
            _ => None,
        }
    }

    fn defs(&self, kinds: &[DefKind]) -> Vec<DefId> {
        self.ix
            .top_level()
            .filter(|(_, d)| {
                // An operator such as `+` is not a name to complete.
                d.name.starts_with(|c: char| c == '_' || c.is_alphabetic())
                    && kinds.contains(&d.kind)
                    && !d.name.contains(CURSOR)
                    && !(d.library && (d.name == "_" || d.name.starts_with("__engine_")))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn keyword(&mut self, word: &str, snippet: &str, score: i32) {
        let doc = docs::keyword(word)
            .or_else(|| docs::animation(word))
            .map(str::to_owned);
        let snippets = self.snippets;
        let item = self.add(word, CompletionItemKind::KEYWORD, score);
        item.doc = doc;
        if snippets && snippet != word {
            item.insert = Some(snippet.to_owned());
            item.snippet = true;
        }
    }

    fn snippet(
        &mut self,
        label: impl Into<String>,
        kind: CompletionItemKind,
        body: String,
        score: i32,
    ) -> &mut Item {
        let snippets = self.snippets;
        let label = label.into();
        let plain = strip_snippet(&body);
        let item = self.add(label, kind, score);
        if snippets {
            item.insert = Some(body);
            item.snippet = true;
        } else {
            item.insert = Some(plain);
        }
        item
    }

    /// Only `use` directives precede the cursor: imports are still allowed.
    fn in_imports(&self, end: usize) -> bool {
        let Ok(source) = Source::new(FileId(0), "", &self.text[..end]) else {
            return false;
        };
        let tokens = recs::syntax::tokens(&source);
        let imports = recs::syntax::imports(&source);
        tokens.len() == 1
            || imports.last().is_some_and(|import| {
                tokens
                    .get(tokens.len().saturating_sub(2))
                    .is_some_and(|token| {
                        token.kind == K::Semicolon && token.start >= import.span.end
                    })
                    && tokens
                        .iter()
                        .rev()
                        .nth(2)
                        .is_some_and(|token| token.end == import.span.end)
            })
    }

    /// The built-in modules may also be imported after declarations.
    fn imports(&mut self) {
        let semicolon = self.followed_by(';');
        for (name, description, score) in [
            ("engine", "engine", 990),
            ("ui", "engine with UI", 980),
            ("persist", "settings, profiles and saves", 970),
        ] {
            let item = self.add(name, CompletionItemKind::MODULE, score);
            item.description = Some(description.into());
            item.insert = (!semicolon).then(|| format!("{name};"));
        }
    }

    fn followed_by(&self, ch: char) -> bool {
        self.after.starts_with(ch)
    }

    fn collect(&mut self) {
        match self.completion.role.clone() {
            Role::DeclStart => self.declarations(),
            Role::Import => self.imports(),
            Role::NewName => {}
            Role::EventBinding { event } => {
                let name = binding_name(&event);
                self.add(name, CompletionItemKind::VARIABLE, 900)
                    .description = Some("event binding".into());
            }
            Role::LoopStart => self.loop_start(),
            Role::Clause { kind, next } => self.clauses(kind, next),
            Role::Phase => self.phases(false),
            Role::OrderTarget => self.phases(true),
            Role::Type { cast, borrow } => self.types(cast, borrow),
            Role::Prefab => {
                for def in self.defs(&[DefKind::Prefab]) {
                    self.def_item(def, 800);
                }
            }
            Role::MeshPart => {
                for def in self.defs(&[DefKind::Prefab]) {
                    if self.ix.meshes.contains_key(&def) {
                        self.def_item(def, 900);
                    }
                }
                for (name, _) in recs::syntax::MESH_PARTS {
                    let item = self.snippet(
                        name,
                        CompletionItemKind::CLASS,
                        format!("{name} {{ $0 }}"),
                        800,
                    );
                    item.description = Some("part".into());
                }
            }
            Role::PartProperty { properties } => {
                for name in properties {
                    self.snippet(
                        format!("{name}:"),
                        CompletionItemKind::FIELD,
                        format!("{name}: $0"),
                        990,
                    );
                }
                for def in self.defs(&[DefKind::Struct]) {
                    if self.ix.surfaces.contains(&def) {
                        self.def_item(def, 980);
                    }
                }
            }
            Role::OnTrigger => self.triggers(),
            Role::EntityTrigger => self.entity_triggers(false),
            Role::EntityChildren(owner) => {
                if let Some(children) = self.ix.scene_children.get(&owner) {
                    for &child in children.values() {
                        self.def_item(child, 1050);
                    }
                }
                self.members(Type::Entity, None, false);
            }
            Role::State => {
                for def in self.defs(&[DefKind::State]) {
                    let name = self.ix.def(def).name.clone();
                    self.def_item(def, 800);
                    for &variant in &self.ix.def(def).members.clone() {
                        let label = format!("{name}.{}", self.ix.def(variant).name);
                        let item = self.add(label, CompletionItemKind::ENUM_MEMBER, 700);
                        item.description = Some("state variant".into());
                    }
                }
            }
            Role::Variant { state } => {
                if let Some(state) = state {
                    for (position, &variant) in
                        self.ix.def(state).members.clone().iter().enumerate()
                    {
                        let item = self.def_item(variant, 900 - position as i32);
                        if position == 0 {
                            item.detail = Some(" initial".into());
                        }
                    }
                }
            }
            Role::Event => self.events(),
            Role::Query => {
                for def in self.defs(&[DefKind::Query]) {
                    self.def_item(def, 800);
                }
            }
            Role::QueryMember => {
                let (signature, doc) = docs::builtin(Builtin::QueryCount);
                let count = self.add("count", CompletionItemKind::PROPERTY, 900);
                count.detail = Some(signature.into());
                count.doc = Some(doc.into());
                let (signature, doc) = docs::builtin(Builtin::QueryNth);
                let nth = self.snippet(
                    "nth",
                    CompletionItemKind::FUNCTION,
                    "nth(${1:index})".into(),
                    890,
                );
                nth.detail = Some(signature.into());
                nth.doc = Some(doc.into());
            }
            Role::Term => self.terms(),
            Role::PairRelation => {
                for def in self.defs(&[DefKind::Relation]) {
                    self.def_item(def, 800);
                }
            }
            Role::PairTarget => {
                for def in self.defs(&[DefKind::Entity]) {
                    self.def_item(def, 700);
                }
                self.add("target", CompletionItemKind::VARIABLE, 600)
                    .description = Some("new binding".into());
            }
            Role::PropertyValue { expect } => {
                self.keyword("bind", "bind ", 1050);
                if self.ix.display(expect) == "UiLength" {
                    self.keyword("Auto", "Auto", 1020);
                    self.snippet(
                        "percent",
                        CompletionItemKind::FUNCTION,
                        "percent($0)".into(),
                        1010,
                    );
                }
                self.values(expect, false, false);
            }
            Role::WorldKey { listed, properties } => {
                self.entity_triggers(true);
                let mut ui = false;
                for (name, field, default) in properties {
                    ui |= name == "background";
                    if listed.contains(&name) {
                        continue;
                    }
                    let ty = self.ix.display(self.ix.def(field).ty);
                    let default = default.or_else(|| self.default_text(field));
                    let item = self.snippet(
                        format!("{name}:"),
                        CompletionItemKind::FIELD,
                        format!("{name}: $0"),
                        990,
                    );
                    item.detail = Some(ty);
                    item.description = default.map(|value| format!("default {value}"));
                }
                if ui {
                    for state in [
                        "checked",
                        "invalid",
                        "hover",
                        "pressed",
                        "focus_visible",
                        "disabled",
                    ] {
                        self.snippet(
                            state,
                            CompletionItemKind::SNIPPET,
                            format!("{state} {{ $0 }}"),
                            890,
                        );
                    }
                }
                self.world_keys(&listed)
            }
            Role::RecordField { record, used } => self.record_fields(record, &used),
            Role::Expr {
                expect,
                statement,
                condition,
            } => self.values(expect, statement, condition),
            Role::Member { base, state, time } => self.members(base, state, time),
            Role::AccessKey => {
                self.components(&[DefKind::Struct, DefKind::Projection], true, false)
            }
            Role::CommandArg => self.components(&[DefKind::Struct, DefKind::Tag], true, true),
            Role::ChangedPath => self.changed_paths(),
            Role::RelationModifier => {
                self.keyword("exclusive", "exclusive", 800);
                self.keyword("acyclic", "acyclic", 790);
            }
        }
    }

    fn declarations(&mut self) {
        if self.ix.persist {
            for scope in ["settings", "profile", "save"] {
                self.keyword(scope, &format!("{scope} ${{1:Name}} {{\n\t$0\n}}"), 980);
            }
        }
        let k = CompletionItemKind::SNIPPET;
        // `use engine;` goes anywhere; local modules only in the import block.
        let import = match (self.ix.engine_import.is_none(), self.followed_by(';')) {
            (true, true) => Some("use engine"),
            (true, false) => Some("use engine;"),
            // Typing the module name then completes it.
            (false, _) => self
                .in_imports(self.completion.span.start as usize)
                .then_some("use "),
        };
        if let Some(import) = import {
            self.add("use", CompletionItemKind::KEYWORD, 922).insert = Some(import.into());
        }
        if self.ix.engine_import.is_some() {
            self.keyword("animation", "animation ${1:Name} {\n\t$0\n}", 982);
        }
        self.keyword("system", "system ${1:Name} {\n\t$0\n}", 990);
        self.keyword("struct", "struct ${1:Name}(${2:value}: ${3:f32})", 985);
        self.keyword("tag", "tag ${1:Name}()", 980);
        self.keyword("query", "query ${1:Name}($0)", 975);
        self.keyword("on", "on ${1:Event}(${2:event}) {\n\t$0\n}", 970);
        self.keyword("event", "event ${1:Name}($0)", 965);
        self.keyword("fn", "fn ${1:name}($2) {\n\t$0\n}", 960);
        self.keyword("mut", "mut ${1:name} = ${2:0};", 955);
        self.keyword("const", "const ${1:NAME}: ${2:f32} = ${3:0};", 950);
        self.keyword("state", "state ${1:Name} {\n\t${2:Variant},\n}", 945);
        self.keyword("machine", "machine ${1:Name} {\n\t${2:Variant},\n}", 944);
        self.keyword(
            "track",
            "track ${1:Name}(cycle: ${2:10s}) -> ${3:f32} {\n\t${4:0s: 0, 1s: 1 ease Smooth}\n}",
            943,
        );
        self.keyword("private", "private ", 943);
        self.keyword("scope", "scope ${1:Round};", 942);
        self.keyword(
            "after",
            "after ${1:2s} in ${2:Machine.Variant}(${3:id}) {\n\t$0\n}",
            943,
        );
        self.keyword("relation", "relation ${1:Name}()", 940);
        self.keyword("prefab", "prefab ${1:Name} {\n\t$0\n}", 935);
        self.keyword("mesh", "mesh ${1:Name} {\n\t$0\n}", 932);
        if self.ix.engine_import.is_some() {
            self.keyword(
                "surface",
                "surface ${1:Name}(${2:tint}: ${3:Color} = ${4:#808080}) {\n\treturn Material { color: ${2:tint}$0 };\n}",
                931,
            );
        }
        self.keyword("derive", "derive ${1:name} = $0;", 930);
        self.keyword("phase", "phase ${1:Name} after ${2:Update}", 925);
        self.snippet(
            "system … every",
            k,
            "system ${1:Name} every ${2:16ms} {\n\t$0\n}".into(),
            920,
        )
        .description = Some("periodic system".into());
        self.snippet(
            "system … in Startup",
            k,
            "system ${1:Name} in Startup {\n\t$0\n}".into(),
            915,
        )
        .description = Some("runs once at startup".into());
        self.snippet(
            "system … for (row)",
            k,
            "system ${1:Name} for (${2:binding}: ${3:Component}) {\n\t$0\n}".into(),
            905,
        )
        .description = Some("runs per row".into());
        self.snippet(
            "derive … for (projection)",
            k,
            "derive ${1:View} for (${2:item}: ${3:Component}) {\n\t${4:field} = $0;\n}".into(),
            900,
        )
        .description = Some("per-entity projection".into());
        self.snippet("entity", k, "${1:name} {\n\t$0\n}".into(), 895)
            .description = Some("static entity".into());
        // Handlers for each declared event, with an idiomatic binding name.
        for def in self.defs(&[DefKind::Event]) {
            let name = self.ix.def(def).name.clone();
            let binding = binding_name(&name);
            let body = format!("on {name}({binding}) {{\n\t$0\n}}");
            let doc = self.def_doc(def);
            let item = self.snippet(format!("on {name}({binding})"), k, body, 880);
            item.description = Some("event handler".into());
            item.doc = Some(doc);
        }
        for def in self.defs(&[DefKind::State]) {
            let state = self.ix.def(def).name.clone();
            for &variant in &self.ix.def(def).members.clone() {
                let variant = self.ix.def(variant).name.clone();
                for (word, score) in [("enter", 860), ("exit", 850)] {
                    let body = format!("on {word} {state}.{variant} {{\n\t$0\n}}");
                    self.snippet(format!("on {word} {state}.{variant}"), k, body, score)
                        .description = Some("state hook".into());
                }
            }
        }
        for def in self.defs(&[DefKind::Prefab]) {
            let name = self.ix.def(def).name.clone();
            let body = format!("${{1:{}}} : {name} {{\n\t$0\n}}", binding_name(&name));
            self.snippet(format!("entity : {name}"), k, body, 870)
                .description = Some("instance of prefab".into());
        }
    }

    fn loop_start(&mut self) {
        let braces = !self.followed_by('{');
        for def in self.defs(&[DefKind::Query]) {
            let d = self.ix.def(def);
            let names: Vec<&str> = d.bindings.iter().map(|(n, _)| n.as_str()).collect();
            if names.is_empty() {
                continue;
            }
            let bindings = names
                .iter()
                .enumerate()
                .map(|(i, n)| format!("${{{}:{n}}}", i + 1))
                .collect::<Vec<_>>()
                .join(", ");
            let name = d.name.clone();
            let body = if braces {
                format!("{bindings} in {name} {{\n\t$0\n}}")
            } else {
                format!("{bindings} in {name}")
            };
            let doc = self.def_doc(def);
            let detail = self.def_detail(def);
            let item = self.snippet(
                format!("{} in {name}", names.join(", ")),
                CompletionItemKind::SNIPPET,
                body,
                900,
            );
            item.description = Some("query loop".into());
            item.doc = Some(doc);
            item.detail = detail;
            item.filter = Some(format!("{name} {}", names.join(" ")));
        }
        self.terms();
    }

    fn clauses(&mut self, kind: HeaderKind, next: u8) {
        let stages: &[u8] = match kind {
            HeaderKind::System => &[1, 2, 3, 4, 5],
            HeaderKind::Handler => &[0, 1, 4, 5],
            HeaderKind::Hook => &[0, 5],
            HeaderKind::Phase => &[3, 5],
        };
        for &stage in stages.iter().filter(|&&s| s >= next) {
            let score = 900 - stage as i32 * 10;
            match stage {
                0 => self.keyword("as", "as ${1:Name}", score),
                1 => self.keyword("in", "in ${1:Update}", score),
                2 => self.keyword("for", "for (${1:binding}: ${2:Component})", score),
                3 => self.keyword("every", "every ${1:16ms}", score),
                4 => self.keyword("when", "when ${1:condition}", score),
                _ => {
                    self.keyword("after", "after ${1:Name}", score);
                    self.keyword("before", "before ${1:Name}", score - 1);
                }
            }
        }
    }

    fn phases(&mut self, systems: bool) {
        let current = self.completion.def;
        let kinds: &[DefKind] = if systems {
            &[DefKind::System, DefKind::Handler, DefKind::Phase]
        } else {
            &[DefKind::Phase]
        };
        for def in self.defs(kinds) {
            if Some(def) == current {
                continue;
            }
            // Prefer nearby work: ordering constraints are usually local.
            let distance = current
                .map_or(0, |c| (c as i32 - def as i32).abs())
                .min(200);
            let score = if self.ix.def(def).kind == DefKind::Phase {
                750
            } else {
                850 - distance
            };
            self.def_item(def, score);
        }
        for (name, builtin, score) in [
            ("Update", Builtin::Update, 720),
            ("Startup", Builtin::Startup, 710),
            ("Shutdown", Builtin::Shutdown, 700),
        ] {
            let (signature, doc) = docs::builtin(builtin);
            let item = self.add(name, CompletionItemKind::MODULE, score);
            item.description = Some("built-in phase".into());
            item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
        }
    }

    fn types(&mut self, cast: bool, borrow: bool) {
        let names: &[&str] = if cast { NUMERIC } else { PRIMITIVES };
        for (i, &name) in names.iter().enumerate() {
            let doc = docs::primitive(name).map(str::to_owned);
            let item = self.add(name, CompletionItemKind::KEYWORD, 800 - i as i32);
            item.description = Some("built-in type".into());
            item.doc = doc;
        }
        if cast {
            return;
        }
        let score = if borrow { 900 } else { 700 };
        for def in self.defs(&[
            DefKind::Struct,
            DefKind::Relation,
            DefKind::Event,
            DefKind::Projection,
        ]) {
            self.def_item(def, score);
        }
    }

    fn entity_triggers(&mut self, prefix: bool) {
        for def in self.defs(&[DefKind::Event]) {
            if !self
                .ix
                .member(def, "target")
                .is_some_and(|id| self.ix.def(id).ty == Type::Entity)
            {
                continue;
            }
            let name = &self.ix.def(def).name;
            let label = if prefix {
                format!("on {name}")
            } else {
                name.clone()
            };
            let body = if self.followed_by('(') || self.followed_by('{') {
                label.clone()
            } else {
                format!(
                    "{label}(${{1:action}}) {{
	$0
}}"
                )
            };
            let detail = self.def_detail(def);
            self.snippet(label, CompletionItemKind::EVENT, body, 915)
                .detail = detail;
        }
    }

    fn triggers(&mut self) {
        for def in self.defs(&[DefKind::Event]) {
            let name = self.ix.def(def).name.clone();
            let binding = binding_name(&name);
            let body = if self.followed_by('(') {
                name.clone()
            } else {
                format!("{name}(${{1:{binding}}})")
            };
            let doc = self.def_doc(def);
            let detail = self.def_detail(def);
            let item = self.snippet(name, CompletionItemKind::EVENT, body, 900);
            item.doc = Some(doc);
            item.detail = detail;
            item.description = Some("event".into());
        }
        self.keyword("enter", "enter ${1:State.Variant}", 700);
        self.keyword("exit", "exit ${1:State.Variant}", 690);
        for def in self.defs(&[DefKind::State]) {
            let state = self.ix.def(def).name.clone();
            for &variant in &self.ix.def(def).members.clone() {
                let variant = self.ix.def(variant).name.clone();
                for (word, score) in [("enter", 680), ("exit", 670)] {
                    let item = self.add(
                        format!("{word} {state}.{variant}"),
                        CompletionItemKind::ENUM_MEMBER,
                        score,
                    );
                    item.description = Some("state hook".into());
                }
            }
        }
    }

    fn events(&mut self) {
        let parens = !self.followed_by('(');
        for def in self.defs(&[DefKind::Event]) {
            let d = self.ix.def(def);
            let name = d.name.clone();
            let args = d
                .members
                .iter()
                .enumerate()
                .map(|(i, &m)| format!("${{{}:{}}}", i + 1, self.ix.def(m).name))
                .collect::<Vec<_>>()
                .join(", ");
            let semi = if self.followed_by(';') { "" } else { ";" };
            let body = if parens {
                format!("{name}({args}){semi}")
            } else {
                name.clone()
            };
            let doc = self.def_doc(def);
            let detail = self.def_detail(def);
            let item = self.snippet(name, CompletionItemKind::EVENT, body, 900);
            item.doc = Some(doc);
            item.detail = detail;
            item.description = Some("event".into());
        }
    }

    /// The binding name most used for a component in this file.
    fn preferred_binding(&self, component: DefId) -> String {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for local in &self.ix.locals {
            if local.kind == LocalKind::Binding && self.ix.record(local.ty) == Some(component) {
                *counts.entry(local.name.as_str()).or_default() += 1;
            }
        }
        for def in self.ix.defs.iter().filter(|d| d.kind == DefKind::Query) {
            for (name, ty) in &def.bindings {
                if self.ix.record(*ty) == Some(component) {
                    *counts.entry(name.as_str()).or_default() += 1;
                }
            }
        }
        counts
            .into_iter()
            .filter(|(n, _)| !n.contains(CURSOR))
            .max_by_key(|&(n, c)| (c, std::cmp::Reverse(n.len())))
            .map(|(n, _)| n.to_owned())
            .unwrap_or_else(|| binding_name(&self.ix.def(component).name))
    }

    fn terms(&mut self) {
        for def in self.defs(&[DefKind::Struct, DefKind::Projection]) {
            let name = self.ix.def(def).name.clone();
            let binding = self.preferred_binding(def);
            let doc = self.def_doc(def);
            let detail = self.def_detail(def);
            let item = self.snippet(
                format!("{binding}: {name}"),
                CompletionItemKind::STRUCT,
                format!("${{1:{binding}}}: {name}"),
                850,
            );
            item.doc = Some(doc.clone());
            item.detail = detail;
            item.description = Some("binding".into());
            item.filter = Some(format!("{name} {binding}"));
            let item = self.def_item(def, 700);
            item.doc = Some(doc);
        }
        for def in self.defs(&[DefKind::Tag]) {
            self.def_item(def, 800);
            let name = self.ix.def(def).name.clone();
            let item = self.add(format!("!{name}"), CompletionItemKind::INTERFACE, 600);
            item.description = Some("exclude tag".into());
            item.filter = Some(name);
        }
        for def in self.defs(&[DefKind::Relation]) {
            let name = self.ix.def(def).name.clone();
            let has_data = !self.ix.def(def).members.is_empty();
            let body = if has_data {
                format!("${{1:{}}}: ({name}, ${{2:target}})", binding_name(&name))
            } else {
                format!("({name}, ${{1:target}})")
            };
            let doc = self.def_doc(def);
            let item = self.snippet(
                format!("({name}, target)"),
                CompletionItemKind::CLASS,
                body,
                750,
            );
            item.doc = Some(doc);
            item.description = Some("relation pair".into());
            item.filter = Some(name);
        }
        let item = self.snippet(
            "e: entity",
            CompletionItemKind::KEYWORD,
            "${1:e}: entity".into(),
            650,
        );
        item.description = Some("the iterated entity".into());
        item.filter = Some("entity".into());
        self.keyword("changed", "changed ", 500);
    }

    fn world_keys(&mut self, listed: &[String]) {
        // Rank components by how often other entities list them together.
        let mut usage: HashMap<&str, i32> = HashMap::new();
        for def in &self.ix.defs {
            for name in &def.listed {
                *usage.entry(name.as_str()).or_default() += 1;
            }
        }
        for def in self.defs(&[DefKind::Struct, DefKind::Tag]) {
            let d = self.ix.def(def);
            if listed.contains(&d.name) {
                continue;
            }
            let name = d.name.clone();
            let bonus = usage.get(name.as_str()).copied().unwrap_or(0).min(50) * 4;
            if d.kind == DefKind::Tag || d.members.is_empty() {
                self.def_item(def, 800 + bonus);
                continue;
            }
            let body = format!("{name}: {{{}}}", self.positional_placeholders(def, 1));
            let doc = self.def_doc(def);
            let detail = self.def_detail(def);
            let item = self.snippet(name, item_kind(d.kind), body, 850 + bonus);
            item.doc = Some(doc);
            item.detail = detail;
            item.description = Some("component".into());
        }
        for def in self.defs(&[DefKind::Relation]) {
            let d = self.ix.def(def);
            let name = d.name.clone();
            let data = d.members.iter().any(|&m| !self.ix.def(m).default);
            let body = if data {
                format!(
                    "({name}, ${{1:target}}): {{{}}}",
                    self.positional_placeholders(def, 2)
                )
            } else {
                format!("({name}, ${{1:target}})")
            };
            let doc = self.def_doc(def);
            let item = self.snippet(
                format!("({name}, target)"),
                CompletionItemKind::CLASS,
                body,
                700,
            );
            item.doc = Some(doc);
            item.description = Some("relation pair".into());
            item.filter = Some(name);
        }
    }

    /// `${1:x}, ${2:y}` placeholders: defaults when declared, else neutral values.
    fn positional_placeholders(&self, record: DefId, first: usize) -> String {
        self.ix
            .def(record)
            .members
            .iter()
            .enumerate()
            .map(|(i, &m)| {
                let field = self.ix.def(m);
                let value = self
                    .default_text(m)
                    .unwrap_or_else(|| neutral(field.ty).to_owned());
                format!("${{{}:{}}}", i + first, value)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn default_text(&self, field: DefId) -> Option<String> {
        let d = self.ix.def(field);
        if !d.default {
            return None;
        }
        // A field's header is the whole field.
        let text = d.head_text(self.text);
        text.split_once('=').map(|(_, v)| v.trim().to_owned())
    }

    fn record_fields(&mut self, record: Option<DefId>, used: &[String]) {
        if let Some(record) = record {
            for (position, &field) in self.ix.def(record).members.clone().iter().enumerate() {
                let d = self.ix.def(field);
                if used.contains(&d.name) {
                    continue;
                }
                let name = d.name.clone();
                let ty = self.ix.display(d.ty);
                let doc = self.def_doc(field);
                let item = self.snippet(
                    format!("{name}:"),
                    CompletionItemKind::FIELD,
                    format!("{name}: $0"),
                    950 - position as i32,
                );
                item.detail = Some(format!(" {ty}"));
                item.description = Some(if d.default {
                    "field (default)".into()
                } else {
                    "field".into()
                });
                item.doc = Some(doc);
                item.filter = Some(name);
            }
        }
        if used.is_empty() {
            self.values(Type::Error, false, false);
        }
    }

    fn components(&mut self, kinds: &[DefKind], pairs: bool, command: bool) {
        for def in self.defs(kinds) {
            self.def_item(def, 800);
        }
        if pairs {
            for def in self.defs(&[DefKind::Relation]) {
                let name = self.ix.def(def).name.clone();
                let doc = self.def_doc(def);
                let item = self.snippet(
                    format!("({name}, target)"),
                    CompletionItemKind::CLASS,
                    format!("({name}, ${{1:target}})"),
                    700,
                );
                item.doc = Some(doc);
                item.description = Some("relation pair".into());
                item.filter = Some(name);
            }
        }
        if command {
            // Positional data for a component with fields: `e.add(Data, {..})`.
            for def in self.defs(&[DefKind::Struct]) {
                if self.ix.def(def).members.is_empty() {
                    continue;
                }
                let name = self.ix.def(def).name.clone();
                let body = format!("{name}, {{{}}}", self.positional_placeholders(def, 1));
                let item = self.snippet(
                    format!("{name}, {{…}}"),
                    CompletionItemKind::STRUCT,
                    body,
                    750,
                );
                item.description = Some("component with data".into());
                item.filter = Some(name);
            }
        }
    }

    fn changed_paths(&mut self) {
        for def in self.defs(&[DefKind::Mut, DefKind::Derive]) {
            self.def_item(def, 850);
        }
        let locals = self.completion.locals.clone();
        for local in locals {
            self.local_item(local, 900, Type::Error);
        }
    }

    fn local_item(&mut self, id: LocalId, score: i32, expect: Type) {
        let local = self.ix.local(id);
        if local.name.contains(CURSOR) {
            return;
        }
        let bonus = type_bonus(local.ty, expect);
        let ty = self.ix.display(local.ty);
        let kind_text = local.kind.describe();
        let name = local.name.clone();
        let kind = CompletionItemKind::VARIABLE;
        let doc = self.ix.record(local.ty).map(|r| self.def_doc(r));
        let item = self.add(name, kind, score + bonus);
        if ty != "_" {
            item.detail = Some(format!(": {ty}"));
        }
        item.description = Some(kind_text.into());
        item.doc = doc;
    }

    fn values(&mut self, expect: Type, statement: bool, condition: bool) {
        if let Type::Enum(id) = expect
            && id.index() < self.ix.defs.len()
        {
            for variant in self.ix.def(id.index() as DefId).members.clone() {
                self.def_item(variant, 1100);
            }
        }
        // Locals: the most recent first.
        let mut seen = std::collections::HashSet::new();
        let locals = self.completion.locals.clone();
        for (rank, &local) in locals.iter().rev().enumerate() {
            let name = self.ix.local(local).name.clone();
            if !seen.insert(name) {
                continue; // shadowed
            }
            self.local_item(local, 950 - (rank as i32).min(40), expect);
        }
        let current = self.completion.def;
        for def in self.defs(&[
            DefKind::Const,
            DefKind::Mut,
            DefKind::Derive,
            DefKind::Entity,
        ]) {
            if Some(def) == current && self.ix.def(def).kind != DefKind::Entity {
                continue;
            }
            let d = self.ix.def(def);
            let ty = if d.kind == DefKind::Entity {
                Type::Entity
            } else {
                d.ty
            };
            let base = if d.kind == DefKind::Entity { 560 } else { 620 };
            let bonus = type_bonus(ty, expect);
            self.def_item(def, base + bonus);
        }
        let parens = !self.followed_by('(');
        for def in self.defs(&[DefKind::Function]) {
            let d = self.ix.def(def);
            let name = d.name.as_str();
            let score = 580 + type_bonus(d.ty, expect);
            if let Some(primary) = d.primary_overload {
                self.function_item(primary, name, name.to_owned(), score, parens);
                let params: Vec<_> = d
                    .params
                    .iter()
                    .map(|&id| self.ix.local(id).name.as_str())
                    .collect();
                let label = format!("{name}({})", params.join(", "));
                self.function_item(def, name, label, score - 1, parens)
                    .filter = Some(name.to_owned());
            } else {
                self.function_item(def, name, name.to_owned(), score, parens);
            }
        }
        // State variants read as booleans: `Game.Playing`.
        for def in self.defs(&[DefKind::State]) {
            let state = self.ix.def(def).name.clone();
            let base = if condition || expect == Type::Bool {
                880
            } else {
                380
            };
            for &variant in &self.ix.def(def).members.clone() {
                let label = format!("{state}.{}", self.ix.def(variant).name);
                let doc = self.def_doc(def);
                let item = self.add(label, CompletionItemKind::ENUM_MEMBER, base);
                item.description = Some("state is active".into());
                item.detail = Some(": bool".into());
                item.doc = Some(doc);
            }
            self.def_item(def, 300);
        }
        // Record constructors.
        for def in self.defs(&[DefKind::Struct]) {
            if self.ix.def(def).members.is_empty() {
                continue;
            }
            let name = self.ix.def(def).name.clone();
            let ty = Type::Record(recs::syntax::ast::DeclId::from_index(def as usize));
            let bonus = type_bonus(ty, expect);
            if bonus <= 0 && expect != Type::Error && !statement {
                continue;
            }
            let body = format!("{name} {{{}}}", self.positional_placeholders(def, 1));
            let doc = self.def_doc(def);
            let detail = self.def_detail(def);
            let item = self.snippet(
                format!("{name} {{…}}"),
                CompletionItemKind::CONSTRUCTOR,
                body,
                420 + bonus,
            );
            item.doc = Some(doc);
            item.detail = detail;
            item.description = Some("record".into());
            item.filter = Some(name);
        }
        // Built-ins.
        let numeric =
            matches!(expect, Type::Int { .. } | Type::Float { .. }) || expect == Type::Error;
        let float = matches!(expect, Type::Float { .. } | Type::Error);
        let builtins: &[(&str, Builtin, bool)] = &[
            ("min", Builtin::Min, numeric),
            ("max", Builtin::Max, numeric),
            ("abs", Builtin::Abs, numeric),
            ("clamp", Builtin::Clamp, numeric),
            ("sqrt", Builtin::Sqrt, float),
            ("floor", Builtin::Floor, float),
            ("fract", Builtin::Fract, float),
            (
                "fma",
                Builtin::Fma,
                float || matches!(expect, Type::Simd { .. }),
            ),
            (
                "select",
                Builtin::Select,
                float || matches!(expect, Type::Simd { .. }),
            ),
            (
                "hash",
                Builtin::Hash,
                matches!(
                    expect,
                    Type::Int {
                        signed: false,
                        bits: 32
                    } | Type::Error
                ),
            ),
            (
                "rand01",
                Builtin::Rand01,
                matches!(expect, Type::Float { bits: 32 } | Type::Error),
            ),
            (
                "trailing_zeros",
                Builtin::TrailingZeros,
                matches!(
                    expect,
                    Type::Int {
                        signed: false,
                        bits: 32
                    } | Type::Error
                ),
            ),
            (
                "leading_zeros",
                Builtin::LeadingZeros,
                matches!(
                    expect,
                    Type::Int {
                        signed: false,
                        bits: 32
                    } | Type::Error
                ),
            ),
            (
                "count_ones",
                Builtin::CountOnes,
                matches!(
                    expect,
                    Type::Int {
                        signed: false,
                        bits: 32
                    } | Type::Error
                ),
            ),
            ("copy", Builtin::Copy, true),
            ("println", Builtin::Println, statement),
            ("print", Builtin::Print, statement),
        ];
        for &(name, builtin, relevant) in builtins {
            if !relevant {
                continue;
            }
            let (signature, doc) = docs::builtin(builtin);
            let body = match (parens, builtin) {
                (false, _) => name.to_owned(),
                (true, Builtin::Min | Builtin::Max) => format!("{name}(${{1:a}}, ${{2:b}})"),
                (true, Builtin::Println | Builtin::Print) => format!("{name}(\"$1\")"),
                (true, _) => format!("{name}(${{1}})"),
            };
            let score = if statement && builtin == Builtin::Println {
                640
            } else {
                450
            };
            let item = self.snippet(name, CompletionItemKind::FUNCTION, body, score);
            item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
            item.description = Some("built-in".into());
        }
        let time_score = if expect == Type::Duration { 900 } else { 460 };
        let (signature, doc) = docs::builtin(Builtin::Time);
        let item = self.add("time", CompletionItemKind::MODULE, time_score);
        item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
        item.description = Some("frame clock".into());
        // Literals and keywords.
        let bool_bonus = if expect == Type::Bool { 500 } else { 0 };
        self.keyword("true", "true", 300 + bool_bonus);
        self.keyword("false", "false", 299 + bool_bonus);
        let entity_bonus = if expect == Type::Entity { 400 } else { 0 };
        let item = self.snippet(
            "spawn",
            CompletionItemKind::CONSTRUCTOR,
            "spawn {$0}".into(),
            401 + entity_bonus,
        );
        item.description = Some("new entity".into());
        for def in self.defs(&[DefKind::Prefab]) {
            let name = self.ix.def(def).name.clone();
            let body = format!("spawn {name} {{$0}}");
            let item = self.snippet(
                format!("spawn {name}"),
                CompletionItemKind::CONSTRUCTOR,
                body,
                400 + entity_bonus,
            );
            item.description = Some("new entity".into());
            item.filter = Some(format!("spawn {name}"));
        }
        if condition {
            self.keyword("changed", "changed ${1:source}", 700);
        }
        if statement {
            self.statement_keywords();
        }
    }

    fn function_item(
        &mut self,
        def: DefId,
        name: &str,
        label: String,
        score: i32,
        parens: bool,
    ) -> &mut Item {
        let d = self.ix.def(def);
        let body = if parens {
            let args = d
                .params
                .iter()
                .enumerate()
                .map(|(i, &id)| {
                    let local = self.ix.local(id);
                    let prefix = match local.kind {
                        LocalKind::ParamRef => "&",
                        LocalKind::ParamMut => "&mut ",
                        _ => "",
                    };
                    format!("{prefix}${{{}:{}}}", i + 1, local.name)
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{name}({args})")
        } else {
            name.to_owned()
        };
        let detail = self.def_detail(def);
        let doc = if d.library {
            format!(
                "```recs\nfn {name}{}\n```",
                detail.as_deref().unwrap_or_default()
            )
        } else {
            self.def_doc(def)
        };
        let item = self.snippet(label, CompletionItemKind::FUNCTION, body, score);
        item.doc = Some(doc);
        item.detail = detail;
        item.description = Some("function".into());
        item
    }

    fn statement_keywords(&mut self) {
        if self.ix.engine_import.is_some() {
            for (name, body) in [
                (
                    "tween",
                    "tween(${1:entity}[${2:Transform3d}].${3:position.y}, to: ${4:1}, over: ${5:250ms}, ease: ${6:EaseOut})",
                ),
                ("play", "play(${1:entity}, ${2:Clip})"),
            ] {
                let suffix = if self.followed_by(';') { "" } else { ";" };
                self.keyword(
                    name,
                    &if self.followed_by('(') {
                        name.into()
                    } else {
                        format!("{body}{suffix}")
                    },
                    720,
                );
            }
        }
        let in_fn = self.completion.in_function;
        let in_loop = self.completion.in_loop;
        let braces = !self.followed_by('{');
        let block = |head: &str| {
            if braces {
                format!("{head} {{\n\t$0\n}}")
            } else {
                head.to_owned()
            }
        };
        self.keyword("let", "let ${1:name} = $0;", 700);
        self.keyword("mut", "mut ${1:name} = $0;", 690);
        let if_body = block("if ${1:condition}");
        self.keyword("if", &if_body, 685);
        let if_let = block("if let ${1:alias} = ${2:entity}[${3:Component}]");
        self.snippet("if let", CompletionItemKind::KEYWORD, if_let, 680)
            .description = Some("optional borrow".into());
        let for_body = block("for ${1:bindings} in ${2:Query}");
        self.keyword("for", &for_body, 675);
        let while_body = block("while ${1:condition}");
        self.keyword("while", &while_body, 600);
        self.keyword("emit", "emit ${1:Event}($2);", 660);
        self.keyword("transition", "transition ${1:State}.${2:Variant};", 560);
        self.keyword("despawn", "despawn ${1:entity};", 550);
        self.keyword("restart", "restart ${1:Round};", 545);
        if in_fn {
            self.keyword("return", "return $0;", 670);
        }
        if in_loop {
            self.keyword("break", "break;", 520);
            self.keyword("continue", "continue;", 510);
        }
        if !in_fn {
            self.keyword("stop", "stop;", 400);
        }
    }

    fn members(&mut self, base: Type, state: Option<DefId>, time: bool) {
        if time {
            for (name, builtin, score) in [
                ("delta", Builtin::Delta, 900),
                ("elapsed", Builtin::Elapsed, 890),
                ("spent", Builtin::Spent, 875),
                ("step", Builtin::Step, 880),
                ("dt", Builtin::Dt, 910),
            ] {
                let (signature, doc) = docs::builtin(builtin);
                let item = self.add(name, CompletionItemKind::PROPERTY, score);
                let ty = if name == "dt" { ": f32" } else { ": duration" };
                item.detail = Some(ty.into());
                item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
            }
            let item = self.add("scale", CompletionItemKind::PROPERTY, 870);
            item.detail = Some(": f32".into());
            item.doc = Some("Speed of the simulation: `time.scale = 0;` pauses it, `0.5` slows it down. The input and the interface still run.".into());
            let (signature, doc) = docs::builtin(Builtin::Since);
            let item = self.add("since", CompletionItemKind::METHOD, 870);
            item.detail = Some("(System) -> duration".into());
            item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
            return;
        }
        if let Some(state) = state {
            for (position, &variant) in self.ix.def(state).members.clone().iter().enumerate() {
                let item = self.def_item(variant, 900 - position as i32);
                item.detail = Some(": bool".into());
            }
            return;
        }
        match base {
            Type::Duration => {
                let (signature, doc) = docs::builtin(Builtin::Seconds);
                let body = if self.followed_by('(') {
                    "seconds".to_owned()
                } else {
                    "seconds()".to_owned()
                };
                let item = self.snippet("seconds()", CompletionItemKind::METHOD, body, 900);
                item.detail = Some(" -> f64".into());
                item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
                item.filter = Some("seconds".into());
            }
            Type::Entity => {
                for (name, builtin, score) in
                    [("add", Builtin::Add, 900), ("remove", Builtin::Remove, 890)]
                {
                    let (signature, doc) = docs::builtin(builtin);
                    let body = if self.followed_by('(') {
                        name.to_owned()
                    } else {
                        format!("{name}($1)")
                    };
                    let item =
                        self.snippet(format!("{name}()"), CompletionItemKind::METHOD, body, score);
                    item.doc = Some(format!("```recs\n{signature}\n```\n\n{doc}"));
                    item.filter = Some(name.into());
                }
            }
            _ => {
                if let Some(record) = self.ix.record(base) {
                    for (position, &field) in self.ix.def(record).members.clone().iter().enumerate()
                    {
                        self.def_item(field, 900 - position as i32);
                    }
                }
            }
        }
    }

    fn finish(
        self,
        request: &Request<'_>,
        tokens: &[recs::syntax::Token],
        edit_end: u32,
        close_access: bool,
    ) -> Vec<CompletionItem> {
        let span = Span::new(self.completion.span.start, self.offset);
        let range = request
            .lines
            .range(request.text, Span::new(span.start, edit_end));
        let access_close =
            if close_access && self.snippets && matches!(self.completion.role, Role::AccessKey) {
                access_close(request.text, self.offset, tokens).map(|(end, close)| {
                    (
                        request
                            .lines
                            .range(request.text, Span::new(span.start, end)),
                        close,
                    )
                })
            } else {
                None
            };
        let prefix = request
            .text
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default();
        let starts_with_prefix = |item: &Item| {
            item.filter
                .as_deref()
                .unwrap_or(&item.label)
                .get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        };
        let mut items = self.items;
        items.sort_by(|a, b| {
            starts_with_prefix(b)
                .cmp(&starts_with_prefix(a))
                .then_with(|| b.score.cmp(&a.score))
                .then_with(|| a.label.cmp(&b.label))
        });
        let mut seen = std::collections::HashSet::new();
        items.retain(|item| seen.insert(item.label.clone()));
        items
            .into_iter()
            .enumerate()
            .map(|(rank, item)| {
                let mut new_text = item.insert.unwrap_or_else(|| item.label.clone());
                let (range, snippet) = if let Some((range, close)) = access_close {
                    new_text.push_str(close);
                    new_text.push_str("$0");
                    (range, true)
                } else {
                    (range, item.snippet)
                };
                CompletionItem {
                    label: item.label,
                    label_details: Some(CompletionItemLabelDetails {
                        detail: item.detail,
                        description: item.description,
                    }),
                    kind: Some(item.kind),
                    documentation: item.doc.map(|value| {
                        Documentation::MarkupContent(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value,
                        })
                    }),
                    preselect: (rank == 0).then_some(true),
                    sort_text: Some(format!("{rank:05}")),
                    filter_text: item.filter,
                    insert_text_format: Some(if snippet {
                        InsertTextFormat::SNIPPET
                    } else {
                        InsertTextFormat::PLAIN_TEXT
                    }),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text })),
                    ..CompletionItem::default()
                }
            })
            .collect()
    }
}

/// Include a same-line closing bracket in the snippet so its final tab stop
/// can sit outside the access. Leave brackets across comments or lines alone.
fn access_close<'a>(
    text: &'a str,
    offset: u32,
    tokens: &[recs::syntax::Token],
) -> Option<(u32, &'a str)> {
    let index = tokens.partition_point(|token| token.end <= offset && token.kind != K::Eof);
    let next = tokens.get(index)?;
    let (end, next) = if next.start < offset && next.kind == K::Name {
        (next.end, tokens.get(index + 1)?)
    } else {
        (offset, next)
    };
    if next.kind == K::RBracket {
        let close = &text[end as usize..next.end as usize];
        close
            .trim_start_matches([' ', '\t'])
            .eq("]")
            .then_some((next.end, close))
    } else {
        Some((end, "]"))
    }
}

fn type_bonus(actual: Type, expected: Type) -> i32 {
    if expected == Type::Error || actual == Type::Error {
        0
    } else if actual == expected {
        1000
    } else {
        -150
    }
}

fn item_kind(kind: DefKind) -> CompletionItemKind {
    match kind {
        DefKind::Struct | DefKind::Projection => CompletionItemKind::STRUCT,
        DefKind::Tag => CompletionItemKind::INTERFACE,
        DefKind::Relation => CompletionItemKind::CLASS,
        DefKind::Event => CompletionItemKind::EVENT,
        DefKind::Const => CompletionItemKind::CONSTANT,
        DefKind::Mut | DefKind::Derive => CompletionItemKind::VARIABLE,
        DefKind::Entity => CompletionItemKind::CONSTANT,
        DefKind::Prefab => CompletionItemKind::CLASS,
        DefKind::Animation | DefKind::Function => CompletionItemKind::FUNCTION,
        DefKind::Query => CompletionItemKind::REFERENCE,
        DefKind::State | DefKind::Enum => CompletionItemKind::ENUM,
        DefKind::Variant => CompletionItemKind::ENUM_MEMBER,
        DefKind::Phase => CompletionItemKind::MODULE,
        DefKind::System | DefKind::Handler => CompletionItemKind::METHOD,
        DefKind::Field => CompletionItemKind::FIELD,
    }
}

/// `Position` → `position`, `ItemView` → `item_view`; short names stay.
pub fn binding_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, ch) in name.char_indices() {
        if ch.is_ascii_uppercase() {
            if i > 0 && !name[..i].ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    if crate::model::primitive(&out).is_some() || recs_keyword(&out) {
        out.push('_');
    }
    out
}

fn recs_keyword(word: &str) -> bool {
    docs::keyword(word).is_some()
}

fn neutral(ty: Type) -> &'static str {
    match ty {
        Type::Bool => "false",
        Type::String => "\"\"",
        Type::Duration => "0ms",
        Type::Float { .. } => "0.0",
        Type::Simd { lanes: 4 } => "f32x4(0)",
        Type::Simd { .. } => "f32x8(0)",
        _ => "0",
    }
}

fn squeeze(text: &str) -> String {
    if text.contains('\n') && text.len() < 200 {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        text.to_owned()
    }
}

/// Snippet text without tab stops, for clients without snippet support.
fn strip_snippet(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        match chars.peek() {
            Some('{') => {
                chars.next();
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
                if chars.peek() == Some(&':') {
                    chars.next();
                }
                let mut depth = 1;
                for c in chars.by_ref() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    out.push(c);
                }
            }
            Some(c) if c.is_ascii_digit() => {
                while chars.peek().is_some_and(char::is_ascii_digit) {
                    chars.next();
                }
            }
            _ => out.push('$'),
        }
    }
    out
}
