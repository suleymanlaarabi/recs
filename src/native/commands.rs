//! Bind structural command sites to closed-world application and payload plans.
mod transitions;

use transitions::Transition;

use super::{ecs, layout, world};
use crate::ir::{ConstantId, Flow, Key, Operation, Site, StaticKey, Type, ValueId};
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct CommandId(pub usize);

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Action {
    Spawn {
        table: usize,
        defaults: Vec<(DeclId, ConstantId)>,
    },
    Replace {
        tables: Vec<usize>,
    },
    MutationNoop,
    Mutate {
        component: DeclId,
        add: bool,
    },
    Despawn {
        table: Option<usize>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Field {
    pub component: DeclId,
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
    grows: Vec<bool>,
    erases: Vec<bool>,
    spawn: bool,
    despawn: bool,
    despawn_dynamic: bool,
    receiver: bool,
    payloads: bool,
    owned: bool,
    migrates: bool,
    creates_tables: bool,
    pub transitions: Vec<Vec<Transition>>,
}

impl Plan {
    pub fn bind(
        ecs: &ecs::Module<'_>,
        world: &mut world::World,
        layouts: &layout::Layouts,
        sites: &[Site],
        bindings: &[Option<ValueId>],
    ) -> Result<Self, layout::Error> {
        if sites.is_empty() {
            return Ok(Self::default());
        }
        let hir = ecs.hir;
        let mut plan = Self::default();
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
            for index in hir.declarations[prefab.index()].initial_entries.clone() {
                let entry = hir.initial_entries[index as usize];
                let StaticKey::Component(key) = entry.key else {
                    unreachable!("native prefab relation")
                };
                keys.insert(key.index(), entry.value);
            }
            let mut fields = Vec::new();
            for index in entries.clone() {
                let entry = hir.entries[index as usize];
                let Key::Component(component) = entry.key else {
                    unreachable!("native spawn relation")
                };
                keys.insert(component.index(), None);
                if entry.value.is_some() {
                    fields.push(component);
                }
            }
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
                Action::Spawn { table, defaults },
                fields,
            )?;
        }
        let mut queries = HashMap::new();
        let mut actions = Vec::new();
        for site in sites.iter().copied() {
            if plan.sites.contains_key(&site) {
                continue;
            }
            let (fixed, dynamic, fields) = match site {
                Site::Flow(flow) => {
                    let Flow::Despawn(entity, _) = hir.flows[flow.index()].kind else {
                        unreachable!("structural flow");
                    };
                    let tables = plan.receiver_tables(hir, world, bindings, &mut queries, entity);
                    let table = tables.as_deref().and_then(|tables| match tables {
                        &[table] => Some(table),
                        _ => None,
                    });
                    (
                        Some(Action::Despawn { table }),
                        Action::Despawn { table: None },
                        Vec::new(),
                    )
                }
                Site::Value(value) => {
                    let (entity, key, payload, add) = match hir.values[value.index()].operation {
                        Operation::Add(entity, entry) => (entity, entry.key, entry.value, true),
                        Operation::Remove(entity, key) => (entity, key, None, false),
                        _ => unreachable!("structural value"),
                    };
                    let Key::Component(component) = key else {
                        unreachable!("native component command");
                    };
                    let tables = plan
                        .receiver_tables(hir, world, bindings, &mut queries, entity)
                        .unwrap_or_else(|| (0..world.tables.len()).collect());
                    let fixed = tables
                        .iter()
                        .all(|&table| world.tables[table].contains(component) == add)
                        .then(|| {
                            if payload.is_some() {
                                Action::Replace { tables }
                            } else {
                                Action::MutationNoop
                            }
                        });
                    plan.migrates |= fixed.is_none();
                    (
                        fixed,
                        Action::Mutate { component, add },
                        payload.map(|_| component).into_iter().collect(),
                    )
                }
                Site::Declaration(_) => unreachable!("structural declaration"),
            };
            actions.push((site, fixed, dynamic, fields));
        }
        for (site, fixed, dynamic, fields) in actions {
            let action = if plan.migrates {
                dynamic
            } else {
                fixed.unwrap()
            };
            plan.insert(&mut ids, layouts, site, action, fields)?;
        }
        plan.grows.resize(world.tables.len(), false);
        plan.erases.resize(world.tables.len(), false);
        for command in &plan.commands {
            match command.action {
                Action::Spawn { table, .. } => {
                    plan.spawn = true;
                    plan.grows[table] = true;
                }
                Action::Despawn { table } => {
                    plan.despawn = true;
                    if let Some(table) = table {
                        plan.erases[table] = true;
                    } else {
                        plan.despawn_dynamic = true;
                    }
                    plan.receiver = true;
                }
                _ => plan.receiver = true,
            }
            plan.payloads |= !command.fields.is_empty();
            plan.owned |= command.fields.iter().any(|field| field.owned);
        }
        if plan.migrates {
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
        }
        Ok(plan)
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
            world::EntitySource::Spawn(value) => {
                let id = self.sites[&Site::Value(value)];
                let Action::Spawn { table, .. } = self.commands[id.0].action else {
                    unreachable!()
                };
                vec![table]
            }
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
        ids: &mut HashMap<(Action, Vec<DeclId>), CommandId>,
        layouts: &layout::Layouts,
        site: Site,
        action: Action,
        mut components: Vec<DeclId>,
    ) -> Result<(), layout::Error> {
        components.sort_unstable_by_key(|id| id.index());
        let id = match ids.entry((action, components)) {
            std::collections::hash_map::Entry::Occupied(id) => *id.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let (action, components) = entry.key();
                let mut fields = Vec::with_capacity(components.len());
                let mut size = 0;
                let mut align = 1;
                for &component in components {
                    let field = layouts.get(Type::Record(component));
                    let error = || layout::Error::TooLarge(component);
                    let offset = layout::align_up(size, field.align).ok_or_else(error)?;
                    size = offset.checked_add(field.size).ok_or_else(error)?;
                    align = align.max(field.align);
                    fields.push(Field {
                        component,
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
                        .ok_or_else(|| layout::Error::TooLarge(*components.last().unwrap()))?,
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
    pub fn migrates(&self) -> bool {
        self.migrates
    }

    pub fn creates_tables(&self) -> bool {
        self.creates_tables
    }

    pub fn has_spawn(&self) -> bool {
        self.spawn
    }

    pub fn has_despawn(&self) -> bool {
        self.despawn
    }

    pub fn has_dynamic_despawn(&self) -> bool {
        self.despawn_dynamic
    }

    pub fn erases(&self, table: usize) -> bool {
        self.despawn_dynamic || self.erases.get(table).copied().unwrap_or(false)
    }

    pub fn needs_lookup(&self) -> bool {
        self.receiver
    }

    pub fn grows(&self, table: usize) -> bool {
        self.migrates || self.grows.get(table).copied().unwrap_or(false)
    }

    pub fn has_payloads(&self) -> bool {
        self.payloads
    }

    pub fn owns_payloads(&self) -> bool {
        self.owned
    }

    pub fn needs_application_site(&self) -> bool {
        self.spawn
            || self.commands.iter().any(|cmd| {
                matches!(
                    cmd.action,
                    Action::Replace { .. } | Action::MutationNoop | Action::Mutate { .. }
                )
            })
    }
}
