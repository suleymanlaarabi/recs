//! Closed-world storage and binding plans. Only used columns reach C emission.
mod initial;
mod small_scan;
pub(super) use initial::Initial;
pub(super) use small_scan::SmallScan;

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

#[derive(Debug, PartialEq)]
pub(super) struct Column {
    pub component: DeclId,
    pub values: Vec<ConstantId>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Table {
    pub signature: Vec<DeclId>,
    pub entities: Vec<DeclId>,
    pub columns: Vec<Column>,
}

impl Table {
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
}

impl World {
    pub fn plan(hir: &Hir, layouts: &Layouts) -> Result<Self, Error> {
        let mut world = Self {
            entities: Vec::new(),
            locations: vec![None; hir.declarations.len()],
            tables: Vec::new(),
        };
        let mut archetypes = BTreeMap::new();
        let mut entries = Vec::new();
        let mut signature = Vec::new();
        for (index, info) in hir.declaration_info.iter().enumerate() {
            if !matches!(info.kind, DeclarationKind::Entity) {
                continue;
            }
            let id = DeclId::from_index(index);
            let slot = u32::try_from(world.entities.len())
                .ok()
                .filter(|&slot| slot < SLOT_CAPACITY)
                .ok_or(Error::WorldTooLarge(id))?;
            let entity = &hir.declarations[index];
            entries.clear();
            for entry in entity.initial_entries.clone() {
                let entry = hir.initial_entries[entry as usize];
                let StaticKey::Component(key) = entry.key else {
                    unreachable!("native support excludes initial relations");
                };
                entries.push((key, entry.value));
            }
            entries.sort_unstable_by_key(|(key, _)| key.index());
            signature.clear();
            signature.extend(entries.iter().map(|(key, _)| key.index()));
            let table = match archetypes.get(&signature) {
                Some(&table) => table,
                None => {
                    let columns = entries
                        .iter()
                        .filter(|(_, initial)| initial.is_some())
                        .map(|&(component, _)| Column {
                            component,
                            values: Vec::new(),
                        })
                        .collect();
                    let table = world.tables.len();
                    world.tables.push(Table {
                        signature: signature.iter().copied().map(DeclId::from_index).collect(),
                        entities: Vec::new(),
                        columns,
                    });
                    archetypes.insert(signature.clone(), table);
                    table
                }
            };
            let storage = &mut world.tables[table];
            let row = storage.entities.len() as u32;
            for (column, (_, value)) in storage
                .columns
                .iter_mut()
                .zip(entries.iter().filter(|(_, value)| value.is_some()))
            {
                column.values.push(value.unwrap());
            }
            storage.entities.push(id);
            world.entities.push(id);
            world.locations[index] = Some(Location {
                table,
                row,
                index: slot,
            });
        }
        for table in &world.tables {
            for column in &table.columns {
                let stride = layouts.get(Type::Record(column.component)).size;
                if stride > i64::MAX as u64 / (table.entities.len() as u64) {
                    return Err(Error::WorldTooLarge(*table.entities.last().unwrap()));
                }
            }
        }
        Ok(world)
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
                        (Match::Source, _) | (_, Filter::Optional) => true,
                        (Match::Component(id), filter) => {
                            table
                                .signature
                                .binary_search_by_key(&id.index(), |key| key.index())
                                .is_ok()
                                != (filter == Filter::Excluded)
                        }
                        _ => unreachable!("unsupported native query term"),
                    })
                    .then_some(index)
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Binding {
    Source,
    Column(DeclId),
}

impl Binding {
    pub fn of(hir: &Hir, index: u32) -> Self {
        let binding = hir.bindings[index as usize];
        match binding.kind {
            BindingKind::Source => Self::Source,
            BindingKind::Data => {
                let Match::Component(id) = hir.terms[binding.term as usize].selector else {
                    unreachable!("unsupported native query binding");
                };
                Self::Column(id)
            }
            BindingKind::Target => unreachable!("unsupported native query target"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EntitySource {
    Static(DeclId),
    Row(LocalId),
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

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Route {
    Missing,
    Dense { table: usize, first: u64 },
    Located(Box<[usize]>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Availability {
    Never,
    Always,
    Mixed,
}

#[derive(Debug, PartialEq)]
pub(super) struct ScanColumn {
    pub component: DeclId,
    pub availability: Availability,
    pub address: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Handles {
    Unused,
    Dense(LocalId),
    Indirect(LocalId),
}

#[derive(Debug, PartialEq)]
pub(super) struct ScanUse {
    pub source: Handles,
    pub columns: Vec<ScanColumn>,
    pub small: Option<SmallScan>,
}

impl ScanUse {
    pub fn column(&self, component: DeclId) -> &ScanColumn {
        let index = self
            .columns
            .binary_search_by_key(&component.index(), |col| col.component.index())
            .expect("planned scan column");
        &self.columns[index]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
pub(super) enum ColumnUse {
    #[default]
    Unused,
    Point,
    Scan,
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct WorldUse {
    pub columns: Vec<Vec<ColumnUse>>,
    pub writers: Vec<bool>,
    pub initial: Vec<Vec<Initial>>,
    pub locations: bool,
    pub location_rows: bool,
    pub routes: Vec<Option<(Route, bool)>>,
    pub locals: Vec<bool>,
    pub scans: Vec<ScanUse>,
    pub entity_arrays: Vec<bool>,
}

impl World {
    pub fn first_handle(&self, table: usize) -> Option<u64> {
        let entities = &self.tables[table].entities;
        let first = self.location(*entities.first()?).handle();
        let last = self.location(*entities.last()?).handle();
        (last - first + 1 == entities.len() as u64).then_some(first)
    }

    fn route(&self, tables: Vec<usize>) -> Route {
        match tables.as_slice() {
            [] => Route::Missing,
            &[table] if let Some(first) = self.first_handle(table) => Route::Dense { table, first },
            _ => Route::Located(tables.into_boxed_slice()),
        }
    }
}

impl WorldUse {
    pub fn plan(hir: &Hir, module: &super::low::Module<'_>) -> Self {
        use super::loans::Pointer;
        use super::low::{Address, Exit, Op, Presence, Storage};
        let world = &module.world;
        let mut result = Self {
            columns: world
                .tables
                .iter()
                .map(|table| vec![ColumnUse::Unused; table.columns.len()])
                .collect(),
            routes: (0..module.records.len()).map(|_| None).collect(),
            writers: vec![false; module.records.len()],
            locals: vec![false; module.local_types.len()],
            entity_arrays: vec![false; world.tables.len()],
            ..Self::default()
        };
        for place in &module.places {
            if let Address::Local(local) = place.address {
                result.locals[local.index()] = true;
            }
        }
        for step in &module.steps {
            let mut place = match step.op {
                Op::Store(place, _) => place,
                Op::Borrow(temp, place, _) if module.references[temp.0] == Storage::Exclusive => {
                    place
                }
                _ => continue,
            };
            loop {
                match module.places[place.0].address {
                    Address::Field(base, _) => place = base,
                    Address::Local(local) => {
                        if let (Origin::Query(..) | Origin::Presence(_), Type::Record(component)) = (
                            hir.locals[local.index()].origin,
                            module.local_types[local.index()],
                        ) {
                            result.writers[component.index()] = true;
                        }
                        break;
                    }
                    Address::Global(_) => break,
                }
            }
        }
        for (&(_, _, alias), checks) in &module.loans.checks {
            if let Some(alias) = alias {
                result.locals[alias.index()] = true;
            }
            for check in checks {
                if let Pointer::Local(local) = check.first {
                    result.locals[local.index()] = true;
                }
            }
        }
        for arg in module.loans.arguments.values() {
            if let Pointer::Local(local) = arg.pointer {
                result.locals[local.index()] = true;
            }
        }
        let mut dynamic = vec![None; module.records.len()];
        let mut scan_columns = vec![BTreeMap::new(); module.scans.len()];
        for block in &module.blocks {
            if let Exit::Present { input, alias, .. } = block.exit {
                let component = record(module.local_types[alias.index()]);
                let address = result.locals[alias.index()];
                match input {
                    Presence::Static(_, Some(at)) if address => {
                        result.use_column(world, at.table, component, ColumnUse::Point)
                    }
                    Presence::Dynamic(_) => {
                        *dynamic[component.index()].get_or_insert(false) |= address;
                    }
                    Presence::Scan { scan, .. } => {
                        *scan_columns[scan].entry(component.index()).or_insert(false) |= address;
                    }
                    Presence::Static(..) => {}
                }
            }
        }
        for (scan, mut columns) in module.scans.iter().zip(scan_columns) {
            let mut handles = Handles::Unused;
            for &(local, binding) in &scan.bindings {
                if !result.locals[local.index()] {
                    continue;
                }
                match binding {
                    Binding::Column(component) => {
                        columns.insert(component.index(), true);
                    }
                    Binding::Source
                        if scan
                            .tables
                            .iter()
                            .all(|&table| world.first_handle(table).is_some()) =>
                    {
                        handles = Handles::Dense(local);
                    }
                    Binding::Source => {
                        handles = Handles::Indirect(local);
                        for &table in scan.tables.iter() {
                            result.entity_arrays[table] = true;
                        }
                    }
                }
            }
            let columns = columns
                .into_iter()
                .map(|(index, address)| {
                    let component = DeclId::from_index(index);
                    let mut present = 0;
                    for &table in scan.tables.iter() {
                        if world.tables[table].column(component).is_some() {
                            present += 1;
                            if address {
                                result.use_column(world, table, component, ColumnUse::Scan);
                            }
                        }
                    }
                    let availability = match present {
                        0 => Availability::Never,
                        n if n == scan.tables.len() => Availability::Always,
                        _ => Availability::Mixed,
                    };
                    ScanColumn {
                        component,
                        availability,
                        address,
                    }
                })
                .collect();
            result.scans.push(ScanUse {
                source: handles,
                columns,
                small: None,
            });
        }
        for (index, block) in module.blocks.iter().enumerate() {
            if let Exit::ScanNext { scan, row, end } = block.exit {
                let plan = &mut result.scans[scan];
                plan.small =
                    small_scan::plan(module, scan, plan, super::low::BlockId(index), row, end);
            }
        }
        let mut candidates: Vec<Vec<_>> = (0..dynamic.len()).map(|_| Vec::new()).collect();
        for (table, storage) in world.tables.iter().enumerate() {
            for (index, col) in storage.columns.iter().enumerate() {
                if let Some(address) = dynamic[col.component.index()] {
                    candidates[col.component.index()].push(table);
                    if address {
                        let used = &mut result.columns[table][index];
                        *used = (*used).max(ColumnUse::Point);
                    }
                }
            }
        }
        for (index, tables) in candidates.into_iter().enumerate() {
            if let Some(address) = dynamic[index] {
                let route = world.route(tables);
                if matches!(route, Route::Located(_)) {
                    result.locations = true;
                    result.location_rows |= address;
                }
                result.routes[index] = Some((route, address));
            }
        }
        result.initial = result.initialization(hir, module);
        result
    }

    pub fn read_only(&self, component: DeclId) -> bool {
        !self.writers[component.index()]
    }

    fn use_column(&mut self, world: &World, table: usize, component: DeclId, usage: ColumnUse) {
        let columns = &world.tables[table].columns;
        if let Ok(index) =
            columns.binary_search_by_key(&component.index(), |col| col.component.index())
        {
            let used = &mut self.columns[table][index];
            *used = (*used).max(usage);
        }
    }
}

pub(super) fn record(ty: Type) -> DeclId {
    match ty {
        Type::Record(id) => id,
        _ => unreachable!("verified component type"),
    }
}
