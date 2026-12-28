//! Lower entity handlers into one typed consumer per event.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum HandlerOwner {
    Fixed(Name),
    Template(Name),
}

struct EventRoute {
    event: Name,
    payload: Name,
    target: ExprId,
    shared: Vec<StmtId>,
    owners: HashMap<Symbol, usize>,
    cases: Vec<(Name, Vec<StmtId>)>,
}

impl<T: TokenStream> Parser<'_, T> {
    // Fixed owners need only a handle comparison. A handler in a template
    // shares one private component and one body across all its instances.
    pub(super) fn collect_handlers(
        &mut self,
        expansion: &mut Expansion,
        scene: &Scene,
        owner: Name,
        bindings: Option<&Bindings>,
        entries: &mut Vec<Entry>,
    ) {
        if scene.handlers.is_empty() {
            return;
        }
        let owner = if let Some(bindings) = bindings {
            let span = scene.name.span;
            // Every scene of the engine has the same span: its body tells
            // one template from another.
            let key = scene.handlers[0].body;
            let existing = expansion.handler_components.get(&key).copied();
            let (component, fields) = existing.unwrap_or_else(|| {
                let name = self.fresh(span);
                // Replace the routing tag with a record, keeping a single
                // membership probe and one copy of each captured argument.
                let fields: Vec<_> = self
                    .ast
                    .fields(scene.params)
                    .iter()
                    .copied()
                    .filter(|param| {
                        scene.handlers.iter().any(|h| {
                            self.ast
                                .fields(h.captures)
                                .iter()
                                .any(|f| f.name.symbol == param.name.symbol)
                        })
                    })
                    .map(|f| Field {
                        default: None,
                        constant: false,
                        ..f
                    })
                    .collect();
                let fields = self.ast.fields.store(fields);
                let kind = if self.ast.fields(fields).is_empty() {
                    Decl::Tag { name }
                } else {
                    Decl::Struct { name, fields }
                };
                self.ast.declarations.push(Node { span, kind });
                expansion.handler_components.insert(key, (name, fields));
                (name, fields)
            });
            let value = if self.ast.fields(fields).is_empty() {
                None
            } else {
                let values: Vec<_> = self
                    .ast
                    .fields(fields)
                    .iter()
                    .filter_map(|f| {
                        bindings.get(&f.name.symbol).map(|&value| ValueField {
                            name: Some(f.name),
                            value,
                        })
                    })
                    .collect();
                let fields = self.ast.values.store(values);
                Some(self.node(
                    span,
                    Expr::Record {
                        ty: Some(component),
                        fields,
                    },
                ))
            };
            entries.push(Entry {
                span,
                key: WorldKey::Component(component),
                value,
            });
            if existing.is_some() {
                return;
            }
            HandlerOwner::Template(component)
        } else {
            HandlerOwner::Fixed(owner)
        };
        for mut handler in scene.handlers.iter().copied() {
            if let Some(row) = &expansion.row {
                self.row_handler(row, &mut handler);
            }
            expansion.handlers.push((handler, owner));
        }
    }

    pub(super) fn handler_stmt(&mut self, span: Span, kind: Stmt) -> StmtId {
        let id = StmtId::from_index(self.ast.statements.len());
        self.ast.statements.push(Node { span, kind });
        id
    }

    pub(super) fn handler_block(&mut self, span: Span, statements: Vec<StmtId>) -> BlockId {
        let id = BlockId::from_index(self.ast.blocks.len());
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store(statements),
        });
        id
    }

    // One ordinary scheduled consumer per event. Keep source order and
    // process each payload before advancing to the next row of its batch.
    pub(super) fn install_handlers(&mut self, handlers: &[(SceneHandler, HandlerOwner)]) {
        if handlers.is_empty() {
            return;
        }
        let events: HashMap<_, _> = self
            .ast
            .declarations()
            .filter_map(|(_, node)| {
                if let Decl::Event { name, fields } = node.kind {
                    Some((name.symbol, fields))
                } else {
                    None
                }
            })
            .collect();
        let mut routes = Vec::new();
        let mut indices = HashMap::default();
        for &(handler, owner) in handlers {
            let event = handler.event;
            let span = event.span;
            if let Some(&fields) = events.get(&event.symbol)
                && !self.ast.fields(fields).iter().any(|f| {
                    self.is(f.name, "target")
                        && self.is(f.ty.name, "entity")
                        && self.ast.args(f.ty.dims).is_empty()
                })
            {
                self.issue(
                    span,
                    "an entity handler requires an event with a target: entity field",
                );
                continue;
            }
            let index = *indices.entry(event.symbol).or_insert_with(|| {
                let payload = self.fresh(span);
                let base = self.node(span, Expr::Name(payload));
                let field = self.known_name("target", span);
                let target = self.node(span, Expr::Member { base, field });
                routes.push(EventRoute {
                    event,
                    payload,
                    target,
                    shared: Vec::new(),
                    owners: HashMap::default(),
                    cases: Vec::new(),
                });
                routes.len() - 1
            });
            let route = &mut routes[index];
            let mut body = Vec::new();
            if let Some(name) = handler.binding {
                let value = self.node(name.span, Expr::Name(route.payload));
                body.push(self.handler_stmt(
                    name.span,
                    Stmt::Bind {
                        mutable: false,
                        name,
                        ty: None,
                        value,
                    },
                ));
            }
            if let Some(&symbol) = self.symbols.get("self") {
                body.push(self.handler_stmt(
                    span,
                    Stmt::Bind {
                        mutable: false,
                        name: Name { symbol, span },
                        ty: None,
                        value: route.target,
                    },
                ));
            }
            let storage = self.fresh(span);
            for param in self.ast.fields(handler.captures).to_vec() {
                let name = param.name;
                let base = self.node(name.span, Expr::Name(storage));
                let value = self.node(name.span, Expr::Member { base, field: name });
                body.push(self.handler_stmt(
                    name.span,
                    Stmt::Bind {
                        mutable: false,
                        name,
                        ty: None,
                        value,
                    },
                ));
            }
            body.push(self.handler_stmt(span, Stmt::Block(handler.body)));
            let body = self.handler_block(span, body);
            match owner {
                HandlerOwner::Template(tag) => {
                    let value = self.node(
                        span,
                        Expr::Access {
                            base: route.target,
                            key: WorldKey::Component(tag),
                        },
                    );
                    let condition = Condition::Let {
                        binding: storage,
                        borrow: Some(PassMode::Shared),
                        value,
                    };
                    route.shared.push(self.handler_stmt(
                        span,
                        Stmt::If {
                            condition,
                            body,
                            alternative: None,
                        },
                    ));
                }
                HandlerOwner::Fixed(owner) => {
                    let index = *route.owners.entry(owner.symbol).or_insert_with(|| {
                        route.cases.push((owner, Vec::new()));
                        route.cases.len() - 1
                    });
                    route.cases[index]
                        .1
                        .push(self.handler_stmt(span, Stmt::Block(body)));
                }
            }
        }
        for route in routes {
            let EventRoute {
                event,
                payload: binding,
                target,
                shared: mut statements,
                cases,
                ..
            } = route;
            let span = event.span;
            // Each fixed handle appears once. A successful arm skips every
            // other owner and GCC can turn the equality tests into a switch.
            if !cases.is_empty() {
                let mut arms = Vec::with_capacity(cases.len());
                for (owner, handlers) in cases {
                    let span = owner.span;
                    let value = self.node(span, Expr::Name(owner));
                    let patterns = self.ast.patterns.store([Pattern::Value(value)]);
                    let body = self.handler_block(span, handlers);
                    arms.push(Arm {
                        span,
                        patterns,
                        body,
                    });
                }
                let arms = self.ast.arms.store(arms);
                let local = self.fresh(span);
                statements.push(self.handler_stmt(
                    span,
                    Stmt::Match {
                        entity_dispatch: true,
                        binding: local,
                        scrutinee: target,
                        arms,
                    },
                ));
            }
            let body = self.handler_block(span, statements);
            self.ast.declarations.push(Node {
                span,
                kind: Decl::Handler {
                    trigger: Trigger::Event {
                        event,
                        binding,
                        filters: List::default(),
                    },
                    name: None,
                    schedule: Schedule::default(),
                    body,
                },
            });
        }
    }
}
