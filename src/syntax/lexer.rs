//! Tokens.
use crate::source::{Diagnostic, Diagnostics, FileId, Source, Span};

use super::ast::Number;

/// Token kinds. Comments and whitespace produce no token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    Eof,
    Invalid,
    Name,
    Number(Number),
    Hex,
    Quote,
    Text,
    Interpolate,
    InterpolationEnd,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    DotDot,
    Colon,
    Semicolon,
    Question,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Tilde,
    Amp,
    Caret,
    Equal,
    Less,
    Greater,
    Shl,
    Shr,
    Arrow,
    FatArrow,
    Pipe,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    EqEq,
    NotEq,
    LessEq,
    GreaterEq,
    And,
    Or,
    Struct,
    Tag,
    Relation,
    Event,
    Const,
    Mut,
    Prefab,
    Fn,
    Inline,
    Operator,
    Query,
    State,
    Enum,
    Match,
    Phase,
    System,
    On,
    Enter,
    Exit,
    Derive,
    Exclusive,
    Acyclic,
    As,
    In,
    For,
    Every,
    When,
    Before,
    After,
    Changed,
    Let,
    If,
    Else,
    While,
    Break,
    Continue,
    Return,
    Emit,
    Transition,
    Despawn,
    Spawn,
    Stop,
    True,
    False,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
}

impl Token {
    pub fn span(self, file: FileId) -> Span {
        Span {
            file,
            start: self.start,
            end: self.end,
        }
    }
}

/// Tokenize a whole source for tooling. Lexical errors are dropped: an
/// invalid character or literal becomes a `Kind::Invalid` token.
pub fn tokens(source: &Source<'_>) -> Vec<Token> {
    let mut tokens = Vec::with_capacity(source.text().len() / 4 + 1);
    tokens.extend(token_iter(source));
    tokens
}

/// Lex on demand, including a final EOF token.
pub fn token_iter<'a>(source: &'a Source<'a>) -> impl Iterator<Item = Token> + 'a {
    let mut lexer = Lexer::new(source);
    let mut diagnostics = Diagnostics::default();
    let mut eof = false;
    std::iter::from_fn(move || {
        if eof {
            return None;
        }
        let token = lexer.next(&mut diagnostics);
        eof = token.kind == Kind::Eof;
        Some(token)
    })
}

enum Mode {
    String { open: usize },
    Interpolation { open: usize, braces: u32 },
}

pub(super) struct Lexer<'a> {
    source: &'a str,
    file: FileId,
    pos: usize,
    modes: Vec<Mode>,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &Source<'a>) -> Self {
        Self {
            source: source.text(),
            file: source.id(),
            pos: 0,
            modes: Vec::new(),
        }
    }

    pub(super) fn range(source: &Source<'a>, start: usize, end: usize) -> Self {
        Self {
            source: &source.text()[..end],
            pos: start,
            ..Self::new(source)
        }
    }

    pub fn next(&mut self, diagnostics: &mut Diagnostics) -> Token {
        if matches!(self.modes.last(), Some(Mode::String { .. })) {
            return self.string(diagnostics);
        }

        let bytes = self.source.as_bytes();
        loop {
            let start = self.pos;
            let Some(&byte) = bytes.get(start) else {
                return self.eof(diagnostics);
            };
            self.pos += 1;
            let kind = match byte {
                b' ' | b'\t' | b'\r' | b'\n' => continue,
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    self.take_while(is_name_byte);
                    keyword(&bytes[start..self.pos])
                }
                b'0'..=b'9' => self.number(start, diagnostics),
                b'#' => {
                    self.take_while(is_name_byte);
                    let digits = &bytes[start + 1..self.pos];
                    if matches!(digits.len(), 6 | 8) && digits.iter().all(u8::is_ascii_hexdigit) {
                        Kind::Hex
                    } else {
                        self.error(
                            diagnostics,
                            start,
                            "E104",
                            "invalid RGB color",
                            "write six or eight hex digits after #",
                        );
                        Kind::Invalid
                    }
                }
                b'/' => match self.peek() {
                    b'/' => {
                        self.pos += 1;
                        self.take_while(|b| !matches!(b, b'\r' | b'\n'));
                        continue;
                    }
                    b'*' => {
                        self.pos += 1;
                        if !self.block_comment() {
                            self.error(
                                diagnostics,
                                start,
                                "E102",
                                "unterminated block comment",
                                "close the comment with */",
                            );
                        }
                        continue;
                    }
                    _ => self.operator(b'=', Kind::SlashEq, Kind::Slash),
                },
                b'"' => {
                    self.modes.push(Mode::String { open: start });
                    Kind::Quote
                }
                b'{' => {
                    if let Some(Mode::Interpolation { braces, .. }) = self.modes.last_mut() {
                        *braces += 1;
                    }
                    Kind::LBrace
                }
                b'}' => match self.modes.last_mut() {
                    Some(Mode::Interpolation { braces: 0, .. }) => {
                        self.modes.pop();
                        Kind::InterpolationEnd
                    }
                    Some(Mode::Interpolation { braces, .. }) => {
                        *braces -= 1;
                        Kind::RBrace
                    }
                    _ => Kind::RBrace,
                },
                b'(' => Kind::LParen,
                b')' => Kind::RParen,
                b'[' => Kind::LBracket,
                b']' => Kind::RBracket,
                b',' => Kind::Comma,
                b'.' => self.operator(b'.', Kind::DotDot, Kind::Dot),
                b':' => Kind::Colon,
                b';' => Kind::Semicolon,
                b'?' => Kind::Question,
                b'+' => self.operator(b'=', Kind::PlusEq, Kind::Plus),
                b'-' if self.peek() == b'>' => {
                    self.pos += 1;
                    Kind::Arrow
                }
                b'-' => self.operator(b'=', Kind::MinusEq, Kind::Minus),
                b'*' => self.operator(b'=', Kind::StarEq, Kind::Star),
                b'%' => self.operator(b'=', Kind::PercentEq, Kind::Percent),
                b'!' => self.operator(b'=', Kind::NotEq, Kind::Bang),
                b'~' => Kind::Tilde,
                b'^' => self.operator(b'=', Kind::CaretEq, Kind::Caret),
                b'=' if self.peek() == b'>' => {
                    self.pos += 1;
                    Kind::FatArrow
                }
                b'=' => self.operator(b'=', Kind::EqEq, Kind::Equal),
                b'<' if self.peek() == b'<' => {
                    self.pos += 1;
                    self.operator(b'=', Kind::ShlEq, Kind::Shl)
                }
                b'<' => self.operator(b'=', Kind::LessEq, Kind::Less),
                b'>' if self.peek() == b'>' => {
                    self.pos += 1;
                    self.operator(b'=', Kind::ShrEq, Kind::Shr)
                }
                b'>' => self.operator(b'=', Kind::GreaterEq, Kind::Greater),
                b'&' if self.peek() == b'&' => {
                    self.pos += 1;
                    Kind::And
                }
                b'&' => self.operator(b'=', Kind::AmpEq, Kind::Amp),
                b'|' if self.peek() == b'|' => {
                    self.pos += 1;
                    Kind::Or
                }
                b'|' => self.operator(b'=', Kind::PipeEq, Kind::Pipe),
                _ => {
                    self.pos = start + self.source[start..].chars().next().unwrap().len_utf8();
                    self.error(diagnostics, start, "E101", "unexpected character", "identifiers use ASCII letters, digits and underscores; use || for logical OR");
                    Kind::Invalid
                }
            };
            return self.token(kind, start);
        }
    }

    fn number(&mut self, start: usize, diagnostics: &mut Diagnostics) -> Kind {
        self.take_while(is_digit);
        let bytes = self.source.as_bytes();
        let mut decimal = false;
        if self.peek() == b'.' && bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit) {
            decimal = true;
            self.pos += 2;
            self.take_while(is_digit);
        }
        if matches!(self.peek(), b'e' | b'E') {
            decimal = true;
            self.pos += 1;
            if matches!(self.peek(), b'+' | b'-') {
                self.pos += 1;
            }
            let first = self.pos;
            self.take_while(is_digit);
            if first == self.pos {
                self.take_while(is_name_byte);
                self.error(
                    diagnostics,
                    start,
                    "E103",
                    "incomplete numeric exponent",
                    "write at least one digit after the exponent marker and sign",
                );
                return Kind::Invalid;
            }
        }
        let suffix = self.pos;
        self.take_while(is_name_byte);
        let number = match &bytes[suffix..self.pos] {
            b"" if decimal => Number::Decimal,
            b"" => Number::Integer,
            b"i8" if !decimal => Number::I8,
            b"i16" if !decimal => Number::I16,
            b"i32" if !decimal => Number::I32,
            b"i64" if !decimal => Number::I64,
            b"u8" if !decimal => Number::U8,
            b"u16" if !decimal => Number::U16,
            b"u32" if !decimal => Number::U32,
            b"u64" if !decimal => Number::U64,
            b"f32" => Number::F32,
            b"f64" => Number::F64,
            b"deg" => Number::Degrees,
            b"ns" => Number::Nanoseconds,
            b"us" => Number::Microseconds,
            b"ms" => Number::Milliseconds,
            b"s" => Number::Seconds,
            _ => {
                self.error(
                    diagnostics,
                    suffix,
                    "E104",
                    "invalid numeric suffix",
                    "use a numeric suffix, deg, ns, us, ms or s",
                );
                return Kind::Invalid;
            }
        };
        Kind::Number(number)
    }

    fn string(&mut self, diagnostics: &mut Diagnostics) -> Token {
        let start = self.pos;
        let bytes = self.source.as_bytes();
        while let Some(&byte) = bytes.get(self.pos) {
            match byte {
                b'"' | b'{' if self.pos != start => break,
                b'"' => {
                    self.pos += 1;
                    self.modes.pop();
                    return self.token(Kind::Quote, start);
                }
                b'{' => {
                    self.pos += 1;
                    self.modes.push(Mode::Interpolation {
                        open: start,
                        braces: 0,
                    });
                    return self.token(Kind::Interpolate, start);
                }
                b'\\' => {
                    let slash = self.pos;
                    self.pos += 1;
                    let Some(&escaped) = bytes.get(self.pos) else {
                        break;
                    };
                    if escape(escaped).is_some() {
                        self.pos += 1;
                    } else {
                        self.pos += self.source[self.pos..].chars().next().unwrap().len_utf8();
                        self.error(
                            diagnostics,
                            slash,
                            "E105",
                            "invalid string escape",
                            "escape a backslash, quote, brace, n, r or t",
                        );
                    }
                }
                b'}' => {
                    let brace = self.pos;
                    self.pos += 1;
                    self.error(
                        diagnostics,
                        brace,
                        "E106",
                        "unmatched closing brace in string",
                        "escape a literal closing brace with \\}",
                    );
                }
                _ => self.pos += 1,
            }
        }
        if self.pos == start {
            self.eof(diagnostics)
        } else {
            self.token(Kind::Text, start)
        }
    }

    fn block_comment(&mut self) -> bool {
        let bytes = self.source.as_bytes();
        while let Some(&byte) = bytes.get(self.pos) {
            self.pos += 1;
            if byte == b'*' && self.peek() == b'/' {
                self.pos += 1;
                return true;
            }
        }
        false
    }

    fn eof(&mut self, diagnostics: &mut Diagnostics) -> Token {
        if let Some(mode) = self.modes.pop() {
            let (open, code, message, help) = match mode {
                Mode::String { open } => (
                    open,
                    "E107",
                    "unterminated string",
                    "close the string with a double quote",
                ),
                Mode::Interpolation { open, .. } => (
                    open,
                    "E108",
                    "unterminated string interpolation",
                    "close the expression with }",
                ),
            };
            self.modes.clear();
            let opening = self.token(Kind::Invalid, open).span(self.file);
            diagnostics.push(
                Diagnostic::new(
                    code,
                    self.token(Kind::Eof, self.pos).span(self.file),
                    message,
                )
                .note(
                    Span {
                        end: opening.start + 1,
                        ..opening
                    },
                    "opened here",
                )
                .help(help),
            );
            return self.token(Kind::Invalid, self.pos);
        }
        self.token(Kind::Eof, self.pos)
    }

    fn token(&self, kind: Kind, start: usize) -> Token {
        Token {
            kind,
            start: start as u32,
            end: self.pos as u32,
        }
    }

    fn peek(&self) -> u8 {
        self.source.as_bytes().get(self.pos).copied().unwrap_or(0)
    }

    fn take_while(&mut self, test: impl Fn(u8) -> bool) {
        let bytes = self.source.as_bytes();
        while let Some(&byte) = bytes.get(self.pos) {
            if !test(byte) {
                break;
            }
            self.pos += 1;
        }
    }

    fn operator(&mut self, byte: u8, compound: Kind, single: Kind) -> Kind {
        if self.peek() == byte {
            self.pos += 1;
            compound
        } else {
            single
        }
    }

    #[cold]
    fn error(
        &self,
        diagnostics: &mut Diagnostics,
        start: usize,
        code: &'static str,
        message: &'static str,
        help: &'static str,
    ) {
        diagnostics.push(
            Diagnostic::new(
                code,
                self.token(Kind::Invalid, start).span(self.file),
                message,
            )
            .help(help),
        );
    }
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}
fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

pub(crate) fn escape(byte: u8) -> Option<u8> {
    Some(match byte {
        b'\\' | b'"' | b'{' | b'}' => byte,
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        _ => return None,
    })
}

pub(crate) fn is_name(text: &str) -> bool {
    keyword(text.as_bytes()) == Kind::Name
}

fn keyword(bytes: &[u8]) -> Kind {
    match bytes {
        b"struct" => Kind::Struct,
        b"tag" => Kind::Tag,
        b"relation" => Kind::Relation,
        b"event" => Kind::Event,
        b"const" => Kind::Const,
        b"mut" => Kind::Mut,
        b"prefab" => Kind::Prefab,
        b"fn" => Kind::Fn,
        b"inline" => Kind::Inline,
        b"operator" => Kind::Operator,
        b"query" => Kind::Query,
        b"state" => Kind::State,
        b"enum" => Kind::Enum,
        b"match" => Kind::Match,
        b"phase" => Kind::Phase,
        b"system" => Kind::System,
        b"on" => Kind::On,
        b"enter" => Kind::Enter,
        b"exit" => Kind::Exit,
        b"derive" => Kind::Derive,
        b"exclusive" => Kind::Exclusive,
        b"acyclic" => Kind::Acyclic,
        b"as" => Kind::As,
        b"in" => Kind::In,
        b"for" => Kind::For,
        b"every" => Kind::Every,
        b"when" => Kind::When,
        b"before" => Kind::Before,
        b"after" => Kind::After,
        b"changed" => Kind::Changed,
        b"let" => Kind::Let,
        b"if" => Kind::If,
        b"else" => Kind::Else,
        b"while" => Kind::While,
        b"break" => Kind::Break,
        b"continue" => Kind::Continue,
        b"return" => Kind::Return,
        b"emit" => Kind::Emit,
        b"transition" => Kind::Transition,
        b"despawn" => Kind::Despawn,
        b"spawn" => Kind::Spawn,
        b"stop" => Kind::Stop,
        b"true" => Kind::True,
        b"false" => Kind::False,
        _ => Kind::Name,
    }
}

/// A syntactically complete leading import.
#[derive(Clone, Copy)]
pub struct Import {
    pub span: Span,
    pub quoted: bool,
}

impl Import {
    pub fn target(self, text: &str) -> &str {
        let target = &text[self.span.range()];
        if self.quoted {
            &target[1..target.len() - 1]
        } else {
            target
        }
    }

    pub fn builtin(self, text: &str) -> bool {
        !self.quoted && matches!(self.target(text), "engine" | "ui" | "persist")
    }
}

/// Read the leading directives only. The parser diagnoses malformed syntax.
pub fn imports<'a>(source: &'a Source<'a>) -> impl Iterator<Item = Import> + 'a {
    let mut lexer = Lexer::new(source);
    let mut diagnostics = Diagnostics::default();
    std::iter::from_fn(move || {
        let keyword = lexer.next(&mut diagnostics);
        if keyword.kind != Kind::Name || &source.text()[keyword.span(source.id()).range()] != "use"
        {
            return None;
        }
        let name = lexer.next(&mut diagnostics);
        let mut span = name.span(source.id());
        let quoted = name.kind == Kind::Quote;
        if quoted {
            let mut end = lexer.next(&mut diagnostics);
            if end.kind == Kind::Text {
                end = lexer.next(&mut diagnostics);
            }
            if end.kind != Kind::Quote {
                return None;
            }
            span.end = end.end;
        } else if name.kind != Kind::Name {
            return None;
        }
        (lexer.next(&mut diagnostics).kind == Kind::Semicolon).then_some(Import { span, quoted })
    })
    .fuse()
}
