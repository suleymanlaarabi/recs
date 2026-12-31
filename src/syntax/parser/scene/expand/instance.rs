//! Merges the layers of an entity: prefab, overrides and selected options.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn instance(
        &mut self,
        expansion: &mut Expansion,
        scene: &Scene,
        base: Option<Name>,
        scope: &Scope,
        root: Name,
        entities: &[Entity],
    ) -> Instance {
        let mut instance = Instance {
            base,
            ..Instance::default()
        };
        let mut chain = Vec::new();
        let mut source: Option<Rc<Scene>> = None;
        let mut bindings = scope.bindings.clone();
        let mut current = base;
        let mut settings = Vec::new();
        let exposures = self.exposures(expansion, base);
        let stripped = self.take_exposed(
            expansion,
            scene,
            &exposures,
            &bindings,
            root,
            scope.caller,
            &mut settings,
        );
        let scene = stripped.as_ref().unwrap_or(scene);
        while let Some(name) = current {
            let Some(prefab) = expansion.prefabs.get(&name.symbol).cloned() else {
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
                source.as_deref().unwrap_or(scene),
                &prefab,
                &bindings,
                scope.caller && chain.is_empty(),
                expansion,
            );
            let prefab = match self.take_exposed(
                expansion,
                &prefab,
                &exposures,
                &bindings,
                root,
                false,
                &mut settings,
            ) {
                Some(stripped) => Rc::new(stripped),
                None => prefab,
            };
            chain.push((prefab.clone(), bindings.clone()));
            instance.aliases.extend_from_slice(&prefab.aliases);
            current = prefab.base;
            source = Some(prefab);
        }
        if chain.is_empty() && !scene.args.is_empty() {
            self.issue(scene.name.span, "arguments require a parameterized prefab");
        }
        let literal_option = self.ast.ui.is_some()
            && chain
                .iter()
                .any(|(prefab, _)| self.is(prefab.name, "Option"));
        let mut bound_option_key = false;
        let key = (base.map(|base| base.symbol), scene.entries);
        let layers = if let Some(layers) = expansion.layers.get(&key) {
            Rc::clone(layers)
        } else {
            let layers = Rc::new(self.layers(&chain, scene, &instance.aliases));
            expansion.layers.insert(key, Rc::clone(&layers));
            layers
        };
        for &(alias, depth, value, span) in &layers.reactive {
            let env = chain.get(depth).map_or(&scope.bindings, |(_, env)| env);
            let value = self.substitute(value, env);
            bound_option_key |= literal_option
                && self.is(alias.component, "__UiWidget")
                && alias.field.is_none_or(|field| self.is(field, "index"));
            self.property_system(
                &mut instance.entries,
                alias,
                value,
                span,
                expansion,
                Owner {
                    scene,
                    base,
                    scope,
                    entities,
                },
            );
        }
        let mut geometry = layers.geometry;
        if self.ast.ui.is_some() && !instance.aliases.is_empty() {
            geometry |= self.ui_geometry_mask(&scope.defaults, &instance.aliases);
        }
        let shape = chain
            .iter()
            .find(|(prefab, _)| self.scenes.meshes.contains_key(&prefab.name.symbol))
            .map(|(prefab, bindings)| (prefab.name, bindings.clone()));
        let mut inherited = Vec::new();
        for (prefab, bindings) in chain.into_iter().rev() {
            let specialized = !bindings.is_empty() || !prefab.args.is_empty();
            if specialized || !instance.aliases.is_empty() {
                let mut entries = self.bound_entries(
                    expansion,
                    prefab.entries,
                    &bindings,
                    &instance.aliases,
                    base,
                );
                self.inherit_fields(expansion, &inherited, &mut entries);
                if specialized || self.ast.ui.is_some() && !instance.aliases.is_empty() {
                    Self::overlay(&mut instance.entries, entries.clone());
                }
                Self::overlay(&mut inherited, entries);
            }
            self.collect_handlers(
                expansion,
                &prefab,
                root,
                Some(&bindings),
                &mut instance.entries,
            );
            if !prefab.children.is_empty() {
                let mut bindings = bindings;
                // `self` in a prefab's descendants names the instance root.
                if let Some(&symbol) = self.symbols.get("self")
                    && self.uses_self(expansion, &prefab, symbol)
                {
                    let target = self.node(root.span, Expr::Name(root));
                    bindings.insert(symbol, target);
                }
                let prefab = self.set_exposed(prefab, &settings, &mut bindings);
                instance.children.push((prefab, bindings));
            }
        }
        let defaults = self.properties(scope.defaults.clone(), &instance.aliases);
        Self::overlay(&mut inherited, defaults.clone());
        Self::overlay(&mut instance.entries, defaults);
        let mut entries = self.bound_entries(
            expansion,
            scene.entries,
            &scope.bindings,
            &instance.aliases,
            base,
        );
        self.inherit_fields(expansion, &inherited, &mut entries);
        if literal_option
            && !bound_option_key
            && let Some(key) =
                self.literal_option_key(expansion, &entries, &instance.entries, scene.name.span)
        {
            expansion.literal_option_keys.insert(root.symbol, key);
        }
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
        if let Some((mesh, bindings)) = shape {
            let entries = self.place_mesh(expansion, mesh, &bindings);
            instance.entries.extend(entries);
        }
        if self.ast.ui.is_some() && !instance.aliases.is_empty() {
            self.ui_explicit(&mut instance.entries, geometry, scene.name.span);
        }
        instance
    }

    pub(super) fn layers(
        &mut self,
        chain: &[(Rc<Scene>, Bindings)],
        scene: &Scene,
        aliases: &[Alias],
    ) -> Layers {
        let mut active = Vec::new();
        if !self.scenes.reactive.is_empty() {
            for (depth, layer) in chain
                .iter()
                .enumerate()
                .rev()
                .map(|(depth, (prefab, _))| (depth, prefab.as_ref()))
                .chain([(chain.len(), scene)])
            {
                let mut seen = std::collections::HashSet::new();
                for entry in self.ast.entries(layer.entries).to_vec() {
                    let Some(key) = component(&entry) else {
                        continue;
                    };
                    let reactive = entry.value.filter(|v| self.scenes.reactive.contains(v));
                    let bound = entry.value.and_then(|v| self.scenes.bound.get(&v)).cloned();
                    let alias = aliases.iter().find(|a| a.name.symbol == key);
                    if alias.is_none() || bound.is_some() {
                        let component = match entry.key {
                            WorldKey::Component(name) => alias.map_or(name, |a| a.component),
                            WorldKey::Pair { .. } => unreachable!(),
                        };
                        active.retain(|(a, ..): &(Alias, _, _, _)| {
                            a.component.symbol != component.symbol
                        });
                        for (field, value) in bound.into_iter().flatten() {
                            active.push((
                                Alias {
                                    name: component,
                                    component,
                                    field,
                                },
                                depth,
                                value,
                                entry.span,
                            ));
                        }
                        if reactive.is_some() || alias.is_some_and(|a| a.field.is_some()) {
                            self.issue(
                                entry.span,
                                "bind requires a component or an exposed property",
                            );
                        }
                        continue;
                    }
                    let alias = alias.unwrap();
                    let destination = (
                        alias.component.symbol,
                        alias.field.map(|field| field.symbol),
                    );
                    if seen
                        .iter()
                        .any(|&(component, field): &(Symbol, Option<Symbol>)| {
                            component == destination.0
                                && (field.is_none() || destination.1.is_none())
                        })
                        || !seen.insert(destination)
                    {
                        self.issue(entry.span, "duplicate property assignment");
                    }
                    active.retain(|(a, ..)| {
                        a.component.symbol != destination.0
                            || (a.field.is_some()
                                && destination.1.is_some()
                                && a.field.map(|field| field.symbol) != destination.1)
                    });
                    if let Some(value) = reactive {
                        active.push((*alias, depth, value, entry.span));
                    }
                }
            }
        }
        let mut geometry = 0;
        if self.ast.ui.is_some() && !aliases.is_empty() {
            for (layer, _) in chain {
                if !self.is(layer.name, "Node") {
                    geometry |= self.ui_geometry_mask(self.ast.entries(layer.entries), aliases);
                }
            }
            geometry |= self.ui_geometry_mask(self.ast.entries(scene.entries), aliases);
        }
        Layers {
            reactive: active,
            geometry,
        }
    }

    fn literal_option_key(
        &self,
        expansion: &Expansion,
        entries: &[Entry],
        inherited: &[Entry],
        span: Span,
    ) -> Option<(u32, Span)> {
        let widget = self.symbols.get("__UiWidget").copied()?;
        let value = entries
            .iter()
            .chain(inherited)
            .find(|entry| component(entry) == Some(widget))?
            .value?;
        let Expr::Record { fields, .. } = self.ast.expression(value).kind else {
            return None;
        };
        let fields = self.ast.values(fields);
        let index = fields
            .iter()
            .enumerate()
            .find(|&(i, field)| field.name.map_or(i == 2, |name| self.is(name, "index")));
        let Some((_, field)) = index else {
            return Some((0, span));
        };
        let key = self.known_bound(expansion, field.value)?;
        Some((key, self.ast.expression(field.value).span))
    }

    pub(super) fn check_select_keys(
        &mut self,
        expansion: &mut Expansion,
        select: Name,
        children: &[Entity],
    ) {
        let relation_symbol = self.symbols["ChildOf"];
        let ast = &self.ast;
        let parent = |entity: &Entity| {
            entity.entries.iter().find_map(|entry| {
                let WorldKey::Pair { relation, target } = entry.key else {
                    return None;
                };
                if relation.symbol == relation_symbol
                    && let Expr::Name(parent) = ast.expression(target).kind
                {
                    return Some(parent.symbol);
                }
                None
            })
        };
        let Some(popup) = children.iter().find(|entity| {
            parent(entity) == Some(select.symbol)
                && entity.entries.iter().any(
                    |entry| matches!(entry.key, WorldKey::Component(c) if self.is(c, "UiScroll")),
                )
        }) else {
            return;
        };
        let Some(options) = children
            .iter()
            .find(|entity| parent(entity) == Some(popup.name.symbol))
        else {
            return;
        };
        let mut keys = HashMap::default();
        for option in children {
            if parent(option) == Some(options.name.symbol)
                && let Some((key, span)) = expansion.literal_option_keys.remove(&option.name.symbol)
                && let Some(prior) = keys.insert(key, span)
            {
                self.diagnostics.push(
                    Diagnostic::new("E209", span, "Select option keys must be unique")
                        .note(prior, "previous option with this key"),
                );
            }
        }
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
            let original = self.ast.values(original).to_vec();
            for (index, field) in original.iter().enumerate() {
                let Some(name) = field.name.or_else(|| {
                    self.ast
                        .fields(definition)
                        .get(index)
                        .map(|field| field.name)
                }) else {
                    continue;
                };
                if let Some(local) = merged
                    .iter_mut()
                    .find(|value| value.name.is_some_and(|n| n.symbol == name.symbol))
                {
                    if self.is(name, "mask")
                        && [
                            "UiChecked",
                            "UiInvalid",
                            "UiHover",
                            "UiFocusVisible",
                            "UiPressed",
                            "UiDisabled",
                        ]
                        .iter()
                        .any(|state| self.is(key, state))
                        && let Expr::Number(Number::Generated(inherited)) =
                            self.ast.expression(field.value).kind
                        && let Expr::Number(Number::Generated(own)) =
                            self.ast.expression(local.value).kind
                    {
                        local.value =
                            self.node(span, Expr::Number(Number::Generated(inherited | own)));
                    }
                } else {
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

    pub(super) fn capture(
        &mut self,
        constructor: &mut Constructor,
        ty: Name,
        value: ExprId,
    ) -> ExprId {
        let span = self.ast.expression(value).span;
        // The name of an enum that entities have also names its value, so the
        // argument carries the value and the component is made around it.
        if let Expr::Record {
            ty: Some(of),
            fields,
        } = self.ast.expression(value).kind
            && self.enum_symbol(of) != of.symbol
            && let &[state] = self.ast.values(fields)
        {
            let carried = self.capture(constructor, ty, state.value);
            let fields = self.ast.values.store([ValueField {
                value: carried,
                ..state
            }]);
            return self.node(span, Expr::Record { ty: Some(of), fields });
        }
        let name = self.fresh(span);
        constructor.argument(
            name,
            TypeRef {
                span,
                name: ty,
                mode: PassMode::Value,
                dims: Default::default(),
                buffer: false,
            },
            value,
        );
        self.node(span, Expr::Name(name))
    }

    pub(super) fn overlay(entries: &mut Vec<Entry>, overrides: Vec<Entry>) {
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
        expansion: &mut Expansion,
        list: List<Entry>,
        bindings: &Bindings,
        aliases: &[Alias],
        base: Option<Name>,
    ) -> Vec<Entry> {
        let mut entries = self.ast.entries(list).to_vec();
        let mut values = Vec::with_capacity(entries.len());
        for entry in &mut entries {
            if let WorldKey::Pair { target, .. } = &mut entry.key {
                *target = self.substitute(*target, bindings);
                values.push(*target);
            }
            entry.value = entry.value.map(|v| {
                if self.scenes.reactive.contains(&v) {
                    v
                } else {
                    self.substitute(v, bindings)
                }
            });
            values.extend(entry.value);
        }
        // The base prefab determines the exposed properties.
        let Some(base) = base.filter(|_| !aliases.is_empty()) else {
            return entries;
        };
        let key = (base.symbol, list, values);
        if let Some(entries) = expansion.properties.get(&key) {
            return entries.to_vec();
        }
        let entries = self.properties(entries, aliases);
        expansion.properties.insert(key, entries.as_slice().into());
        entries
    }
}
