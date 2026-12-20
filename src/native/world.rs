//! Closed-world storage and binding plans. Only used columns reach C emission.
mod cardinality;
mod fields;
mod identity;
mod initial;
mod lookup;
mod small_scan;
mod usage;
pub(super) use identity::{Ranks, Segment, Shape};
pub(super) use initial::Initial;
pub(super) use small_scan::SmallScan;
pub(super) use usage::{Availability, ColumnUse, Handles, QueryRows, Route, WorldUse};

use super::layout::{Error, Layouts};
use crate::ir::{
    BindingKind, ConstantId, DeclarationKind, Hir, LocalId, Match, Operation, Origin, Place,
    QueryId, StaticKey, Type, ValueId,
};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::BTreeMap;

pub(super) const STATIC_HANDLE_BASE: u64 = 1u64 << 32;
pub(super) const SLOT_CAPACITY: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Location {
    pub table: usize,
    pub row: u32,
    pub index: u32,
}

impl Location {
    pub fn handle(self) -> u64 {
        STATIC_HANDLE_BASE | u64::from(self.index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Copies {
    pub start: usize,
    pub width: usize,
    pub end: usize,
}

#[derive(Debug, PartialEq)]
pub(super) struct Column {
    pub component: DeclId,
    pub values: Vec<ConstantId>,
    pub copies: Vec<Copies>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Table {
    pub signature: Vec<DeclId>,
    pub entities: Vec<DeclId>,
    pub columns: Vec<Column>,
    /// Arithmetic row and slot mappings of the initial rows, unless irregular.
    pub identity: Option<Vec<Segment>>,
}

impl Table {
    pub fn contains(&self, component: DeclId) -> bool {
        self.signature_index(component).is_ok()
    }

    pub fn signature_index(&self, component: DeclId) -> Result<usize, usize> {
        self.signature
            .binary_search_by_key(&component.index(), |key| key.index())
    }

    pub fn column(&self, component: DeclId) -> Option<&Column> {
        self.columns
            .binary_search_by_key(&component.index(), |col| col.component.index())
            .ok()
            .map(|index| &self.columns[index])
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct World {
    pub entities: Vec<DeclId>,
    pub locations: Vec<Option<Location>>,
    pub tables: Vec<Table>,
    pub dynamic: bool,
}

impl World {
    pub fn plan(
        ecs: &super::ecs::Module<'_>,
        layouts: &Layouts,
        dynamic: bool,
    ) -> Result<Self, Error> {
        let hir = ecs.hir;
        let mut world = Self {
            entities: Vec::with_capacity(ecs.world_slots() - hir.declarations.len()),
            locations: vec![None; ecs.world_slots()],
            tables: Vec::new(),
            dynamic,
        };
        let mut archetypes = BTreeMap::new();
        let mut identities: Vec<identity::Builder> = Vec::new();
        let mut entries = Vec::new();
        let mut signature = Vec::new();
        for instance in ecs.rows() {
            let id = instance.id;
            let index = id.index();
            let slot = u32::try_from(world.entities.len())
                .ok()
                .filter(|&slot| slot < SLOT_CAPACITY)
                .ok_or(Error::WorldTooLarge(instance.template))?;
            let table = if id == instance.template {
                entries.clear();
                for index in instance.entries.clone() {
                    let entry = hir.initial_entries[index as usize];
                    if let StaticKey::Component(key) = entry.key {
                        entries.push((key, entry.value));
                    }
                }
                entries.sort_unstable_by_key(|(key, _)| key.index());
                signature.clear();
                signature.extend(entries.iter().map(|(key, _)| key.index()));
                let table = world.intern_table(hir, &mut archetypes, &signature);
                let values = entries.iter().filter_map(|(_, value)| *value);
                for (column, value) in world.tables[table].columns.iter_mut().zip(values) {
                    column.values.push(value);
                }
                table
            } else {
                // A fixed-shape loop cannot change table membership.
                let template = world.location(instance.template);
                let storage = &mut world.tables[template.table];
                // The first repeated row of each table closes its template.
                // Reserve all copies at once and double the initialized prefix.
                let at = storage.entities.len();
                if storage
                    .columns
                    .first()
                    .is_some_and(|col| col.values.len() == at)
                {
                    let start = template.row as usize;
                    let width = at - start;
                    let end = start + width * instance.copies();
                    for column in &mut storage.columns {
                        column.copies.push(Copies { start, width, end });
                        let values = &mut column.values;
                        values.reserve(end - at);
                        while values.len() < end {
                            let n = (values.len() - start).min(end - values.len());
                            values.extend_from_within(start..start + n);
                        }
                    }
                }
                for (entry, value) in instance.patches() {
                    if let StaticKey::Component(key) = hir.initial_entries[entry as usize].key {
                        let column = storage
                            .columns
                            .binary_search_by_key(&key.index(), |c| c.component.index())
                            .unwrap();
                        storage.columns[column].values[storage.entities.len()] = value;
                    }
                }
                template.table
            };
            let storage = &mut world.tables[table];
            let row = storage.entities.len() as u32;
            if identities.len() <= table {
                identities.resize_with(table + 1, Default::default);
            }
            identities[table].push(row, slot, instance.repeat);
            storage.entities.push(id);
            world.entities.push(id);
            world.locations[index] = Some(Location {
                table,
                row,
                index: slot,
            });
        }
        identities.resize_with(world.tables.len(), Default::default);
        for (table, identity) in world.tables.iter_mut().zip(identities) {
            table.identity = identity.finish();
        }
        for table in &world.tables {
            for column in &table.columns {
                let stride = layouts.get(Type::Record(column.component)).size;
                if stride > i64::MAX as u64 / (table.entities.len() as u64) {
                    return Err(Error::WorldTooLarge(table.entities[0]));
                }
            }
        }
        Ok(world)
    }

    pub fn intern_table(
        &mut self,
        hir: &Hir,
        archetypes: &mut BTreeMap<Vec<usize>, usize>,
        signature: &[usize],
    ) -> usize {
        if let Some(&table) = archetypes.get(signature) {
            return table;
        }
        let table = self.tables.len();
        let signature: Vec<_> = signature.iter().copied().map(DeclId::from_index).collect();
        let columns = signature
            .iter()
            .filter_map(|&component| {
                matches!(
                    hir.declaration_info[component.index()].kind,
                    DeclarationKind::Component
                )
                .then_some(Column {
                    component,
                    values: Vec::new(),
                    copies: Vec::new(),
                })
            })
            .collect();
        archetypes.insert(signature.iter().map(|id| id.index()).collect(), table);
        self.tables.push(Table {
            signature,
            entities: Vec::new(),
            columns,
            identity: None,
        });
        table
    }

    pub fn location(&self, entity: DeclId) -> Location {
        self.locations[entity.index()].expect("static entity slot")
    }

    pub fn matches(&self, hir: &Hir, query: QueryId) -> Vec<usize> {
        let terms = hir.queries[query.index()].terms.clone();
        let terms = &hir.terms[terms.start as usize..terms.end as usize];
        self.tables
            .iter()
            .enumerate()
            .filter_map(|(index, table)| {
                terms
                    .iter()
                    .all(|term| match (term.selector, term.filter) {
                        (Match::Source | Match::Pair { .. }, _) | (_, Filter::Optional) => true,
                        (Match::Component(id), _) if projection(hir, id) => true,
                        (Match::Component(id), filter) => {
                            table.contains(id) != (filter == Filter::Excluded)
                        }
                    })
                    .then_some(index)
            })
            .collect()
    }
}

pub(super) fn projection(hir: &Hir, id: DeclId) -> bool {
    matches!(
        hir.declaration_info[id.index()].kind,
        DeclarationKind::Projection
    )
}

pub(super) fn projection_terms(hir: &Hir, query: QueryId) -> Box<[(DeclId, Filter)]> {
    hir.queries[query.index()]
        .terms
        .clone()
        .filter_map(|term| {
            let term = hir.terms[term as usize];
            match term.selector {
                Match::Component(id) if projection(hir, id) => Some((id, term.filter)),
                _ => None,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Binding {
    Source,
    Column(DeclId),
    PairData { relation: DeclId, term: u32 },
    PairTarget(u32),
}

impl Binding {
    pub fn of(hir: &Hir, index: u32) -> Self {
        let binding = hir.bindings[index as usize];
        match binding.kind {
            BindingKind::Source => Self::Source,
            BindingKind::Data => match hir.terms[binding.term as usize].selector {
                Match::Component(id) => Self::Column(id),
                Match::Pair { relation, .. } => Self::PairData {
                    relation,
                    term: binding.term,
                },
                Match::Source => unreachable!("data binding term"),
            },
            BindingKind::Target => Self::PairTarget(binding.term),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PairTerm {
    pub index: u32,
    pub relation: DeclId,
    pub target: Option<DeclId>,
    pub filter: Filter,
}

pub(super) fn pair_terms(hir: &Hir, query: QueryId) -> Box<[PairTerm]> {
    hir.queries[query.index()]
        .terms
        .clone()
        .filter_map(|index| {
            let term = hir.terms[index as usize];
            match term.selector {
                Match::Pair { relation, target } => Some(PairTerm {
                    index,
                    relation,
                    target,
                    filter: term.filter,
                }),
                _ => None,
            }
        })
        .collect()
}

pub(super) fn pair_driver(hir: &Hir, query: QueryId, pairs: &[PairTerm]) -> bool {
    matches!(pairs, [term] if matches!(term.filter, Filter::Required | Filter::Changed))
        && hir.queries[query.index()]
            .terms
            .clone()
            .all(|index| !matches!(hir.terms[index as usize].selector, Match::Component(_)))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EntitySource {
    Static(DeclId),
    Row(LocalId),
    Spawn(ValueId),
    Dynamic,
}

pub(super) fn entity_source(
    hir: &Hir,
    bindings: &[Option<ValueId>],
    mut id: ValueId,
) -> EntitySource {
    use crate::ir::Constant;
    loop {
        match hir.values[id.index()].operation {
            Operation::Literal(Constant::Entity(entity)) => return EntitySource::Static(entity),
            Operation::Spawn(..) => return EntitySource::Spawn(id),
            Operation::Global(decl) => {
                return match hir.declaration_info[decl.index()].kind {
                    DeclarationKind::Entity => EntitySource::Static(decl),
                    DeclarationKind::Global { mutable: false } => {
                        let init = hir.declarations[decl.index()]
                            .initial_value
                            .expect("prepared entity global");
                        let Constant::Entity(entity) = hir.constants[init.index()] else {
                            unreachable!("entity global type")
                        };
                        EntitySource::Static(entity)
                    }
                    _ => EntitySource::Dynamic,
                };
            }
            Operation::Local(local) => {
                let info = hir.locals[local.index()];
                match info.origin {
                    Origin::Query(_, binding)
                        if matches!(hir.bindings[binding as usize].kind, BindingKind::Source) =>
                    {
                        return EntitySource::Row(local);
                    }
                    Origin::Owned
                        if matches!(info.place, Place::Addressable { mutable: false, .. }) =>
                    {
                        id = bindings[local.index()].expect("owned entity initializer");
                    }
                    _ => return EntitySource::Dynamic,
                }
            }
            _ => return EntitySource::Dynamic,
        }
    }
}

pub(super) fn record(ty: Type) -> DeclId {
    match ty {
        Type::Record(id) => id,
        _ => unreachable!("verified component type"),
    }
}
