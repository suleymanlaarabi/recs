//! Lower a persistent group to one typed query traversal and one row
//! constructor. Only handles cross the publication boundary.
use super::*;

pub(super) struct Row {
    names: Vec<(Name, &'static str)>,
    source: Name,
    target: Option<Name>,
    data: Vec<(Name, Name)>,
}

/// The query of a group, seen from one of its rows.
struct RowQuery {
    row: Row,
    /// A row can stand for a pair instead of an entity.
    pairs: bool,
    required: Vec<Symbol>,
    relations: Vec<Symbol>,
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn check_virtual(&mut self, scene: &Scene, entries: &[Entry]) {
        let field = |component: &str, name: &str| {
            let entry = entries
                .iter()
                .find(|e| matches!(e.key, WorldKey::Component(c) if self.is(c,component)))?;
            let Expr::Record { fields, .. } = self.ast.expression(entry.value?).kind else {
                return None;
            };
            self.ast
                .values(fields)
                .iter()
                .find(|v| v.name.is_some_and(|n| self.is(n, name)))
                .map(|v| v.value)
        };
        let height = field("UiSize", "height");
        let extent = field("UiVirtual", "row_height");
        let positive = extent.is_some_and(|id| {
            let node = self.ast.expression(id);
            match node.kind {
                Expr::Number(Number::Generated(v)) => v > 0,
                Expr::Number(_) => (if node.span.file == self.file {
                    self.source
                } else {
                    crate::syntax::engine::SOURCE
                })
                .get(node.span.range())
                .is_some_and(|s| {
                    s.trim_end_matches("f32")
                        .parse::<f32>()
                        .is_ok_and(|v| v.is_finite() && v > 0.)
                }),
                _ => false,
            }
        });
        if !positive {
            self.issue(
                extent.map_or(scene.name.span, |id| self.ast.expression(id).span),
                "VirtualList requires a positive fixed row_height in pixels",
            );
        }
        if height.is_none_or(|id| matches!(self.ast.expression(id).kind, Expr::Record {fields, ..} if self.ast.values(fields).is_empty()))
            && !self.ast.entries(scene.entries).iter().any(|e| matches!(e.key,WorldKey::Component(c) if self.is(c,"height")) && e.value.is_some_and(|v| self.scenes.reactive.contains(&v))) {
            self.issue(scene.name.span, "VirtualList requires a definite viewport height");
        }
        for e in self.ast.entries(scene.entries).to_vec() {
            if matches!(e.key, WorldKey::Component(c) if self.is(c,"gap")) {
                self.issue(
                    e.span,
                    "virtual row_height includes spacing, remove the list gap",
                );
            }
        }
        for child in &scene.children {
            if let Item::Repeat(_, _, children) = child
                && let [Item::Entity(row)] = children.as_slice()
            {
                for e in self.ast.entries(row.entries).to_vec() {
                    if matches!(e.key, WorldKey::Component(c) if self.is(c,"margin")) {
                        self.issue(e.span, "virtual row_height includes spacing, use padding instead of external margins");
                    }
                }
            }
        }
    }

    pub(super) fn row_handler(&mut self, row: &Row, handler: &mut SceneHandler) {
        let span = handler.event.span;
        let link = self.fresh(span);
        let mut statements = Vec::new();
        for &(name, field) in &row.names {
            let value = self.row_member(link, field);
            statements.push(self.handler_stmt(
                span,
                Stmt::Bind {
                    name,
                    mutable: false,
                    value,
                    ty: None,
                },
            ));
        }
        let mut body = handler.body;
        for &(binding, component) in row.data.iter().rev() {
            let base = self.row_member(link, "source");
            let value = self.node(
                span,
                Expr::Access {
                    base,
                    key: WorldKey::Component(component),
                },
            );
            let condition = Condition::Let {
                binding,
                borrow: Some(PassMode::Shared),
                value,
            };
            let stmt = self.handler_stmt(
                span,
                Stmt::If {
                    condition,
                    body,
                    alternative: None,
                },
            );
            body = self.handler_block(span, vec![stmt]);
        }
        statements.push(self.handler_stmt(span, Stmt::Block(body)));
        let body = self.handler_block(span, statements);
        let owner = self.known_name("self", span);
        let base = self.node(span, Expr::Name(owner));
        let ty = self.known_name("UiRowSource", span);
        let value = self.node(
            span,
            Expr::Access {
                base,
                key: WorldKey::Component(ty),
            },
        );
        let condition = Condition::Let {
            binding: link,
            borrow: Some(PassMode::Shared),
            value,
        };
        let stmt = self.handler_stmt(
            span,
            Stmt::If {
                condition,
                body,
                alternative: None,
            },
        );
        handler.body = self.handler_block(span, vec![stmt]);
    }

    fn row_member(&mut self, base: Name, name: &'static str) -> ExprId {
        let span = base.span;
        let base = self.node(span, Expr::Name(base));
        let field = self.known_name(name, span);
        self.node(span, Expr::Member { base, field })
    }

    pub(super) fn row_property(
        &mut self,
        row: &Row,
        link: Name,
        value: ExprId,
        alias: Alias,
        span: Span,
    ) -> ExprId {
        let used: Vec<_> = row
            .data
            .iter()
            .copied()
            .filter(|(binding, _)| self.mentions(value, binding.symbol))
            .collect();
        let mut env = Bindings::default();
        env.insert(row.source.symbol, self.row_member(link, "source"));
        if let Some(target) = row.target {
            env.insert(target.symbol, self.row_member(link, "target"));
        }
        let value = self.substitute(value, &env);
        if used.is_empty() {
            return value;
        }

        // Reacquire the source for every evaluation. A source may disappear
        // before its row is retired, so never keep a component address.
        let mut stmt = self.handler_stmt(span, Stmt::Return(Some(value)));
        for (binding, component) in used.into_iter().rev() {
            let body = self.handler_block(span, vec![stmt]);
            let base = self.row_member(link, "source");
            let value = self.node(
                span,
                Expr::Access {
                    base,
                    key: WorldKey::Component(component),
                },
            );
            stmt = self.handler_stmt(
                span,
                Stmt::If {
                    condition: Condition::Let {
                        binding,
                        borrow: Some(PassMode::Shared),
                        value,
                    },
                    body,
                    alternative: None,
                },
            );
        }
        let mut fallback = self.node(
            span,
            Expr::Record {
                ty: Some(alias.component),
                fields: List::default(),
            },
        );
        if let Some(field) = alias.field {
            fallback = self.node(
                span,
                Expr::Member {
                    base: fallback,
                    field,
                },
            );
        }
        let otherwise = self.handler_stmt(span, Stmt::Return(Some(fallback)));
        let body = self.handler_block(span, vec![stmt, otherwise]);
        let name = self.fresh(span);
        let ty = TypeRef {
            span,
            name: self.known_name("UiRowSource", span),
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let params = self.ast.fields.store([Field {
            name: link,
            ty,
            default: None,
            constant: false,
        }]);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name,
                constant: false,
                inline: false,
                operator: None,
                params,
                result: None,
                body,
            },
        });
        let callee = self.node(span, Expr::Name(name));
        let arg = self.node(span, Expr::Name(link));
        let args = self.ast.args.store([arg]);
        self.node(span, Expr::Call { callee, args })
    }

    pub(super) fn query_rows(
        &mut self,
        expansion: &mut Expansion,
        scope: &Scope,
        entities: &[Entity],
        query: Name,
        bindings: &[Name],
        key: &[Name],
        order: Option<ExprId>,
        children: &[Item],
    ) {
        let span = query.span;
        let Some(parent) = scope
            .parent
            .filter(|_| self.ast.ui.is_some() && scope.kind == ParentKind::Container)
        else {
            self.issue(span, "a query group requires a UI container");
            return;
        };
        let [Item::Entity(template)] = children else {
            self.issue(span, "each query iteration must have exactly one root");
            return;
        };
        if expansion.constructor.is_some() {
            self.issue(span, "a persistent group requires a static parent");
            return;
        }
        let Some(terms) = self.ast.declarations.iter().find_map(|d| match d.kind {
            Decl::Query { name, terms, .. } if name.symbol == query.symbol => Some(terms),
            _ => None,
        }) else {
            self.issue(span, "expected a named query for repeated children");
            return;
        };
        let Some(table) = self.table_rows(expansion, entities, parent, template) else {
            return;
        };
        let selectors = self.ast.terms(terms).to_vec();
        let Some(rows) = self.row_identity(span, &selectors, bindings, key, table) else {
            return;
        };
        let add = self.add_row(expansion, span, &rows.row, order);
        let add = self.handler_stmt(span, Stmt::Expr(add));
        let open = self.open_rows(
            expansion, entities, parent, query, bindings, add, rows.pairs,
        );
        let task = self.fresh(span);
        let owner = self.node(span, Expr::Name(parent));
        let value = self.call_scene(span, "__engine_rows_next", vec![owner]);
        let next = self.handler_stmt(
            span,
            Stmt::Bind {
                mutable: false,
                name: task,
                ty: None,
                value,
            },
        );
        let stop = self.handler_stmt(span, Stmt::Break);
        let body = self.handler_block(span, vec![stop]);
        let done = self.row_member(task, "done");
        let done = self.handler_stmt(
            span,
            Stmt::If {
                condition: Condition::Value(done),
                body,
                alternative: None,
            },
        );
        let old = self.row_member(task, "row");
        let release = self.call_scene(span, "despawn_tree", vec![old]);
        let release = self.handler_stmt(span, Stmt::Expr(release));
        let skip = self.handler_stmt(span, Stmt::Continue);
        let body = self.handler_block(span, vec![release, skip]);
        let remove = self.row_member(task, "remove");
        let remove = self.handler_stmt(
            span,
            Stmt::If {
                condition: Condition::Value(remove),
                body,
                alternative: None,
            },
        );

        // Replay only changed handles against final published membership.
        // Query aliases are freshly acquired for the duration of this call.
        let mut loop_body = vec![next, done, remove];
        if !rows.pairs {
            let body = self.refresh_row(span, &selectors, &rows.row, task, add);
            let flag = self.row_member(task, "refresh");
            loop_body.push(self.handler_stmt(
                span,
                Stmt::If {
                    condition: Condition::Value(flag),
                    body,
                    alternative: None,
                },
            ));
        }
        let (nodes, ctor) =
            self.construct_row(expansion, scope, parent, template, task, rows, &selectors);
        let spawn = self.node(span, Expr::Bool(false));
        self.spawn_tree(spawn, nodes, ctor);
        let attach = self.call_scene(span, "__engine_rows_attach", vec![spawn]);
        let attach = self.handler_stmt(span, Stmt::Expr(attach));
        loop_body.push(attach);
        let body = self.handler_block(span, loop_body);
        let condition = self.node(span, Expr::Bool(true));
        let realize = self.handler_stmt(span, Stmt::While { condition, body });
        let body = self.handler_block(span, vec![open, realize]);
        let name = self.fresh(span);
        let phase = self.known_name("UiCollections", span);
        let schedule = Schedule {
            phase: Some(phase),
            ..Schedule::default()
        };
        self.ast.declarations.push(Node {
            span,
            kind: Decl::System {
                name,
                schedule,
                body,
            },
        });
    }

    /// Builds the entities of one row, from its source and its target.
    fn construct_row(
        &mut self,
        expansion: &mut Expansion,
        scope: &Scope,
        parent: Name,
        template: &Rc<Scene>,
        task: Name,
        rows: RowQuery,
        selectors: &[QueryTerm],
    ) -> (Vec<Entity>, Constructor) {
        let RowQuery {
            mut row,
            required,
            relations,
            ..
        } = rows;
        let span = row.source.span;
        let mut ctor = Constructor::default();
        let ty = TypeRef {
            span,
            name: self.known_name("entity", span),
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let src = self.fresh(span);
        let dst = self.fresh(span);
        ctor.argument(src, ty, self.row_member(task, "source"));
        ctor.argument(dst, ty, self.row_member(task, "target"));
        let mut bindings = scope.bindings.clone();
        bindings.insert(row.source.symbol, self.node(span, Expr::Name(src)));
        row.names.push((row.source, "source"));
        row.source = src;
        if let Some(v) = row.target {
            bindings.insert(v.symbol, self.node(span, Expr::Name(dst)));
            row.names.push((v, "target"));
            row.target = Some(dst);
        }
        expansion.constructor = Some(ctor);
        expansion.row = Some(row);
        let mut nodes = Vec::new();
        let context = Scope {
            kind: scope.kind,
            parent: Some(parent),
            bindings,
            ..Scope::default()
        };
        self.instantiate(expansion, &mut nodes, template, &context);
        expansion.row = None;
        let ctor = expansion.constructor.take().unwrap();
        for node in &mut nodes {
            let link = self.known_name("UiRowSource", self.ast.engine.unwrap());
            let fields = [src, dst].map(|v| ValueField {
                name: None,
                value: self.node(span, Expr::Name(v)),
            });
            let fields = self.ast.values.store(fields);
            let value = self.node(
                span,
                Expr::Record {
                    ty: Some(link),
                    fields,
                },
            );
            node.entries.push(Entry {
                span,
                key: WorldKey::Component(link),
                value: Some(value),
            });
            if self.joins_itself(expansion, node, &required, &relations, selectors) {
                self.issue(
                    template.span,
                    "recursive membership: this row can populate its own query",
                );
            }
        }
        (nodes, ctor)
    }

    /// Whether an entity of a row matches the query that makes the rows.
    fn joins_itself(
        &self,
        expansion: &Expansion,
        node: &Entity,
        required: &[Symbol],
        relations: &[Symbol],
        selectors: &[QueryTerm],
    ) -> bool {
        let mut entries = node.entries.clone();
        let mut cursor = node.base;
        for _ in 0..expansion.prefabs.len() {
            let Some(base) = cursor.and_then(|b| expansion.prefabs.get(&b.symbol)) else {
                break;
            };
            entries.extend_from_slice(self.ast.entries(base.entries));
            cursor = base.base;
        }
        required.iter().all(|c| entries.iter().any(|e| component(e) == Some(*c)))
                && relations.iter().all(|r| entries.iter().any(|e| matches!(e.key, WorldKey::Pair {relation,..} if relation.symbol==*r)))
                && !selectors.iter().any(|t| t.filter==Filter::Excluded && matches!(t.selector, Selector::Name(c) if entries.iter().any(|e| component(e)==Some(c.symbol))))
    }

    /// Reads one row again, when it still belongs to the query.
    fn refresh_row(
        &mut self,
        span: Span,
        selectors: &[QueryTerm],
        row: &Row,
        task: Name,
        add: StmtId,
    ) -> BlockId {
        let source = self.row_member(task, "source");
        let bind = self.handler_stmt(
            span,
            Stmt::Bind {
                name: row.source,
                mutable: false,
                value: source,
                ty: None,
            },
        );
        let mut refresh = add;
        for term in selectors.iter().rev() {
            let Selector::Name(component) = term.selector else {
                continue;
            };
            if self.is(component, "entity") || term.filter == Filter::Optional {
                continue;
            }
            let binding = row
                .data
                .iter()
                .find(|(_, ty)| ty.symbol == component.symbol)
                .map(|&(v, _)| v)
                .unwrap_or_else(|| self.fresh(span));
            let base = self.node(span, Expr::Name(row.source));
            let value = self.node(
                span,
                Expr::Access {
                    base,
                    key: WorldKey::Component(component),
                },
            );
            let condition = Condition::Let {
                binding,
                borrow: None,
                value,
            };
            let body = self.handler_block(span, vec![refresh]);
            let (body, alternative) = if term.filter == Filter::Excluded {
                (self.handler_block(span, vec![]), Some(Else::Block(body)))
            } else {
                (body, None)
            };
            refresh = self.handler_stmt(
                span,
                Stmt::If {
                    condition,
                    body,
                    alternative,
                },
            );
        }
        let skip = self.handler_stmt(span, Stmt::Continue);
        self.handler_block(span, vec![bind, refresh, skip])
    }

    /// Goes through the whole query when the group asks for it.
    fn open_rows(
        &mut self,
        expansion: &mut Expansion,
        entities: &[Entity],
        parent: Name,
        query: Name,
        bindings: &[Name],
        add: StmtId,
        pairs: bool,
    ) -> StmtId {
        let span = query.span;
        let body = self.handler_block(span, vec![add]);
        let terms = self.ast.terms.store(
            bindings
                .iter()
                .map(|&v| QueryTerm {
                    span: v.span,
                    binding: None,
                    borrow: None,
                    filter: Filter::Required,
                    selector: Selector::Name(v),
                })
                .collect::<Vec<_>>(),
        );
        let scan = self.handler_stmt(
            span,
            Stmt::For {
                terms,
                query: Some(query),
                source: None,
                filter: None,
                body,
            },
        );
        let body = self.handler_block(span, vec![scan]);
        let owner = self.node(span, Expr::Name(parent));
        let group = self.node(span, Expr::Number(Number::Generated(expansion.groups)));
        expansion.groups += 1;
        let pair_flag = self.node(span, Expr::Bool(pairs));
        let before = entities
            .iter()
            .rev()
            .take_while(|e| e.name.symbol != parent.symbol)
            .filter(|e| {
                e.entries.iter().any(|entry| {
                    matches!(entry.key, WorldKey::Pair {relation, target}
                if self.is(relation, "ChildOf") && matches!(self.ast.expression(target).kind,
                    Expr::Name(p) if p.symbol == parent.symbol))
                })
            })
            .count();
        let before = self.node(span, Expr::Number(Number::Generated(before as u32)));
        let cond = self.call_scene(
            span,
            "__engine_rows_open",
            vec![owner, group, pair_flag, before],
        );
        self.handler_stmt(
            span,
            Stmt::If {
                condition: Condition::Value(cond),
                body,
                alternative: None,
            },
        )
    }

    /// The call that gives one row to the group, with the value that orders it.
    fn add_row(
        &mut self,
        expansion: &Expansion,
        span: Span,
        row: &Row,
        order: Option<ExprId>,
    ) -> ExprId {
        let mut text = None;
        let mut number = self.node(span, Expr::Number(Number::Generated(0)));
        if let Some(value) = order {
            let numeric = if let Expr::Member { base, field } = self.ast.expression(value).kind
                && let Expr::Name(binding) = self.ast.expression(base).kind
                && let Some((_, c)) = row.data.iter().find(|(b, _)| b.symbol == binding.symbol)
                && let Some(fields) = expansion.records.get(&c.symbol)
                && let Some(f) = self
                    .ast
                    .fields(*fields)
                    .iter()
                    .find(|f| f.name.symbol == field.symbol)
            {
                !self.is(f.ty.name, "string")
            } else {
                false
            };
            if numeric {
                let ty = self.known_name("f64", span);
                number = self.node(span, Expr::Cast { value, ty });
            } else {
                text = Some(value);
            }
        }
        let source = self.node(span, Expr::Name(row.source));
        let target = self.node(span, Expr::Name(row.target.unwrap_or(row.source)));
        if let Some(text) = text {
            let text = self.node(
                span,
                Expr::Unary {
                    op: Unary::Borrow,
                    arg: text,
                },
            );
            self.call_scene(span, "__engine_rows_add", vec![source, target, text])
        } else {
            self.call_scene(span, "__engine_rows_number", vec![source, target, number])
        }
    }

    /// What one row of the query is, and the names that the loop binds.
    fn row_identity(
        &mut self,
        span: Span,
        selectors: &[QueryTerm],
        bindings: &[Name],
        key: &[Name],
        table: bool,
    ) -> Option<RowQuery> {
        let pairs = selectors
            .iter()
            .any(|term| !matches!(term.selector, Selector::Name(_)));
        let mut vars = bindings.iter().copied();
        let mut row = Row {
            names: vec![],
            source: bindings[0],
            target: None,
            data: vec![],
        };
        let mut source = false;
        let mut dimensions = 0;
        let mut required = Vec::new();
        let mut relations = Vec::new();
        for term in selectors {
            match term.selector {
                Selector::Name(c) if self.is(c, "entity") => {
                    source = vars.next().is_some();
                }
                Selector::Name(c) => {
                    self.ast.ui_sources.insert(c.symbol);
                    if term.filter == Filter::Required {
                        required.push(c.symbol);
                    }
                    if term.binding.is_some()
                        && let Some(v) = vars.next()
                    {
                        row.data.push((v, c));
                    }
                }
                Selector::Pair { relation, target } => {
                    self.ast.ui_sources.insert(relation.symbol);
                    if term.filter == Filter::Required {
                        relations.push(relation.symbol);
                    }
                    if term.binding.is_some() {
                        vars.next();
                    }
                    if let QueryTarget::Binding(_) = target {
                        row.target = vars.next();
                    }
                    if !matches!(target, QueryTarget::Fixed(_)) && term.filter != Filter::Excluded &&
                        !self.ast.declarations.iter().any(|d| matches!(d.kind, Decl::Relation { name, exclusive:true, .. } if name.symbol==relation.symbol)) {
                        dimensions += 1;
                    }
                }
                Selector::Lookup { .. } | Selector::From(_) => {
                    self.issue(span, "bind the target explicitly in a UI row query");
                    return None;
                }
            }
        }
        if table && dimensions != 0 {
            self.issue(span, "Table requires a unique source entity per row");
            return None;
        }
        if !source
            || dimensions > 1
            || ((dimensions > 0 || !key.is_empty())
                && !matches!(key, [a,b] if a.symbol == row.source.symbol && row.target.is_some_and(|t| t.symbol == b.symbol)))
        {
            self.issue(span, "ambiguous row identity: bind the source entity first and use key (source, target) for each relation target");
            return None;
        }
        Some(RowQuery {
            row,
            pairs,
            required,
            relations,
        })
    }

    /// Whether the parent is a table. None when its rows are not `TableRow`.
    fn table_rows(
        &mut self,
        expansion: &Expansion,
        entities: &[Entity],
        parent: Name,
        template: &Scene,
    ) -> Option<bool> {
        let table = entities
            .iter()
            .rev()
            .find(|e| e.name.symbol == parent.symbol)
            .is_some_and(|e| {
                e.entries.iter().any(|entry| {
                matches!(entry.key, WorldKey::Component(c) if self.is(c, "__UiTablePort"))
            })
            });
        if table {
            let mut cursor = Some(template.base.unwrap_or(template.name));
            let mut row = false;
            for _ in 0..=expansion.prefabs.len() {
                let Some(base) = cursor else { break };
                if self.is(base, "TableRow") {
                    row = true;
                    break;
                }
                cursor = expansion
                    .prefabs
                    .get(&base.symbol)
                    .and_then(|prefab| prefab.base);
            }
            if !row {
                self.issue(template.span, "Table query groups require TableRow roots");
                return None;
            }
        }
        Some(table)
    }
}
