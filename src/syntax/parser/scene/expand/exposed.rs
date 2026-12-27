//! Properties of a named child that a prefab exposes. The value written on an
//! instance moves to the entries of the child before that child is expanded.
use super::*;

/// How many times a child of this name is expanded. A repetition counts for two.
pub(super) fn count(items: &[Item], name: Name) -> usize {
    items
        .iter()
        .map(|item| match item {
            Item::Slot(_) => 0,
            Item::Entity(child) => {
                usize::from(child.base.is_some() && child.name.symbol == name.symbol)
                    + count(&child.children, name)
            }
            Item::With(_, items) => count(items, name),
            Item::Repeat(_, _, items) => 2 * count(items, name),
            Item::If(_, then, otherwise) => count(then, name) + count(otherwise, name),
        })
        .sum()
}

impl Scene {
    /// The descendant declared with this name.
    pub fn child(&self, name: Name) -> Option<&Rc<Scene>> {
        find(&self.children, name)
    }
}

fn find(items: &[Item], name: Name) -> Option<&Rc<Scene>> {
    items.iter().find_map(|item| match item {
        Item::Slot(_) => None,
        Item::Entity(child) if child.base.is_some() && child.name.symbol == name.symbol => {
            Some(child)
        }
        Item::Entity(child) => find(&child.children, name),
        Item::With(_, items) | Item::Repeat(_, _, items) => find(items, name),
        Item::If(_, then, otherwise) => find(then, name).or_else(|| find(otherwise, name)),
    })
}

fn replace(items: &mut [Item], name: Name, entries: List<Entry>) {
    for item in items {
        match item {
            Item::Slot(_) => {}
            Item::Entity(child) => {
                if child.base.is_some() && child.name.symbol == name.symbol {
                    Rc::make_mut(child).entries = entries;
                } else if count(&child.children, name) != 0 {
                    replace(&mut Rc::make_mut(child).children, name, entries);
                }
            }
            Item::With(_, items) | Item::Repeat(_, _, items) => replace(items, name, entries),
            Item::If(_, then, otherwise) => {
                replace(then, name, entries);
                replace(otherwise, name, entries);
            }
        }
    }
}

/// An exposed property, with the prefab that declares it and the child.
pub(super) struct Exposure {
    prefab: Symbol,
    alias: Alias,
    child: Rc<Scene>,
}

/// A value written for an exposed property, after its names were resolved
/// where it was written.
pub(super) struct Setting {
    prefab: Symbol,
    alias: Alias,
    span: Span,
    value: ExprId,
    reactive: bool,
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn exposures(&self, expansion: &Expansion, base: Option<Name>) -> Vec<Exposure> {
        let mut result = Vec::new();
        if !self.scenes.exposes {
            return result;
        }
        let mut current = base;
        for _ in 0..=expansion.prefabs.len() {
            let Some(prefab) = current.and_then(|name| expansion.prefabs.get(&name.symbol)) else {
                break;
            };
            result.extend(prefab.exposed.iter().filter_map(|&alias| {
                Some(Exposure {
                    prefab: prefab.name.symbol,
                    alias,
                    child: find(&prefab.children, alias.component)?.clone(),
                })
            }));
            current = prefab.base;
        }
        result
    }

    /// The entries of a prefab that belong to its own root.
    pub(super) fn without_exposed(&self, expansion: &Expansion, scene: &Scene) -> Vec<Entry> {
        let exposures = self.exposures(expansion, scene.base);
        let mut entries = self.ast.entries(scene.entries).to_vec();
        entries.retain(|entry| {
            !exposures
                .iter()
                .any(|e| component(entry) == Some(e.alias.name.symbol))
        });
        entries
    }

    /// Remove the exposed properties from the entries of a scene. Settings of
    /// the instance come first and win over those of its prefabs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn take_exposed(
        &mut self,
        expansion: &mut Expansion,
        scene: &Scene,
        exposures: &[Exposure],
        bindings: &Bindings,
        root: Name,
        caller: bool,
        settings: &mut Vec<Setting>,
    ) -> Option<Scene> {
        if exposures.is_empty() {
            return None;
        }
        let mut kept = Vec::new();
        let mut taken: Vec<Symbol> = Vec::new();
        for entry in self.ast.entries(scene.entries).to_vec() {
            let Some(exposure) = exposures
                .iter()
                .find(|e| component(&entry) == Some(e.alias.name.symbol))
            else {
                kept.push(entry);
                continue;
            };
            let Some(value) = entry.value else {
                self.issue(entry.span, "expected a value for this exposed property");
                continue;
            };
            let name = exposure.alias.name.symbol;
            if taken.contains(&name) {
                self.issue(entry.span, "duplicate property assignment");
                continue;
            }
            taken.push(name);
            if settings
                .iter()
                .any(|s| s.prefab == exposure.prefab && s.alias.name.symbol == name)
            {
                continue;
            }
            let reactive = self.scenes.reactive.contains(&value);
            // `self` is the instance, not the child that receives the value.
            let mut bindings = bindings.clone();
            if let Some(&symbol) = self.symbols.get("self")
                && !bindings.contains_key(&symbol)
                && self.mentions(value, symbol)
            {
                let target = self.node(entry.span, Expr::Name(root));
                bindings.insert(symbol, target);
            }
            let mut value = self.substitute(value, &bindings);
            if caller
                && !reactive
                && expansion.constructor.is_some()
                && let Some(ty) = self.exposed_type(expansion, exposure)
            {
                let name = self.fresh(entry.span);
                expansion
                    .constructor
                    .as_mut()
                    .unwrap()
                    .argument(name, ty, value);
                value = self.node(entry.span, Expr::Name(name));
            }
            settings.push(Setting {
                prefab: exposure.prefab,
                alias: exposure.alias,
                span: entry.span,
                value,
                reactive,
            });
        }
        if taken.is_empty() {
            return None;
        }
        Some(Scene {
            entries: self.ast.entries.store(kept),
            ..scene.clone()
        })
    }

    /// The type of the property, for a value evaluated by the caller of a spawn.
    fn exposed_type(&mut self, expansion: &Expansion, exposure: &Exposure) -> Option<TypeRef> {
        let key = exposure.alias.field?;
        let whole = |name: Name| TypeRef {
            span: key.span,
            name,
            mode: PassMode::Value,
            dims: Default::default(),
            buffer: false,
        };
        if expansion.records.contains_key(&key.symbol) {
            return Some(whole(key));
        }
        let mut instance = Instance::default();
        let mut current = exposure.child.base;
        for _ in 0..=expansion.prefabs.len() {
            let Some(base) = current else { break };
            let Some(prefab) = expansion.prefabs.get(&base.symbol) else {
                self.engine_base(base, &mut instance);
                break;
            };
            instance.aliases.extend_from_slice(&prefab.aliases);
            current = prefab.base;
        }
        let alias = *instance
            .aliases
            .iter()
            .find(|alias| alias.name.symbol == key.symbol)?;
        let Some(field) = alias.field else {
            return Some(whole(alias.component));
        };
        let &fields = expansion.records.get(&alias.component.symbol)?;
        self.ast
            .fields(fields)
            .iter()
            .find(|f| f.name.symbol == field.symbol)
            .map(|f| f.ty)
    }

    /// Give the children of a prefab the settings of its exposed properties.
    pub(super) fn set_exposed(
        &mut self,
        prefab: Rc<Scene>,
        settings: &[Setting],
        bindings: &mut Bindings,
    ) -> Rc<Scene> {
        if !settings.iter().any(|s| s.prefab == prefab.name.symbol) {
            return prefab;
        }
        let mut result = Scene::clone(&prefab);
        for setting in settings.iter().filter(|s| s.prefab == prefab.name.symbol) {
            let Some(key) = setting.alias.field else {
                continue;
            };
            let Some(child) = find(&result.children, setting.alias.component) else {
                continue;
            };
            // A name of its own keeps the value apart from the parameters of
            // the prefab, which can be spelled like names of the caller.
            let name = self.fresh(setting.span);
            bindings.insert(name.symbol, setting.value);
            let mut value = self.node(setting.span, Expr::Name(name));
            let list = child.entries;
            if setting.reactive {
                let record = self.ast.declarations.iter().any(
                    |d| matches!(d.kind, Decl::Struct { name, .. } if name.symbol == key.symbol),
                );
                if record {
                    let bound = value;
                    value = ExprId::from_index(self.ast.expressions.len());
                    self.ast.expressions.push(Node {
                        span: setting.span,
                        kind: Expr::Record {
                            ty: Some(key),
                            fields: List::default(),
                        },
                    });
                    self.scenes.bound.insert(value, vec![(None, bound)]);
                } else {
                    self.scenes.reactive.insert(value);
                }
            }
            let mut entries = self.ast.entries(list).to_vec();
            entries.retain(|entry| component(entry) != Some(key.symbol));
            entries.push(Entry {
                span: setting.span,
                key: WorldKey::Component(Name {
                    span: setting.span,
                    ..key
                }),
                value: Some(value),
            });
            let entries = self.ast.entries.store(entries);
            replace(&mut result.children, setting.alias.component, entries);
        }
        Rc::new(result)
    }
}
