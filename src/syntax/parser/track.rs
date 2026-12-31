//! `track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth }` declares
//! `Lift(t)`, a plain function of time in seconds, `Lift(duration)`, and its
//! length `Lift()`.
use super::super::engine;
use super::*;

/// The words after `ease`. The first one needs no function.
const EASES: [&str; 8] = [
    "Linear", "In", "Out", "InOut", "Elastic", "Bounce", "Smooth", "Step",
];
const STEP: usize = 7;

const CURVES: [&str; 9] = [
    "__in",
    "__out",
    "__both",
    "__elastic",
    "__bounce",
    "__smooth",
    "__turn",
    "__long_turn",
    "__long",
];

struct Key {
    at: u64,
    value: Name,
    /// What the program wrote: equal text is an equal value.
    text: Span,
    curve: usize,
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn track_declaration(&mut self) -> Parsed<Decl> {
        self.bump();
        let name = self.name()?;
        let mut cycle = None;
        if self.eat(Kind::LParen) {
            if !self.at(Kind::RParen) {
                if !self.word("cycle") {
                    return self.expected("write track Name(cycle: 10s) or track Name");
                }
                self.bump();
                self.require(Kind::Colon, "expected : after cycle")?;
                cycle = Some(self.clip_duration()?);
            }
            self.require(Kind::RParen, "expected ) after the cycle")?;
        }
        self.require(Kind::Arrow, "write -> and the type of the value")?;
        let ty = self.type_ref(false)?;
        if ty.buffer || !self.ast.args(ty.dims).is_empty() {
            self.diagnostics.push(Diagnostic::new(
                "E205",
                ty.span,
                "a track gives one value, not a list or an array",
            ));
            return Err(Failed);
        }
        self.require(Kind::LBrace, "expected { before the keys")?;
        let mut keys: Vec<Key> = Vec::new();
        let mut written = Vec::new();
        while !self.eat(Kind::RBrace) {
            let key = self.current.span(self.file);
            let (_, at) = self.clip_duration()?;
            if keys.last().is_some_and(|last| at <= last.at) {
                self.diagnostics
                    .push(Diagnostic::new("E205", key, "key times must increase"));
                return Err(Failed);
            }
            if cycle.is_some_and(|(_, cycle)| at > cycle) {
                self.diagnostics.push(Diagnostic::new(
                    "E205",
                    key,
                    "this key is after the end of the cycle",
                ));
                return Err(Failed);
            }
            self.require(Kind::Colon, "expected : after the key time")?;
            let start = self.current.start;
            let value = self.expr()?;
            let text = self.span_from(start);
            let curve = if self.word("ease") {
                self.bump();
                self.ease()?
            } else {
                0
            };
            // A constant: computed once, and refused when it is not one.
            let value_name = self.fresh(text);
            written.push(Stmt::Expr(value));
            let kind = Decl::Global {
                mutable: false,
                name: value_name,
                ty: Some(ty),
                value,
            };
            if !self.partial {
                self.hide(text, kind);
            }
            keys.push(Key {
                at,
                value: value_name,
                text,
                curve,
            });
            if !self.eat(Kind::Comma) {
                self.require(Kind::RBrace, "expected , or } after a key")?;
                break;
            }
        }
        if keys.is_empty() || cycle.is_some_and(|(_, cycle)| cycle == 0) {
            self.diagnostics.push(Diagnostic::new(
                "E205",
                name.span,
                "a track needs a key, and a cycle longer than zero",
            ));
            return Err(Failed);
        }
        let time = self.fresh(name.span);
        if self.partial {
            // An editor needs the header and the values.
            let body = self.bind_block(name.span, written);
            let number = self.known_name("f32", name.span);
            return Ok(self.track_function(name, time, number, ty, body));
        }
        self.track_curves(name.span);
        let body = self.track_body(name.span, time, &keys, cycle.map(|(_, cycle)| cycle));
        let number = self.known_name("f32", name.span);
        let first = self.track_function(name, time, number, ty, body);
        let long = self.fresh(name.span);
        let mut args = vec![self.node(name.span, Expr::Name(long))];
        let wrap = match cycle {
            Some((_, cycle)) => {
                let cycle = Number::GeneratedDuration(cycle);
                args.push(self.node(name.span, Expr::Number(cycle)));
                "__long_turn"
            }
            None => "__long",
        };
        let seconds = self.track_call(name.span, wrap, &args);
        let callee = self.node(name.span, Expr::Name(name));
        let args = self.ast.args.store([seconds]);
        let value = self.node(name.span, Expr::Call { callee, args });
        let body = self.bind_block(name.span, vec![Stmt::Return(Some(value))]);
        let duration = self.known_name("duration", name.span);
        let second = self.track_function(name, long, duration, ty, body);
        // `Lift()` is the length: the cycle, or the time of the last key.
        let length = cycle.map_or(keys[keys.len() - 1].at, |(_, cycle)| cycle);
        let length = Number::GeneratedDuration(length);
        let length = self.node(name.span, Expr::Number(length));
        let body = self.bind_block(name.span, vec![Stmt::Return(Some(length))]);
        let kind = Decl::Function {
            name,
            constant: false,
            inline: true,
            operator: None,
            params: Default::default(),
            result: Some(TypeRef {
                span: name.span,
                name: duration,
                mode: PassMode::Value,
                dims: Default::default(),
                buffer: false,
            }),
            body,
        };
        self.hide(name.span, kind);
        // The one in seconds comes first: a bare number means seconds.
        self.ast.declarations.push(Node {
            span: name.span,
            kind: first,
        });
        let id = DeclId::from_index(self.ast.declarations.len());
        self.ast.hidden.insert(id);
        Ok(second)
    }

    pub(super) fn keyword(&mut self, word: &'static str) -> Parsed<()> {
        if !self.word(word) {
            return self.expected(word);
        }
        self.bump();
        Ok(())
    }

    fn ease(&mut self) -> Parsed<usize> {
        match EASES.iter().position(|word| self.word(word)) {
            Some(curve) => {
                self.bump();
                Ok(curve)
            }
            None => {
                self.expected("expected Linear, In, Out, InOut, Smooth, Elastic, Bounce or Step")
            }
        }
    }

    /// A duration literal and its nanoseconds.
    fn clip_duration(&mut self) -> Parsed<(ExprId, u64)> {
        if let Kind::Number(
            n @ (Number::Seconds
            | Number::Milliseconds
            | Number::Microseconds
            | Number::Nanoseconds),
        ) = self.current.kind
        {
            let token = self.bump();
            let text = &self.source[token.span(self.file).range()];
            if let Some(value) = crate::syntax::duration_literal(text, n) {
                return Ok((self.expression_node(token.start, Expr::Number(n)), value));
            }
        }
        self.expected("expected a duration literal")
    }

    fn track_function(
        &mut self,
        name: Name,
        time: Name,
        of: Name,
        ty: TypeRef,
        body: BlockId,
    ) -> Decl {
        let params = self.ast.fields.store([Field {
            name: time,
            ty: TypeRef {
                span: name.span,
                name: of,
                mode: PassMode::Value,
                dims: Default::default(),
                buffer: false,
            },
            default: None,
            constant: false,
        }]);
        Decl::Function {
            name,
            constant: false,
            inline: true,
            operator: None,
            params,
            result: Some(ty),
            body,
        }
    }

    fn track_number(&mut self, span: Span, value: f64) -> ExprId {
        let bits = (value as f32).to_bits();
        self.node(span, Expr::Number(Number::GeneratedF32(bits)))
    }

    fn track_call(&mut self, span: Span, curve: &str, args: &[ExprId]) -> ExprId {
        let index = CURVES.iter().position(|name| *name == curve).unwrap();
        let symbol = self.curves[index];
        let callee = self.node(span, Expr::Name(Name { symbol, span }));
        let args = self.ast.args.store(args.iter().copied());
        self.node(span, Expr::Call { callee, args })
    }

    fn track_body(&mut self, span: Span, time: Name, keys: &[Key], cycle: Option<u64>) -> BlockId {
        let seconds = |nanos: u64| nanos as f64 / 1e9;
        let mut statements = Vec::new();
        let at = match cycle {
            Some(cycle) => {
                let time = self.node(span, Expr::Name(time));
                let cycle = self.track_number(span, seconds(cycle));
                let value = self.track_call(span, "__turn", &[time, cycle]);
                let name = self.fresh(span);
                statements.push(Stmt::Bind {
                    mutable: false,
                    name,
                    ty: None,
                    value,
                });
                name
            }
            None => time,
        };
        let last = &keys[keys.len() - 1];
        let mut value = self.node(last.text, Expr::Name(last.value));
        for index in (0..keys.len()).rev() {
            let key = &keys[index];
            let then = match index.checked_sub(1).map(|before| &keys[before]) {
                None => self.node(key.text, Expr::Name(key.value)),
                Some(before) => {
                    let from = self.node(key.text, Expr::Name(before.value));
                    let same = self.source[before.text.range()] == self.source[key.text.range()];
                    if same || key.curve == STEP {
                        from
                    } else {
                        let left = self.node(span, Expr::Name(at));
                        let right = self.track_number(span, seconds(before.at));
                        let op = Binary::Subtract;
                        let left = self.node(span, Expr::Binary { op, left, right });
                        let right = self.track_number(span, 1e9 / (key.at - before.at) as f64);
                        let op = Binary::Multiply;
                        let x = self.node(span, Expr::Binary { op, left, right });
                        let x = match key.curve {
                            0 => x,
                            curve => self.track_call(span, CURVES[curve - 1], &[x]),
                        };
                        let to = self.node(key.text, Expr::Name(key.value));
                        let lerp = self.known_name("lerp", span);
                        let callee = self.node(span, Expr::Name(lerp));
                        let args = self.ast.args.store([from, to, x]);
                        self.node(key.text, Expr::Call { callee, args })
                    }
                }
            };
            let left = self.node(span, Expr::Name(at));
            let right = self.track_number(span, seconds(key.at));
            let op = Binary::Less;
            let condition = self.node(span, Expr::Binary { op, left, right });
            value = self.node(
                span,
                Expr::If {
                    condition,
                    then,
                    otherwise: value,
                },
            );
        }
        statements.push(Stmt::Return(Some(value)));
        self.bind_block(span, statements)
    }

    /// Declare the curves, at the first track.
    fn track_curves(&mut self, span: Span) {
        if !self.curves.is_empty() {
            return;
        }
        self.curves = CURVES.iter().map(|_| self.fresh(span).symbol).collect();
        self.ast.template_anchor.get_or_insert(span);
        let base =
            engine::UI.len() + engine::SURFACE.len() + engine::MACHINE.len() + engine::ORDER.len();
        let source = Source::new(engine::file(self.file), "<track>", engine::SOURCE).unwrap();
        let mut p = Parser::new(
            &source,
            Lexer::range(&source, base, base + engine::TRACK.len()),
        );
        std::mem::swap(&mut self.ast, &mut p.ast);
        std::mem::swap(&mut self.symbols, &mut p.symbols);
        p.synthetic = Some(span);
        p.symbols
            .extend(CURVES.into_iter().zip(self.curves.iter().copied()));
        p.declarations();
        assert!(p.diagnostics.is_empty(), "invalid track template");
        self.ast = p.ast;
        self.symbols = p.symbols;
        self.symbols.retain(|text, _| !CURVES.contains(text));
    }
}
