//! Blocks, statements and patterns.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn block(&mut self) -> Parsed<BlockId> {
        let start = self.current.start;
        self.require(Kind::LBrace, "expected { to open the block")?;
        let mark = self.ast.instructions.mark();
        let result = self.nested(Self::block_contents);
        let instructions = self.ast.instructions.finish(mark);
        result?;
        let id = BlockId::from_index(self.ast.blocks.len());
        let span = self.span_from(start);
        self.ast.blocks.push(Node {
            span,
            kind: instructions,
        });
        Ok(id)
    }

    fn block_contents(&mut self) -> Parsed<()> {
        while !self.eat(Kind::RBrace) {
            if matches!(self.current.kind, Kind::Eof | Kind::Else)
                || declaration_keyword(self.current.kind)
            {
                let error = self.expected("expected } to close the block");
                return if self.partial { Ok(()) } else { error };
            }
            let start = self.current.start;
            match self.statement() {
                Ok(statement) => self.ast.instructions.push(statement),
                Err(Failed) => self.recover_statement(start),
            }
        }
        Ok(())
    }

    fn statement(&mut self) -> Parsed<StmtId> {
        let start = self.current.start;
        let several =
            self.at(Kind::Let) && (self.next.kind == Kind::Amp || self.ahead(2) == Kind::Comma);
        let kind = match self.current.kind {
            Kind::LBrace => Stmt::Block(self.block()?),
            Kind::If => {
                self.bump();
                return self.nested(|p| p.if_stmt(start));
            }
            Kind::While => {
                self.bump();
                let searches = self.ast.searches.len();
                let condition = self.header_expr(false)?;
                if self.ast.searches.len() != searches {
                    // The search runs again before each round.
                    let body = self.block()?;
                    return Ok(self.searching_while(start, condition, body));
                }
                Stmt::While {
                    condition,
                    body: self.block()?,
                }
            }
            Kind::Name if self.word("parallel") && self.next.kind == Kind::For => {
                self.bump();
                self.bump();
                let index = self.name()?;
                self.require(Kind::In, "expected in after the parallel loop index")?;
                let start = self.header_expr(false)?;
                self.require(Kind::DotDot, "expected .. in the parallel loop range")?;
                let end = self.header_expr(false)?;
                let partition = if self.word("partition") {
                    self.bump();
                    self.require(Kind::LParen, "expected ( after partition")?;
                    let rows = self.expr()?;
                    self.require(Kind::Comma, "expected group ends")?;
                    let ends = self.expr()?;
                    self.require(Kind::Comma, "expected destination")?;
                    let dst = self.expr()?;
                    self.require(Kind::RParen, "expected ) after destination")?;
                    Some([rows, ends, dst])
                } else {
                    None
                };
                let body = self.block()?;
                Stmt::ParallelFor {
                    partition,
                    index,
                    start,
                    end,
                    body,
                }
            }
            Kind::Match => {
                let keyword = self.bump();
                let binding = self.intern(keyword);
                self.nested(|p| {
                    p.pending(
                        |ast| &mut ast.arms,
                        |p| p.pending(|ast| &mut ast.patterns, |p| p.match_stmt(binding)),
                    )
                })?
            }
            Kind::For => {
                self.bump();
                self.for_stmt()?
            }
            Kind::Let if several => {
                self.bump();
                let condition = self.let_condition()?;
                self.unless(condition)?
            }
            Kind::Let | Kind::Mut => {
                let mutable = self.bump().kind == Kind::Mut;
                let (name, ty, value) = self.binding_value()?;
                if self.at(Kind::Else) && !mutable && ty.is_none() {
                    let search = matches!(self.ast.expression(value).kind, Expr::Search(index)
                        if self.ast.searches[index as usize].kind == SearchKind::First);
                    let condition = if search {
                        self.first_condition(vec![(name, None)], value)
                    } else {
                        self.let_value(name, None, value)
                    };
                    self.unless(condition)?
                } else {
                    self.statement_end("end the declaration with ;")?;
                    Stmt::Bind {
                        mutable,
                        name,
                        ty,
                        value,
                    }
                }
            }
            _ => {
                let simple = self.simple_statement()?;
                self.statement_end("end the instruction with ;")?;
                simple
            }
        };
        Ok(self.statement_node(start, kind))
    }

    fn unless(&mut self, condition: Condition) -> Parsed<Stmt> {
        self.require(
            Kind::Else,
            "write else { return; } after a let that can find nothing",
        )?;
        let otherwise = self.block()?;
        // The semicolon after the block is optional, as after a match arm.
        self.eat(Kind::Semicolon);
        Ok(Stmt::Unless {
            condition,
            otherwise,
        })
    }

    /// `while true { if condition { body } else { break; } }`
    fn searching_while(&mut self, start: u32, condition: ExprId, body: BlockId) -> StmtId {
        let stop = self.statement_node(start, Stmt::Break);
        let otherwise = self.single_block(start, stop);
        let parts = self.ast.conditions.store([Condition::Value(condition)]);
        let step = self.statement_node(
            start,
            Stmt::If {
                condition: Condition::Chain(parts),
                body,
                alternative: Some(Else::Block(otherwise)),
            },
        );
        let body = self.single_block(start, step);
        let condition = self.expression_node(start, Expr::Bool(true));
        self.statement_node(start, Stmt::While { condition, body })
    }

    fn single_block(&mut self, start: u32, statement: StmtId) -> BlockId {
        let instructions = self.ast.instructions.store([statement]);
        let id = BlockId::from_index(self.ast.blocks.len());
        let span = self.span_from(start);
        self.ast.blocks.push(Node {
            span,
            kind: instructions,
        });
        id
    }

    pub(super) fn statement_end(&mut self, help: &'static str) -> Parsed<()> {
        let result = self.require(Kind::Semicolon, help);
        if self.partial { Ok(()) } else { result }
    }

    fn simple_statement(&mut self) -> Parsed<Stmt> {
        Ok(match self.current.kind {
            Kind::Break => {
                self.bump();
                Stmt::Break
            }
            Kind::Continue => {
                self.bump();
                Stmt::Continue
            }
            Kind::Stop => {
                self.bump();
                Stmt::Stop
            }
            Kind::Return => {
                self.bump();
                let value = if self.at(Kind::Semicolon) {
                    None
                } else {
                    Some(self.expr()?)
                };
                Stmt::Return(value)
            }
            Kind::Emit => {
                self.bump();
                let event = self.name()?;
                let fields = if self.at(Kind::LBrace) {
                    self.record()?
                } else if self.at(Kind::LParen) {
                    return self.expected("an event is a record: emit Hit {target, 3};");
                } else {
                    List::default()
                };
                Stmt::Emit { event, fields }
            }
            Kind::Transition => self.transition()?,
            _ => {
                let target = self.expr()?;
                let op = match self.current.kind {
                    Kind::Equal => Assign::Set,
                    Kind::PlusEq => Assign::Add,
                    Kind::MinusEq => Assign::Subtract,
                    Kind::StarEq => Assign::Multiply,
                    Kind::SlashEq => Assign::Divide,
                    Kind::PercentEq => Assign::Remainder,
                    Kind::AmpEq => Assign::BitAnd,
                    Kind::PipeEq => Assign::BitOr,
                    Kind::CaretEq => Assign::BitXor,
                    Kind::ShlEq => Assign::Shl,
                    Kind::ShrEq => Assign::Shr,
                    _ => return Ok(self.command(target)),
                };
                self.bump();
                Stmt::Assign {
                    target,
                    op,
                    value: self.expr()?,
                }
            }
        })
    }

    /// `match value { A | B => statement, C => { block } _ => { block } }`.
    /// A comma ends an arm written as one statement and is optional after a block.
    fn match_stmt(&mut self, binding: Name) -> Parsed<Stmt> {
        let mut scrutinee = self.header_expr(false)?;
        let mut machine = false;
        self.require(Kind::LBrace, "expected { before the match arms")?;
        let mark = self.ast.arms.mark();
        while !self.eat(Kind::RBrace) {
            if self.at(Kind::Eof) {
                return self.expected("expected } to close the match");
            }
            let start = self.current.start;
            let patterns = self.ast.patterns.mark();
            let mut payload = None;
            loop {
                let mut pattern = self.pattern()?;
                if let Some((variant, binding, borrow)) = self.payload_pattern(pattern) {
                    pattern = Pattern::Variant(variant);
                    payload = Some((variant, binding, borrow));
                    machine = true;
                }
                self.ast.patterns.push(pattern);
                if !self.eat(Kind::Pipe) {
                    break;
                }
            }
            let patterns = self.ast.patterns.finish(patterns);
            self.require(Kind::FatArrow, "expected => after the patterns")?;
            let body = if self.at(Kind::LBrace) {
                let body = self.block()?;
                self.eat(Kind::Comma);
                body
            } else {
                let at = self.current.start;
                let kind = self.simple_statement()?;
                let statement = self.statement_node(at, kind);
                if !self.at(Kind::RBrace) {
                    self.require(Kind::Comma, "expected , after the arm")?;
                }
                self.single_block(at, statement)
            };
            let body = if let Some((variant, binding, borrow)) = payload {
                let value = self.machine_field(scrutinee, Some(variant));
                let condition = Condition::View {
                    binding,
                    borrow,
                    value,
                };
                let part = self.ast.conditions.store([condition]);
                let statement = self.statement_node(
                    start,
                    Stmt::If {
                        condition: Condition::Chain(part),
                        body,
                        alternative: None,
                    },
                );
                self.single_block(start, statement)
            } else {
                body
            };
            let span = self.span_from(start);
            self.ast.arms.push(Arm {
                span,
                patterns,
                body,
            });
        }
        if machine {
            scrutinee = self.machine_field(scrutinee, None);
        }
        Ok(Stmt::Match {
            entity_dispatch: false,
            binding,
            scrutinee,
            arms: self.ast.arms.finish(mark),
        })
    }

    /// `match value { A | B => x, _ => y }`. Commas separate the arms.
    pub(super) fn match_expr(&mut self, start: u32) -> Parsed<ExprId> {
        let mut scrutinee = self.header_expr(false)?;
        let mut machine = false;
        self.require(Kind::LBrace, "expected { before the match arms")?;
        let mark = self.ast.value_arms.mark();
        while !self.eat(Kind::RBrace) {
            if self.at(Kind::Eof) {
                return self.expected("expected } to close the match");
            }
            let arm_start = self.current.start;
            let patterns = self.ast.patterns.mark();
            let mut payload = None;
            loop {
                let mut pattern = self.pattern()?;
                if let Some((variant, binding, _)) = self.payload_pattern(pattern) {
                    pattern = Pattern::Variant(variant);
                    payload = Some((variant, binding));
                    machine = true;
                }
                self.ast.patterns.push(pattern);
                if !self.eat(Kind::Pipe) {
                    break;
                }
            }
            let patterns = self.ast.patterns.finish(patterns);
            self.require(Kind::FatArrow, "expected => after the patterns")?;
            let from = self.ast.expressions.len();
            let value = self.expr()?;
            if let Some((variant, binding)) = payload {
                let kind = Expr::Member {
                    base: scrutinee,
                    field: variant,
                };
                self.place_payload(from, binding, kind, true);
            }
            if !self.at(Kind::RBrace) {
                self.require(Kind::Comma, "expected , after the arm")?;
            }
            let span = self.span_from(arm_start);
            self.ast.value_arms.push(ValueArm {
                span,
                patterns,
                value,
            });
        }
        let arms = self.ast.value_arms.finish(mark);
        if machine {
            scrutinee = self.machine_field(scrutinee, None);
        }
        Ok(self.expression_node(start, Expr::Match { scrutinee, arms }))
    }

    pub(super) fn pattern(&mut self) -> Parsed<Pattern> {
        if self.at(Kind::Name) && !matches!(self.next.kind, Kind::Dot | Kind::LParen) {
            let token = self.bump();
            let name = self.intern(token);
            let span = token.span(self.file);
            return Ok(if &self.source[span.range()] == "_" {
                Pattern::Wildcard(span)
            } else {
                Pattern::Variant(name)
            });
        }
        Ok(Pattern::Value(self.pattern_expr()?))
    }

    /// `let [&mut] a = e[A]`, `let a, b = e[A, B]` or `let a, b = first ...`,
    /// after `let`.
    fn let_condition(&mut self) -> Parsed<Condition> {
        let mut names = Vec::new();
        loop {
            let borrow = self.binding_borrow();
            names.push((self.name()?, borrow));
            if !self.eat(Kind::Comma) {
                break;
            }
        }
        self.require(Kind::Equal, "expected = after the bindings")?;
        if self.search_start() == Some(SearchKind::First) {
            let search = self.condition_value()?;
            return Ok(self.first_condition(names, search));
        }
        if let [(binding, borrow)] = names[..] {
            let value = self.condition_value()?;
            return Ok(self.let_value(binding, borrow, value));
        }
        let source = self.group_source()?;
        self.require(Kind::LBracket, "expected [ before the component names")?;
        let mut bindings = Vec::with_capacity(names.len());
        let mut tags = Vec::new();
        for (i, (name, borrow)) in names.into_iter().enumerate() {
            if i != 0 {
                self.require(Kind::Comma, "expected one component per binding")?;
            }
            let component = self.name()?;
            let name = if self.eat(Kind::Dot) {
                let variant = self.name()?;
                tags.push(self.tag(component, variant, Some(name), borrow));
                tags[tags.len() - 1].hidden
            } else {
                name
            };
            bindings.push(GroupBinding {
                name,
                borrow,
                component,
            });
        }
        self.require(Kind::RBracket, "expected ] after one component per binding")?;
        let group = Condition::Group {
            source,
            bindings: self.ast.groups.store(bindings),
        };
        Ok(self.tagged_parts(group, &tags))
    }

    /// `let name = value`: an optional access, of a component or a variant.
    fn let_value(&mut self, binding: Name, borrow: Option<PassMode>, value: ExprId) -> Condition {
        self.tagged_condition(binding, borrow, value)
            .unwrap_or(Condition::Let {
                binding,
                borrow,
                value,
            })
    }

    /// `first`, then the tests of the variants, then their names.
    fn tagged_parts(&mut self, first: Condition, tags: &[machine::Tagged]) -> Condition {
        if tags.is_empty() {
            return first;
        }
        let mut parts = vec![first];
        for tagged in tags {
            parts.extend(self.tag_test(tagged).map(Condition::Value));
        }
        for tagged in tags {
            parts.extend(self.tag_view(tagged));
        }
        Condition::Chain(self.ast.conditions.store(parts))
    }

    fn first_condition(
        &mut self,
        mut names: Vec<(Name, Option<PassMode>)>,
        search: ExprId,
    ) -> Condition {
        let views = self.found_tags(search, &mut names);
        let first = Condition::First {
            names: self
                .ast
                .terms
                .store(names.into_iter().map(|(name, borrow)| QueryTerm {
                    span: name.span,
                    binding: None,
                    borrow,
                    filter: Filter::Required,
                    selector: Selector::Name(name),
                })),
            search,
        };
        if views.is_empty() {
            return first;
        }
        Condition::Chain(
            self.ast
                .conditions
                .store(std::iter::once(first).chain(views)),
        )
    }

    /// The condition of an `if`: a value, or a chain that binds names.
    fn condition(&mut self) -> Parsed<Condition> {
        let start = self.current.start;
        let searches = self.ast.searches.len();
        let mut parts = Vec::new();
        let mut binds = false;
        loop {
            parts.push(if self.eat(Kind::Let) {
                binds = true;
                self.let_condition()?
            } else {
                Condition::Value(self.condition_value()?)
            });
            if !self.eat(Kind::And) {
                break;
            }
        }
        if binds && self.at(Kind::Or) {
            return self.error(
                "E201",
                "|| cannot follow a let condition",
                "write one if for each case, or name the first test with let before the if",
            );
        }
        let searched = self.ast.searches.len() != searches;
        if !binds && (!searched || self.at(Kind::Or)) {
            let mut values = parts.into_iter().map(|part| match part {
                Condition::Value(value) => value,
                _ => unreachable!("only values"),
            });
            let mut left = values.next().unwrap();
            for right in values {
                left = self.expression_node(
                    start,
                    Expr::Binary {
                        op: Binary::And,
                        left,
                        right,
                    },
                );
            }
            let value = self.header_rest(start, left)?;
            parts = vec![Condition::Value(value)];
        }
        for part in &mut parts {
            if let Condition::Value(value) = *part {
                *part = self.presence_condition(value);
            }
        }
        Ok(match parts[..] {
            [only] if !searched => only,
            _ => Condition::Chain(self.ast.conditions.store(parts)),
        })
    }

    fn if_stmt(&mut self, start: u32) -> Parsed<StmtId> {
        let condition = self.condition()?;
        let body = self.block()?;
        let alternative = if self.eat(Kind::Else) {
            if self.at(Kind::If) {
                let start = self.bump().start;
                Some(Else::If(self.nested(|p| p.if_stmt(start))?))
            } else {
                Some(Else::Block(self.block()?))
            }
        } else {
            None
        };
        Ok(self.statement_node(
            start,
            Stmt::If {
                condition,
                body,
                alternative,
            },
        ))
    }

    /// `where condition`, when present.
    pub(super) fn where_clause(&mut self) -> Parsed<Option<ExprId>> {
        if !self.word("where") {
            return Ok(None);
        }
        self.bump();
        self.header_expr(false).map(Some)
    }

    /// `from recipe`, when present, becomes the last term.
    pub(super) fn from_clause(&mut self, terms: List<QueryTerm>) -> Parsed<List<QueryTerm>> {
        if !self.word("from") {
            return Ok(terms);
        }
        let start = self.bump().start;
        let source = self.header_expr(false)?;
        let term = QueryTerm {
            span: self.span_from(start),
            binding: None,
            borrow: None,
            filter: Filter::Required,
            selector: Selector::From(source),
        };
        let mut terms = self.ast.terms(terms).to_vec();
        terms.push(term);
        Ok(self.ast.terms.store(terms))
    }

    fn for_stmt(&mut self) -> Parsed<Stmt> {
        let mark = self.tags();
        let terms = self.separated(
            ListEnd::LoopBindings,
            false,
            |ast| &mut ast.terms,
            |p| p.query_term(decl::Takes::Values),
        )?;
        let terms = self.from_clause(terms)?;
        let mut source = None;
        let query = if self.eat(Kind::In) {
            let from = self.header_expr(false)?;
            if self.eat(Kind::DotDot) {
                let end = self.header_expr(false)?;
                let body = self.block()?;
                let &[
                    QueryTerm {
                        binding: None,
                        borrow: None,
                        filter: Filter::Required,
                        selector: Selector::Name(index),
                        ..
                    },
                ] = self.ast.terms(terms)
                else {
                    let span = self.ast.expression(from).span;
                    self.diagnostics.push(
                        Diagnostic::new("E207", span, "a loop over a range has one index")
                            .help("write for i in start..end"),
                    );
                    return Err(Failed);
                };
                return Ok(Stmt::Range {
                    index,
                    start: from,
                    end,
                    body,
                });
            }
            source = Some(from);
            for term in self.ast.terms(terms) {
                if (term.binding.is_some() && term.borrow.is_some())
                    || term.filter != Filter::Required
                    || !matches!(term.selector, Selector::Name(_))
                {
                    self.diagnostics.push(
                        Diagnostic::new("E207", term.span, "named query loops take binding names")
                            .help(
                                "use for a, b in Query or put the query terms directly after for",
                            ),
                    );
                    break;
                }
            }
            match self.ast.expression(from).kind {
                Expr::Name(name) => Some(name),
                _ => None,
            }
        } else {
            None
        };
        let from = self.ast.expressions.len();
        let filter = self.where_clause()?;
        let tags = self.take_tags(mark);
        let filter = self.tag_filter(&tags, from, filter);
        let body = self.block()?;
        let body = self.tag_body(&tags, body);
        Ok(Stmt::For {
            terms,
            query,
            source,
            filter,
            body,
        })
    }

    #[cold]
    pub(super) fn recover_statement(&mut self, start: u32) {
        if self.current.start == start && !self.at(Kind::Eof) && !self.at(Kind::RBrace) {
            self.bump();
        }
        loop {
            match self.current.kind {
                Kind::Semicolon => {
                    self.bump();
                    return;
                }
                Kind::Eof
                | Kind::RBrace
                | Kind::LBrace
                | Kind::Let
                | Kind::Mut
                | Kind::If
                | Kind::While
                | Kind::For
                | Kind::Return
                | Kind::Break
                | Kind::Continue
                | Kind::Emit
                | Kind::Transition
                | Kind::Stop => return,
                kind if declaration_keyword(kind) => return,
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// `id.despawn()` removes an entity, `id.despawn_tree()` its children too.
    fn command(&mut self, call: ExprId) -> Stmt {
        if let Expr::Call { callee, args } = self.ast.expression(call).kind
            && self.ast.args(args).is_empty()
            && let Expr::Member { base, field } = self.ast.expression(callee).kind
        {
            if self.is(field, "despawn") {
                return Stmt::Despawn(base);
            }
            if self.is(field, "despawn_tree") {
                self.ast.expressions[callee.index()].kind = Expr::Name(field);
                let args = self.ast.args.store([base]);
                self.ast.expressions[call.index()].kind = Expr::Call { callee, args };
            }
        }
        Stmt::Expr(call)
    }
}
