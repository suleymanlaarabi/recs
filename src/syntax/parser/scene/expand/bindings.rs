//! Bindings of component fields, and the components they read around them.
//!
//! `bind Shop.open` reads the `Shop` of the entity itself or of the nearest
//! enclosing entity that declares one. Expansion knows the tree, so the owner
//! keeps a hidden component with that entity and every instance shares one
//! projection.
use super::*;

/// The components a binding names.
#[derive(Default)]
pub(super) struct Context {
    /// Provided by the owner.
    pub(super) own: Vec<Name>,
    /// Provided by an ancestor, with the component that holds its handle.
    outer: Vec<(Name, Name)>,
}

/// A generated loop, to run it after the loops that write what it reads.
pub(in crate::syntax::parser::scene) struct BindingLoop {
    declaration: usize,
    name: Name,
    writes: (Symbol, Option<Symbol>),
    reads: Vec<(Symbol, Option<Symbol>)>,
}

impl Context {
    pub(super) fn is_empty(&self) -> bool {
        self.own.is_empty() && self.outer.is_empty()
    }
}

impl<T: TokenStream> Parser<'_, T> {
    /// Take the bound fields out of the component records of the scenes.
    pub(super) fn separate_bindings(&mut self) {
        if self.scenes.reactive.is_empty() {
            return;
        }
        self.index_sources();
        let mut fields_of = HashMap::default();
        for (_, node) in self.ast.declarations() {
            if let Decl::Struct { name, fields } = node.kind {
                fields_of.insert(name.symbol, fields);
            }
        }
        let entries: Vec<Entry> = self.ast.entries.iter_mut().map(|e| *e).collect();
        for (index, entry) in entries.into_iter().enumerate() {
            let (WorldKey::Component(key), Some(value)) = (entry.key, entry.value) else {
                continue;
            };
            if !self.binds(value) {
                continue;
            }
            let whole = self.scenes.reactive.contains(&value);
            let Some(&definition) = fields_of.get(&key.symbol) else {
                if !whole {
                    self.issue(entry.span, "bind the whole property");
                }
                continue;
            };
            let mut kept = Vec::new();
            let mut bound = Vec::new();
            if whole {
                bound.push((None, value));
            } else if let Expr::Record { fields, .. } = self.ast.expression(value).kind {
                for (position, field) in self.ast.values(fields).to_vec().into_iter().enumerate() {
                    let name = field.name.or_else(|| {
                        self.ast.fields(definition).get(position).map(|f| Name {
                            span: self.ast.expression(field.value).span,
                            ..f.name
                        })
                    });
                    if !self.scenes.reactive.contains(&field.value) {
                        kept.push(ValueField { name, ..field });
                    } else if name.is_none() {
                        self.issue(entry.span, "this component has fewer fields");
                    } else {
                        bound.push((name, field.value));
                    }
                }
            }
            let fields = self.ast.values.store(kept);
            let span = self.ast.expression(value).span;
            let record = self.node(
                span,
                Expr::Record {
                    ty: Some(key),
                    fields,
                },
            );
            self.scenes.bound.insert(record, bound);
            self.ast.entries.iter_mut().nth(index).unwrap().value = Some(record);
        }
    }

    pub(super) fn is_ui(&self, component: Name) -> bool {
        // Declared by the UI library, not by a game that names it alike.
        let span = self.ast.symbols[component.symbol.index()];
        use crate::syntax::engine;
        span.file == engine::file(self.file)
            && (engine::TREE.len()..engine::UI.len()).contains(&(span.start as usize))
    }

    /// Find what provides each component that a value names, and link the
    /// owner to its ancestors.
    pub(super) fn binding_context(
        &mut self,
        entries: &mut Vec<Entry>,
        value: ExprId,
        expansion: &mut Expansion,
        owner: Owner<'_>,
    ) -> Context {
        let mut names: Vec<Name> = Vec::new();
        self.ast.any_expression(vec![value], |kind| {
            if let Expr::Name(name) = *kind
                && expansion.records.contains_key(&name.symbol)
                && !names.iter().any(|n| n.symbol == name.symbol)
            {
                names.push(name);
            }
            false
        });
        let mut context = Context::default();
        for name in names {
            let entries_of = self.ast.entries(owner.scene.entries);
            if self.provides(expansion, entries_of, owner.base, name.symbol)
                || owner
                    .scope
                    .defaults
                    .iter()
                    .any(|e| component(e) == Some(name.symbol))
            {
                context.own.push(name);
                continue;
            }
            let Some(target) = self.provider(expansion, owner, name.symbol) else {
                let text = self.source_text(name);
                self.diagnostics.push(Diagnostic::new(
                    "E209",
                    name.span,
                    format!("neither this entity nor an enclosing one declares `{text}`"),
                ));
                continue;
            };
            let link = self.link(name);
            if !entries.iter().any(|e| component(e) == Some(link.symbol)) {
                let fields = self.ast.values.store([ValueField {
                    name: None,
                    value: target,
                }]);
                let value = self.node(
                    name.span,
                    Expr::Record {
                        ty: Some(link),
                        fields,
                    },
                );
                entries.push(Entry {
                    span: name.span,
                    key: WorldKey::Component(link),
                    value: Some(value),
                });
            }
            context.outer.push((name, link));
        }
        context
    }

    fn source_text(&self, name: Name) -> String {
        self.symbols
            .iter()
            .find(|(_, symbol)| **symbol == name.symbol)
            .map_or_else(String::new, |(text, _)| text.to_string())
    }

    /// Whether these entries or a base prefab declare a component.
    fn provides(
        &self,
        expansion: &Expansion,
        entries: &[Entry],
        mut base: Option<Name>,
        symbol: Symbol,
    ) -> bool {
        if entries.iter().any(|e| component(e) == Some(symbol)) {
            return true;
        }
        for _ in 0..=expansion.prefabs.len() {
            let Some(prefab) = base.and_then(|b| expansion.prefabs.get(&b.symbol)) else {
                return false;
            };
            if self
                .ast
                .entries(prefab.entries)
                .iter()
                .any(|e| component(e) == Some(symbol))
            {
                return true;
            }
            base = prefab.base;
        }
        false
    }

    /// The nearest enclosing entity that declares a component. A `ChildOf`
    /// written on the instance names a parent outside of the expansion.
    fn provider(
        &mut self,
        expansion: &Expansion,
        owner: Owner<'_>,
        symbol: Symbol,
    ) -> Option<ExprId> {
        let relation = self.symbols.get("ChildOf").copied();
        let parent_of = |entries: &[Entry]| {
            entries.iter().find_map(|entry| match entry.key {
                WorldKey::Pair {
                    relation: r,
                    target,
                } if Some(r.symbol) == relation => Some(target),
                _ => None,
            })
        };
        let mut cursor = owner.scope.parent;
        if cursor.is_none()
            && let Some(target) = parent_of(self.ast.entries(owner.scene.entries))
        {
            return Some(self.substitute(target, &owner.scope.bindings));
        }
        let mut last = owner.entities.len();
        while let Some(name) = cursor {
            let index = owner.entities[..last]
                .iter()
                .rposition(|e| e.name.symbol == name.symbol)?;
            let entity = &owner.entities[index];
            if self.provides(expansion, &entity.entries, entity.base, symbol) {
                return Some(self.node(name.span, Expr::Name(name)));
            }
            let target = parent_of(&entity.entries)?;
            match self.ast.expression(target).kind {
                Expr::Name(parent)
                    if owner.entities[..index]
                        .iter()
                        .any(|e| e.name.symbol == parent.symbol) =>
                {
                    cursor = Some(parent)
                }
                _ => return Some(target),
            }
            last = index;
        }
        None
    }

    fn link(&mut self, name: Name) -> Name {
        if let Some(&link) = self.scenes.links.get(&name.symbol) {
            return link;
        }
        let span = name.span;
        let link = self.fresh(span);
        let ty = self.type_name("entity", span);
        let source = self.known_name("source", span);
        let fields = self.ast.fields.store([Field {
            name: source,
            ty,
            default: None,
            constant: false,
        }]);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Struct { name: link, fields },
        });
        self.scenes.links.insert(name.symbol, link);
        link
    }

    fn type_name(&mut self, name: &'static str, span: Span) -> TypeRef {
        TypeRef {
            span,
            name: self.known_name(name, span),
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        }
    }

    /// The type of a bound field or component, and the default of the field.
    fn destination(
        &self,
        alias: Alias,
        expansion: &Expansion,
        span: Span,
    ) -> (TypeRef, Option<ExprId>) {
        let whole = TypeRef {
            span,
            name: alias.component,
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let Some(field) = alias.field else {
            return (whole, None);
        };
        expansion
            .records
            .get(&alias.component.symbol)
            .and_then(|&fields| {
                self.ast
                    .fields(fields)
                    .iter()
                    .find(|f| f.name.symbol == field.symbol)
            })
            .map_or((whole, None), |field| (field.ty, field.default))
    }

    /// The value of a binding whose source is gone.
    fn fallback(&mut self, alias: Alias, default: Option<ExprId>, span: Span) -> ExprId {
        if alias.field.is_some() && default.is_none() {
            self.issue(span, "a bound field needs a default in its struct");
        }
        default.unwrap_or_else(|| {
            self.node(
                span,
                Expr::Record {
                    ty: Some(alias.component),
                    fields: List::default(),
                },
            )
        })
    }

    /// Evaluate a value in a function of its owner. It has the type of the
    /// destination, and reads an ancestor again at each evaluation: one that
    /// is gone gives the default of the field.
    pub(super) fn context_value(
        &mut self,
        terms: &mut Vec<QueryTerm>,
        context: &Context,
        value: ExprId,
        alias: Alias,
        expansion: &Expansion,
        span: Span,
    ) -> ExprId {
        let (result, default) = self.destination(alias, expansion, span);
        let mut params = Vec::new();
        let mut args = Vec::new();
        if let Some(&symbol) = self.symbols.get("self")
            && self.mentions(value, symbol)
        {
            let name = Name { symbol, span };
            params.push(Field {
                name,
                ty: self.type_name("entity", span),
                default: None,
                constant: false,
            });
            args.push(self.node(span, Expr::Name(name)));
        }
        let term = |ty, binding| QueryTerm {
            span,
            binding: Some(binding),
            borrow: None,
            filter: Filter::Required,
            selector: Selector::Name(ty),
        };
        for &name in &context.own {
            let row = self.fresh(span);
            terms.push(term(name, row));
            params.push(Field {
                name,
                ty: TypeRef {
                    span,
                    name,
                    mode: PassMode::Shared,
                    dims: List::default(),
                    buffer: false,
                },
                default: None,
                constant: false,
            });
            let arg = self.name_expr(span, row);
            args.push(self.node(
                span,
                Expr::Unary {
                    op: Unary::Borrow,
                    arg,
                },
            ));
        }
        let mut stmt = self.handler_stmt(span, Stmt::Return(Some(value)));
        for &(name, link) in &context.outer {
            let row = self.fresh(span);
            terms.push(term(link, row));
            let base = self.node(span, Expr::Name(row));
            let field = self.known_name("source", span);
            args.push(self.node(span, Expr::Member { base, field }));
            let source = self.fresh(span);
            params.push(Field {
                name: source,
                ty: self.type_name("entity", span),
                default: None,
                constant: false,
            });
            let base = self.node(span, Expr::Name(source));
            let value = self.node(
                span,
                Expr::Access {
                    base,
                    key: WorldKey::Component(name),
                },
            );
            let body = self.handler_block(span, vec![stmt]);
            stmt = self.handler_stmt(
                span,
                Stmt::If {
                    condition: Condition::Let {
                        binding: name,
                        borrow: Some(PassMode::Shared),
                        value,
                    },
                    body,
                    alternative: None,
                },
            );
        }
        let mut statements = vec![stmt];
        if !context.outer.is_empty() {
            let fallback = self.fallback(alias, default, span);
            statements.push(self.handler_stmt(span, Stmt::Return(Some(fallback))));
        }
        let body = self.handler_block(span, statements);
        let name = self.fresh(span);
        let params = self.ast.fields.store(params);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name,
                constant: false,
                inline: true,
                operator: None,
                params,
                result: Some(result),
                body,
            },
        });
        let callee = self.node(span, Expr::Name(name));
        let args = self.ast.args.store(args);
        self.node(span, Expr::Call { callee, args })
    }

    /// The globals a value reads next to its context, when they and the
    /// context are all it can observe. A loop then knows when to run.
    pub(super) fn loop_sources(
        &self,
        value: ExprId,
        alias: Alias,
        context: &Context,
        expansion: &Expansion,
    ) -> Option<Vec<Name>> {
        if context
            .own
            .iter()
            .any(|name| name.symbol == alias.component.symbol)
        {
            return None;
        }
        let mut names: Vec<(Name, bool)> = Vec::new();
        let opaque = self.ast.any_expression(vec![value], |kind| {
            match *kind {
                Expr::Name(name) => names.push((name, false)),
                Expr::Call { callee, .. } => match self.ast.expression(callee).kind {
                    Expr::Name(name) => names.push((name, true)),
                    _ => return true,
                },
                Expr::Access {
                    key: WorldKey::Component(name),
                    ..
                } if !expansion.records.contains_key(&name.symbol) => names.push((name, false)),
                Expr::Access { .. } | Expr::Pair { .. } => return true,
                _ => {}
            }
            false
        });
        if opaque {
            return None;
        }
        let known = &self.scenes.known;
        let mut globals: Vec<Name> = Vec::new();
        let owner = self.symbols.get("self").copied();
        let calls: Vec<Symbol> = names
            .iter()
            .filter(|(_, call)| *call)
            .map(|(name, _)| name.symbol)
            .collect();
        for (name, _) in names {
            if Some(name.symbol) == owner {
                continue;
            }
            match known.get(&name.symbol) {
                Some(None) => {}
                Some(&Some(global)) if !calls.contains(&name.symbol) => {
                    if !globals.iter().any(|g| g.symbol == global.symbol) {
                        globals.push(name);
                    }
                }
                _ => return None,
            }
        }
        Some(globals)
    }

    /// What a loop can observe of each declaration: `None` for constants, the
    /// name of a global that notifies its changes. Others are missing.
    fn index_sources(&mut self) {
        let mut known: HashMap<Symbol, Option<Name>> = HashMap::default();
        for declaration in &self.ast.declarations {
            match declaration.kind {
                // Only a constant function reads nothing but its arguments.
                Decl::Function { name, constant, .. } => {
                    let pure = known.entry(name.symbol).or_insert(None);
                    if !constant {
                        *pure = Some(name);
                    }
                }
                Decl::Global {
                    name, mutable, ty, ..
                } => {
                    known.insert(
                        name.symbol,
                        (mutable && ty.is_none_or(|ty| !ty.buffer)).then_some(name),
                    );
                    if mutable && ty.is_some_and(|ty| ty.buffer) {
                        known.remove(&name.symbol);
                    }
                }
                Decl::Derive { name, .. } => {
                    known.insert(name.symbol, Some(name));
                }
                Decl::Enum { name, .. } | Decl::Struct { name, .. } => {
                    known.insert(name.symbol, None);
                }
                _ => {}
            }
        }
        self.scenes.known = known;
    }

    fn name_expr(&mut self, span: Span, name: Name) -> ExprId {
        self.node(span, Expr::Name(name))
    }

    fn set(&mut self, span: Span, name: Name, value: ExprId) -> StmtId {
        let target = self.name_expr(span, name);
        self.handler_stmt(
            span,
            Stmt::Assign {
                target,
                op: Assign::Set,
                value,
            },
        )
    }

    fn state(&mut self, span: Span, ty: &'static str, value: ExprId) -> Name {
        let name = self.fresh(span);
        let ty = Some(self.type_name(ty, span));
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Global {
                mutable: true,
                name,
                ty,
                value,
            },
        });
        name
    }

    fn counted(&mut self, span: Span, component: Name) -> Name {
        if let Some(&query) = self.scenes.counted.get(&component.symbol) {
            return query;
        }
        let query = self.fresh(span);
        let terms = self.ast.terms.store([QueryTerm {
            span,
            binding: None,
            borrow: None,
            filter: Filter::Required,
            selector: Selector::Name(component),
        }]);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Query {
                name: query,
                terms,
                locals: RangeDecls::default(),
            },
        });
        self.scenes.counted.insert(component.symbol, query);
        query
    }

    /// One loop over the owners of a binding. It runs when a source changed,
    /// appeared or left, or when an owner is new.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn binding_loop(
        &mut self,
        tag: Name,
        context: &Context,
        globals: &[Name],
        value: ExprId,
        alias: Alias,
        expansion: &Expansion,
        ui: bool,
        span: Span,
    ) {
        let anchor = self.ast.engine.unwrap();
        let name = self.fresh(span);
        self.ast
            .ui_bindings
            .push((tag.symbol, name.symbol, name.symbol));
        // A record, because a tag never counts as changed.
        let mark = self.known_name("source", span);
        let off = self.node(span, Expr::Bool(false));
        let fields = [Field {
            name: mark,
            ty: self.type_name("bool", span),
            default: Some(off),
            constant: false,
        }];
        let fields = self.ast.fields.store(fields);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Struct { name: tag, fields },
        });
        let required = |ty, binding, borrow, filter| QueryTerm {
            span,
            binding,
            borrow,
            filter,
            selector: Selector::Name(ty),
        };
        let on = self.node(span, Expr::Bool(true));
        let phase = if !ui {
            self.known_name("__engine_bindings", anchor)
        } else if self.is(alias.component, "UiVirtual") {
            self.known_name("UiCollectionInputs", span)
        } else {
            self.known_name("UiBindings", span)
        };
        let mut statements = Vec::new();
        let hot = self.fresh(span);
        let start = if globals.is_empty() {
            off
        } else {
            let dirty = self.state(span, "bool", on);
            let sources: Vec<ExprId> = globals.iter().map(|&g| self.name_expr(span, g)).collect();
            let sources = self.ast.args.store(sources);
            let condition = self.node(span, Expr::Changed(sources));
            let raise = self.set(span, dirty, on);
            let body = self.handler_block(span, vec![raise]);
            let order = self.ast.orders.store([Order {
                span,
                direction: Direction::Before,
                target: name,
            }]);
            let watch = self.fresh(span);
            self.ast.declarations.push(Node {
                span,
                kind: Decl::System {
                    name: watch,
                    schedule: Schedule {
                        phase: Some(phase),
                        condition: Some(condition),
                        order,
                        ..Schedule::default()
                    },
                    body,
                },
            });
            self.name_expr(span, dirty)
        };
        statements.push(self.handler_stmt(
            span,
            Stmt::Bind {
                mutable: true,
                name: hot,
                ty: None,
                value: start,
            },
        ));
        if let Expr::Name(dirty) = self.ast.expression(start).kind {
            statements.push(self.set(span, dirty, off));
        }
        for &(component, _) in &context.outer {
            let zero = self.node(span, Expr::Number(Number::Generated(0)));
            let last = self.state(span, "u32", zero);
            let query = self.counted(span, component);
            let base = self.name_expr(span, query);
            let field = self.known_name("count", span);
            let count = self.node(span, Expr::Member { base, field });
            let right = self.name_expr(span, last);
            let moved = self.node(
                span,
                Expr::Binary {
                    op: Binary::NotEqual,
                    left: count,
                    right,
                },
            );
            let raise = self.set(span, hot, on);
            let keep = self.set(span, last, count);
            let body = self.handler_block(span, vec![raise, keep]);
            statements.push(self.handler_stmt(
                span,
                Stmt::If {
                    condition: Condition::Value(moved),
                    body,
                    alternative: None,
                },
            ));
        }
        // Owners are new, or a component they read changed.
        let mut watched = vec![vec![required(tag, None, None, Filter::Changed)]];
        for &(component, _) in &context.outer {
            watched.push(vec![required(component, None, None, Filter::Changed)]);
        }
        for &component in &context.own {
            watched.push(vec![
                required(tag, None, None, Filter::Required),
                required(component, None, None, Filter::Changed),
            ]);
        }
        for terms in watched {
            let raise = self.set(span, hot, on);
            let stop = self.handler_stmt(span, Stmt::Break);
            let body = self.handler_block(span, vec![raise, stop]);
            let terms = self.ast.terms.store(terms);
            statements.push(self.handler_stmt(
                span,
                Stmt::For {
                    terms,
                    query: None,
                    source: None,
                    filter: None,
                    body,
                },
            ));
        }
        let mut terms = vec![required(tag, None, None, Filter::Required)];
        if let Some(&symbol) = self.symbols.get("self")
            && self.mentions(value, symbol)
        {
            let entity = self.known_name("entity", span);
            terms.insert(
                0,
                required(entity, Some(Name { symbol, span }), None, Filter::Required),
            );
        }
        // The value stays in the loop: a call would keep the scan on one
        // thread.
        for &component in &context.own {
            terms.push(required(
                component,
                Some(component),
                Some(PassMode::Shared),
                Filter::Required,
            ));
        }
        let (ty, default) = self.destination(alias, expansion, span);
        let mut body = Vec::new();
        let result = if context.outer.is_empty() {
            value
        } else {
            let result = self.fresh(span);
            let fallback = self.fallback(alias, default, span);
            body.push(self.handler_stmt(
                span,
                Stmt::Bind {
                    mutable: true,
                    name: result,
                    ty: Some(ty),
                    value: fallback,
                },
            ));
            let mut stmt = self.set(span, result, value);
            for &(component, link) in &context.outer {
                let row = self.fresh(span);
                terms.push(required(link, Some(row), None, Filter::Required));
                let base = self.name_expr(span, row);
                let field = self.known_name("source", span);
                let base = self.node(span, Expr::Member { base, field });
                let value = self.node(
                    span,
                    Expr::Access {
                        base,
                        key: WorldKey::Component(component),
                    },
                );
                let inner = self.handler_block(span, vec![stmt]);
                stmt = self.handler_stmt(
                    span,
                    Stmt::If {
                        condition: Condition::Let {
                            binding: component,
                            borrow: Some(PassMode::Shared),
                            value,
                        },
                        body: inner,
                        alternative: None,
                    },
                );
            }
            body.push(stmt);
            self.name_expr(span, result)
        };
        let output = self.fresh(span);
        terms.push(required(
            alias.component,
            Some(output),
            Some(PassMode::Exclusive),
            Filter::Required,
        ));
        let base = self.name_expr(span, output);
        let target = match alias.field {
            Some(field) => self.node(span, Expr::Member { base, field }),
            None => base,
        };
        let write = self.handler_stmt(
            span,
            Stmt::Assign {
                target,
                op: Assign::Set,
                value: result,
            },
        );
        body.push(write);
        let body = self.handler_block(span, body);
        let terms = self.ast.terms.store(terms);
        let rows = self.handler_stmt(
            span,
            Stmt::For {
                terms,
                query: None,
                source: None,
                    filter: None,
                body,
            },
        );
        let body = self.handler_block(span, vec![rows]);
        let condition = Condition::Value(self.name_expr(span, hot));
        statements.push(self.handler_stmt(
            span,
            Stmt::If {
                condition,
                body,
                alternative: None,
            },
        ));
        let body = self.handler_block(span, statements);
        let reads = self.context_reads(value, context);
        self.scenes.loops.push(BindingLoop {
            declaration: self.ast.declarations.len(),
            name,
            writes: (alias.component.symbol, alias.field.map(|f| f.symbol)),
            reads,
        });
        self.ast.declarations.push(Node {
            span,
            kind: Decl::System {
                name,
                schedule: Schedule {
                    phase: Some(phase),
                    ..Schedule::default()
                },
                body,
            },
        });
    }

    fn context_reads(&self, value: ExprId, context: &Context) -> Vec<(Symbol, Option<Symbol>)> {
        let components: Vec<Symbol> = context
            .own
            .iter()
            .chain(context.outer.iter().map(|(name, _)| name))
            .map(|name| name.symbol)
            .collect();
        let mut fields = Vec::new();
        let mut names = Vec::new();
        self.ast.any_expression(vec![value], |kind| {
            match *kind {
                Expr::Member { base, field } => {
                    if let Expr::Name(name) = self.ast.expression(base).kind
                        && components.contains(&name.symbol)
                    {
                        fields.push((name.symbol, Some(field.symbol)));
                    }
                }
                Expr::Name(name) if components.contains(&name.symbol) => names.push(name.symbol),
                _ => {}
            }
            false
        });
        // A component also used whole can expose any field.
        for &component in &components {
            let whole = names.iter().filter(|&&n| n == component).count();
            if whole > fields.iter().filter(|(c, _)| *c == component).count() {
                fields.push((component, None));
            }
        }
        fields
    }

    /// Run each loop after those that write a field it reads. A cycle keeps
    /// one edge out and sees that value the next frame.
    pub(super) fn order_bindings(&mut self) {
        let loops = std::mem::take(&mut self.scenes.loops);
        let mut before: Vec<Vec<usize>> = vec![Vec::new(); loops.len()];
        for reader in 0..loops.len() {
            for writer in 0..loops.len() {
                let (component, field) = loops[writer].writes;
                if reader == writer
                    || !loops[reader].reads.iter().any(|&(c, f)| {
                        c == component && (f.is_none() || field.is_none() || f == field)
                    })
                {
                    continue;
                }
                let mut pending = vec![writer];
                let mut seen = vec![false; loops.len()];
                while let Some(index) = pending.pop() {
                    if !std::mem::replace(&mut seen[index], true) {
                        pending.extend(&before[index]);
                    }
                }
                if !seen[reader] {
                    before[reader].push(writer);
                }
            }
        }
        for (reader, writers) in before.iter().enumerate() {
            let node = self.ast.declarations[loops[reader].declaration];
            if let Decl::System { schedule, .. } = &node.kind {
                let mut schedule = *schedule;
                // Loops of the interface run in a later phase.
                let writers: Vec<Order> = writers
                    .iter()
                    .filter(|&&writer| {
                        matches!(self.ast.declarations[loops[writer].declaration].kind,
                            Decl::System { schedule: other, .. }
                                if other.phase.map(|p| p.symbol) == schedule.phase.map(|p| p.symbol))
                    })
                    .map(|&writer| Order {
                        span: node.span,
                        direction: Direction::After,
                        target: loops[writer].name,
                    })
                    .collect();
                schedule.order = self.ast.orders.store(writers);
                if let Decl::System { schedule: slot, .. } =
                    &mut self.ast.declarations[loops[reader].declaration].kind
                {
                    *slot = schedule;
                }
            }
        }
    }
}
