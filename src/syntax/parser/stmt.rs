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
        let kind = match self.current.kind {
            Kind::LBrace => Stmt::Block(self.block()?),
            Kind::If => {
                self.bump();
                return self.nested(|p| p.if_stmt(start));
            }
            Kind::While => {
                self.bump();
                let condition = self.header_expr(false)?;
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
            Kind::Let | Kind::Mut => {
                let mutable = self.bump().kind == Kind::Mut;
                let (name, ty, value) = self.binding()?;
                Stmt::Bind {
                    mutable,
                    name,
                    ty,
                    value,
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

    pub(super) fn statement_end(&mut self, help: &'static str) -> Parsed<()> {
        let result = self.require(Kind::Semicolon, help);
        if self.partial { Ok(()) } else { result }
    }

    fn simple_statement(&mut self) -> Parsed<Stmt> {
        if self.ast.engine.is_some()
            && self.word("tween")
            && self.next.kind == Kind::LParen
            && self.tween_options()
        {
            return self.tween();
        }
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
                self.require(Kind::LParen, "write emit Event(arguments)")?;
                Stmt::Emit {
                    event,
                    args: self.arguments()?,
                }
            }
            Kind::Transition => {
                self.bump();
                let (state, variant) = self.state_variant()?;
                Stmt::Transition { state, variant }
            }
            Kind::Despawn => {
                self.bump();
                Stmt::Despawn(self.expr()?)
            }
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
                    _ => return Ok(Stmt::Expr(target)),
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
        let scrutinee = self.header_expr(false)?;
        self.require(Kind::LBrace, "expected { before the match arms")?;
        let mark = self.ast.arms.mark();
        while !self.eat(Kind::RBrace) {
            if self.at(Kind::Eof) {
                return self.expected("expected } to close the match");
            }
            let start = self.current.start;
            let patterns = self.ast.patterns.mark();
            loop {
                let pattern = self.pattern()?;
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
                let instructions = self.ast.instructions.store([statement]);
                let id = BlockId::from_index(self.ast.blocks.len());
                let span = self.span_from(at);
                self.ast.blocks.push(Node {
                    span,
                    kind: instructions,
                });
                id
            };
            let span = self.span_from(start);
            self.ast.arms.push(Arm {
                span,
                patterns,
                body,
            });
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
        let scrutinee = self.header_expr(false)?;
        self.require(Kind::LBrace, "expected { before the match arms")?;
        let mark = self.ast.value_arms.mark();
        while !self.eat(Kind::RBrace) {
            if self.at(Kind::Eof) {
                return self.expected("expected } to close the match");
            }
            let arm_start = self.current.start;
            let patterns = self.ast.patterns.mark();
            loop {
                let pattern = self.pattern()?;
                self.ast.patterns.push(pattern);
                if !self.eat(Kind::Pipe) {
                    break;
                }
            }
            let patterns = self.ast.patterns.finish(patterns);
            self.require(Kind::FatArrow, "expected => after the patterns")?;
            let value = self.expr()?;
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

    fn if_stmt(&mut self, start: u32) -> Parsed<StmtId> {
        let condition = if self.eat(Kind::Let) {
            let borrow = self.binding_borrow();
            let binding = self.name()?;
            if self.at(Kind::Comma) {
                let mut names = vec![(binding, borrow)];
                while self.eat(Kind::Comma) {
                    let borrow = self.binding_borrow();
                    names.push((self.name()?, borrow));
                }
                self.require(Kind::Equal, "expected = after the if let bindings")?;
                let source = self.group_source()?;
                self.require(Kind::LBracket, "expected [ before the component names")?;
                let mut bindings = Vec::with_capacity(names.len());
                for (i, (name, borrow)) in names.into_iter().enumerate() {
                    if i != 0 {
                        self.require(Kind::Comma, "expected one component per binding")?;
                    }
                    bindings.push(GroupBinding {
                        name,
                        borrow,
                        component: self.name()?,
                    });
                }
                self.require(Kind::RBracket, "expected ] after one component per binding")?;
                Condition::Group {
                    source,
                    bindings: self.ast.groups.store(bindings),
                }
            } else {
                self.require(Kind::Equal, "expected = after the if let binding")?;
                Condition::Let {
                    binding,
                    borrow,
                    value: self.header_expr(false)?,
                }
            }
        } else {
            Condition::Value(self.header_expr(false)?)
        };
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

    fn for_stmt(&mut self) -> Parsed<Stmt> {
        let terms = self.separated(
            ListEnd::LoopBindings,
            false,
            |ast| &mut ast.terms,
            Self::query_term,
        )?;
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
        let body = self.block()?;
        Ok(Stmt::For {
            terms,
            query,
            source,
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
                | Kind::Despawn
                | Kind::Stop => return,
                kind if declaration_keyword(kind) => return,
                _ => {
                    self.bump();
                }
            }
        }
    }
}
