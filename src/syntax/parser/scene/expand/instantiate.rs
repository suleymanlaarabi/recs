//! Places the entities of a scene and of the prefabs it uses.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    // A tag scopes the projection and reaction to the owners of this property.
    pub(super) fn property_system(
        &mut self,
        entries: &mut Vec<Entry>,
        alias: Alias,
        value: ExprId,
        span: Span,
        expansion: &mut Expansion,
        owner: Owner<'_>,
    ) {
        let Some(anchor) = self.ast.engine else {
            self.issue(span, "bind requires use engine or use ui");
            return;
        };
        for key in ["UiLayout", "UiClip"] {
            if let Some(&symbol) = self.symbols.get(key)
                && self.mentions(value, symbol)
            {
                self.diagnostics.push(Diagnostic::new("E209", span,
                    format!("UI binding cycle through {key}: layout outputs are unavailable during UiBindings"))
                    .note(alias.name.span, "this property is resolved before layout"));
            }
        }
        let component = alias.component;
        let field = alias.field.unwrap_or(alias.name);
        if expansion.in_set {
            expansion.varying_set = true;
            return;
        }
        // Instances with the same expression share one tag, projection and
        // reaction. Row values belong to a single owner.
        let private = expansion.row.is_some();
        let context = if private {
            Context::default()
        } else {
            self.binding_context(entries, value, expansion, owner)
        };
        let key = (
            component.symbol,
            alias.field.map(|f| f.symbol),
            value,
            context
                .own
                .iter()
                .map(|name| name.symbol)
                .collect::<Vec<_>>(),
        );
        if !private && let Some(&tag) = self.scenes.shared_bindings.get(&key) {
            entries.push(Entry {
                span,
                key: WorldKey::Component(tag),
                value: None,
            });
            return;
        }
        let theme = self.is(component, "UiTheme");
        let ui = self.ast.ui.is_some() && self.is_ui(component);
        let value = self.ui_shown(alias, value);
        let value = if ui {
            self.ui_value(component, alias.field, value)
        } else {
            value
        };
        let tag = self.fresh(span);
        if !private {
            self.scenes.shared_bindings.insert(key, tag);
        }
        if !private
            && !(ui && context.is_empty())
            && let Some(globals) = self.loop_sources(value, alias, &context, expansion)
        {
            entries.push(Entry {
                span,
                key: WorldKey::Component(tag),
                value: None,
            });
            self.binding_loop(tag, &context, &globals, value, alias, expansion, ui, span);
            return;
        }
        let projection = self.fresh(span);
        let output = self.fresh(span);
        let input = self.fresh(span);
        let name = self.fresh(span);
        self.ast
            .ui_bindings
            .push((tag.symbol, projection.symbol, name.symbol));
        let term = |ty, binding| QueryTerm {
            span,
            binding,
            borrow: None,
            filter: Filter::Required,
            selector: Selector::Name(ty),
        };
        entries.push(Entry {
            span,
            key: WorldKey::Component(tag),
            value: None,
        });
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Tag { name: tag },
        });
        let mut terms = Vec::new();
        let value = if let Some(row) = expansion.row.as_ref() {
            let link = self.fresh(span);
            let source = self.known_name("UiRowSource", span);
            terms.push(term(source, Some(link)));
            self.row_property(row, link, value, alias, span)
        } else if ui && context.is_empty() {
            value
        } else {
            self.context_value(&mut terms, &context, value, alias, expansion, span)
        };
        if let Some(&symbol) = self.symbols.get("self")
            && self.mentions(value, symbol)
        {
            let entity = self.known_name("entity", span);
            terms.insert(0, term(entity, Some(Name { symbol, span })));
        }
        let value = if theme {
            self.call_scene(span, "copy", vec![value])
        } else {
            value
        };
        terms.push(term(tag, None));
        let query = self.ast.terms.store(terms);
        let fields = self.ast.values.store([ValueField {
            name: Some(field),
            value,
        }]);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Projection {
                name: projection,
                query,
                fields,
            },
        });
        let query = self.ast.terms.store([
            term(tag, None),
            term(projection, Some(input)),
            term(component, Some(output)),
        ]);
        let base = self.node(span, Expr::Name(input));
        let sources = self.ast.args.store([base]);
        let condition = self.node(span, Expr::Changed(sources));
        let base = self.node(span, Expr::Name(input));
        let value = self.node(span, Expr::Member { base, field });
        let value = if theme {
            self.call_scene(span, "copy", vec![value])
        } else {
            value
        };
        let base = self.node(span, Expr::Name(output));
        let target = if alias.field.is_some() {
            self.node(span, Expr::Member { base, field })
        } else {
            base
        };
        let stmt = StmtId::from_index(self.ast.statements.len());
        self.ast.statements.push(Node {
            span,
            kind: Stmt::Assign {
                target,
                op: Assign::Set,
                value,
            },
        });
        let body = BlockId::from_index(self.ast.blocks.len());
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store([stmt]),
        });
        let phase = if !ui {
            self.known_name("__engine_bindings", anchor)
        } else if self.is(alias.component, "UiVirtual") {
            self.known_name("UiCollectionInputs", span)
        } else {
            self.known_name("UiBindings", span)
        };
        let schedule = Schedule {
            phase: Some(phase),
            query: Some(query),
            condition: Some(condition),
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

    pub(super) fn instantiate(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        scene: &Scene,
        scope: &Scope,
    ) {
        let span = scene.name.span;
        if expansion.exhausted {
            return;
        }
        if expansion.active.len() >= 48 || expansion.insertions.len() >= 48 {
            self.issue(span, "prefab nesting limit reached");
            return;
        }
        expansion.count += 1;
        if expansion.compact_entities + expansion.count as u64 > u64::from(u32::MAX) {
            self.issue(span, "scene exceeds entity handle capacity");
            expansion.exhausted = true;
            return;
        }
        let anonymous = self.anonymous_base(|name| expansion.prefabs.contains_key(&name), scene);
        let base = if anonymous {
            Some(scene.name)
        } else {
            scene.base
        };
        let name = if scope.parent.is_some()
            || anonymous
            || expansion.constructor.is_some()
            || self.is(scene.name, "_")
        {
            self.fresh(span)
        } else {
            scene.name
        };
        let mut instance = self.instance(expansion, scene, base, scope, name, entities);
        let select = self.ast.ui.is_some()
            && instance
                .children
                .iter()
                .any(|(prefab, _)| self.is(prefab.name, "Select"));
        let shared = expansion.constructor.is_some()
            || !expansion.active.is_empty()
            || !scope.bindings.is_empty()
            || expansion.in_set;
        self.collect_handlers(
            expansion,
            scene,
            name,
            shared.then_some(&scope.bindings),
            &mut instance.entries,
        );
        let mut kind = ParentKind::Other;
        if self.ast.ui.is_some() {
            let mut cursor = base;
            let mut root = false;
            for _ in 0..=expansion.prefabs.len() {
                let Some(b) = cursor else { break };
                if self.is(b, "Window") || self.is(b, "Camera3d") {
                    kind = ParentKind::Window;
                    break;
                }
                if self.is(b, "Button") || self.is(b, "Checkbox") {
                    kind = ParentKind::Container;
                    break;
                }
                if self.is(b, "Text") || self.is(b, "Image") || self.is(b, "Icon") {
                    kind = ParentKind::Leaf;
                    break;
                }
                if self.is(b, "Root") {
                    root = true;
                }
                if self.is(b, "Node") {
                    kind = ParentKind::Container;
                    break;
                }
                cursor = expansion.prefabs.get(&b.symbol).and_then(|p| p.base);
            }
            if scope.kind == ParentKind::Leaf {
                self.issue(span, "Text, Image and Icon cannot contain children");
            }
            if matches!(kind, ParentKind::Container | ParentKind::Leaf) {
                if span.file == self.file {
                    let site = self.known_name("__engine_UiSite", self.ast.engine.unwrap());
                    let index = *expansion.sites.entry(span).or_insert_with(|| {
                        let index = self.ast.ui_sites.len() as u32;
                        self.ast.ui_sites.push(span);
                        index
                    });
                    let value = self.node(span, Expr::Number(Number::Generated(index)));
                    let fields = self.ast.values.store([ValueField { name: None, value }]);
                    let value = self.node(
                        span,
                        Expr::Record {
                            ty: Some(site),
                            fields,
                        },
                    );
                    instance.entries.push(Entry {
                        span,
                        key: WorldKey::Component(site),
                        value: Some(value),
                    });
                }
                let explicit_parent = instance.entries.iter().any(
                    |e| matches!(e.key,WorldKey::Pair{relation,..} if self.is(relation,"ChildOf")),
                );
                if root
                    && scope.kind != ParentKind::Window
                    && !(scope.parent.is_none()
                        && (expansion.constructor.is_some() || explicit_parent))
                {
                    self.issue(span, "a UI root covers the view: write it directly in the Window or Camera3d, beside the other roots and never inside one");
                } else if !root
                    && (scope.parent.is_some()
                        || expansion.constructor.is_none() && !explicit_parent)
                    && scope.kind != ParentKind::Container
                    && scope.kind != ParentKind::Leaf
                {
                    self.issue(
                        span,
                        "a UI node needs a UI parent; place a Root under the Window",
                    );
                }
            }
        }
        if let Some(parent) = scope.parent {
            if !anonymous
                && (expansion.row.is_none() || !entities.is_empty())
                && !self.is(scene.name, "_")
                && expansion
                    .paths
                    .insert((parent.symbol, scene.name.symbol), name)
                    .is_some()
            {
                self.issue(span, "duplicate child name in this scope");
            }
            let relation = *expansion
                .parent
                .get_or_insert_with(|| self.known_name("ChildOf", span));
            let target = self.node(span, Expr::Name(parent));
            instance.entries.push(Entry {
                span,
                key: WorldKey::Pair { relation, target },
                value: None,
            });
        }
        let index = entities.len();
        entities.push(Entity {
            name,
            base: instance.base,
            entries: instance.entries,
        });
        let slots = base.and_then(|b| expansion.slot_names.get(&b.symbol));
        let slotted = slots.is_some();
        let groups_before = expansion.groups;
        if let Some(slots) = slots {
            let mut inserts = HashMap::default();
            for slot in slots.values() {
                inserts.insert(slot.span, Vec::new());
            }
            for item in &scene.children {
                if let Item::Entity(group) = item
                    && group.base.is_none()
                {
                    if let Some(slot) = slots.get(&group.name.symbol) {
                        if self.anonymous_base(|name| expansion.prefabs.contains_key(&name), group)
                            || !group.args.is_empty()
                            || !group.handlers.is_empty()
                            || !self.ast.entries(group.entries).is_empty()
                        {
                            self.issue(group.span, "ambiguous slot group or misplaced properties");
                        } else {
                            inserts
                                .get_mut(&slot.span)
                                .unwrap()
                                .extend_from_slice(&group.children);
                        }
                        continue;
                    }
                    if !self.anonymous_base(|name| expansion.prefabs.contains_key(&name), group) && !self.is(group.name, "_") {
                        self.issue(group.span, "unknown named slot group");
                        continue;
                    }
                }
                if let Some(slot) = slots.values().find(|s| self.is(**s, "children")) {
                    inserts.get_mut(&slot.span).unwrap().push(item.clone());
                } else {
                    let span = match item {
                        Item::Entity(child) => child.span,
                        _ => scene.span,
                    };
                    self.issue(span, "unplaced child: prefab has no children slot");
                }
            }
            expansion.insertions.push(Insertions {
                items: inserts,
                bindings: scope.bindings.clone(),
                caller: scope.caller,
                depth: expansion.active.len(),
            });
        }
        let mut panel_actions = None;
        for (prefab, bindings) in instance.children {
            // A partial parse samples each template; slots carry caller items.
            if self.partial && !slotted && !expansion.sampled.insert(prefab.name.symbol) {
                continue;
            }
            if expansion.active.contains(&prefab.name.symbol) {
                self.issue(span, "recursive prefab children");
                continue;
            }
            expansion.active.push(prefab.name.symbol);
            let children = Scope {
                kind,
                parent: Some(name),
                caller: false,
                bindings,
                defaults: Vec::new(),
            };
            if self.ast.ui.is_some()
                && self.is(prefab.name, "Panel")
                && let [content @ Item::Slot(content_slot), Item::Entity(row)] =
                    prefab.children.as_slice()
                && let [Item::Slot(actions_slot)] = row.children.as_slice()
            {
                if expansion
                    .insertions
                    .last()
                    .is_some_and(|frame| frame.items.contains_key(&content_slot.span))
                {
                    self.items(
                        expansion,
                        entities,
                        std::slice::from_ref(content),
                        &children,
                    );
                }
                if expansion.insertions.last().is_some_and(|frame| {
                    frame
                        .items
                        .get(&actions_slot.span)
                        .is_some_and(|items| !items.is_empty())
                }) {
                    panel_actions = Some((prefab.clone(), children));
                }
            } else {
                self.items(expansion, entities, &prefab.children, &children);
            }
            expansion.active.pop();
        }
        if let Some((panel, children)) = panel_actions {
            expansion.active.push(panel.name.symbol);
            self.items(expansion, entities, &panel.children[1..], &children);
            expansion.active.pop();
        }
        if slotted {
            expansion.insertions.pop();
        } else if !scene.children.is_empty() {
            let children = Scope {
                kind,
                parent: Some(name),
                caller: scope.caller,
                bindings: scope.bindings.clone(),
                defaults: Vec::new(),
            };
            self.items(expansion, entities, &scene.children, &children);
        }
        if select {
            self.check_select_keys(expansion, name, &entities[index + 1..]);
        }
        if self.ast.ui.is_some()
            && entities[index]
                .entries
                .iter()
                .any(|e| matches!(e.key, WorldKey::Component(c) if self.is(c, "UiScroll")))
        {
            let count = entities[index + 1..]
                .iter()
                .filter(|e| {
                    e.entries.iter().any(|entry| {
                        matches!(entry.key, WorldKey::Pair { relation, target }
                    if self.is(relation, "ChildOf") && matches!(self.ast.expression(target).kind,
                    Expr::Name(p) if p.symbol == name.symbol))
                    })
                })
                .count();
            let virtual_list = entities[index]
                .entries
                .iter()
                .any(|e| matches!(e.key, WorldKey::Component(c) if self.is(c, "UiVirtual")));
            if virtual_list {
                self.check_virtual(scene, &entities[index].entries);
                if count != 0
                    || !matches!(
                        scene.children.as_slice(),
                        [Item::Repeat(
                            _,
                            Iteration::Query { .. } | Iteration::Array(_),
                            _
                        )]
                    )
                {
                    self.issue(span, "VirtualList requires exactly one query group");
                }
            } else if entities[index].entries.iter().any(
                |entry| matches!(entry.key, WorldKey::Component(c) if self.is(c, "__UiTablePort")),
            ) {
                if count != 0 || expansion.groups != groups_before + 1 {
                    self.issue(span, "Table requires one query group of TableRow children");
                }
            } else if count != 1 {
                self.issue(span, "Scroll requires exactly one content child");
            }
        }
        if self.ast.engine.is_some() && base.is_some_and(|b| self.is(b, "Window")) {
            let cameras: Vec<_> = entities[index + 1..].iter().filter(|e| {
                e.entries.iter().any(|entry| matches!(entry.key, WorldKey::Component(c) if self.is(c, "Camera3d")))
                && e.entries.iter().any(|entry| matches!(entry.key, WorldKey::Pair { relation, target } if self.is(relation, "ChildOf") && matches!(self.ast.expression(target).kind, Expr::Name(p) if p.symbol == name.symbol)))
            }).map(|e| e.name).collect();
            for camera in cameras {
                let relation = self.known_name("View", span);
                let target = self.node(span, Expr::Name(camera));
                entities[index].entries.push(Entry {
                    span,
                    key: WorldKey::Pair { relation, target },
                    value: None,
                });
            }
        }
    }

    pub(super) fn uses_self(
        &self,
        expansion: &mut Expansion,
        prefab: &Scene,
        symbol: Symbol,
    ) -> bool {
        if let Some(&known) = expansion.uses_self.get(&prefab.name.symbol) {
            return known;
        }
        let mut pending: Vec<&Item> = prefab.children.iter().collect();
        let mut exprs = Vec::new();
        while let Some(item) = pending.pop() {
            match item {
                Item::Slot(_) => {}
                Item::Entity(scene) => {
                    exprs.extend(scene.args.iter().map(|arg| arg.value));
                    for entry in self.ast.entries(scene.entries) {
                        if let WorldKey::Pair { target, .. } = entry.key {
                            exprs.push(target);
                        }
                        exprs.extend(entry.value);
                    }
                    pending.extend(&scene.children);
                }
                Item::With(entries, items) => {
                    exprs.extend(entries.iter().filter_map(|entry| entry.value));
                    pending.extend(items);
                }
                Item::Repeat(_, _, items) => pending.extend(items),
                Item::If(condition, then, otherwise) => {
                    exprs.push(*condition);
                    pending.extend(then);
                    pending.extend(otherwise);
                }
            }
        }
        let found = exprs.into_iter().any(|expr| self.mentions(expr, symbol));
        expansion.uses_self.insert(prefab.name.symbol, found);
        found
    }

    /// Whether an expression names `symbol`.
    pub(super) fn mentions(&self, expr: ExprId, symbol: Symbol) -> bool {
        self.names(expr, |name| name == symbol)
    }

    pub(in super::super) fn mentions_any(&self, expr: ExprId, bindings: &Bindings) -> bool {
        self.names(expr, |name| bindings.contains_key(&name))
    }

    /// Whether an expression names a matching symbol. An array index that
    /// shadows one also counts.
    pub(super) fn names(&self, expr: ExprId, matches: impl Fn(Symbol) -> bool) -> bool {
        // Most values are a single name or number.
        match self.ast.expression(expr).kind {
            Expr::Name(name) => return matches(name.symbol),
            Expr::Number(_) | Expr::Bool(_) => return false,
            _ => {}
        }
        self.ast
            .any_name(vec![expr], |name, _| matches(name.symbol))
    }
}
