//! Compile routes and identify storage required by reachable native code.
use super::{Binding, Initial, SmallScan, World, record, small_scan};
use crate::ir::{Hir, LocalId, Origin, Type};
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

#[derive(Debug, Eq, PartialEq)]
pub(in crate::native) enum Route {
    Missing,
    Dense { table: usize, first: u64 },
    Located(Box<[usize]>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum Availability {
    Never,
    Always,
    Mixed,
}

#[derive(Debug, PartialEq)]
pub(in crate::native) struct ScanColumn {
    pub component: DeclId,
    pub availability: Availability,
    pub address: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum Handles {
    Unused,
    Dense(LocalId),
    Indirect(LocalId),
}

#[derive(Debug, PartialEq)]
pub(in crate::native) struct ScanUse {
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
pub(in crate::native) enum ColumnUse {
    #[default]
    Unused,
    Point,
    Scan,
}

#[derive(Default, Debug, PartialEq)]
pub(in crate::native) struct WorldUse {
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
    pub fn plan(hir: &Hir, module: &crate::native::low::Module<'_>) -> Self {
        use crate::native::loans::Pointer;
        use crate::native::low::{Address, BlockId, Exit, Op, Presence, Storage};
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
            match block.exit {
                Exit::StaticPresence {
                    location: Some(at),
                    alias,
                    ..
                } if result.locals[alias.index()] => {
                    let component = record(module.local_types[alias.index()]);
                    result.use_column(world, at.table, component, ColumnUse::Point);
                }
                Exit::Present { input, alias, .. } => {
                    let component = record(module.local_types[alias.index()]);
                    let address = result.locals[alias.index()];
                    match input {
                        Presence::Dynamic(_) => {
                            *dynamic[component.index()].get_or_insert(false) |= address;
                        }
                        Presence::Scan { scan, .. } => {
                            *scan_columns[scan].entry(component.index()).or_insert(false) |=
                                address;
                        }
                    }
                }
                _ => {}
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
                plan.small = small_scan::plan(module, scan, plan, BlockId(index), row, end);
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
