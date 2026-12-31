//! Events observed on pairs of entities, one dispatcher per source event.
use super::*;

// One inline dispatcher per source event. Each distinct component signature
// gets a private typed batch shared by all handlers with that signature.
struct PairRoute {
    components: [Name; 2],
    event: Name,
    handles: [Name; 2],
    payload: bool,
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn route_pairs(&mut self) {
        if self.partial {
            return;
        }
        let mut groups = HashMap::<Symbol, Vec<PairRoute>>::default();
        let mut events = Vec::new();
        for index in 0..self.ast.declarations.len() {
            match self.ast.declarations[index].kind {
                Decl::Event { name, fields } => events.push((name, fields)),
                Decl::Handler {
                    trigger:
                        Trigger::Event {
                            event,
                            binding,
                            filters,
                        },
                    name,
                    schedule,
                    body,
                } => {
                    self.ast.subscriptions.insert(event.symbol);
                    let &[left, right] = self.ast.groups(filters) else {
                        continue;
                    };
                    let filters = [left, right];
                    let span = event.span;
                    let routes = groups.entry(event.symbol).or_default();
                    let components = filters.map(|f| f.component);
                    let route = match routes.iter().position(|r| {
                        r.components.map(|n| n.symbol) == components.map(|n| n.symbol)
                    }) {
                        Some(i) => &mut routes[i],
                        None => {
                            routes.push(PairRoute {
                                components,
                                payload: false,
                                event: self.fresh(span),
                                handles: [self.fresh(span), self.fresh(span)],
                            });
                            routes.last_mut().unwrap()
                        }
                    };
                    route.payload |= !self.generated(binding);
                    let mut statements = Vec::new();
                    for (filter, field) in filters.into_iter().zip(route.handles) {
                        let name = filter.name;
                        let base = self.node(span, Expr::Name(binding));
                        let value = self.node(span, Expr::Member { base, field });
                        statements.push(self.handler_stmt(
                            name.span,
                            Stmt::Bind {
                                mutable: false,
                                name,
                                ty: None,
                                value,
                            },
                        ));
                    }
                    statements.push(self.handler_stmt(span, Stmt::Block(body)));
                    self.ast.declarations[index].kind = Decl::Handler {
                        trigger: Trigger::Event {
                            event: route.event,
                            binding,
                            filters: List::default(),
                        },
                        name,
                        schedule,
                        body: self.handler_block(span, statements),
                    };
                }
                _ => {}
            }
        }
        if groups.is_empty() {
            return;
        }
        let original = self.ast.statements.len();
        let mut dispatchers = HashMap::default();
        for (event, fields) in events {
            let Some(routes) = groups.remove(&event.symbol) else {
                continue;
            };
            let span = event.span;
            let declared = fields;
            let fields = self.ast.fields(fields).to_vec();
            if fields.len() < 2
                || !fields[..2].iter().all(|f| {
                    self.is(f.ty.name, "entity")
                        && !f.ty.buffer
                        && self.ast.args(f.ty.dims).is_empty()
                })
            {
                self.issue(
                    span,
                    "component filters require an event beginning with two entity fields",
                );
                continue;
            }
            let name = self.pair_dispatcher(event, fields, routes);
            dispatchers.insert(event.symbol, (name, declared));
        }
        for i in 0..original {
            if let Stmt::Emit { event, fields } = self.ast.statements[i].kind
                && let Some(&(name, declared)) = dispatchers.get(&event.symbol)
            {
                let Some(args) = self.positional(event, declared, fields) else {
                    continue;
                };
                let callee = self.node(event.span, Expr::Name(name));
                let call = self.node(self.ast.statements[i].span, Expr::Call { callee, args });
                self.ast.statements[i].kind = Stmt::Expr(call);
            }
        }
    }

    /// The values of an event in the order of its fields.
    fn positional(
        &mut self,
        event: Name,
        declared: List<Field>,
        given: List<ValueField>,
    ) -> Option<List<ExprId>> {
        let given = self.ast.values(given).to_vec();
        let declared = self.ast.fields(declared).to_vec();
        let mut args = Vec::with_capacity(declared.len());
        for (index, field) in declared.iter().enumerate() {
            let value = given.iter().enumerate().find(|(at, value)| {
                (value.name).map_or(*at == index, |name| name.symbol == field.name.symbol)
            });
            args.extend(value.map(|(_, value)| value.value).or(field.default));
        }
        let extra = given.iter().any(|value| {
            (value.name).is_some_and(|name| declared.iter().all(|f| f.name.symbol != name.symbol))
        });
        if args.len() != declared.len() || extra || given.len() > declared.len() {
            self.issue(event.span, "these are not the fields of this event");
            return None;
        }
        Some(self.ast.args.store(args))
    }

    // An ordinary inline call preserves argument evaluation order and gives
    // the effect analysis visibility into all component tests and emissions.
    fn pair_dispatcher(&mut self, event: Name, fields: Vec<Field>, routes: Vec<PairRoute>) -> Name {
        let span = event.span;
        let mut params = fields.clone();
        for param in &mut params {
            param.name = self.fresh(param.name.span);
        }
        let args: Vec<_> = params
            .iter()
            .map(|p| self.node(span, Expr::Name(p.name)))
            .collect();
        let raw = self.unnamed(&args);
        let mut statements = vec![self.handler_stmt(span, Stmt::Emit { event, fields: raw })];
        for route in routes {
            let count = if route.payload { fields.len() } else { 0 };
            let extra = route.handles.map(|name| Field { name, ..fields[0] });
            let payload = self
                .ast
                .fields
                .store(fields[..count].iter().copied().chain(extra));
            self.ast.declarations.push(Node {
                span,
                kind: Decl::Event {
                    name: route.event,
                    fields: payload,
                },
            });
            for pair in [[args[0], args[1]], [args[1], args[0]]] {
                let stmt =
                    self.pair_delivery(span, &route, &args[..count], pair, pair[0] == args[1]);
                statements.push(stmt);
                if route.components[0].symbol == route.components[1].symbol {
                    break;
                }
            }
        }
        let name = self.fresh(span);
        let params = self.ast.fields.store(params);
        let body = self.handler_block(span, statements);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name,
                constant: false,
                inline: true,
                operator: None,
                params,
                result: None,
                body,
            },
        });
        name
    }

    fn unnamed(&mut self, values: &[ExprId]) -> List<ValueField> {
        let fields = values.iter().map(|&value| ValueField { name: None, value });
        self.ast.values.store(fields.collect::<Vec<_>>())
    }

    fn pair_delivery(
        &mut self,
        span: Span,
        route: &PairRoute,
        payload: &[ExprId],
        pair: [ExprId; 2],
        reversed: bool,
    ) -> StmtId {
        let values: Vec<_> = payload.iter().copied().chain(pair).collect();
        let fields = self.unnamed(&values);
        let mut stmt = self.handler_stmt(
            span,
            Stmt::Emit {
                event: route.event,
                fields,
            },
        );
        for (base, component) in pair.into_iter().zip(route.components).rev() {
            let value = self.node(
                component.span,
                Expr::Access {
                    base,
                    key: WorldKey::Component(component),
                },
            );
            let condition = Condition::Let {
                binding: self.fresh(span),
                borrow: None,
                value,
            };
            let body = self.handler_block(span, vec![stmt]);
            stmt = self.handler_stmt(
                span,
                Stmt::If {
                    condition,
                    body,
                    alternative: None,
                },
            );
        }
        if reversed {
            let distinct = self.node(
                span,
                Expr::Binary {
                    op: Binary::NotEqual,
                    left: pair[0],
                    right: pair[1],
                },
            );
            let body = self.handler_block(span, vec![stmt]);
            stmt = self.handler_stmt(
                span,
                Stmt::If {
                    condition: Condition::Value(distinct),
                    body,
                    alternative: None,
                },
            );
        }
        stmt
    }
}
