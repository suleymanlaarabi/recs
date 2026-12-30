//! Blocks and statements.
use super::*;

impl<'a, 's> Walk<'a, 's> {
    pub(super) fn block(&mut self, id: BlockId) {
        let node = *self.ast.block(id);
        self.fold(node.span);
        let mark = self.scope.len();
        let block_span = sp(node.span);
        for &statement in self.ast.instructions(node.kind).to_vec().iter() {
            self.statement(statement, block_span);
        }
        self.scope.truncate(mark);
    }

    pub(super) fn statement(&mut self, id: StmtId, block: model::Span) {
        let node = *self.ast.statement(id);
        match node.kind {
            Stmt::Block(inner) => self.block(inner),
            Stmt::Bind {
                mutable,
                name,
                ty,
                value,
            } => {
                let expect = ty.map_or(Type::Error, |t| self.type_ref(t, false));
                self.expr_record(
                    value,
                    Ctx::value(expect),
                    ty.and_then(|t| self.record_def(t.name)),
                );
                self.note(name, |_| Role::NewName);
                let fallback = if expect != Type::Error {
                    expect
                } else {
                    self.type_of(value)
                };
                let kind = if mutable {
                    LocalKind::Mut
                } else {
                    LocalKind::Let
                };
                self.declare_local(
                    name,
                    kind,
                    model::Span::new(node.span.end, block.end),
                    fallback,
                );
            }
            Stmt::Assign { target, value, .. } => {
                let mut ctx = Ctx::value(Type::Error);
                ctx.statement = true;
                self.expr(target, ctx);
                self.mark_write(target);
                let expect = self.type_of(target);
                self.expr(value, Ctx::value(expect));
            }
            Stmt::Expr(expr) => {
                let mut ctx = Ctx::value(Type::Error);
                ctx.statement = true;
                self.expr(expr, ctx);
            }
            Stmt::If {
                condition,
                body,
                alternative,
            } => {
                let mark = self.scope.len();
                self.condition(condition, sp(self.ast.block(body).span).end);
                self.block(body);
                self.scope.truncate(mark);
                match alternative {
                    Some(Else::Block(block)) => self.block(block),
                    Some(Else::If(statement)) => self.statement(statement, block),
                    None => {}
                }
            }
            Stmt::Unless {
                condition,
                otherwise,
            } => {
                let mark = self.scope.len();
                self.block(otherwise);
                self.scope.truncate(mark);
                self.condition(condition, block.end);
            }
            Stmt::While { condition, body } => {
                self.header_expr(condition, Type::Bool, true);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
            }
            Stmt::ParallelFor {
                index,
                start,
                end,
                partition,
                body,
            } => {
                let u32_ty = Type::Int {
                    signed: false,
                    bits: 32,
                };
                self.header_expr(start, u32_ty, true);
                self.header_expr(end, u32_ty, true);
                if let Some(args) = partition {
                    for arg in args {
                        self.expr(arg, Ctx::value(Type::Error));
                    }
                }
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                self.declare_local(index, LocalKind::Let, scope, u32_ty);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, Ctx::value(Type::Error));
                let ty = self.type_of(scrutinee);
                for arm in self.ast.arms(arms).to_vec() {
                    self.patterns(arm.patterns, ty);
                    self.block(arm.body);
                }
            }
            Stmt::Range {
                index,
                start,
                end,
                body,
            } => {
                let u32_ty = Type::Int {
                    signed: false,
                    bits: 32,
                };
                self.header_expr(start, u32_ty, true);
                self.header_expr(end, u32_ty, true);
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                self.declare_local(index, LocalKind::Let, scope, u32_ty);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::For {
                terms,
                query,
                source: Some(source),
                filter,
                body,
            } if query.is_none_or(|name| self.names_elements(name)) => {
                self.header_expr(source, Type::Error, true);
                let element = match self.type_of(source) {
                    Type::Buffer(id) | Type::Array(id) => self
                        .ix
                        .arrays
                        .get(id.index())
                        .map_or(Type::Error, |array| array.element),
                    _ => Type::Error,
                };
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                let terms = self.ast.terms(terms).to_vec();
                for (at, term) in terms.iter().enumerate() {
                    if let Selector::Name(name) = term.selector {
                        self.note(name, |_| Role::NewName);
                        let ty = if at + 1 < terms.len() {
                            Type::Int {
                                signed: false,
                                bits: 32,
                            }
                        } else {
                            element
                        };
                        let local = self.declare_local(name, LocalKind::Binding, scope, ty);
                        // The checker keeps the index of the element here.
                        self.ix.locals[local as usize].ty = ty;
                    }
                }
                if let Some(filter) = filter {
                    self.header_expr(filter, Type::Bool, true);
                }
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::For {
                terms,
                query,
                filter,
                body,
                ..
            } => {
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                match query {
                    Some(query) => {
                        let target = self.global(query, Want::Query, |_| Role::Query);
                        let bindings = match target {
                            Target::Def(def) => self.query_binding_types(def),
                            _ => Vec::new(),
                        };
                        let numbered = self
                            .ast
                            .terms(terms)
                            .iter()
                            .filter(|term| term.binding.is_none())
                            .count()
                            == bindings.len() + 1
                            && matches!(target, Target::Def(_));
                        let mut position = 0;
                        for term in self.ast.terms(terms).to_vec() {
                            if let Selector::Name(name) = term.selector {
                                if let Some(alias) = term.binding {
                                    self.note(alias, |_| Role::NewName);
                                    self.note(name, |_| Role::QueryMember);
                                    let local = self.declare_local(
                                        alias,
                                        LocalKind::Binding,
                                        scope,
                                        Type::Int {
                                            signed: false,
                                            bits: 32,
                                        },
                                    );
                                    if let Target::Def(query) = target
                                        && let Some(column) =
                                            self.ix.member(query, self.name_text(name))
                                    {
                                        self.push(
                                            sp(name.span),
                                            Target::Def(column),
                                            Access::Read,
                                            Want::Member,
                                        );
                                        if let Type::Buffer(id) = self.ix.def(column).ty
                                            && let Some(array) = self.ix.arrays.get(id.index())
                                        {
                                            self.ix.locals[local as usize].ty = array.element;
                                        }
                                    }
                                    continue;
                                }
                                let index = position;
                                position += 1;
                                self.note(name, |_| Role::NewName);
                                let fallback = if numbered && index == 0 {
                                    Type::Int {
                                        signed: false,
                                        bits: 32,
                                    }
                                } else {
                                    bindings
                                        .get(index - usize::from(numbered))
                                        .copied()
                                        .unwrap_or(Type::Error)
                                };
                                self.declare_local(name, LocalKind::Binding, scope, fallback);
                            }
                        }
                    }
                    None => self.terms(terms, Some(scope)),
                }
                if let Some(filter) = filter {
                    self.header_expr(filter, Type::Bool, true);
                }
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::Return(value) => {
                if let Some(value) = value {
                    let expect = self.def.map_or(Type::Error, |d| self.ix.def(d).ty);
                    self.expr(value, Ctx::value(expect));
                }
            }
            Stmt::Break | Stmt::Continue | Stmt::Stop => {}
            Stmt::Emit { event, args } => {
                let target = self.global(event, Want::Event, |_| Role::Event);
                let args = self.ast.args(args).to_vec();
                let fields: Vec<Type> = match target {
                    Target::Def(def) => self.field_types(def),
                    _ => Vec::new(),
                };
                for (index, &arg) in args.iter().enumerate() {
                    let expect = fields.get(index).copied().unwrap_or(Type::Error);
                    self.expr(arg, Ctx::value(expect));
                }
                if let Target::Def(def) = target {
                    let open = self.find_after(event.span.end, '(');
                    self.call_site(Callee::Record(def), open, node.span.end, &args, None);
                }
            }
            Stmt::Transition { state, variant } => self.state_variant(state, variant),
            Stmt::Despawn(value) => self.expr(value, Ctx::value(Type::Entity)),
        }
    }

    fn mark_write(&mut self, target: ExprId) {
        let node = self.ast.expression(target);
        let span = match node.kind {
            Expr::Name(name) => name.span,
            Expr::Member { field, .. } => field.span,
            Expr::Group(inner) => return self.mark_write(inner),
            _ => return,
        };
        let span = sp(span);
        if let Some(reference) = self.ix.refs.iter_mut().rev().find(|r| r.span == span) {
            reference.access = Access::Write;
        }
    }

    pub(super) fn find_after(&self, offset: u32, ch: char) -> u32 {
        self.text
            .get(offset as usize..)
            .and_then(|rest| rest.find(ch))
            .map_or(offset, |i| offset + i as u32)
    }
}
