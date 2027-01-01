//! Checks the body of each declaration and its place in the schedule.
use super::*;

impl Checker<'_, '_> {
    pub(super) fn result(&mut self, id: DeclId) -> Type {
        if let Some(ty) = self.hir.declarations[id.index()].result {
            return ty;
        }
        self.resolve(id);
        self.hir.declarations[id.index()]
            .result
            .unwrap_or(Type::Error)
    }

    pub(super) fn resolve(&mut self, id: DeclId) {
        let node = *self.ast.declaration(id);
        match self.visits[id.index()] {
            Visit::Done => return,
            Visit::Active => {
                let mut diagnostic = Diagnostic::new(
                    "E312",
                    node.span,
                    "cyclic type inference needs an annotation",
                );
                for &parent in self.active.iter().rev().take(8) {
                    diagnostic = diagnostic.note(
                        self.ast.declaration(parent).span,
                        "type depends on this declaration",
                    );
                    if parent == id {
                        break;
                    }
                }
                self.diagnostics.push(diagnostic);
                return;
            }
            Visit::New => {}
        }
        if self.active.len() >= 64 {
            self.error("E315", node.span, "type dependency nesting limit exceeded");
            return;
        }
        self.visits[id.index()] = Visit::Active;
        self.active.push(id);
        self.in_declaration_scope(|checker| checker.resolve_declaration(id, node));
        self.active.pop();
        self.visits[id.index()] = Visit::Done;
    }

    pub(super) fn in_declaration_scope<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        let old_floor = std::mem::replace(&mut self.scope.floor, self.scope.changes.len());
        let old_projection = self.projection.take();
        let old_function = self.function.take();
        let old_returns = self.returns.take();
        let old_step_owner = self.step_owner.take();
        let old_return_floor =
            std::mem::replace(&mut self.return_floor, self.pending_returns.len());
        let old_loops = std::mem::take(&mut self.loops);
        let old_parallel = std::mem::take(&mut self.parallel_depth);
        let old_initial = std::mem::replace(&mut self.initial, Initial::Runtime);
        self.scope.enter();
        let first_value = self.hir.values.len();
        let result = work(self);
        self.elsewhere.push(first_value..self.hir.values.len());
        self.scope.leave();
        self.scope.floor = old_floor;
        self.projection = old_projection;
        self.function = old_function;
        self.returns = old_returns;
        self.step_owner = old_step_owner;
        self.return_floor = old_return_floor;
        self.loops = old_loops;
        self.parallel_depth = old_parallel;
        self.initial = old_initial;
        result
    }

    fn resolve_declaration(&mut self, id: DeclId, node: Node<Decl>) {
        let index = id.index();
        match node.kind {
            Decl::Function {
                params,
                body,
                constant,
                ..
            } => {
                if constant {
                    self.initial = Initial::Function;
                } else if self.is_surface(id) {
                    self.initial = Initial::Surface;
                }
                let params = self.ast.fields(params);
                for (param, local) in params
                    .iter()
                    .zip(self.hir.declarations[index].parameters.clone())
                {
                    self.install(param.name, LocalId(local));
                }
                self.function = Some(id);
                self.returns = self.hir.declarations[index].result;
                let end = self.flow(
                    self.ast.block(body).span,
                    Flow::Return(None, self.scope.point(self.scope.changes.len())),
                );
                let start = self.flow(node.span, Flow::End);
                self.block(body, start, end);
                self.finish_returns();
                self.hir.declarations[index].root = Some(start);
                self.hir.declarations[index].result = Some(self.returns.unwrap_or(Type::Unit));
            }
            Decl::QueryLocal { default, .. } => {
                self.initial = Initial::Const;
                if let Some(ty @ Type::Buffer(shape)) = self.hir.declarations[index].result {
                    let element = self.hir.arrays[shape.index()].element;
                    if !self.plain_buffer_element(element) {
                        self.error(
                            "E304",
                            node.span,
                            "query local values must have a fixed layout without owned values",
                        );
                    }
                    let default = self.owned(default, Some(element), true);
                    self.hir.declarations[index].query_local_default = Some(default);
                    let empty = self.value(
                        node.span,
                        ty,
                        Place::Owned,
                        Operation::Literal(Constant::EmptyBuffer),
                    );
                    self.hir.declarations[index].value = Some(empty);
                }
            }
            Decl::Global { value, mutable, .. } => {
                self.initial = if mutable {
                    Initial::Static
                } else {
                    Initial::Const
                };
                let value = if let Some(ty @ Type::Buffer(shape)) =
                    self.hir.declarations[index].result
                {
                    let span = self.ast.expression(value).span;
                    if !matches!(self.ast.expression(value).kind, Expr::Array(items) if self.ast.args(items).is_empty())
                    {
                        self.error("E304", span, "a buffer must start with []");
                    }
                    if !self.plain_buffer_element(self.hir.arrays[shape.index()].element) {
                        self.error(
                            "E304",
                            span,
                            "buffer elements must have a fixed layout without owned values",
                        );
                    }
                    self.value(
                        span,
                        ty,
                        Place::Owned,
                        Operation::Literal(Constant::EmptyBuffer),
                    )
                } else {
                    self.owned(value, self.hir.declarations[index].result, true)
                };
                self.hir.declarations[index].result = Some(self.get(value).ty);
                self.hir.declarations[index].value = Some(value);
            }
            Decl::Derive { value, ty, .. } => {
                let expected = ty.map(|ty| self.constant_type(ty));
                let value = self.owned(value, expected, true);
                self.hir.declarations[index].result = Some(self.get(value).ty);
                self.hir.declarations[index].value = Some(value);
            }
            Decl::Projection { .. } => {
                self.install_projection(id);
                for field in self.hir.declarations[index].fields.clone() {
                    self.resolve_projection_field(FieldId(field));
                }
            }
            Decl::System { schedule, body, .. } | Decl::Handler { schedule, body, .. } => {
                self.schedule(id, schedule);
                let owner = if self.hir.declarations[index].period.is_some() {
                    Some(id)
                } else if let Some(Phase::Custom(mut phase)) = self.hir.declarations[index].phase {
                    self.resolve(phase);
                    if let Some(Phase::Custom(parent)) = self.hir.declarations[phase.index()].phase
                    {
                        self.resolve(parent);
                        phase = parent;
                    }
                    self.hir.declarations[phase.index()].period.map(|_| phase)
                } else {
                    None
                };
                self.step_owner = owner;
                if let Decl::Handler { trigger, .. } = node.kind {
                    self.hir.declarations[index].trigger = match trigger {
                        ast::Trigger::Event { event, binding, .. } => self
                            .expect_decl(event, "an event", |kind| {
                                matches!(kind, Decl::Event { .. })
                            })
                            .map(|event| {
                                let local = self.bind(
                                    binding,
                                    Type::Record(event),
                                    Place::Addressable {
                                        mutable: false,
                                        alias: false,
                                    },
                                    Origin::Event(event),
                                );
                                ir::Trigger::Event(event, local)
                            }),
                        ast::Trigger::Membership {
                            event,
                            binding,
                            old,
                            ..
                        } => {
                            let local = self.bind(
                                binding,
                                Type::Record(event),
                                Place::Addressable {
                                    mutable: false,
                                    alias: false,
                                },
                                Origin::Event(event),
                            );
                            self.leaving = old.map(|old| old.symbol);
                            if let Some(old) = old {
                                self.rename(old, local);
                            }
                            Some(ir::Trigger::Event(event, local))
                        }
                        ast::Trigger::State {
                            state,
                            variant,
                            entering,
                        } => self.state_variant(state, variant).map(|(state, variant)| {
                            ir::Trigger::State {
                                state,
                                variant,
                                entering,
                            }
                        }),
                    };
                }
                let end = self.flow(node.span, Flow::End);
                let end = match self.hir.declarations[index].trigger {
                    Some(ir::Trigger::Event(_, local)) => self.flow(
                        node.span,
                        Flow::Leave {
                            from: local,
                            until: self.hir.locals[local.index()].previous,
                            next: end,
                        },
                    ),
                    _ => end,
                };
                let start = if let Some(query) = self.hir.declarations[index].query {
                    let locals = self.hir.declarations[index].row_locals.clone();
                    self.system_rows(node.span, body, query, locals, end)
                } else {
                    let start = self.flow(node.span, Flow::End);
                    self.body_exit = Some((end, self.scope.marks.len()));
                    self.block(body, start, end);
                    start
                };
                self.body_exit = None;
                self.hir.declarations[index].root = Some(start);
            }
            Decl::Phase {
                repeat,
                cadence,
                order,
                ..
            } => {
                self.schedule(
                    id,
                    Schedule {
                        phase: repeat.map(|(_, parent)| parent),
                        cadence,
                        order,
                        ..Schedule::default()
                    },
                );
                if let Some((count, _)) = repeat {
                    self.initial = Initial::Const;
                    self.hir.declarations[index].times =
                        Some(self.owned(count, Some(crate::ir::U32), false));
                    self.initial = Initial::Runtime;
                }
            }
            _ => {}
        }
    }

    pub(super) fn schedule(&mut self, id: DeclId, schedule: Schedule) {
        let index = id.index();
        if let Some(terms) = schedule.query {
            let (query, names) = self.query_with_names(self.ast.terms(terms), false);
            let (locals, lookups) = self.bind_query(query, names);
            if !lookups.is_empty() {
                let span = self.hir.values[lookups[0].0.index()].span;
                self.error(
                    "E314",
                    span,
                    "a per-entity system cannot read a pair target: write the loop in the body of the system",
                );
            }
            self.hir.declarations[index].query = Some(query);
            self.hir.declarations[index].row_locals = locals;
        }
        if let Some(condition) = schedule.condition {
            self.hir.declarations[index].condition =
                Some(self.owned(condition, Some(Type::Bool), false));
        }
        if let Some(name) = schedule.phase {
            self.hir.declarations[index].phase = match self.spelling(name) {
                "Startup" => Some(Phase::Startup),
                "Update" => Some(Phase::Update),
                "Shutdown" => Some(Phase::Shutdown),
                _ => self
                    .expect_decl(name, "a phase", |kind| matches!(kind, Decl::Phase { .. }))
                    .map(Phase::Custom),
            };
        }
        if let Some(cadence) = schedule.cadence {
            self.initial = Initial::Const;
            self.hir.declarations[index].period =
                Some(self.owned(cadence.period, Some(Type::Duration), false));
            self.initial = Initial::Runtime;
        }
        let start = self.hir.orders.len() as u32;
        for order in self.ast.orders(schedule.order) {
            let target = match self.spelling(order.target) {
                "Startup" => Some(OrderTarget::Startup),
                "Update" => Some(OrderTarget::Update),
                "Shutdown" => Some(OrderTarget::Shutdown),
                _ => self
                    .expect_decl(order.target, "a phase, system, or named handler", |kind| {
                        matches!(
                            kind,
                            Decl::Phase { .. } | Decl::System { .. } | Decl::Handler { .. }
                        )
                    })
                    .map(OrderTarget::Declaration),
            };
            if let Some(target) = target {
                self.hir.orders.push(Node {
                    span: order.span,
                    kind: (order.direction, target),
                });
            }
        }
        self.hir.declarations[index].order = start..self.hir.orders.len() as u32;
    }
}
