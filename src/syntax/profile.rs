use crate::source::{Diagnostic, Diagnostics, Source};

use super::ast::Ast;
use super::lexer::{Kind, Lexer, Token};
use super::parser::{TokenStream, parse_tokens};

pub struct TokenBuffer<'a> {
    source: &'a Source<'a>,
    tokens: Vec<Token>,
}

pub fn tokenize<'a>(source: &'a Source<'a>) -> Result<TokenBuffer<'a>, Vec<Diagnostic>> {
    let mut lexer = Lexer::new(source);
    let mut diagnostics = Diagnostics::default();
    let mut tokens = Vec::new();
    loop {
        let token = lexer.next(&mut diagnostics);
        tokens.push(token);
        if token.kind == Kind::Eof {
            break;
        }
    }
    if diagnostics.is_empty() {
        Ok(TokenBuffer { source, tokens })
    } else {
        Err(diagnostics.finish())
    }
}

impl<'a> TokenBuffer<'a> {
    pub fn token_count(&self) -> usize {
        self.tokens.len() - 1
    }

    pub fn parse(&self) -> Result<Ast<'a>, Vec<Diagnostic>> {
        parse_tokens(self.source, Replay(self.tokens.iter()), false)
    }
}

struct Replay<'a>(std::slice::Iter<'a, Token>);

impl TokenStream for Replay<'_> {
    fn next(&mut self, _: &mut Diagnostics) -> Token {
        self.0.next().copied().unwrap_or(Token {
            kind: Kind::Eof,
            start: 0,
            end: 0,
        })
    }
}
