use super::*;

pub(super) struct Loop {
    next: FlowId,
    exit: FlowId,
    scopes: usize,
}

impl Checker<'_, '_> {
    pub(super) fn flow(&mut self, span: Span, kind: Flow) -> FlowId {
        let id = FlowId(self.hir.flows.len() as u32);
        self.hir.flows.push(Node { span, kind });
        id
    }

    fn patch(&mut self, slot: FlowId, kind: Flow) {
        self.hir.flows[slot.index()].kind = kind;
    }

    fn leaving(&mut self, span: Span, tail: FlowId, scopes: usize) -> FlowId {
        let start = self.scope.marks[scopes];
        let end = self.scope.changes.len();
        if end == start {
            return tail;
        }
        self.flow(
            span,
            Flow::Leave {
                from: self.scope.point(end).unwrap(),
                until: self.scope.point(start),
                next: tail,
            },
        )
    }

    pub(super) fn system_rows(
        &mut self,
        span: Span,
        body: BlockId,
        query: ir::QueryId,
        locals: std::ops::Range<u32>,
        end: FlowId,
    ) -> FlowId {
        let next = self.flow(span, Flow::End);
        let row = self.flow(span, Flow::End);
        let cleanup = self.leaving(span, next, self.scope.marks.len() - 1);
        self.block(body, row, cleanup);
        self.patch(
            next,
            Flow::QueryNext {
                query,
                locals,
                row,
                end,
            },
        );
        self.flow(span, Flow::QueryStart { query, next })
    }

    pub(super) fn block(&mut self, id: BlockId, start: FlowId, end: FlowId) {
        self.scope.enter();
        self.block_in_scope(id, start, end);
        self.scope.leave();
    }

    fn block_in_scope(&mut self, id: BlockId, start: FlowId, end: FlowId) {
        let block = *self.ast.block(id);
        let mut cursor = start;
        for &stmt in self.ast.instructions(block.kind) {
            let after = self.flow(self.ast.statement(stmt).span, Flow::End);
            self.statement(stmt, cursor, after);
            cursor = after;
        }
        let end = self.leaving(block.span, end, self.scope.marks.len() - 1);
        self.patch(cursor, Flow::Jump(end));
    }

    // A group is a chain of ordinary presence edges with one captured receiver.
    // Failed edges leave all earlier loans before entering the shared else block.
    fn group_presence(
        &mut self,
        source: ExprId,
        bindings: List<GroupBinding>,
        body: BlockId,
        yes: FlowId,
        no: FlowId,
        after: FlowId,
    ) -> Flow {
        let span = self.ast.expression(source).span;
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        let receiver = self.owned(source, Some(Type::Entity), false);
        let bindings = self.ast.groups(bindings);
        self.scope.enter();
        let outer = self.scope.marks.len() - 1;
        let place = Place::Addressable {
            mutable: false,
            alias: false,
        };
        // The first user binding shadows this private local in the inner scope.
        let local = self.bind(
            Name {
                span,
                symbol: bindings[0].name.symbol,
            },
            Type::Entity,
            place,
            Origin::Owned,
        );
        let done = self.leaving(span, after, outer);
        self.scope.enter();
        let first = self.flow(span, Flow::End);
        let mut cursor = first;
        for (index, item) in bindings.iter().enumerate() {
            let at = item.component.span;
            if let Some(prior) = bindings[..index]
                .iter()
                .find(|b| b.component.symbol == item.component.symbol)
            {
                self.duplicate(at, prior.component.span);
            }
            let base = self.value(span, Type::Entity, place, Operation::Local(local));
            let value = if let Some(Key::Component(id)) =
                self.world_key(WorldKey::Component(item.component), true)
            {
                let mutable = !matches!(self.ast.declaration(id).kind, Decl::Projection { .. });
                self.value(
                    at,
                    Type::Record(id),
                    Place::Optional { mutable },
                    Operation::Access(base, Key::Component(id)),
                )
            } else {
                self.bad(at)
            };
            let fail = self.leaving(at, no, outer);
            let mutable = matches!(self.get(value).place, Place::Optional { mutable: true });
            let mutable = self.binding_mutability(item.borrow, mutable, true, item.name.span);
            let alias = self.bind(
                item.name,
                self.get(value).ty,
                Place::Addressable {
                    mutable,
                    alias: true,
                },
                Origin::Presence(value),
            );
            let next = if index + 1 == bindings.len() {
                yes
            } else {
                self.flow(at, Flow::End)
            };
            self.patch(
                cursor,
                Flow::Present {
                    value,
                    alias,
                    yes: next,
                    no: fail,
                },
            );
            cursor = next;
        }
        self.block_in_scope(body, yes, done);
        self.scope.leave();
        self.scope.leave();
        Flow::Bind(local, receiver, first)
    }

    fn statement(&mut self, id: StmtId, at: FlowId, after: FlowId) {
        let node = *self.ast.statement(id);
        let span = node.span;
        self.hir.flows[at.index()].span = span;
        if self.initial == Initial::Function
            && matches!(
                node.kind,
                Stmt::For { .. }
                    | Stmt::Emit { .. }
                    | Stmt::Transition { .. }
                    | Stmt::Despawn(_)
                    | Stmt::Stop
            )
        {
            self.world_read(span);
        }
        let op = match node.kind {
            Stmt::Block(block) => {
                let start = self.flow(span, Flow::End);
                self.block(block, start, after);
                Flow::Jump(start)
            }
            Stmt::Bind {
                mutable,
                name,
                ty,
                value,
            } => {
                let ty = ty.map(|ty| self.type_ref(ty, false));
                let value = self.owned(value, ty, true);
                let local = self.bind(
                    name,
                    self.get(value).ty,
                    Place::Addressable {
                        mutable,
                        alias: false,
                    },
                    Origin::Owned,
                );
                Flow::Bind(local, value, after)
            }
            Stmt::Assign { target, op, value } => {
                let target = self.expression(target, None);
                self.writable(target);
                let ty = self.get(target).ty;
                let value = self.owned(value, Some(ty), true);
                if !matches!(op, Assign::Set) && ty != Type::Error && !ty.is_numeric() {
                    self.error("E305", span, "compound assignment needs numeric operands");
                }
                Flow::Assign {
                    target,
                    op,
                    value,
                    next: after,
                }
            }
            Stmt::Expr(expr) => Flow::Evaluate(self.owned(expr, None, false), after),
            Stmt::If {
                condition,
                body,
                alternative,
            } => {
                let yes = self.flow(span, Flow::End);
                let no = alternative.map_or(after, |_| self.flow(span, Flow::End));
                let branch = match condition {
                    Condition::Value(expr) => {
                        let condition = self.owned(expr, Some(Type::Bool), false);
                        self.block(body, yes, after);
                        Flow::Branch { condition, yes, no }
                    }
                    Condition::Group { source, bindings } => {
                        self.group_presence(source, bindings, body, yes, no, after)
                    }
                    Condition::Let {
                        binding,
                        borrow,
                        value,
                    } => {
                        let value = self.expression(value, None);
                        let input = self.get(value);
                        let mutable = match input.place {
                            Place::Optional { mutable } => mutable,
                            _ => {
                                if input.ty != Type::Error {
                                    self.error(
                                        "E306",
                                        input.span,
                                        "if let requires an optional access or binding",
                                    );
                                }
                                false
                            }
                        };
                        let ty = self.get(value).ty;
                        let mutable = self.binding_mutability(
                            borrow,
                            mutable,
                            ty != Type::Entity,
                            binding.span,
                        );
                        self.scope.enter();
                        let alias = self.bind(
                            binding,
                            ty,
                            Place::Addressable {
                                mutable,
                                alias: ty != Type::Entity,
                            },
                            Origin::Presence(value),
                        );
                        self.block_in_scope(body, yes, after);
                        self.scope.leave();
                        Flow::Present {
                            value,
                            alias,
                            yes,
                            no,
                        }
                    }
                };
                match alternative {
                    Some(Else::Block(block)) => self.block(block, no, after),
                    Some(Else::If(stmt)) => self.statement(stmt, no, after),
                    None => {}
                };
                branch
            }
            Stmt::While { condition, body } => {
                let condition = self.owned(condition, Some(Type::Bool), false);
                let yes = self.flow(span, Flow::End);
                self.loops.push(Loop {
                    next: at,
                    exit: after,
                    scopes: self.scope.marks.len(),
                });
                self.block(body, yes, at);
                self.loops.pop();
                Flow::Branch {
                    condition,
                    yes,
                    no: after,
                }
            }
            Stmt::For { terms, query, body } => {
                let scopes = self.scope.marks.len();
                self.scope.enter();
                let (query, locals) = match query {
                    Some(name) => {
                        let id = self.expect_decl(name, "a named query", |kind| {
                            matches!(kind, Decl::Query { .. })
                        });
                        let Some(query) = id.and_then(|id| self.hir.declarations[id.index()].query)
                        else {
                            self.scope.leave();
                            self.patch(at, Flow::Jump(after));
                            return;
                        };
                        let names: Vec<_> = self
                            .ast
                            .terms(terms)
                            .iter()
                            .filter_map(|term| match term.selector {
                                Selector::Name(name) => Some((name, term.borrow)),
                                _ => None,
                            })
                            .collect();
                        self.arity(
                            name.span,
                            names.len(),
                            self.hir.queries[query.index()].bindings.len(),
                        );
                        (query, self.bind_query_modes(query, names))
                    }
                    None => {
                        let (query, names) = self.query_with_names(terms, false);
                        (query, self.bind_query(query, names))
                    }
                };
                let next = self.flow(span, Flow::End);
                let row = self.flow(span, Flow::End);
                self.loops.push(Loop {
                    next,
                    exit: after,
                    scopes,
                });
                self.block_in_scope(body, row, next);
                self.scope.leave();
                self.loops.pop();
                self.patch(
                    next,
                    Flow::QueryNext {
                        query,
                        locals,
                        row,
                        end: after,
                    },
                );
                Flow::QueryStart { query, next }
            }
            Stmt::Break | Stmt::Continue => {
                if let Some(frame) = self.loops.last() {
                    let to = if matches!(node.kind, Stmt::Break) {
                        frame.exit
                    } else {
                        frame.next
                    };
                    Flow::Jump(self.leaving(span, to, frame.scopes))
                } else {
                    self.error("E310", span, "loop control outside a loop");
                    Flow::Jump(after)
                }
            }
            Stmt::Return(expr) => {
                if self.function.is_none() {
                    self.error("E310", span, "return outside a function");
                }
                let value = if let Some(expr) = expr
                    && self.function.is_some()
                    && self.returns.is_none()
                    && matches!(
                        self.ast.expression(expr).kind,
                        Expr::Number(Number::Integer | Number::Decimal)
                    ) {
                    let slot = self.bad(self.ast.expression(expr).span);
                    self.pending_returns.push((slot, expr));
                    Some(slot)
                } else {
                    let value = expr.map(|expr| self.owned(expr, self.returns, true));
                    let ty = value.map_or(Type::Unit, |value| self.get(value).ty);
                    if let Some(expected) = self.returns {
                        self.require(span, ty, expected);
                    } else {
                        self.returns = Some(ty);
                    }
                    value
                };
                Flow::Return(value, self.scope.point(self.scope.changes.len()))
            }
            Stmt::Emit { event, args } => {
                if let Some(id) =
                    self.expect_decl(event, "an event", |kind| matches!(kind, Decl::Event { .. }))
                {
                    let args = self.ast.args(args);
                    let fields = self.hir.declarations[id.index()].fields.clone();
                    self.arity(event.span, args.len(), fields.len());
                    let mut values = Vec::with_capacity(args.len());
                    for (&arg, field) in args.iter().zip(fields) {
                        values.push(self.owned(
                            arg,
                            Some(self.hir.fields[field as usize].ty),
                            true,
                        ));
                    }
                    Flow::Emit(id, self.operands(values), after)
                } else {
                    Flow::Jump(after)
                }
            }
            Stmt::Transition { state, variant } => {
                if let Some((state, index)) = self.state_variant(state, variant) {
                    Flow::Transition(state, index, after)
                } else {
                    Flow::Jump(after)
                }
            }
            Stmt::Despawn(entity) => {
                Flow::Despawn(self.owned(entity, Some(Type::Entity), false), after)
            }
            Stmt::Stop => Flow::Stop(after),
        };
        self.patch(at, op);
    }

    pub(super) fn finish_returns(&mut self) {
        let mut cursor = self.return_floor;
        while cursor < self.pending_returns.len() {
            let (slot, expr) = self.pending_returns[cursor];
            let node = self.ast.expression(expr);
            let Expr::Number(number) = node.kind else {
                unreachable!()
            };
            let literal = self.number_data(node.span, number, self.returns, false);
            if let Some(ty) = self.returns {
                self.require(node.span, literal.ty, ty);
            }
            if self.returns.is_none() {
                self.returns = Some(literal.ty);
            }
            self.hir.values[slot.index()] = literal;
            cursor += 1;
        }
        self.pending_returns.truncate(self.return_floor);
    }

    pub(super) fn state_variant(&mut self, state: Name, variant: Name) -> Option<(DeclId, u32)> {
        let state = self.expect_decl(state, "a state machine", |kind| {
            matches!(kind, Decl::State { .. })
        })?;
        self.variant(state, variant).map(|index| (state, index))
    }
}
