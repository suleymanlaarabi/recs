//! The top-level declarations of one file, found with the lexer alone. A file
//! that does not compile keeps its declarations, and every byte of a file
//! belongs to exactly one declaration or to the space between two.
use recs::source::{FileId, Source};
use recs::syntax::{Token, TokenKind as K, tokens};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Kind {
    Import,
    Struct,
    Tag,
    Relation,
    Event,
    Const,
    Global,
    Entity,
    Prefab,
    Mesh,
    Function,
    Query,
    State,
    Enum,
    Phase,
    System,
    Handler,
    Derive,
    Machine,
    Surface,
    Track,
    Animation,
    Persist,
    Scope,
    /// `for` and `if` around scene entities.
    Scene,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Import => "use",
            Self::Struct => "struct",
            Self::Tag => "tag",
            Self::Relation => "relation",
            Self::Event => "event",
            Self::Const => "const",
            Self::Global => "mut",
            Self::Entity => "entity",
            Self::Prefab => "prefab",
            Self::Mesh => "mesh",
            Self::Function => "fn",
            Self::Query => "query",
            Self::State => "state",
            Self::Enum => "enum",
            Self::Phase => "phase",
            Self::System => "system",
            Self::Handler => "on",
            Self::Derive => "derive",
            Self::Machine => "machine",
            Self::Surface => "surface",
            Self::Track => "track",
            Self::Animation => "animation",
            Self::Persist => "persist",
            Self::Scope => "scope",
            Self::Scene => "scene",
        }
    }

    /// It has a body that runs.
    pub fn runs(self) -> bool {
        matches!(self, Self::System | Self::Handler | Self::Function)
    }

    pub fn is_type(self) -> bool {
        matches!(
            self,
            Self::Struct
                | Self::Tag
                | Self::Relation
                | Self::Event
                | Self::Enum
                | Self::State
                | Self::Machine
                | Self::Scope
        )
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: Kind,
    /// A handler without a name uses its header.
    pub name: String,
    pub named: bool,
    pub private: bool,
    pub span: Range<usize>,
    /// The comment lines that touch the declaration, up to its start.
    pub comment: usize,
    /// From the first word to the body or to the end.
    pub head: Range<usize>,
    /// The names used. Fields after a dot and labels in lower case are left out.
    pub names: Vec<Range<usize>>,
}

impl Item {
    pub fn whole(&self) -> Range<usize> {
        self.comment..self.span.end
    }
}

/// Why a piece of code has no complete declaration, with its offset.
pub type Broken = (usize, &'static str);

pub fn scan(text: &str) -> Result<Vec<Item>, Broken> {
    let source = Source::new(FileId(0), "", text).map_err(|_| (0, "the file is too large"))?;
    let tokens = tokens(&source);
    let mut scanner = Scanner {
        text,
        tokens: &tokens,
        at: 0,
    };
    let mut items: Vec<Item> = Vec::new();
    let mut previous = 0;
    while scanner.kind(0) != K::Eof {
        let mut item = scanner.item()?;
        item.comment = comment(text, previous, item.span.start);
        previous = item.span.end;
        let same = |other: &&Item| {
            other.name == item.name
                || other
                    .name
                    .strip_prefix(&*item.name)
                    .is_some_and(|r| r.starts_with('#'))
        };
        // Copies of one name keep apart: `Cube`, `Cube#2`.
        let copies = if item.kind == Kind::Import {
            0
        } else {
            items.iter().filter(same).count()
        };
        if copies > 0 {
            item.name = format!("{}#{}", item.name, copies + 1);
        }
        items.push(item);
    }
    Ok(items)
}

/// The start of the `//` lines right above a declaration.
fn comment(text: &str, from: usize, start: usize) -> usize {
    let line = text[..start].rfind('\n').map_or(0, |end| end + 1);
    if line < from || !text[line..start].trim().is_empty() {
        return start;
    }
    let mut first = start;
    let mut end = line;
    while end > from {
        let above = text[..end - 1].rfind('\n').map_or(0, |at| at + 1);
        if above < from || !text[above..end].trim_start().starts_with("//") {
            break;
        }
        first = above;
        end = above;
    }
    first
}

struct Scanner<'a> {
    text: &'a str,
    tokens: &'a [Token],
    at: usize,
}

impl Scanner<'_> {
    fn token(&self, ahead: usize) -> Token {
        self.tokens[(self.at + ahead).min(self.tokens.len() - 1)]
    }

    fn kind(&self, ahead: usize) -> K {
        self.token(ahead).kind
    }

    fn word(&self, ahead: usize) -> &str {
        let token = self.token(ahead);
        self.text
            .get(token.start as usize..token.end as usize)
            .unwrap_or("")
    }

    fn start(&self) -> usize {
        self.token(0).start as usize
    }

    fn item(&mut self) -> Result<Item, Broken> {
        let first = self.at;
        let start = self.start();
        let private = self.word(0) == "private";
        self.at += usize::from(private);
        let word = self.word(0).to_owned();
        let named = |s: &Self, ahead: usize| s.word(ahead).to_owned();
        let contextual = self.kind(0) == K::Name && self.kind(1) == K::Name;
        let (kind, name, end) = match self.kind(0) {
            K::Name if word == "use" => (Kind::Import, String::new(), End::Semicolon),
            K::Struct => (Kind::Struct, named(self, 1), End::Paren),
            K::Tag => (Kind::Tag, named(self, 1), End::Paren),
            K::Relation => (Kind::Relation, named(self, 1), End::Paren),
            K::Event => (Kind::Event, named(self, 1), End::Paren),
            K::Mut => (Kind::Global, named(self, 1), End::Semicolon),
            K::Const if !matches!(self.kind(1), K::Fn | K::Operator) => {
                (Kind::Const, named(self, 1), End::Semicolon)
            }
            K::Const | K::Fn | K::Inline | K::Operator => {
                let mut at = 0;
                while matches!(self.kind(at), K::Const | K::Inline) {
                    at += 1;
                }
                let name = match self.kind(at) {
                    K::Operator => format!("operator {}", self.word(at + 1)),
                    _ => named(self, at + 1),
                };
                (Kind::Function, name, End::Brace)
            }
            K::Prefab => (Kind::Prefab, named(self, 1), End::Brace),
            K::Query => (Kind::Query, named(self, 1), End::Paren),
            K::State => (Kind::State, named(self, 1), End::Brace),
            K::Enum => (Kind::Enum, named(self, 1), End::Brace),
            K::Phase => (Kind::Phase, named(self, 1), End::Phase),
            K::System => (Kind::System, named(self, 1), End::Brace),
            K::On => (Kind::Handler, String::new(), End::Brace),
            // `after 12s in Trip.Eating(id, e) { ... }`
            K::After => (Kind::Handler, String::new(), End::Brace),
            K::Derive => (Kind::Derive, named(self, 1), End::Either),
            K::For | K::If => (Kind::Scene, String::new(), End::Brace),
            K::Name if contextual && word == "mesh" => (Kind::Mesh, named(self, 1), End::Brace),
            K::Name if contextual && word == "machine" => {
                (Kind::Machine, named(self, 1), End::Brace)
            }
            K::Name if contextual && word == "scope" => {
                (Kind::Scope, named(self, 1), End::Semicolon)
            }
            K::Name if contextual && word == "surface" => {
                (Kind::Surface, named(self, 1), End::Brace)
            }
            K::Name if contextual && word == "track" => (Kind::Track, named(self, 1), End::Brace),
            K::Name if contextual && word == "animation" => {
                (Kind::Animation, named(self, 1), End::Brace)
            }
            K::Name if contextual && matches!(&*word, "save" | "settings" | "profile") => {
                (Kind::Persist, named(self, 1), End::Either)
            }
            K::Name if matches!(self.kind(1), K::Colon | K::LBrace | K::LParen) => {
                (Kind::Entity, word, End::Brace)
            }
            _ => return Err((start, "expected a declaration")),
        };
        let body = self.skip(end, start)?;
        let last = self.tokens[self.at - 1].end as usize;
        // From the first word, without `private`.
        let begin = self.tokens[first + usize::from(private)].start as usize;
        let head = begin..body.unwrap_or(last);
        let header = squeeze(&self.text[head.clone()]);
        let mut item = Item {
            kind,
            named: true,
            private,
            span: start..last,
            comment: start,
            names: self.names(first, self.at),
            head,
            name,
        };
        if item.name.is_empty() && kind != Kind::Import {
            let own = (kind == Kind::Handler)
                .then(|| self.alias(first, body))
                .flatten();
            item.named = own.is_some() || kind != Kind::Handler;
            item.name = own.unwrap_or(header);
        } else if kind == Kind::Import {
            item.name = header.trim_end_matches(';').to_owned();
        }
        Ok(item)
    }

    /// The name after `as` in the header of a handler.
    fn alias(&self, first: usize, body: Option<usize>) -> Option<String> {
        let mut depth = 0;
        for i in first..self.at {
            let token = self.tokens[i];
            if body.is_some_and(|body| token.start as usize >= body) {
                break;
            }
            match token.kind {
                K::LParen | K::LBracket => depth += 1,
                K::RParen | K::RBracket => depth -= 1,
                K::As if depth == 0 => {
                    let name = self.tokens.get(i + 1)?;
                    return self
                        .text
                        .get(name.start as usize..name.end as usize)
                        .map(str::to_owned);
                }
                _ => {}
            }
        }
        None
    }

    fn names(&self, first: usize, end: usize) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        for i in first..end {
            let token = self.tokens[i];
            if token.kind != K::Name {
                continue;
            }
            let dotted = i > 0 && self.tokens[i - 1].kind == K::Dot;
            // A label of a record or a field, `name: value`.
            let label = self
                .tokens
                .get(i + 1)
                .is_some_and(|next| next.kind == K::Colon);
            let range = token.start as usize..token.end as usize;
            let field = label && self.text[range.clone()].starts_with(|c: char| !c.is_uppercase());
            if !dotted && !field {
                out.push(range);
            }
        }
        out
    }

    /// Move after the declaration. Returns the offset of its body.
    fn skip(&mut self, end: End, start: usize) -> Result<Option<usize>, Broken> {
        let mut depth = 0u32;
        let mut body = None;
        loop {
            let token = self.token(0);
            match token.kind {
                K::Eof if end == End::Phase => return Ok(None),
                K::Eof => return Err((start, "this declaration does not end")),
                K::LParen | K::LBracket => depth += 1,
                K::LBrace => {
                    if depth == 0 && body.is_none() && end != End::Semicolon {
                        body = Some(token.start as usize);
                    }
                    depth += 1;
                }
                K::RParen | K::RBracket | K::RBrace => {
                    if depth == 0 {
                        return Err((token.start as usize, "this bracket closes nothing"));
                    }
                    depth -= 1;
                    self.at += 1;
                    if depth > 0 {
                        continue;
                    }
                    match (end, token.kind) {
                        (End::Paren, K::RParen) => {
                            while matches!(self.kind(0), K::Exclusive | K::Acyclic) {
                                self.at += 1;
                            }
                            // The local columns of a query.
                            if self.kind(0) != K::LBrace {
                                if self.kind(0) == K::Semicolon {
                                    self.at += 1;
                                }
                                return Ok(None);
                            }
                        }
                        (End::Brace | End::Either | End::Paren, K::RBrace) => {
                            // `= if a { b } else { c };` goes on.
                            let goes_on = matches!(self.kind(0), K::Else | K::Semicolon)
                                || end == End::Either && !self.starts_item();
                            if self.kind(0) == K::Semicolon {
                                self.at += 1;
                                return Ok(None);
                            }
                            if !goes_on {
                                return Ok(body);
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                K::Semicolon if depth == 0 => {
                    self.at += 1;
                    return Ok(None);
                }
                _ if end == End::Phase && self.phase_ends(start) => return Ok(None),
                _ => {}
            }
            self.at += 1;
        }
    }

    /// A phase has no end mark: the next line that starts a declaration ends it.
    fn phase_ends(&self, start: usize) -> bool {
        let at = self.start();
        let line = self.text[..at].rfind('\n').map_or(0, |end| end + 1);
        line > start
            && self.text[line..at].trim().is_empty()
            && !matches!(self.kind(0), K::Before | K::After | K::Every)
    }

    fn starts_item(&self) -> bool {
        let at = self.start();
        let line = self.text[..at].rfind('\n').map_or(0, |end| end + 1);
        self.kind(0) == K::Eof
            || self.text[line..at].trim().is_empty()
                && !matches!(
                    self.kind(0),
                    K::Dot | K::Plus | K::Minus | K::Star | K::Slash | K::And | K::Or
                )
    }
}

#[derive(Clone, Copy, PartialEq)]
enum End {
    Semicolon,
    Paren,
    Brace,
    Either,
    Phase,
}

/// Any run of white space becomes one space.
pub fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_without_an_end_mark_and_copies_keep_their_own_text() {
        let text = "use ui;\n\n// Beat\nphase Sim every 16ms after Update\nphase Next\n    after Sim\nCube {}\nCube { scale: 2 }\n\
                    query Q(a: A) { local v: f32 = 0; }\nderive low = if a { 1 } else { 2 };\nderive Bar for (h: H) { frac = h.v; }\n\
                    on enter Game.Playing { x(); }\non Hit(h) as Hurt { }\nrelation Of() exclusive\nprivate const fn f() -> u32 { return 1; }\n\
                    const operator + (a: V, b: V) -> V { return a; }\nmut a = V {1};";
        let items = scan(text).unwrap();
        let names: Vec<_> = items.iter().map(|i| &*i.name).collect();
        assert_eq!(
            names,
            [
                "use ui",
                "Sim",
                "Next",
                "Cube",
                "Cube#2",
                "Q",
                "low",
                "Bar",
                "on enter Game.Playing",
                "Hurt",
                "Of",
                "f",
                "operator +",
                "a"
            ]
        );
        assert!(text[items[1].whole()].starts_with("// Beat\nphase"));
        assert_eq!(&text[items[2].span.clone()], "phase Next\n    after Sim");
        assert!(!items[8].named && items[9].named && items[11].private);
        assert_eq!(&text[items[11].head.clone()], "const fn f() -> u32 ");
        assert!(scan("system X { a").is_err() && scan("}").is_err());
    }
}
