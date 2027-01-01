//! Expressions, by precedence.
use super::*;

#[derive(Clone, Copy)]
struct ExprContext {
    record: bool,
    changed: bool,
    pipe: bool,
}

impl ExprContext {
    const VALUE: Self = Self {
        record: true,
        changed: false,
        pipe: true,
    };
    const HEADER: Self = Self {
        record: false,
        ..Self::VALUE
    };
}

/// Above `&&`, so a term of a condition stops there.
const EQUALITY: u8 = 3;

const PREFIX: u8 = 12;
const CAST: u8 = 11;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn expr(&mut self) -> Parsed<ExprId> {
        self.precedence(0, ExprContext::VALUE)
    }

    pub(super) fn header_expr(&mut self, changed: bool) -> Parsed<ExprId> {
        self.precedence(
            0,
            ExprContext {
                record: false,
                changed,
                pipe: true,
            },
        )
    }

    /// One term of an `if` condition: what stands between `&&`.
    pub(super) fn condition_value(&mut self) -> Parsed<ExprId> {
        self.precedence(EQUALITY, ExprContext::HEADER)
    }

    /// Continue a header expression whose first operand is known.
    pub(super) fn header_rest(&mut self, start: u32, left: ExprId) -> Parsed<ExprId> {
        self.climb(start, left, 0, ExprContext::HEADER)
    }

    /// Whether `first`, `any` or `count` starts a search here. They stay
    /// ordinary names elsewhere.
    pub(super) fn search_start(&mut self) -> Option<SearchKind> {
        let kind = if self.word("first") {
            SearchKind::First
        } else if self.word("any") {
            SearchKind::Any
        } else if self.word("count") {
            SearchKind::Count
        } else {
            return None;
        };
        let search = match self.next.kind {
            // `size: count for i in 0..3 { }` is a property and a scene loop.
            Kind::For => self.ahead(2) != Kind::Name || self.ahead(3) != Kind::In,
            Kind::Name => {
                let word = &self.source[self.next.span(self.file).range()];
                !matches!(
                    word,
                    "ease"
                        | "where"
                        | "by"
                        | "partition"
                        | "step"
                        | "range"
                        | "label"
                        | "description"
                        | "renamed"
                ) && !matches!(self.ahead(2), Kind::Colon | Kind::LParen)
            }
            _ => false,
        };
        search.then_some(kind)
    }

    /// `first Query where condition by key`, or terms after `for`.
    fn search(&mut self, kind: SearchKind) -> Parsed<Expr> {
        self.bump();
        let mark = self.tags();
        let (query, terms) = if self.eat(Kind::For) {
            let terms = self.pending(
                |ast| &mut ast.terms,
                |p| {
                    let mark = p.ast.terms.mark();
                    loop {
                        let term = p.query_term(decl::Takes::Values)?;
                        p.ast.terms.push(term);
                        if !p.eat(Kind::Comma) {
                            break;
                        }
                    }
                    Ok(p.ast.terms.finish(mark))
                },
            )?;
            (None, self.from_clause(terms)?)
        } else {
            (Some(self.name()?), List::default())
        };
        let from = self.ast.expressions.len();
        let filter = self.where_clause()?;
        let key = if self.word("by") {
            if kind != SearchKind::First {
                return self.error(
                    "E201",
                    "only first takes a key",
                    "remove by: any and count do not choose a row",
                );
            }
            self.bump();
            Some(self.condition_value()?)
        } else {
            None
        };
        let tags = self.take_tags(mark);
        let filter = self.tag_filter(&tags, from, filter);
        let index = self.ast.searches.len() as u32;
        self.search_tags(index, tags);
        self.ast.searches.push(Search {
            kind,
            query,
            terms,
            filter,
            key,
        });
        Ok(Expr::Search(index))
    }

    pub(super) fn pattern_expr(&mut self) -> Parsed<ExprId> {
        self.precedence(
            0,
            ExprContext {
                record: false,
                changed: false,
                pipe: false,
            },
        )
    }

    fn precedence(&mut self, min: u8, context: ExprContext) -> Parsed<ExprId> {
        self.nested(|p| p.precedence_inner(min, context))
    }

    fn precedence_inner(&mut self, min: u8, context: ExprContext) -> Parsed<ExprId> {
        let start = self.current.start;
        let left = self.prefix(context)?;
        self.climb(start, left, min, context)
    }

    fn climb(
        &mut self,
        start: u32,
        mut left: ExprId,
        min: u8,
        context: ExprContext,
    ) -> Parsed<ExprId> {
        loop {
            let kind = self.current.kind;
            if kind == Kind::Percent
                && min < PREFIX
                && self.ast.ui.is_some()
                && self.current.start == self.previous_end
                && (matches!(
                    self.next.kind,
                    Kind::RBrace | Kind::Comma | Kind::Semicolon | Kind::RParen
                ) || context.record
                    && self.next.kind == Kind::Name
                    && matches!(self.ahead(2), Kind::Colon | Kind::LBrace))
            {
                self.bump();
                let span = self.span_from(start);
                left = self.call_scene(span, "percent", vec![left]);
                continue;
            }
            if kind == Kind::As && CAST >= min {
                self.bump();
                let ty = self.name()?;
                left = self.expression_node(start, Expr::Cast { value: left, ty });
                continue;
            }
            if kind == Kind::Pipe && !context.pipe {
                break;
            }
            let Some((op, priority)) = binary_operator(kind) else {
                break;
            };
            if priority < min {
                break;
            }
            self.bump();
            let right = self.precedence(priority + 1, context)?;
            left = self.expression_node(start, Expr::Binary { op, left, right });
        }
        Ok(left)
    }

    fn prefix(&mut self, context: ExprContext) -> Parsed<ExprId> {
        let start = self.current.start;
        let op = match self.current.kind {
            Kind::Bang => Unary::Not,
            Kind::Minus => Unary::Negate,
            Kind::Tilde => Unary::BitNot,
            Kind::Amp => {
                self.bump();
                let op = if self.eat(Kind::Mut) {
                    Unary::BorrowMut
                } else {
                    Unary::Borrow
                };
                let arg = self.precedence(PREFIX, context)?;
                return Ok(self.expression_node(start, Expr::Unary { op, arg }));
            }
            _ => {
                let base = self.primary(context)?;
                return self.postfix(start, base, false, context.record);
            }
        };
        self.bump();
        let arg = self.precedence(PREFIX, context)?;
        Ok(self.expression_node(start, Expr::Unary { op, arg }))
    }

    /// `{ value }`, one branch of an `if` value.
    fn branch_value(&mut self) -> Parsed<ExprId> {
        self.require(Kind::LBrace, "expected { before the branch value")?;
        let value = self.expr()?;
        self.require(Kind::RBrace, "expected } after the branch value")?;
        Ok(value)
    }

    fn primary(&mut self, context: ExprContext) -> Parsed<ExprId> {
        let start = self.current.start;
        if let Some(kind) = self.search_start()
            && !(context.record && self.ahead(2) == Kind::LBrace)
        {
            let search = self.search(kind)?;
            return Ok(self.expression_node(start, search));
        }
        let kind = match self.current.kind {
            Kind::Name => {
                let name = self.name()?;
                if context.record && self.at(Kind::LBrace) {
                    Expr::Record {
                        ty: Some(name),
                        fields: self.record()?,
                    }
                } else if self.at(Kind::LParen)
                    && self.next.kind == Kind::Name
                    && self.ahead(2) == Kind::Colon
                {
                    self.mesh_extent(name)?
                } else {
                    Expr::Name(name)
                }
            }
            Kind::Hex => return self.hex_color(),
            Kind::Match => {
                self.bump();
                return self.nested(|p| {
                    p.pending(
                        |ast| &mut ast.value_arms,
                        |p| p.pending(|ast| &mut ast.patterns, |p| p.match_expr(start)),
                    )
                });
            }
            Kind::If => {
                self.bump();
                let condition = self.header_expr(false)?;
                let then = self.branch_value()?;
                self.require(Kind::Else, "expected else: an if value needs both branches")?;
                let otherwise = if self.at(Kind::If) {
                    self.nested(|parser| parser.primary(context))?
                } else {
                    self.branch_value()?
                };
                Expr::If {
                    condition,
                    then,
                    otherwise,
                }
            }
            Kind::Number(number) => {
                self.bump();
                Expr::Number(number)
            }
            Kind::True | Kind::False => Expr::Bool(self.bump().kind == Kind::True),
            Kind::Quote => {
                self.bump();
                Expr::String(self.string_parts()?)
            }
            Kind::LParen => {
                self.bump();
                if self.at(Kind::Name) && self.next.kind == Kind::Comma {
                    let (relation, target) = self.pair_tail()?;
                    Expr::Pair { relation, target }
                } else {
                    let inner = self.precedence(
                        0,
                        ExprContext {
                            record: true,
                            pipe: true,
                            ..context
                        },
                    )?;
                    self.require(Kind::RParen, "expected ) after the grouped expression")?;
                    Expr::Group(inner)
                }
            }
            Kind::LBracket => {
                self.bump();
                if self.eat(Kind::For) {
                    let index = self.name()?;
                    self.require(Kind::In, "expected in after the index name")?;
                    let from = self.header_expr(false)?;
                    self.require(Kind::DotDot, "expected .. in the array range")?;
                    let end = self.header_expr(false)?;
                    let item = self.branch_value()?;
                    self.require(Kind::RBracket, "expected ] after the array comprehension")?;
                    return Ok(self.expression_node(
                        start,
                        Expr::ArrayFor {
                            index,
                            start: from,
                            end,
                            item,
                        },
                    ));
                }
                if self.eat(Kind::RBracket) {
                    return self.error(
                        "E206",
                        "an array needs at least one item",
                        "write [value; count] or list the items",
                    );
                }
                let first = self.expr()?;
                if self.eat(Kind::Semicolon) {
                    let count = self.expr()?;
                    self.require(Kind::RBracket, "expected ] after the array length")?;
                    Expr::Repeat {
                        value: first,
                        count,
                    }
                } else {
                    let items = self.pending(
                        |ast| &mut ast.args,
                        |p| {
                            let mark = p.ast.args.mark();
                            p.ast.args.push(first);
                            while p.eat(Kind::Comma) && !p.at(Kind::RBracket) {
                                let item = p.expr()?;
                                p.ast.args.push(item);
                            }
                            Ok(p.ast.args.finish(mark))
                        },
                    )?;
                    self.require(Kind::RBracket, "expected , or ] after the array item")?;
                    Expr::Array(items)
                }
            }
            Kind::LBrace if context.record => Expr::Record {
                ty: None,
                fields: self.record()?,
            },
            Kind::Spawn => {
                self.bump();
                if self.at(Kind::Name) && matches!(self.next.kind, Kind::Dot | Kind::LBracket) {
                    return self.value_spawn(start);
                }
                let prefab = if self.at(Kind::LBrace) {
                    None
                } else {
                    Some(self.name()?)
                };
                return self.scene_spawn(start, prefab);
            }
            Kind::Changed if self.synthetic.is_none() => {
                return self.error(
                    "E205",
                    "a change starts a handler, it is not a condition",
                    "write on changed(Match.score) when Game.Playing { }",
                );
            }
            Kind::Changed if context.changed => {
                self.bump();
                Expr::Changed(self.change_sources()?)
            }
            _ => return self.expected("expected an expression"),
        };
        Ok(self.expression_node(start, kind))
    }

    /// The value that `spawn value { ... }` reads: its `{` opens the entity.
    pub(super) fn spawned_value(&mut self) -> Parsed<ExprId> {
        let context = ExprContext {
            record: false,
            changed: false,
            pipe: true,
        };
        let start = self.current.start;
        let value = self.primary(context)?;
        self.postfix(start, value, false, false)
    }

    /// `base.a.b`, or `a.b` without a base.
    pub(super) fn path_value(&mut self, base: Option<ExprId>, path: &[Name]) -> ExprId {
        let (mut value, rest) = match base {
            Some(base) => (base, path),
            None => (self.node(path[0].span, Expr::Name(path[0])), &path[1..]),
        };
        for &field in rest {
            value = self.node(field.span, Expr::Member { base: value, field });
        }
        value
    }

    pub(super) fn group_source(&mut self) -> Parsed<ExprId> {
        let start = self.current.start;
        let base = self.primary(ExprContext {
            record: false,
            changed: false,
            pipe: true,
        })?;
        self.postfix(start, base, true, false)
    }

    fn postfix(
        &mut self,
        start: u32,
        mut base: ExprId,
        group: bool,
        record: bool,
    ) -> Parsed<ExprId> {
        loop {
            let kind = match self.current.kind {
                Kind::Dot if self.next.kind != Kind::Dot => {
                    self.bump();
                    let field = self.name()?;
                    // `v.F`: the field that `F` stands for, or `v` when `F` is a type.
                    if self.synthetic.is_none()
                        && self
                            .bound_symbol(&self.source[field.span.range()])
                            .is_some()
                    {
                        if let Some((_, fields)) = self.field_path(field.symbol) {
                            base = self.path_value(Some(base), &fields);
                        }
                        continue;
                    }
                    Expr::Member { base, field }
                }
                Kind::LParen if matches!(self.ast.expression(base).kind, Expr::Record { .. }) => {
                    return Ok(base);
                }
                Kind::LParen => {
                    self.bump();
                    Expr::Call {
                        callee: base,
                        args: self.arguments()?,
                    }
                }
                Kind::LBracket if !group => {
                    self.bump();
                    let index = self.header_expr(false)?;
                    self.require(
                        Kind::RBracket,
                        "expected ] after the index, component or pair",
                    )?;
                    match self.ast.expression(index).kind {
                        // `id[F]`, where `F` stands for a field.
                        Expr::Name(name) if self.field_path(name.symbol).is_some() => {
                            let (component, fields) = self.field_path(name.symbol).unwrap();
                            let component = Name {
                                span: name.span,
                                ..component
                            };
                            let key = WorldKey::Component(component);
                            let access = self.expression_node(start, Expr::Access { base, key });
                            let place = self.path_value(Some(access), &fields);
                            self.ast.expression(place).kind
                        }
                        Expr::Name(name) => Expr::Access {
                            base,
                            key: WorldKey::Component(name),
                        },
                        Expr::Pair { relation, target } => Expr::Access {
                            base,
                            key: WorldKey::Pair { relation, target },
                        },
                        _ => Expr::Index { base, index },
                    }
                }
                Kind::Question
                    if self.next.kind == Kind::Question
                        && self.next.start == self.current.end
                        && !group =>
                {
                    self.bump();
                    self.bump();
                    let default = self.precedence(PREFIX, ExprContext::VALUE)?;
                    base = self.default_value(start, base, default)?;
                    continue;
                }
                _ => return Ok(base),
            };
            base = self.expression_node(start, kind);
            base = self.presence_call(start, base);
            if record
                && self.at(Kind::LBrace)
                && let Some(value) = self.variant_record(start, base)?
            {
                return Ok(value);
            }
        }
    }

    pub(super) fn arguments(&mut self) -> Parsed<List<ExprId>> {
        self.separated(
            ListEnd::Token(Kind::RParen),
            true,
            |ast| &mut ast.args,
            Self::expr,
        )
    }

    pub(super) fn world_key(&mut self) -> Parsed<WorldKey> {
        if self.eat(Kind::LParen) {
            let (relation, target) = self.pair_tail()?;
            Ok(WorldKey::Pair { relation, target })
        } else {
            self.name().map(WorldKey::Component)
        }
    }

    fn pair_tail(&mut self) -> Parsed<(Name, ExprId)> {
        let relation = self.name()?;
        self.require(
            Kind::Comma,
            "expected , between the relation and its target",
        )?;
        let target = self.expr()?;
        self.require(Kind::RParen, "expected ) after the relation target")?;
        Ok((relation, target))
    }

    pub(super) fn record(&mut self) -> Parsed<List<ValueField>> {
        self.require(Kind::LBrace, "expected { before the initializer fields")?;
        let bindable = std::mem::take(&mut self.scenes.bindable);
        let mut named = None;
        self.separated(
            ListEnd::Token(Kind::RBrace),
            true,
            |ast| &mut ast.values,
            |p| {
                // `..value` completes the fields that the others leave out.
                if p.at(Kind::DotDot) {
                    let token = p.current;
                    if named.is_some() {
                        return p.error(
                            "E206",
                            ".. comes before the fields it completes",
                            "write {..value, field: x}",
                        );
                    }
                    p.bump();
                    named = Some(true);
                    let name = Some(p.intern(token));
                    let value = p.expr()?;
                    return Ok(ValueField { name, value });
                }
                let is_named = p.at(Kind::Name) && p.next.kind == Kind::Colon;
                if named.is_some_and(|previous| previous != is_named) {
                    return p.error(
                        "E206",
                        "mixed named and positional initializer fields",
                        "use field: value for every field, or omit all names",
                    );
                }
                named = Some(is_named);
                let name = if is_named {
                    let name = p.name()?;
                    p.bump();
                    Some(name)
                } else {
                    None
                };
                let bound = bindable && p.bind_prefix();
                let value = p.expr()?;
                if bound {
                    p.mark_bound(value);
                }
                Ok(ValueField { name, value })
            },
        )
    }

    fn string_parts(&mut self) -> Parsed<List<StringPart>> {
        let mark = self.ast.parts.mark();
        let result = self.string_parts_inner();
        let parts = self.ast.parts.finish(mark);
        result.map(|()| parts)
    }

    fn string_parts_inner(&mut self) -> Parsed<()> {
        loop {
            let part = match self.current.kind {
                Kind::Quote => {
                    self.bump();
                    return Ok(());
                }
                Kind::Text => StringPart::Text(self.bump().span(self.file)),
                Kind::Interpolate => {
                    self.bump();
                    let value = self.expr()?;
                    self.require(
                        Kind::InterpolationEnd,
                        "expected } after the interpolated expression",
                    )?;
                    StringPart::Interpolation(value)
                }
                _ => {
                    return self
                        .expected("expected string text, an interpolation or a closing quote");
                }
            };
            self.ast.parts.push(part);
        }
    }

    pub(super) fn change_sources(&mut self) -> Parsed<List<ExprId>> {
        if self.eat(Kind::LParen) {
            self.separated(
                ListEnd::Token(Kind::RParen),
                false,
                |ast| &mut ast.args,
                Self::change_path,
            )
        } else {
            let value = self.change_path()?;
            let mark = self.ast.args.mark();
            self.ast.args.push(value);
            Ok(self.ast.args.finish(mark))
        }
    }

    fn change_path(&mut self) -> Parsed<ExprId> {
        let start = self.current.start;
        let name = self.name()?;
        let mut base = self.expression_node(start, Expr::Name(name));
        let mut last = None;
        while self.eat(Kind::Dot) {
            let field = self.name()?;
            last = Some(field);
            base = self.expression_node(start, Expr::Member { base, field });
        }
        // The number of elements is a value of its own: equal means no change.
        if !self.partial && last.is_some_and(|field| self.is(field, "count")) {
            let span = self.span_from(start);
            let name = self.fresh(span);
            self.ast.declarations.push(Node {
                span,
                kind: Decl::Derive {
                    name,
                    ty: None,
                    value: base,
                },
            });
            return Ok(self.expression_node(start, Expr::Name(name)));
        }
        Ok(base)
    }
}

fn binary_operator(kind: Kind) -> Option<(Binary, u8)> {
    Some(match kind {
        Kind::Or => (Binary::Or, 1),
        Kind::And => (Binary::And, 2),
        Kind::EqEq => (Binary::Equal, 3),
        Kind::NotEq => (Binary::NotEqual, 3),
        Kind::Less => (Binary::Less, 4),
        Kind::LessEq => (Binary::LessEqual, 4),
        Kind::Greater => (Binary::Greater, 4),
        Kind::GreaterEq => (Binary::GreaterEqual, 4),
        Kind::Pipe => (Binary::BitOr, 5),
        Kind::Caret => (Binary::BitXor, 6),
        Kind::Amp => (Binary::BitAnd, 7),
        Kind::Shl => (Binary::Shl, 8),
        Kind::Shr => (Binary::Shr, 8),
        Kind::Plus => (Binary::Add, 9),
        Kind::Minus => (Binary::Subtract, 9),
        Kind::Star => (Binary::Multiply, 10),
        Kind::Slash => (Binary::Divide, 10),
        Kind::Percent => (Binary::Remainder, 10),
        _ => return None,
    })
}
