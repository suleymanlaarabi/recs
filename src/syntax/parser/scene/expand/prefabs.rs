//! Prepares prefabs once: their base, their parameters and the paths they expose.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn prepare_prefab(
        &mut self,
        expansion: &mut Expansion,
        index: usize,
        scene: &Scene,
    ) {
        for (index, alias) in scene.exposed.iter().enumerate() {
            if exposed::count(&scene.children, alias.component) != 1 {
                self.issue(
                    alias.component.span,
                    "an exposed child must be declared once, outside of a scene loop",
                );
            }
            if scene
                .aliases
                .iter()
                .chain(&scene.exposed[..index])
                .any(|a| a.name.symbol == alias.name.symbol)
            {
                self.issue(alias.name.span, "duplicate exposed property");
            }
        }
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
        let mut slots = HashMap::default();
        let mut aliases = Vec::new();
        let mut current = Some(scene);
        let mut seen = std::collections::HashSet::new();
        while let Some(prefab) = current {
            if !seen.insert(prefab.name.symbol) {
                return;
            }
            let mut pending = prefab.children.iter().collect::<Vec<_>>();
            while let Some(item) = pending.pop() {
                match item {
                    Item::Slot(name) => {
                        if self.ast.ui.is_some()
                            && self.is(prefab.name, "Panel")
                            && slots.contains_key(&name.symbol)
                        {
                            continue;
                        }
                        if let Some(first) = slots.insert(name.symbol, *name) {
                            self.diagnostics.push(
                                Diagnostic::new(
                                    "E209",
                                    name.span,
                                    "duplicate slot in prefab hierarchy",
                                )
                                .note(first.span, "other insertion point")
                                .note(scene.name.span, "while expanding this prefab"),
                            );
                        }
                    }
                    Item::Entity(child) => pending.extend(&child.children),
                    Item::Repeat(_, _, items) | Item::With(_, items) => pending.extend(items),
                    Item::If(_, a, b) => {
                        pending.extend(a);
                        pending.extend(b);
                    }
                }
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
        if !slots.is_empty() {
            expansion.slot_names.insert(scene.name.symbol, slots);
        }
        let entries = if self.ast.fields(scene.params).is_empty() && scene.args.is_empty() {
            if aliases.is_empty() {
                return;
            }
            let kept = self.without_exposed(expansion, scene);
            let entries = self.properties(kept, &aliases);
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

    pub(super) fn resolve_paths(
        &mut self,
        expansion: &Expansion,
        paths: &[(Name, Vec<Name>)],
        resolved: &mut HashMap<ExprId, (ExprId, Name)>,
    ) {
        if expansion.paths.is_empty() && paths.is_empty() {
            return;
        }
        for i in 0..self.ast.expressions.len() {
            let node = self.ast.expressions[i];
            if let Expr::Member { base, field } = node.kind
                && let Expr::Name(parent) = self.ast.expression(base).kind
                && let Some(child) = expansion.paths.get(&(parent.symbol, field.symbol))
            {
                if self.partial {
                    resolved.insert(ExprId::from_index(i), (base, field));
                }
                self.ast.expressions[i].kind = Expr::Name(Name {
                    span: node.span,
                    ..*child
                });
            }
        }
        let mut resolved_paths = HashMap::default();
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
            if let Selector::Pair {
                target: QueryTarget::Fixed(target),
                ..
            } = &mut term.selector
                && let Some(symbol) = resolved_paths.get(&target.symbol)
            {
                target.symbol = *symbol;
            }
        }
    }

    pub(super) fn engine_base(&mut self, base: Name, instance: &mut Instance) {
        if self.ast.engine.is_none() {
            return;
        }
        let properties = scene_properties(|key| self.is(base, key));
        if properties.is_empty() {
            return;
        }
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
            for key in TRANSFORM_PROPERTIES {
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

    pub(super) fn bind_params(
        &mut self,
        scene: &Scene,
        prefab: &Scene,
        outer: &Bindings,
        caller: bool,
        expansion: &mut Expansion,
    ) -> Bindings {
        let mut bindings = Bindings::default();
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
                let value = self.substitute(arg.value, outer);
                if self.scenes.meshes.contains_key(&prefab.name.symbol)
                    && !self.constant_arg(expansion, value)
                {
                    continue;
                }
                value
            } else if let Some(default) = param.default {
                self.substitute(default, &bindings)
            } else {
                self.issue(scene.name.span, "missing required prefab argument");
                continue;
            };
            // A generated entity name, such as `self` of a repeated instance,
            // only exists in its own expansion: substitute it directly.
            if let Expr::Name(target) = self.ast.expression(value).kind
                && self.generated(target)
            {
                if bindings.insert(param.name.symbol, value).is_some() {
                    self.issue(param.name.span, "duplicate prefab parameter");
                }
                continue;
            }
            let span = self.ast.expression(value).span;
            // Instances with the same argument share its typed global. The
            // globals of a set or constructor belong to its template.
            let argument = (prefab.name.symbol, param.name.symbol, value);
            let shared = !expansion.in_set && expansion.constructor.is_none();
            if shared && let Some(&name) = expansion.arguments.get(&argument) {
                let reference = self.node(span, Expr::Name(name));
                if bindings.insert(param.name.symbol, reference).is_some() {
                    self.issue(param.name.span, "duplicate prefab parameter");
                }
                continue;
            }
            let name = self.fresh(span);
            if shared {
                expansion.arguments.insert(argument, name);
            }
            if expansion.in_set {
                let axis = self.shape_axis(expansion, value);
                if axis != u16::MAX {
                    if param.constant && expansion.constructor.is_some() {
                        expansion.shape_axis = axis;
                    }
                    expansion
                        .sources
                        .insert(name.symbol, (value, param.ty, axis));
                }
            }
            if let Some(constructor) = &mut expansion.constructor
                && !param.constant
            {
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
            let reference = self.node(span, Expr::Name(name));
            // The typed global still participates in semantic checking.
            // Expansion can use its known value without checking all globals.
            if (param.constant || expansion.constructor.is_none())
                && matches!(param.ty.mode, PassMode::Value)
                && self.is(param.ty.name, "u32")
                && self.ast.args.get(param.ty.dims).is_empty()
                && let Some(bound) = self.known_bound(expansion, value)
            {
                expansion.bounds.insert(reference, Some(bound));
            }
            if bindings.insert(param.name.symbol, reference).is_some() {
                self.issue(param.name.span, "duplicate prefab parameter");
            }
        }
        bindings
    }
}
