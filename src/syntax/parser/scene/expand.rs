use super::values::Bindings;
use super::*;

#[derive(Default)]
struct Expansion {
    prefabs: HashMap<Symbol, Rc<Scene>>,
    paths: HashMap<(Symbol, Symbol), Name>,
    parent: Option<Name>,
    active: Vec<Symbol>,
    count: usize,
    iterations: usize,
    records: HashMap<Symbol, List<Field>>,
    constructor: Option<Constructor>,
}

#[derive(Default)]
struct Constructor {
    params: Vec<Field>,
    args: Vec<ExprId>,
    statements: Vec<StmtId>,
}

impl Constructor {
    fn argument(&mut self, name: Name, ty: TypeRef, value: ExprId) {
        self.params.push(Field {
            name,
            ty,
            default: None,
        });
        self.args.push(value);
    }
}

#[derive(Default)]
struct Instance {
    entries: Vec<Entry>,
    children: Vec<(Rc<Scene>, Bindings)>,
    aliases: Vec<Alias>,
    base: Option<Name>,
}

#[derive(Default)]
struct Scope {
    parent: Option<Name>,
    caller: bool,
    defaults: Vec<Entry>,
    bindings: Bindings,
}

struct Entity {
    name: Name,
    base: Option<Name>,
    entries: Vec<Entry>,
}

fn component(entry: &Entry) -> Option<Symbol> {
    match entry.key {
        WorldKey::Component(name) => Some(name.symbol),
        _ => None,
    }
}

impl<T: TokenStream> Parser<'_, T> {
    pub(in crate::syntax::parser) fn expand_scenes(&mut self) {
        let scenes = std::mem::take(&mut self.scenes);
        if !self.diagnostics.is_empty() {
            return;
        }
        if self.ast.engine.is_none()
            && scenes.paths.is_empty()
            && scenes.groups.is_empty()
            && scenes.roots.iter().all(|(_, s)| {
                s.children.is_empty()
                    && s.aliases.is_empty()
                    && s.args.is_empty()
                    && self.ast.fields(s.params).is_empty()
                    && !self.is(s.name, "_")
            })
            && scenes
                .spawns
                .iter()
                .all(|(_, s)| s.children.is_empty() && s.args.is_empty())
            && !scenes
                .roots
                .iter()
                .any(|(i, _)| matches!(self.ast.declarations[*i].kind, Decl::Prefab { .. }))
        {
            return;
        }
        let mut expansion = Expansion::default();
        for (_, node) in self.ast.declarations() {
            if let Decl::Struct { name, fields } = node.kind {
                expansion.records.insert(name.symbol, fields);
            }
        }
        for (index, scene) in &scenes.roots {
            if matches!(self.ast.declarations[*index].kind, Decl::Prefab { .. }) {
                expansion.prefabs.insert(scene.name.symbol, scene.clone());
            }
        }
        let original = self.ast.declarations.len();
        for (index, scene) in scenes.roots {
            if matches!(self.ast.declarations[index].kind, Decl::Prefab { .. }) {
                self.prepare_prefab(&expansion, index, &scene);
            } else {
                let mut entities = Vec::new();
                self.instantiate(&mut expansion, &mut entities, &scene, &Scope::default());
                self.install(entities, Some(index));
            }
        }
        let mut grouped = Vec::new();
        self.items(
            &mut expansion,
            &mut grouped,
            &scenes.groups,
            &Scope::default(),
        );
        self.install(grouped, None);
        for (id, scene) in scenes.spawns {
            let mut entities = Vec::new();
            expansion.constructor = Some(Constructor::default());
            let caller = Scope {
                caller: true,
                ..Scope::default()
            };
            self.instantiate(&mut expansion, &mut entities, &scene, &caller);
            self.spawn_tree(id, entities, expansion.constructor.take().unwrap());
        }
        if self.ast.engine.is_some() && self.symbols.contains_key("__engine_parent") {
            expansion
                .parent
                .get_or_insert_with(|| self.known_name("ChildOf", self.ast.engine.unwrap()));
        }
        if let Some(relation) = expansion.parent {
            let existing = self.ast.declarations.iter().find(
                |d| matches!(d.kind, Decl::Relation { name, .. } if name.symbol == relation.symbol),
            );
            match existing.map(|node| node.kind) {
                None => self.ast.declarations.push(Node {
                    span: relation.span,
                    kind: Decl::Relation {
                        name: relation,
                        fields: List::default(),
                        exclusive: true,
                        acyclic: true,
                    },
                }),
                Some(Decl::Relation {
                    exclusive: true,
                    acyclic: true,
                    ..
                }) => {}
                _ if self.ast.engine.is_some() => self.issue(
                    relation.span,
                    "scene hierarchies require relation ChildOf() exclusive acyclic",
                ),
                _ => {}
            }
        }
        self.resolve_paths(&expansion, scenes.paths);
        if self.ast.engine.is_some() {
            let extra = self.ast.declarations.len() - original;
            self.ast.declarations[self.ast.engine_start..].rotate_right(extra);
            self.ast.engine_start += extra;
        }
    }

    fn install(&mut self, entities: Vec<Entity>, index: Option<usize>) {
        for (offset, entity) in entities.into_iter().enumerate() {
            let name = entity.name;
            let entries = self.ast.entries.store(entity.entries);
            let kind = Decl::Entity {
                name,
                base: entity.base,
                entries,
            };
            if let Some(index) = index
                && offset == 0
            {
                self.ast.declarations[index].kind = kind;
            } else {
                self.ast.declarations.push(Node {
                    span: name.span,
                    kind,
                });
            }
        }
    }

    fn prepare_prefab(&mut self, expansion: &Expansion, index: usize, scene: &Scene) {
        for alias in &scene.aliases {
            let Some(&fields) = expansion.records.get(&alias.component.symbol) else {
                self.issue(alias.component.span, "expose requires a component type");
                continue;
            };
            if let Some(field) = alias.field
                && !self
                    .ast
                    .fields(fields)
                    .iter()
                    .any(|f| f.name.symbol == field.symbol)
            {
                self.issue(field.span, "unknown exposed component field");
            }
        }
        let mut aliases = Vec::new();
        let mut current = Some(scene);
        let mut seen = std::collections::HashSet::new();
        while let Some(prefab) = current {
            if !seen.insert(prefab.name.symbol) {
                return;
            }
            for &alias in &prefab.aliases {
                if aliases
                    .iter()
                    .any(|a: &Alias| a.name.symbol == alias.name.symbol)
                {
                    self.issue(alias.name.span, "duplicate exposed property");
                }
                aliases.push(alias);
            }
            current = prefab
                .base
                .and_then(|base| expansion.prefabs.get(&base.symbol).map(Rc::as_ref));
        }
        let entries = if self.ast.fields(scene.params).is_empty() && scene.args.is_empty() {
            if aliases.is_empty() {
                return;
            }
            let entries = self.properties(self.ast.entries(scene.entries).to_vec(), &aliases);
            self.ast.entries.store(entries)
        } else {
            List::default()
        };
        self.ast.declarations[index].kind = Decl::Prefab {
            name: scene.name,
            base: scene.base,
            entries,
        };
    }

    fn resolve_paths(&mut self, expansion: &Expansion, paths: Vec<(Name, Vec<Name>)>) {
        if expansion.paths.is_empty() && paths.is_empty() {
            return;
        }
        for i in 0..self.ast.expressions.len() {
            let node = self.ast.expressions[i];
            if let Expr::Member { base, field } = node.kind
                && let Expr::Name(parent) = self.ast.expression(base).kind
                && let Some(child) = expansion.paths.get(&(parent.symbol, field.symbol))
            {
                self.ast.expressions[i].kind = Expr::Name(Name {
                    span: node.span,
                    ..*child
                });
            }
        }
        let mut resolved_paths = HashMap::new();
        for (placeholder, path) in paths {
            let resolved = path[1..].iter().try_fold(path[0], |name, part| {
                expansion.paths.get(&(name.symbol, part.symbol)).copied()
            });
            let Some(name) = resolved else {
                self.issue(placeholder.span, "unknown child path");
                continue;
            };
            resolved_paths.insert(placeholder.symbol, name.symbol);
        }
        for term in self.ast.terms.iter_mut() {
            if let Selector::Pair { target, .. } = &mut term.selector
                && let Some(symbol) = resolved_paths.get(&target.symbol)
            {
                target.symbol = *symbol;
            }
        }
    }

    fn engine_base(&mut self, base: Name, instance: &mut Instance) {
        if self.ast.engine.is_none() {
            return;
        }
        let properties: &[&'static str] = if self.is(base, "Window") {
            &[
                "title",
                "size",
                "width",
                "height",
                "clear",
                "close_on_request",
            ]
        } else if self.is(base, "Camera3d") {
            &["fov_y_degrees", "near", "far"]
        } else if self.is(base, "DirectionalLight") {
            &["color", "intensity", "priority"]
        } else {
            return;
        };
        for key in properties {
            let name = self.known_name(key, base.span);
            instance.aliases.push(Alias {
                name,
                component: base,
                field: Some(name),
            });
        }
        instance.base = None;
        if !self.is(base, "Window") {
            let component = self.known_name("Transform3d", base.span);
            for key in ["position", "rotation", "scale", "look_at"] {
                let name = self.known_name(key, base.span);
                instance.aliases.push(Alias {
                    name,
                    component,
                    field: Some(name),
                });
            }
            instance.base = Some(self.known_name("Spatial", base.span));
        }
        instance.entries.push(Entry {
            span: base.span,
            key: WorldKey::Component(base),
            value: None,
        });
    }

    fn bind_params(
        &mut self,
        scene: &Scene,
        prefab: &Scene,
        outer: &Bindings,
        caller: bool,
        constructor: &mut Option<Constructor>,
    ) -> Bindings {
        let mut bindings = Bindings::new();
        let params = self.ast.fields(prefab.params).to_vec();
        for arg in &scene.args {
            let key = arg.name.unwrap();
            if !params.iter().any(|field| field.name.symbol == key.symbol) {
                self.issue(key.span, "unknown prefab parameter");
            }
        }
        for param in params {
            let mut args = scene
                .args
                .iter()
                .filter(|v| v.name.unwrap().symbol == param.name.symbol);
            let explicit = args.next();
            let value = if let Some(arg) = explicit {
                if let Some(extra) = args.next() {
                    self.issue(extra.name.unwrap().span, "duplicate prefab argument");
                }
                self.substitute(arg.value, outer)
            } else if let Some(default) = param.default {
                self.substitute(default, &bindings)
            } else {
                self.issue(scene.name.span, "missing required prefab argument");
                continue;
            };
            let span = self.ast.expression(value).span;
            let name = self.fresh(span);
            if let Some(constructor) = constructor {
                if caller && explicit.is_some() {
                    constructor.argument(name, param.ty, value);
                } else {
                    let stmt = Stmt::Bind {
                        mutable: false,
                        name,
                        ty: Some(param.ty),
                        value,
                    };
                    constructor
                        .statements
                        .push(self.statement_node(span.start, stmt));
                }
            } else {
                self.ast.declarations.push(Node {
                    span,
                    kind: Decl::Global {
                        mutable: false,
                        name,
                        ty: Some(param.ty),
                        value,
                    },
                });
            }
            let value = self.node(span, Expr::Name(name));
            if bindings.insert(param.name.symbol, value).is_some() {
                self.issue(param.name.span, "duplicate prefab parameter");
            }
        }
        bindings
    }

    fn instance(
        &mut self,
        expansion: &mut Expansion,
        scene: &Scene,
        base: Option<Name>,
        scope: &Scope,
    ) -> Instance {
        let mut instance = Instance {
            base,
            ..Instance::default()
        };
        let mut chain = Vec::new();
        let mut source = scene;
        let mut bindings = scope.bindings.clone();
        let mut current = base;
        while let Some(name) = current {
            let Some(prefab) = expansion.prefabs.get(&name.symbol) else {
                if chain.is_empty() {
                    self.engine_base(name, &mut instance);
                }
                break;
            };
            if chain
                .iter()
                .any(|(s, _): &(Rc<Scene>, Bindings)| s.name.symbol == name.symbol)
            {
                break;
            }
            bindings = self.bind_params(
                source,
                prefab,
                &bindings,
                scope.caller && chain.is_empty(),
                &mut expansion.constructor,
            );
            chain.push((prefab.clone(), bindings.clone()));
            instance.aliases.extend_from_slice(&prefab.aliases);
            current = prefab.base;
            source = prefab;
        }
        if chain.is_empty() && !scene.args.is_empty() {
            self.issue(scene.name.span, "arguments require a parameterized prefab");
        }
        let mut inherited = Vec::new();
        for (prefab, bindings) in chain.into_iter().rev() {
            let specialized = !bindings.is_empty() || !prefab.args.is_empty();
            if specialized || !instance.aliases.is_empty() {
                let mut entries = self.bound_entries(prefab.entries, &bindings, &instance.aliases);
                self.inherit_fields(expansion, &inherited, &mut entries);
                if specialized {
                    Self::overlay(&mut instance.entries, entries.clone());
                }
                Self::overlay(&mut inherited, entries);
            }
            if !prefab.children.is_empty() {
                instance.children.push((prefab, bindings));
            }
        }
        let defaults = self.properties(scope.defaults.clone(), &instance.aliases);
        Self::overlay(&mut inherited, defaults.clone());
        Self::overlay(&mut instance.entries, defaults);
        let mut entries = self.bound_entries(scene.entries, &scope.bindings, &instance.aliases);
        self.inherit_fields(expansion, &inherited, &mut entries);
        if scope.caller
            && let Some(constructor) = expansion.constructor.as_mut()
            && (scope.parent.is_some()
                || !instance.children.is_empty()
                || !scene.children.is_empty()
                || !constructor.params.is_empty()
                || !constructor.statements.is_empty())
        {
            for entry in &mut entries {
                let component = match &mut entry.key {
                    WorldKey::Component(name) => *name,
                    WorldKey::Pair { relation, target } => {
                        let entity = self.known_name("entity", entry.span);
                        *target = self.capture(constructor, entity, *target);
                        *relation
                    }
                };
                if let Some(value) = entry.value {
                    entry.value = Some(self.capture(constructor, component, value));
                }
            }
        }
        Self::overlay(&mut instance.entries, entries);
        instance
    }

    // Exposed fields patch the inherited record. A full component initializer
    // retains the language's normal replacement semantics.
    fn inherit_fields(
        &mut self,
        expansion: &Expansion,
        inherited: &[Entry],
        entries: &mut [Entry],
    ) {
        for entry in entries {
            let WorldKey::Component(key) = entry.key else {
                continue;
            };
            let Some(value) = entry.value else { continue };
            let Node {
                span,
                kind:
                    Expr::Record {
                        fields,
                        ty: Some(owner),
                    },
            } = *self.ast.expression(value)
            else {
                continue;
            };
            if owner.symbol != key.symbol
                || self
                    .ast
                    .values(fields)
                    .iter()
                    .any(|field| field.name.is_none())
            {
                continue;
            }
            let Some(previous) = inherited
                .iter()
                .find(|e| component(e) == Some(key.symbol))
                .and_then(|e| e.value)
            else {
                continue;
            };
            let Expr::Record {
                fields: original, ..
            } = self.ast.expression(previous).kind
            else {
                continue;
            };
            let Some(&definition) = expansion.records.get(&key.symbol) else {
                continue;
            };
            let mut merged = self.ast.values(fields).to_vec();
            for (index, field) in self.ast.values(original).iter().enumerate() {
                let Some(name) = field.name.or_else(|| {
                    self.ast
                        .fields(definition)
                        .get(index)
                        .map(|field| field.name)
                }) else {
                    continue;
                };
                if !merged
                    .iter()
                    .any(|v| v.name.is_some_and(|n| n.symbol == name.symbol))
                {
                    merged.push(ValueField {
                        name: Some(name),
                        value: field.value,
                    });
                }
            }
            let fields = self.ast.values.store(merged);
            entry.value = Some(self.node(
                span,
                Expr::Record {
                    ty: Some(owner),
                    fields,
                },
            ));
        }
    }

    fn capture(&mut self, constructor: &mut Constructor, ty: Name, value: ExprId) -> ExprId {
        let span = self.ast.expression(value).span;
        let name = self.fresh(span);
        constructor.argument(
            name,
            TypeRef {
                span,
                name: ty,
                mode: PassMode::Value,
            },
            value,
        );
        self.node(span, Expr::Name(name))
    }

    fn overlay(entries: &mut Vec<Entry>, overrides: Vec<Entry>) {
        entries.retain(|entry| {
            component(entry).is_none()
                || !overrides
                    .iter()
                    .any(|over| component(over) == component(entry))
        });
        entries.extend(overrides);
    }

    fn bound_entries(
        &mut self,
        entries: List<Entry>,
        bindings: &Bindings,
        aliases: &[Alias],
    ) -> Vec<Entry> {
        let mut entries = self.ast.entries(entries).to_vec();
        for entry in &mut entries {
            if let WorldKey::Pair { target, .. } = &mut entry.key {
                *target = self.substitute(*target, bindings);
            }
            entry.value = entry.value.map(|v| self.substitute(v, bindings));
        }
        self.properties(entries, aliases)
    }

    fn instantiate(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        scene: &Scene,
        scope: &Scope,
    ) {
        let span = scene.name.span;
        if expansion.active.len() >= 48 || expansion.count >= 100_000 {
            self.issue(span, "scene expansion limit reached");
            return;
        }
        expansion.count += 1;
        let engine_kind = self.ast.engine.is_some()
            && ["Window", "Camera3d", "DirectionalLight"]
                .iter()
                .any(|key| self.is(scene.name, key));
        let anonymous = scene.base.is_none()
            && (expansion.prefabs.contains_key(&scene.name.symbol) || engine_kind);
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
        let mut instance = self.instance(expansion, scene, base, scope);
        if let Some(parent) = scope.parent {
            if !anonymous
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
        for (prefab, bindings) in instance.children {
            if expansion.active.contains(&prefab.name.symbol) {
                self.issue(span, "recursive prefab children");
                return;
            }
            expansion.active.push(prefab.name.symbol);
            let children = Scope {
                parent: Some(name),
                caller: false,
                bindings,
                defaults: Vec::new(),
            };
            self.items(expansion, entities, &prefab.children, &children);
            expansion.active.pop();
        }
        if !scene.children.is_empty() {
            let children = Scope {
                parent: Some(name),
                caller: scope.caller,
                bindings: scope.bindings.clone(),
                defaults: Vec::new(),
            };
            self.items(expansion, entities, &scene.children, &children);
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

    fn items(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        items: &[Item],
        scope: &Scope,
    ) {
        for item in items {
            if self.diagnostics.is_saturated() {
                return;
            }
            match item {
                Item::Entity(scene) => self.instantiate(expansion, entities, scene, scope),
                Item::With(defaults, children) => {
                    let mut entries = scope.defaults.clone();
                    let mut values = defaults.clone();
                    for entry in &mut values {
                        entry.value = entry.value.map(|v| self.substitute(v, &scope.bindings));
                    }
                    Self::overlay(&mut entries, values);
                    self.items(
                        expansion,
                        entities,
                        children,
                        &Scope {
                            parent: scope.parent,
                            caller: scope.caller,
                            defaults: entries,
                            bindings: scope.bindings.clone(),
                        },
                    );
                }
                Item::Repeat(var, values, children) => {
                    let mut inner = Scope {
                        parent: scope.parent,
                        caller: scope.caller,
                        defaults: scope.defaults.clone(),
                        bindings: scope.bindings.clone(),
                    };
                    for &value in values {
                        expansion.iterations += 1;
                        if expansion.iterations > 100_000 {
                            self.issue(var.span, "static iteration budget exceeded");
                            return;
                        }
                        if self.diagnostics.is_saturated() {
                            return;
                        }
                        inner
                            .bindings
                            .insert(var.symbol, self.substitute(value, &scope.bindings));
                        self.items(expansion, entities, children, &inner);
                    }
                }
            }
        }
    }

    fn spawn_tree(&mut self, id: ExprId, entities: Vec<Entity>, constructor: Constructor) {
        let span = self.ast.expression(id).span;
        let Some(root) = entities.first() else { return };
        let root_name = root.name;
        if entities.len() == 1 && constructor.params.is_empty() && constructor.statements.is_empty()
        {
            let entries = self.ast.entries.store(root.entries.iter().copied());
            self.ast.expressions[id.index()].kind = Expr::Spawn {
                prefab: root.base,
                entries,
            };
            return;
        }
        let function = self.fresh(span);
        let ty = TypeRef {
            span,
            name: self.known_name("entity", span),
            mode: PassMode::Value,
        };
        let params = self.ast.fields.store(constructor.params);
        let mut statements = constructor.statements;
        let mut views = Vec::new();
        for mut child in entities {
            child.entries.retain(|entry| {
                if let WorldKey::Pair { relation, target } = entry.key
                    && self.is(relation, "View")
                    && entry.value.is_none()
                    && matches!(self.ast.expression(target).kind, Expr::Name(_))
                {
                    views.push((child.name, relation, target));
                    return false;
                }
                true
            });
            let entries = self.ast.entries.store(child.entries);
            let value = self.node(
                span,
                Expr::Spawn {
                    prefab: child.base,
                    entries,
                },
            );
            let stmt = Stmt::Bind {
                mutable: false,
                name: child.name,
                ty: None,
                value,
            };
            statements.push(self.statement_node(span.start, stmt));
        }
        for (window, relation, target) in views {
            let base = self.node(span, Expr::Name(window));
            let field = self.known_name("add", span);
            let callee = self.node(span, Expr::Member { base, field });
            let pair = self.node(span, Expr::Pair { relation, target });
            let args = self.ast.args.store([pair]);
            let call = self.node(span, Expr::Call { callee, args });
            statements.push(self.statement_node(span.start, Stmt::Expr(call)));
        }
        let result = self.node(span, Expr::Name(root_name));
        statements.push(self.statement_node(span.start, Stmt::Return(Some(result))));
        let body = BlockId::from_index(self.ast.blocks.len());
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store(statements),
        });
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name: function,
                params,
                result: Some(ty),
                body,
            },
        });
        let callee = self.node(span, Expr::Name(function));
        let args = self.ast.args.store(constructor.args);
        self.ast.expressions[id.index()].kind = Expr::Call { callee, args };
    }
}
