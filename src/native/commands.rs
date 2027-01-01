//! Bind structural command sites to closed-world application and payload plans.
mod mutations;
mod transitions;

pub(super) use mutations::{Mutation, MutationEffect, MutationRoute, Mutations, VersionMove};
use transitions::Transition;

use super::{ecs, layout, world};
use crate::ir::{ConstantId, Flow, Key, Operation, Site, StaticKey, Type, ValueId};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct CommandId(pub usize);

/// A statically live entity with invariant presence needs no deferred no-op.
/// A command in any publication can defeat either proof.
pub(super) fn noops(
    hir: &crate::ir::Hir,
    sites: &[Site],
    bindings: &[Option<ValueId>],
) -> HashSet<Site> {
    if sites.iter().any(|site| matches!(site, Site::Flow(_))) {
        return HashSet::new();
    }
    let mut mutations = HashSet::new();
    let mut candidates = Vec::new();
    for &site in sites {
        let Site::Value(value) = site else {
            continue;
        };
        let (entity, key, add, payload) = match hir.values[value.index()].operation {
            Operation::Add(entity, entry) => (entity, entry.key, true, entry.value.is_some()),
            Operation::Remove(entity, key) => (entity, key, false, false),
            _ => continue,
        };
        let Key::Component(component) = key else {
            continue;
        };
        mutations.insert((component, add));
        if !payload
            && let world::EntitySource::Static(entity) = world::entity_source(hir, bindings, entity)
        {
            candidates.push((site, entity, component, add));
        }
    }
    candidates
        .into_iter()
        .filter_map(|(site, entity, component, add)| {
            (!mutations.contains(&(component, !add))
                && hir.declarations[entity.index()]
                    .initial_entries
                    .clone()
                    .any(|raw| {
                        hir.initial_entries[raw as usize].key == StaticKey::Component(component)
                    })
                    == add)
                .then_some(site)
        })
        .collect()
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Action {
    Spawn {
        table: usize,
        defaults: Vec<(DeclId, ConstantId)>,
        pairs: Vec<SpawnPair>,
    },
    Mutate {
        component: DeclId,
        add: bool,
    },
    Pair {
        relation: DeclId,
        add: bool,
        check_source: bool,
        check_target: bool,
    },
    Despawn,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SpawnPair {
    Prepared(DeclId, DeclId, Option<ConstantId>),
    Override(DeclId, u32, bool),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Payload {
    Component(usize),
    Target(u32),
    Pair(usize, u32),
}

impl Payload {
    pub fn ty(self) -> Type {
        match self {
            Self::Component(id) | Self::Pair(id, _) => Type::Record(DeclId::from_index(id)),
            Self::Target(_) => Type::Entity,
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Component(id) => format!("c{id}"),
            Self::Target(index) => format!("t{index}"),
            Self::Pair(_, index) => format!("p{index}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Field {
    pub key: Payload,
    pub offset: u64,
    pub owned: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Command {
    pub action: Action,
    pub fields: Vec<Field>,
    pub size: u64,
    pub align: u64,
}

#[derive(Default, Debug, Eq, PartialEq)]
pub(super) struct Plan {
    pub commands: Vec<Command>,
    pub sites: HashMap<Site, CommandId>,
    erases: Vec<bool>,
    spawn: bool,
    despawn: bool,
    receiver: bool,
    payloads: bool,
    owned: bool,
    creates_tables: bool,
    exclusive: Vec<Vec<DeclId>>,
    unstable_components: HashSet<DeclId>,
    mutated: HashSet<DeclId>,
    /// Tables whose first rows a command can move, rewrite or erase.
    unsettled: Vec<bool>,
    transitions: Vec<Vec<Transition>>,
}

impl Plan {
    pub fn bind(
        ecs: &ecs::Module<'_>,
        world: &mut world::World,
        layouts: &layout::Layouts,
        sites: &[Site],
        bindings: &[Option<ValueId>],
        sources: &world::Sources,
    ) -> Result<Self, layout::Error> {
        let hir = ecs.hir;
        let mut plan = Self {
            exclusive: hir.exclusions.clone(),
            ..Self::default()
        };
        if sites.is_empty() {
            return Ok(plan);
        }
        let can_despawn = sites.iter().any(|site| matches!(site, Site::Flow(_)));
        let check = |value| {
            can_despawn
                || matches!(
                    world::entity_source(hir, bindings, value),
                    world::EntitySource::Dynamic
                )
        };

        let mut ids = HashMap::new();
        let mut archetypes: BTreeMap<_, _> = world
            .tables
            .iter()
            .enumerate()
            .map(|(id, table)| (table.signature.iter().map(|key| key.index()).collect(), id))
            .collect();
        // Compile every spawn composition before deciding which component
        // operations can execute without a table transition.
        for site in sites.iter().copied() {
            let Site::Value(value) = site else { continue };
            let Operation::Spawn(prefab, ref entries) = hir.values[value.index()].operation else {
                continue;
            };
            let mut keys = BTreeMap::new();
            let mut prepared_pairs = BTreeMap::new();
            let mut pairs = Vec::new();
            for entry in hir.spawn_template(prefab) {
                match entry.key {
                    StaticKey::Component(key) => {
                        keys.insert(key.index(), entry.value);
                    }
                    StaticKey::Pair(relation, target) => {
                        prepared_pairs.insert(
                            (relation.index(), target.index()),
                            SpawnPair::Prepared(relation, target, entry.value),
                        );
                    }
                }
            }
            let mut fields = Vec::new();
            for (ordinal, index) in entries.clone().enumerate() {
                let entry = hir.entries[index as usize];
                let ordinal = ordinal as u32;
                match entry.key {
                    Key::Component(component) => {
                        keys.insert(component.index(), None);
                        if entry.value.is_some() {
                            fields.push(Payload::Component(component.index()));
                        }
                    }
                    Key::Pair { relation, target } => {
                        if let world::EntitySource::Static(target) =
                            world::entity_source(hir, bindings, target)
                        {
                            prepared_pairs.remove(&(relation.index(), target.index()));
                        }
                        fields.push(Payload::Target(ordinal));
                        if entry.value.is_some() {
                            fields.push(Payload::Pair(relation.index(), ordinal));
                        }
                        pairs.push(SpawnPair::Override(
                            relation,
                            ordinal,
                            entry.value.is_some(),
                        ));
                    }
                }
            }
            let pairs = prepared_pairs.into_values().chain(pairs).collect();
            let signature: Vec<_> = keys.keys().copied().collect();
            let table = world.intern_table(hir, &mut archetypes, &signature);
            let defaults = keys
                .into_iter()
                .filter_map(|(key, value)| value.map(|value| (DeclId::from_index(key), value)))
                .collect();
            plan.insert(
                &mut ids,
                layouts,
                site,
                Action::Spawn {
                    table,
                    defaults,
                    pairs,
                },
                fields,
            )?;
        }
        let mut queries = HashMap::new();
        for site in sites.iter().copied() {
            if plan.sites.contains_key(&site) {
                continue;
            }
            let (action, fields) = match site {
                Site::Flow(flow) => {
                    let Flow::Despawn(entity, _) = hir.flows[flow.index()].kind else {
                        unreachable!("structural flow")
                    };
                    let tables = plan.reached(hir, world, bindings, sources, &mut queries, entity);
                    plan.unsettle(&tables);
                    (Action::Despawn, Vec::new())
                }
                Site::Value(value) => {
                    let (entity, key, payload, add) = match hir.values[value.index()].operation {
                        Operation::Add(entity, entry) => (entity, entry.key, entry.value, true),
                        Operation::Remove(entity, key) => (entity, key, None, false),
                        _ => unreachable!("structural value"),
                    };
                    let component = match key {
                        Key::Component(component) => component,
                        Key::Pair { relation, target } => {
                            let mut fields = vec![Payload::Target(0)];
                            if payload.is_some() {
                                fields.push(Payload::Pair(relation.index(), 0));
                            }
                            plan.insert(
                                &mut ids,
                                layouts,
                                site,
                                Action::Pair {
                                    relation,
                                    add,
                                    check_source: add && check(entity),
                                    check_target: add && check(target),
                                },
                                fields,
                            )?;
                            continue;
                        }
                    };
                    let mut tables =
                        plan.reached(hir, world, bindings, sources, &mut queries, entity);
                    if !add {
                        // Elsewhere the component was added first, by a
                        // command that reaches the original table.
                        tables.retain(|&table| world.tables[table].contains(component));
                    }
                    plan.unsettle(&tables);
                    plan.mutated.insert(component);
                    // Before an entity's first migration it must match a command
                    // in its original table. Later moves can only introduce keys
                    // named by a mutation, even across publication boundaries.
                    plan.unstable_components.insert(component);
                    for &table in &tables {
                        plan.unstable_components
                            .extend(&world.tables[table].signature);
                    }
                    (
                        Action::Mutate { component, add },
                        payload
                            .map(|_| Payload::Component(component.index()))
                            .into_iter()
                            .collect(),
                    )
                }
                Site::Declaration(_) => unreachable!("structural declaration"),
            };
            plan.insert(&mut ids, layouts, site, action, fields)?;
        }
        plan.seed_tag_transitions(hir, world, &mut archetypes);
        plan.erases.resize(world.tables.len(), false);
        for command in &plan.commands {
            match command.action {
                Action::Spawn {
                    table, ref pairs, ..
                } => {
                    plan.spawn = true;
                    plan.unstable_components
                        .extend(&world.tables[table].signature);
                    plan.receiver |= pairs
                        .iter()
                        .any(|pair| can_despawn || matches!(pair, SpawnPair::Override(..)));
                }
                Action::Despawn => {
                    plan.despawn = true;
                    plan.receiver = true;
                }
                Action::Pair {
                    check_source,
                    check_target,
                    ..
                } => plan.receiver |= check_source || check_target,
                _ => plan.receiver = true,
            }
            plan.payloads |= !command.fields.is_empty();
            plan.owned |= command.fields.iter().any(|field| field.owned);
        }
        for command in &plan.commands {
            if let Action::Mutate { component, add } = command.action {
                for (table, storage) in world.tables.iter().enumerate() {
                    plan.erases[table] |= storage.contains(component) != add;
                }
            }
        }
        plan.bind_transitions(world, &archetypes);
        plan.creates_tables =
            plan.commands
                .iter()
                .zip(&plan.transitions)
                .any(|(command, edges)| {
                    matches!(command.action, Action::Mutate { .. })
                        && edges.len() < world.tables.len()
                });

        Ok(plan)
    }

    /// The original tables of the entities that a command can receive.
    fn reached(
        &self,
        hir: &crate::ir::Hir,
        world: &world::World,
        bindings: &[Option<ValueId>],
        sources: &world::Sources,
        queries: &mut HashMap<crate::ir::QueryId, Vec<usize>>,
        entity: ValueId,
    ) -> Vec<usize> {
        self.receiver_tables(hir, world, bindings, queries, entity)
            .or_else(|| {
                sources
                    .tables(hir, world, bindings, |spawn| self.spawned(spawn), entity)
                    .map(|tables| tables.into_iter().collect())
            })
            .unwrap_or_else(|| (0..world.tables.len()).collect())
    }

    /// The table where a spawn puts its entity.
    pub fn spawned(&self, spawn: ValueId) -> Option<usize> {
        let id = self.sites.get(&Site::Value(spawn))?;
        match self.commands[id.0].action {
            Action::Spawn { table, .. } => Some(table),
            _ => None,
        }
    }

    fn unsettle(&mut self, tables: &[usize]) {
        for &table in tables {
            if self.unsettled.len() <= table {
                self.unsettled.resize(table + 1, false);
            }
            self.unsettled[table] = true;
        }
    }

    fn receiver_tables(
        &self,
        hir: &crate::ir::Hir,
        world: &world::World,
        bindings: &[Option<ValueId>],
        queries: &mut HashMap<crate::ir::QueryId, Vec<usize>>,
        entity: ValueId,
    ) -> Option<Vec<usize>> {
        Some(match world::entity_source(hir, bindings, entity) {
            world::EntitySource::Static(entity) => vec![world.location(entity).table],
            world::EntitySource::Spawn(value) => vec![self.spawned(value)?],
            world::EntitySource::Row(local) => {
                let crate::ir::Origin::Query(query, _) = hir.locals[local.index()].origin else {
                    unreachable!()
                };
                queries
                    .entry(query)
                    .or_insert_with(|| world.matches(hir, query))
                    .clone()
            }
            world::EntitySource::Dynamic => return None,
        })
    }

    fn insert(
        &mut self,
        ids: &mut HashMap<(Action, Vec<Payload>), CommandId>,
        layouts: &layout::Layouts,
        site: Site,
        action: Action,
        mut components: Vec<Payload>,
    ) -> Result<(), layout::Error> {
        components.sort_unstable();
        let id = match ids.entry((action, components)) {
            std::collections::hash_map::Entry::Occupied(id) => *id.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let (action, components) = entry.key();
                let mut fields = Vec::with_capacity(components.len());
                let mut size = 0;
                let mut align = 1;
                let error = || {
                    layout::Error::TooLarge(match action {
                        Action::Pair { relation, .. } => *relation,
                        _ => components
                            .iter()
                            .find_map(|&key| match key.ty() {
                                Type::Record(id) => Some(id),
                                _ => None,
                            })
                            .unwrap_or(DeclId::from_index(0)),
                    })
                };
                for &key in components {
                    let field = layouts.get(key.ty());
                    let offset = layout::align_up(size, field.align).ok_or_else(error)?;
                    size = offset.checked_add(field.size).ok_or_else(error)?;
                    align = align.max(field.align);
                    fields.push(Field {
                        key,
                        offset,
                        owned: field.owned,
                    });
                }
                let id = CommandId(self.commands.len());
                self.commands.push(Command {
                    action: action.clone(),
                    fields,
                    size: layout::align_up(size, align)
                        .filter(|&size| size <= i64::MAX as u64)
                        .ok_or_else(error)?,
                    align,
                });
                entry.insert(id);
                id
            }
        };
        self.sites.insert(site, id);
        Ok(())
    }
}

pub(super) fn site_order(site: &Site) -> (u8, usize) {
    match *site {
        Site::Flow(id) => (0, id.index()),
        Site::Value(id) => (1, id.index()),
        Site::Declaration(id) => (2, id.index()),
    }
}

impl Plan {
    pub fn fixed_membership(&self, component: DeclId) -> bool {
        !self.despawn && !self.unstable_components.contains(&component)
    }

    /// Whether the first rows of a table keep their place and their components.
    pub fn settled(&self, table: usize) -> bool {
        !self.unsettled.get(table).copied().unwrap_or(false)
    }

    /// Whether a command names this component.
    pub fn mutates(&self, component: DeclId) -> bool {
        self.mutated.contains(&component)
    }

    pub fn creates_tables(&self) -> bool {
        self.creates_tables
    }

    /// Whether `filters` require two components that exclude each other.
    pub fn excluded(&self, filters: &[(DeclId, Filter)]) -> bool {
        self.exclusive.iter().any(|group| {
            group
                .iter()
                .filter(|&&component| {
                    filters.iter().any(|&(key, filter)| {
                        key == component && !matches!(filter, Filter::Excluded | Filter::Optional)
                    })
                })
                .count()
                > 1
        })
    }

    /// Whether some entity can ever pass all of `filters`. An entity starts in
    /// an initial or spawned table and only gains what a command adds.
    pub fn can_match(&self, world: &world::World, filters: &[(DeclId, Filter)]) -> bool {
        let mut added = HashSet::new();
        let mut removed = HashSet::new();
        for command in &self.commands {
            match command.action {
                Action::Mutate { component, add } => {
                    if add {
                        added.insert(component);
                    } else {
                        removed.insert(component);
                    }
                }
                Action::Pair { relation, add, .. } => {
                    if add {
                        added.insert(relation);
                    } else {
                        removed.insert(relation);
                    }
                }
                Action::Spawn { ref pairs, .. } => {
                    added.extend(pairs.iter().map(|pair| match *pair {
                        SpawnPair::Prepared(relation, ..) | SpawnPair::Override(relation, ..) => {
                            relation
                        }
                    }));
                }
                Action::Despawn => {}
            }
        }
        world.tables.iter().any(|table| {
            filters.iter().all(|&(component, filter)| match filter {
                Filter::Excluded => !table.contains(component) || removed.contains(&component),
                Filter::Optional => true,
                _ => table.contains(component) || added.contains(&component),
            })
        })
    }

    pub fn has_spawn(&self) -> bool {
        self.spawn
    }

    pub fn has_despawn(&self) -> bool {
        self.despawn
    }

    pub fn erases(&self, table: usize) -> bool {
        self.despawn || self.erases.get(table).copied().unwrap_or(false)
    }

    pub fn needs_lookup(&self) -> bool {
        self.receiver
    }

    pub fn has_payloads(&self) -> bool {
        self.payloads
    }

    pub fn owns_payloads(&self) -> bool {
        self.owned
    }

    pub fn needs_application_site(&self) -> bool {
        self.spawn
            || self
                .commands
                .iter()
                .any(|cmd| matches!(cmd.action, Action::Mutate { .. } | Action::Pair { .. }))
    }
}
