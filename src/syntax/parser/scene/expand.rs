use super::values::Bindings;
use super::*;
use crate::syntax::{TRANSFORM_PROPERTIES, scene_properties};

mod bindings;
mod exposed;
mod handlers;
mod meshes;
mod pairs;
mod rows;
#[cfg(feature = "native")]
mod spawns;
pub(super) use bindings::BindingLoop;
use bindings::Context;
use handlers::HandlerOwner;

const MAX_ITERATIONS: usize = 4_000_000;
const ITERATION_LIMIT_MESSAGE: &str = "scene expands to more than four million loop iterations";

#[derive(Default)]
struct Expansion {
    row: Option<rows::Row>,
    groups: u32,
    sites: HashMap<Span, u32>,
    slot_names: HashMap<Symbol, HashMap<Symbol, Name>>,
    insertions: Vec<Insertions>,
    prefabs: HashMap<Symbol, Rc<Scene>>,
    paths: HashMap<(Symbol, Symbol), Name>,
    handlers: Vec<(SceneHandler, HandlerOwner)>,
    handler_components: HashMap<BlockId, (Name, List<Field>)>,
    parent: Option<Name>,
    active: Vec<Symbol>,
    count: usize,
    iterations: usize,
    compact_entities: u64,
    exhausted: bool,
    records: HashMap<Symbol, List<Field>>,
    bounds: HashMap<ExprId, Option<u32>>,
    conditions: HashMap<ExprId, Option<bool>>,
    constants: crate::semantic::SceneConstants,
    arrays: HashMap<ExprId, Rc<[ExprId]>>,
    ranges: HashMap<(ExprId, ExprId, u32, u32), Rc<[ExprId]>>,
    constructor: Option<Constructor>,
    // Keep typed bindings for field projections and direct loop aliases.
    sources: HashMap<Symbol, (ExprId, TypeRef, u16)>,
    domain: Option<(Span, u16, u32, u32)>,
    in_set: bool,
    /// The body of the current set differs between its copies.
    varying_set: bool,
    expand_loop_depth: usize,
    shape_axis: u16,
    slots: usize,
    sets: Vec<InstanceSet>,
    /// Whether a prefab's children mention `self`, by prefab name.
    uses_self: HashMap<Symbol, bool>,
    /// Prefabs whose own children a partial parse has expanded once.
    sampled: std::collections::HashSet<Symbol>,
    literal_option_keys: HashMap<Symbol, (u32, Span)>,
    meshes: meshes::Meshes,
    /// The global of each prefab argument, by parameter and value.
    arguments: HashMap<(Symbol, Symbol, ExprId), Name>,
    /// The component entries of each property list, by the prefab that
    /// exposes its properties and the bound values.
    properties: HashMap<(Symbol, List<Entry>, Vec<ExprId>), Rc<[Entry]>>,
    /// What the property lists of an instance and its prefabs say before
    /// any argument is bound.
    layers: HashMap<(Option<Symbol>, List<Entry>), Rc<Layers>>,
}

struct Layers {
    /// Active bindings, with the depth of the prefab that declares them.
    /// The instance itself comes last.
    reactive: Vec<(Alias, usize, ExprId, Span)>,
    geometry: u32,
}

struct Insertions {
    items: HashMap<Span, Vec<Item>>,
    bindings: Bindings,
    caller: bool,
    depth: usize,
}

/// The entity that receives a binding, while its entries are collected.
#[derive(Clone, Copy)]
struct Owner<'a> {
    scene: &'a Scene,
    base: Option<Name>,
    scope: &'a Scope,
    entities: &'a [Entity],
}

#[derive(Default)]
struct Constructor {
    #[cfg(feature = "native")]
    domains: Vec<SpawnDomain>,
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
            constant: false,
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ParentKind {
    #[default]
    Other,
    Window,
    Container,
    Leaf,
}

#[derive(Default)]
struct Scope {
    kind: ParentKind,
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
    pub(in crate::syntax::parser) fn expand_scenes(&mut self) -> Scenes {
        let mut scenes = std::mem::take(&mut self.scenes);
        if !self.partial && !self.diagnostics.is_empty() {
            return scenes;
        }
        if self.ast.engine.is_none()
            && scenes.reactive.is_empty()
            && scenes.paths.is_empty()
            && scenes.groups.is_empty()
            && scenes.meshes.is_empty()
            && scenes.roots.iter().all(|(_, s)| {
                s.children.is_empty()
                    && s.handlers.is_empty()
                    && s.aliases.is_empty()
                    && s.args.is_empty()
                    && self.ast.fields(s.params).is_empty()
                    && !self.is(s.name, "_")
            })
            && scenes
                .spawns
                .iter()
                .all(|(_, s)| s.children.is_empty() && s.handlers.is_empty() && s.args.is_empty())
            && !scenes
                .roots
                .iter()
                .any(|(i, _)| matches!(self.ast.declarations[*i].kind, Decl::Prefab { .. }))
        {
            self.route_pairs();
            return scenes;
        }
        if self.ast.ui.is_some() {
            self.bind_controls(&mut scenes);
        }
        self.scenes.reactive.clone_from(&scenes.reactive);
        // The prefabs of the engine come from their own parser.
        self.scenes.exposes = scenes
            .roots
            .iter()
            .any(|(_, scene)| !scene.exposed.is_empty());
        self.scenes.meshes = std::mem::take(&mut scenes.meshes);
        self.scenes.extents = std::mem::take(&mut scenes.extents);
        self.separate_bindings();
        self.share_nodes(true);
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
        self.find_extents(&mut expansion);
        let original = self.ast.declarations.len();
        for &(index, ref scene) in &scenes.roots {
            if matches!(self.ast.declarations[index].kind, Decl::Prefab { .. }) {
                self.prepare_prefab(&mut expansion, index, scene);
            }
        }
        // A constant evaluated during the expansion sees every declaration.
        // `Cube {}` does not declare a second `Cube`.
        for &(index, ref scene) in &scenes.roots {
            if self.anonymous_base(&expansion, scene)
                && matches!(self.ast.declarations[index].kind, Decl::Entity { .. })
            {
                let fresh = self.fresh(scene.name.span);
                if let Decl::Entity { name, .. } = &mut self.ast.declarations[index].kind {
                    *name = fresh;
                }
            }
        }
        for &(index, ref scene) in &scenes.roots {
            if !matches!(self.ast.declarations[index].kind, Decl::Prefab { .. }) {
                let mut entities = Vec::new();
                self.instantiate(&mut expansion, &mut entities, scene, &Scope::default());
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
        let first = self.ast.declarations.len();
        for mut set in std::mem::take(&mut expansion.sets) {
            set.declarations.start += first;
            set.declarations.end += first;
            self.ast.instances.push(set);
        }
        self.install(grouped, None);
        for &(id, ref scene) in &scenes.spawns {
            let mut entities = Vec::new();
            expansion.constructor = Some(Constructor::default());
            let caller = Scope {
                caller: true,
                ..Scope::default()
            };
            self.instantiate(&mut expansion, &mut entities, scene, &caller);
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
        self.order_bindings();
        self.finish_meshes(&mut expansion);
        self.share_nodes(false);
        self.install_handlers(&expansion.handlers);
        self.route_pairs();
        self.resolve_paths(&expansion, &scenes.paths, &mut scenes.resolved);
        if self.partial {
            scenes.children = expansion.paths;
            scenes.meshes = std::mem::take(&mut self.scenes.meshes);
        }
        if self.ast.engine.is_some() {
            let extra = self.ast.declarations.len() - original;
            self.ast.declarations[self.ast.engine_start..].rotate_right(extra);
            let moved = original - self.ast.engine_start;
            for node in &mut self.ast.declarations {
                if let Decl::Handler {
                    trigger: Trigger::Membership { event, .. },
                    ..
                } = &mut node.kind
                    && event.index() >= self.ast.engine_start
                {
                    *event = DeclId::from_index(event.index() + extra);
                }
            }
            #[cfg(feature = "native")]
            for (constructor, _) in &mut self.ast.spawn_constructors {
                *constructor = DeclId::from_index(constructor.index() - moved);
            }
            for surface in &mut self.ast.surfaces {
                surface.paint = DeclId::from_index(surface.paint.index() + extra);
            }
            for track in &mut self.ast.tweens {
                track.start = DeclId::from_index(track.start.index() + extra);
                track.tick = DeclId::from_index(track.tick.index() + extra);
                if track.component.index() >= self.ast.engine_start {
                    track.component = DeclId::from_index(track.component.index() + extra);
                }
            }
            for set in &mut self.ast.instances {
                set.declarations.start -= moved;
                set.declarations.end -= moved;
            }
            self.ast.engine_start += extra;
        }
        scenes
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

    fn prepare_prefab(&mut self, expansion: &mut Expansion, index: usize, scene: &Scene) {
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

    fn resolve_paths(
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

    fn engine_base(&mut self, base: Name, instance: &mut Instance) {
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

    fn bind_params(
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

    fn instance(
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

    fn layers(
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

    fn check_select_keys(&mut self, expansion: &mut Expansion, select: Name, children: &[Entity]) {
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

    fn capture(&mut self, constructor: &mut Constructor, ty: Name, value: ExprId) -> ExprId {
        let span = self.ast.expression(value).span;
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

    // A tag scopes the projection and reaction to the owners of this property.
    fn property_system(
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

    fn instantiate(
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
        let anonymous = self.anonymous_base(expansion, scene);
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
                        if self.anonymous_base(expansion, group)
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
                    if !self.anonymous_base(expansion, group) && !self.is(group.name, "_") {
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

    fn uses_self(&self, expansion: &mut Expansion, prefab: &Scene, symbol: Symbol) -> bool {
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
    fn mentions(&self, expr: ExprId, symbol: Symbol) -> bool {
        self.names(expr, |name| name == symbol)
    }

    pub(super) fn mentions_any(&self, expr: ExprId, bindings: &Bindings) -> bool {
        self.names(expr, |name| bindings.contains_key(&name))
    }

    /// Whether an expression names a matching symbol. An array index that
    /// shadows one also counts.
    fn names(&self, expr: ExprId, matches: impl Fn(Symbol) -> bool) -> bool {
        // Most values are a single name or number.
        match self.ast.expression(expr).kind {
            Expr::Name(name) => return matches(name.symbol),
            Expr::Number(_) | Expr::Bool(_) => return false,
            _ => {}
        }
        self.ast
            .any_name(vec![expr], |name, _| matches(name.symbol))
    }

    fn items(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        items: &[Item],
        scope: &Scope,
    ) {
        for item in items {
            if expansion.exhausted || self.diagnostics.is_saturated() {
                return;
            }
            match item {
                Item::Slot(slot) => {
                    let Some(frame) = expansion
                        .insertions
                        .iter()
                        .rev()
                        .find(|f| f.items.contains_key(&slot.span))
                    else {
                        self.issue(slot.span, "slot declarations require a prefab");
                        continue;
                    };
                    let items = frame.items[&slot.span].clone();
                    let insertion = Scope {
                        kind: scope.kind,
                        parent: scope.parent,
                        bindings: frame.bindings.clone(),
                        caller: frame.caller,
                        defaults: scope.defaults.clone(),
                    };
                    // A caller can explicitly nest the same slotted prefab.
                    let suspended = expansion.active.split_off(frame.depth);
                    self.items(expansion, entities, &items, &insertion);
                    expansion.active.extend(suspended);
                }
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
                            kind: scope.kind,
                            parent: scope.parent,
                            caller: scope.caller,
                            defaults: entries,
                            bindings: scope.bindings.clone(),
                        },
                    );
                }
                Item::If(condition, then, otherwise) => {
                    let Some(value) = self.scene_condition(expansion, *condition, &scope.bindings)
                    else {
                        continue;
                    };
                    let chosen = if value { then } else { otherwise };
                    self.items(expansion, entities, chosen, scope);
                }
                #[cfg(feature = "native")]
                Item::Repeat(var, ..)
                    if self.compact
                        && !expansion.in_set
                        && expansion.expand_loop_depth == 0
                        && !self.expanded_ranges.contains(&var.span)
                        && expansion
                            .constructor
                            .as_ref()
                            .is_some_and(|c| c.params.is_empty())
                        && self.spawn_domain(expansion, entities, item, scope) => {}
                Item::Repeat(var, ..)
                    if self.compact
                        && !self.expanded_ranges.contains(&var.span)
                        && expansion.expand_loop_depth == 0
                        && !expansion.in_set
                        && scope.parent.is_none()
                        && expansion.constructor.is_none()
                        && self.instance_set(expansion, entities, item, scope) => {}
                Item::Repeat(var, iteration, children) => {
                    let range_values;
                    let array_values;
                    let values = match iteration {
                        Iteration::Query {
                            query,
                            bindings,
                            key,
                            order,
                        } => {
                            self.query_rows(
                                expansion, scope, entities, *query, bindings, key, *order, children,
                            );
                            continue;
                        }
                        Iteration::List(values) => values.as_slice(),
                        Iteration::Array(base) => {
                            if let Expr::Name(query) = self.ast.expression(*base).kind
                                && self.ast.declarations.iter().any(|d| matches!(d.kind, Decl::Query {name, ..} if name.symbol == query.symbol)) {
                                self.query_rows(expansion, scope, entities, query, &[*var], &[], None, children);
                                continue;
                            }
                            let base = self.substitute(*base, &scope.bindings);
                            let Some(values) = self.scene_array_items(expansion, base) else {
                                continue;
                            };
                            array_values = values;
                            &array_values
                        }
                        Iteration::Range(from, to) => {
                            let Some(start) = self.range_bound(expansion, *from, &scope.bindings)
                            else {
                                continue;
                            };
                            let Some(end) = self.range_bound(expansion, *to, &scope.bindings)
                            else {
                                continue;
                            };
                            if end.saturating_sub(start) as usize
                                > MAX_ITERATIONS - expansion.iterations
                            {
                                self.issue(var.span, ITERATION_LIMIT_MESSAGE);
                                expansion.exhausted = true;
                                return;
                            }
                            range_values = expansion
                                .ranges
                                .entry((*from, *to, start, end))
                                .or_insert_with(|| {
                                    (start..end)
                                        .map(|value| {
                                            self.node(
                                                var.span,
                                                Expr::Number(Number::Generated(value)),
                                            )
                                        })
                                        .collect()
                                })
                                .clone();
                            &range_values
                        }
                    };
                    let mut inner = Scope {
                        kind: scope.kind,
                        parent: scope.parent,
                        caller: scope.caller,
                        defaults: scope.defaults.clone(),
                        bindings: scope.bindings.clone(),
                    };
                    // A partial parse samples the first iteration.
                    let values = if self.partial {
                        &values[..values.len().min(1)]
                    } else {
                        values
                    };
                    for &value in values {
                        expansion.iterations += 1;
                        if expansion.exhausted {
                            return;
                        }
                        if expansion.iterations > MAX_ITERATIONS {
                            self.issue(var.span, ITERATION_LIMIT_MESSAGE);
                            expansion.exhausted = true;
                            return;
                        }
                        if self.diagnostics.is_saturated() {
                            return;
                        }
                        inner
                            .bindings
                            .insert(var.symbol, self.substitute(value, &scope.bindings));
                        // A rejected outer range can still contain compact inner ranges.
                        let depth = usize::from(!self.expanded_ranges.contains(&var.span));
                        expansion.expand_loop_depth += depth;
                        self.items(expansion, entities, children, &inner);
                        expansion.expand_loop_depth -= depth;
                    }
                }
            }
        }
    }

    /// Instantiate the body of a root range once. Nested loops share the set
    /// when the body has no other item. Return false to unroll the loop.
    fn instance_set(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        item: &Item,
        scope: &Scope,
    ) -> bool {
        let Item::Repeat(var, ..) = item else {
            unreachable!()
        };
        let span = var.span;
        let mut vars: Vec<Name> = Vec::new();
        let mut ranges = Vec::new();
        let mut nest = std::slice::from_ref(item);
        while let [Item::Repeat(var, Iteration::Range(from, to), children)] = nest {
            if self.expanded_ranges.contains(&var.span)
                || vars.iter().any(|outer| {
                    outer.symbol == var.symbol
                        || self.mentions(*from, outer.symbol)
                        || self.mentions(*to, outer.symbol)
                })
            {
                break;
            }
            let start = self.range_bound(expansion, *from, &scope.bindings);
            let end = self.range_bound(expansion, *to, &scope.bindings);
            let (Some(start), Some(end)) = (start, end) else {
                return true;
            };
            if end <= start {
                return true;
            }
            vars.push(*var);
            ranges.push((start, end));
            nest = children;
        }
        if vars.is_empty() || !self.anonymous(expansion, nest) {
            return false;
        }
        if nest.is_empty() {
            return true;
        }
        let Some(count) = ranges
            .iter()
            .try_fold(1u32, |count, &(start, end)| count.checked_mul(end - start))
        else {
            self.issue(span, "scene range exceeds entity handle capacity");
            return true;
        };
        if count == 1 {
            return false;
        }
        // A cut on the leading axis preserves source order, including all
        // inner iterations. Singleton slices become ordinary declarations.
        let axis = ranges.iter().position(|&(lo, hi)| hi - lo > 1).unwrap();
        let (mut lo, end) = ranges[axis];
        let mut cuts = self.splits.get(&span).cloned().unwrap_or_default();
        cuts.retain(|&cut| lo < cut && cut < end);
        cuts.sort_unstable();
        cuts.dedup();
        for hi in cuts.into_iter().chain([end]) {
            ranges[axis] = (lo, hi);
            self.instance_slice(
                expansion,
                entities,
                nest,
                scope,
                (span, hi - lo > 1),
                vars.clone(),
                ranges.clone(),
            );
            lo = hi;
        }
        true
    }

    fn instance_slice(
        &mut self,
        expansion: &mut Expansion,
        entities: &mut Vec<Entity>,
        nest: &[Item],
        scope: &Scope,
        (span, leading): (Span, bool),
        mut vars: Vec<Name>,
        mut ranges: Vec<(u32, u32)>,
    ) {
        let mut loop_bindings = scope.bindings.clone();
        let count = ranges.iter().map(|&(lo, hi)| hi - lo).product::<u32>();
        let mut axis = 0;
        vars.retain(|var| {
            let (start, end) = ranges[axis];
            axis += 1;
            if end - start != 1 {
                return true;
            }
            let span = self.ast.symbols[var.symbol.index()];
            let number = self.node(span, Expr::Number(Number::Generated(start)));
            loop_bindings.insert(var.symbol, number);
            false
        });
        ranges.retain(|&(start, end)| end - start != 1);
        let first_slot = expansion.slots;
        expansion.slots += vars.len();
        if expansion.slots > usize::from(u16::MAX) {
            self.ast.expanded_ranges.push(span);
            return;
        }
        for (offset, (&var, &(value, _))) in vars.iter().zip(&ranges).enumerate() {
            let slot = (first_slot + offset) as u16;
            let span = self.ast.symbols[var.symbol.index()];
            let number = self.node(span, Expr::Number(Number::Iteration { slot, value }));
            loop_bindings.insert(var.symbol, number);
        }
        let inner = Scope {
            kind: scope.kind,
            parent: None,
            caller: scope.caller,
            defaults: scope.defaults.clone(),
            bindings: loop_bindings,
        };
        let start = entities.len();
        let parameters = self.ast.declarations.len();
        expansion.domain = ranges
            .first()
            .filter(|_| leading)
            .map(|&(lo, hi)| (span, first_slot as u16, lo, hi));
        expansion.in_set = true;
        expansion.shape_axis = u16::MAX;
        let extents = self.ast.extents.len();
        self.items(expansion, entities, nest, &inner);
        self.varying_extents(expansion, extents);
        expansion.in_set = false;
        expansion.sources.clear();
        expansion.domain = None;
        if std::mem::take(&mut expansion.varying_set) {
            self.ast.expanded_ranges.push(span);
            return;
        }
        if expansion.shape_axis != u16::MAX {
            // Peel only the dependent suffix. Its variants stay inside one
            // template shared by the independent prefix, in iteration order.
            let axis = usize::from(expansion.shape_axis).saturating_sub(first_slot);
            self.ast
                .expanded_ranges
                .push(if axis == 0 { span } else { vars[axis].span });
            return;
        }
        let nodes = entities.len() - start;
        // The template consumes the expansion budget once. Logical slots
        // are checked independently, including every member of each copy.
        expansion.compact_entities += u64::from(count - 1) * nodes as u64;
        if expansion.compact_entities + expansion.count as u64 > u64::from(u32::MAX) {
            self.issue(span, "scene exceeds entity handle capacity");
            return;
        }
        if nodes != 0 && count > 1 {
            expansion.sets.push(InstanceSet {
                span,
                ranges,
                first_slot: first_slot as u16,
                parameters: parameters..self.ast.declarations.len(),
                declarations: start..entities.len(),
            });
        }
    }

    fn anonymous_base(&self, expansion: &Expansion, scene: &Scene) -> bool {
        scene.base.is_none()
            && (expansion.prefabs.contains_key(&scene.name.symbol)
                || self.ast.engine.is_some()
                    && !scene_properties(|key| self.is(scene.name, key)).is_empty())
    }

    // A named entity repeated by a loop is a duplicate declaration.
    fn anonymous(&self, expansion: &Expansion, items: &[Item]) -> bool {
        items.iter().all(|item| match item {
            Item::Slot(_) => false,
            Item::Entity(scene) => {
                self.is(scene.name, "_") || self.anonymous_base(expansion, scene)
            }
            Item::With(_, children) | Item::Repeat(_, _, children) => {
                self.anonymous(expansion, children)
            }
            Item::If(_, then, otherwise) => {
                self.anonymous(expansion, then) && self.anonymous(expansion, otherwise)
            }
        })
    }

    // Follow generated aliases without discarding the typed globals used by
    // semantic checking. A positional field uses its declared ordinal.
    fn projection(&self, expansion: &Expansion, base: ExprId, field: Symbol) -> Option<ExprId> {
        let mut base = base;
        let mut owner = None;
        loop {
            match self.ast.expression(base).kind {
                Expr::Group(inner) => base = inner,
                Expr::Name(name) => {
                    let &(value, ty, _) = expansion.sources.get(&name.symbol)?;
                    base = value;
                    owner = Some(ty.name);
                }
                Expr::Record { ty, fields } => {
                    let values = self.ast.values(fields);
                    if let Some(value) = values
                        .iter()
                        .find(|f| f.name.is_some_and(|n| n.symbol == field))
                    {
                        return Some(value.value);
                    }
                    let fields = *expansion.records.get(&ty.or(owner)?.symbol)?;
                    let index = self
                        .ast
                        .fields(fields)
                        .iter()
                        .position(|f| f.name.symbol == field)?;
                    return values
                        .get(index)
                        .filter(|v| v.name.is_none())
                        .map(|v| v.value);
                }
                _ => return None,
            }
        }
    }

    /// Earliest loop slot read by the expression. MAX means invariant.
    /// Unsupported expressions conservatively depend on the entire nest.
    fn shape_axis(&self, expansion: &Expansion, id: ExprId) -> u16 {
        let axis = |id| self.shape_axis(expansion, id);
        let binding = |name: Name| {
            expansion
                .sources
                .get(&name.symbol)
                .map_or(u16::MAX, |v| v.2)
        };
        match self.ast.expression(id).kind {
            Expr::Number(Number::Iteration { slot, .. }) => slot,
            Expr::Number(_) | Expr::Bool(_) => u16::MAX,
            Expr::Name(name) => binding(name),
            Expr::Member { base, field } => axis(
                self.projection(expansion, base, field.symbol)
                    .unwrap_or(base),
            ),
            Expr::Group(v) | Expr::Unary { arg: v, .. } | Expr::Cast { value: v, .. } => axis(v),
            Expr::Access {
                base,
                key: WorldKey::Component(name),
            } => axis(base).min(binding(name)),
            Expr::Binary { left, right, .. }
            | Expr::Index {
                base: left,
                index: right,
            }
            | Expr::Repeat {
                value: left,
                count: right,
            } => axis(left).min(axis(right)),
            Expr::If {
                condition,
                then,
                otherwise,
            } => axis(condition).min(axis(then)).min(axis(otherwise)),
            Expr::Extent(index) => self.ast.extents[index as usize]
                .args
                .iter()
                .map(|arg| axis(arg.value))
                .min()
                .unwrap_or(u16::MAX),
            Expr::Call { args, .. } | Expr::Array(args) => self
                .ast
                .args(args)
                .iter()
                .copied()
                .map(axis)
                .min()
                .unwrap_or(u16::MAX),
            Expr::Record { fields, .. } => self
                .ast
                .values(fields)
                .iter()
                .map(|f| axis(f.value))
                .min()
                .unwrap_or(u16::MAX),
            Expr::String(parts) => self
                .ast
                .parts(parts)
                .iter()
                .map(|part| match part {
                    StringPart::Interpolation(v) => axis(*v),
                    StringPart::Text(_) => u16::MAX,
                })
                .min()
                .unwrap_or(u16::MAX),
            _ => 0,
        }
    }

    // Only split exact integer comparisons. Leave evaluation and diagnostics
    // to SceneConstants even when the outcome is constant across the slice.
    fn partition_condition(&mut self, expansion: &Expansion, expr: ExprId) -> bool {
        let Some((span, first, lo, hi)) = expansion.domain else {
            return false;
        };
        let Expr::Binary { op, left, right } = self.ast.expression(expr).kind else {
            return false;
        };
        let mut axis = left;
        while let Expr::Name(name) = self.ast.expression(axis).kind {
            let Some(&(value, ty, _)) = expansion.sources.get(&name.symbol) else {
                return false;
            };
            if !self.is(ty.name, "u32") {
                return false;
            }
            axis = value;
        }
        let Expr::Number(Number::Iteration { slot, .. }) = self.ast.expression(axis).kind else {
            return false;
        };
        let Some(limit) = self.known_bound(expansion, right) else {
            return false;
        };
        if first != slot || hi - 1 > i32::MAX as u32 {
            return false;
        }
        let after = limit.saturating_add(1);
        let cuts = match op {
            Binary::Less | Binary::GreaterEqual => [limit, limit],
            Binary::LessEqual | Binary::Greater => [after, after],
            Binary::Equal | Binary::NotEqual => [limit, after],
            _ => return false,
        };
        for cut in cuts {
            if lo < cut && cut < hi {
                self.new_splits.push((span, cut));
            }
        }
        true
    }

    fn scene_array_items(
        &mut self,
        expansion: &mut Expansion,
        base: ExprId,
    ) -> Option<Rc<[ExprId]>> {
        if let Some(items) = expansion.arrays.get(&base) {
            return Some(Rc::clone(items));
        }
        let (length, index) = self.constant(expansion, |constants, source, ast| {
            constants.array(source, ast, base)
        })?;
        let span = self.ast.expression(base).span;
        let index_type = index.map(|index| {
            let Decl::Enum { name, .. } = self.ast.declaration(index).kind else {
                unreachable!("array index type is an enum");
            };
            name
        });
        let items: Rc<[ExprId]> = (0..length)
            .map(|i| {
                let value = self.node(span, Expr::Number(Number::Generated(i)));
                let index =
                    index_type.map_or(value, |ty| self.node(span, Expr::Cast { value, ty }));
                self.node(span, Expr::Index { base, index })
            })
            .collect();
        expansion.arrays.insert(base, Rc::clone(&items));
        Some(items)
    }

    fn known_bound(&self, expansion: &Expansion, expr: ExprId) -> Option<u32> {
        let node = self.ast.expression(expr);
        match node.kind {
            Expr::Number(Number::Generated(value)) => Some(value),
            Expr::Number(Number::Integer | Number::U32) if node.span.file == self.file => {
                let text = self.source.get(node.span.range())?;
                text.strip_suffix("u32").unwrap_or(text).parse().ok()
            }
            _ => expansion.bounds.get(&expr).copied().flatten(),
        }
    }

    fn scene_condition(
        &mut self,
        expansion: &mut Expansion,
        expr: ExprId,
        bindings: &Bindings,
    ) -> Option<bool> {
        let expr = self.substitute(expr, bindings);
        if expansion.in_set
            && let axis = self.shape_axis(expansion, expr)
            && axis != u16::MAX
            && !self.partition_condition(expansion, expr)
        {
            // Instances choose different items.
            expansion.shape_axis = expansion.shape_axis.min(axis);
            return None;
        }
        if let Some(value) = expansion.conditions.get(&expr) {
            return *value;
        }
        let value = self.constant(expansion, |constants, source, ast| {
            constants.condition(source, ast, expr)
        });
        expansion.conditions.insert(expr, value);
        value
    }

    fn range_bound(
        &mut self,
        expansion: &mut Expansion,
        expr: ExprId,
        bindings: &Bindings,
    ) -> Option<u32> {
        let expr = self.substitute(expr, bindings);
        if expansion.in_set
            && let axis = self.shape_axis(expansion, expr)
            && axis != u16::MAX
        {
            // Instances have different shapes.
            expansion.shape_axis = expansion.shape_axis.min(axis);
            return None;
        }
        if let Some(bound) = self.known_bound(expansion, expr) {
            return Some(bound);
        }
        if let Some(value) = expansion.bounds.get(&expr) {
            return *value;
        }
        let value = self.constant(expansion, |constants, source, ast| {
            constants.bound(source, ast, expr)
        });
        expansion.bounds.insert(expr, value);
        value
    }

    fn spawn_tree(&mut self, id: ExprId, entities: Vec<Entity>, constructor: Constructor) {
        let span = self.ast.expression(id).span;
        let Some(root) = entities.first() else { return };
        let root_name = root.name;
        // Short constructors are already cheaper to emit inline.
        #[cfg(feature = "native")]
        let batch_candidate = !self.partial
            && constructor.params.is_empty()
            && (entities.len() >= 16 || !constructor.domains.is_empty());
        #[cfg(feature = "native")]
        if !batch_candidate {
            self.ast
                .expanded_ranges
                .extend(constructor.domains.iter().map(|domain| domain.span));
        }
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
            dims: Default::default(),
            buffer: false,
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
        #[cfg(feature = "native")]
        if batch_candidate {
            self.ast.spawn_constructors.push((
                DeclId::from_index(self.ast.declarations.len()),
                constructor.domains,
            ));
        }
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name: function,
                constant: false,
                inline: false,
                operator: None,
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
