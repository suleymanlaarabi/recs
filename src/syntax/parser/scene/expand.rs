//! Expands scenes and prefabs to entities. Each step has its file in `expand/`.
use super::values::Bindings;
use super::*;
use crate::syntax::{TRANSFORM_PROPERTIES, scene_properties};

mod bindings;
mod exposed;
mod handlers;
mod instance;
mod instantiate;
mod items;
mod meshes;
mod pairs;
mod prefabs;
mod rows;
mod slices;
mod spawn_tree;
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
        let arms = self.expand_prefab_values(&mut scenes);
        if self.ast.engine.is_none()
            && arms.is_empty()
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
            self.number_statics(&mut scenes.roots, |_| false);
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
            if self.anonymous_base(|name| expansion.prefabs.contains_key(&name), scene)
                && matches!(self.ast.declarations[index].kind, Decl::Entity { .. })
            {
                let fresh = self.fresh(scene.name.span);
                if let Decl::Entity { name, .. } = &mut self.ast.declarations[index].kind {
                    *name = fresh;
                }
            }
        }
        self.number_statics(&mut scenes.roots, |name| expansion.prefabs.contains_key(&name));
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
        for (index, &(id, ref scene)) in scenes.spawns.iter().enumerate() {
            let mut entities = Vec::new();
            expansion.constructor = Some(Constructor::default());
            let caller = Scope {
                caller: true,
                ..Scope::default()
            };
            let reports = self.diagnostics.count();
            self.instantiate(&mut expansion, &mut entities, scene, &caller);
            let constructor = expansion.constructor.take().unwrap();
            // A prefab of a value that cannot take these entries reports it
            // only if the value is of a type that accepts it.
            if let Some(&(set, choice)) = arms.get(&index) {
                let errors = self.diagnostics.split_off(reports);
                if !errors.is_empty() {
                    self.ast.spawn_choices[set][choice].errors.extend(errors);
                    continue;
                }
            }
            self.spawn_tree(id, entities, constructor);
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
                        unique: false,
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
}
