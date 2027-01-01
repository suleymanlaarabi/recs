//! Compile routes and identify storage required by reachable native code.
use super::{Binding, Initial, World, record};
use crate::ir::{Hir, Known, LocalId, Match, Origin, Type};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Eq, PartialEq)]
pub(in crate::native) enum Route {
    Missing,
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
    Indirect(LocalId),
}

#[derive(Debug, PartialEq)]
pub(in crate::native) struct ScanUse {
    pub source: Handles,
    pub virtual_sources: bool,
    pub columns: Vec<ScanColumn>,
    pub query_match: usize,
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

#[derive(Debug, PartialEq)]
pub(in crate::native) struct QueryMatch {
    pub tables: Vec<usize>,
    pub filters: Vec<(DeclId, Filter)>,
    pub columns: BTreeSet<usize>,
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
    pub migration_columns: Vec<bool>,
    pub query_matches: Vec<QueryMatch>,
    pub query_rows: BTreeMap<usize, usize>,
}

fn query_match(hir: &Hir, query: crate::ir::QueryId, tables: Vec<usize>) -> QueryMatch {
    let filters = hir.queries[query.index()]
        .terms
        .clone()
        .filter_map(|index| {
            let term = hir.terms[index as usize];
            match term.selector {
                Match::Component(id)
                    if !super::projection(hir, id)
                        && matches!(
                            term.filter,
                            Filter::Required | Filter::Excluded | Filter::Changed
                        ) =>
                {
                    Some((id, term.filter))
                }
                _ => None,
            }
        })
        .collect();
    QueryMatch {
        tables,
        filters,
        columns: BTreeSet::new(),
    }
}

impl WorldUse {
    pub fn plan(hir: &Hir, module: &crate::native::low::Module<'_>) -> Self {
        use crate::native::loans::Pointer;
        use crate::native::low::{Address, Exit, Op, Presence, Storage};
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
        for local in module.scans.iter().filter_map(|scan| scan.seek) {
            result.locals[local.index()] = true;
        }
        for handle in module.host.projection_write_handles.values() {
            if let crate::native::publication::ProjectionWriteHandle::Local(local) = handle {
                result.locals[local.index()] = true;
            }
        }
        for source in module
            .host
            .row_reactions()
            .flat_map(|(_, reaction)| &reaction.groups)
            .flat_map(|group| &group.sources)
        {
            if let crate::native::publication::RowSourceRoot::Local(local) = source.root {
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
                    Address::Field(base, _) | Address::Index(base, _) => place = base,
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
        if let Some(engine) = module.engine.filter(|_| module.uses_spatial_audio()) {
            dynamic[engine.id(Known::Transform3d).unwrap().index()] = Some(true);
            dynamic[engine.id(Known::SpatialSound).unwrap().index()] = Some(true);
            dynamic[engine.id(Known::AudioListener).unwrap().index()] = Some(false);
        }
        let is_projection = |component: DeclId| module.projections.contains_key(&component.index());
        if !module.projections.is_empty() {
            result.locations = true;
        }
        for projection in module.projections.values() {
            for &(local, binding) in &projection.bindings {
                if let Binding::Column(component) = binding
                    && !is_projection(component)
                    && result.locals[local.index()]
                {
                    dynamic[component.index()] = Some(true);
                }
            }
        }
        for component in module.dense_queries.values().filter_map(|plan| plan.old) {
            dynamic[component.index()] = Some(true);
        }
        for field in &hir.persist.world {
            if module.persist_moves(field) {
                dynamic[field.component.index()] = Some(true);
            }
        }
        let mut scan_columns = vec![BTreeMap::new(); module.scans.len()];
        for block in &module.blocks {
            match block.exit {
                Exit::StaticPresence {
                    location: Some(at),
                    alias,
                    ..
                } if result.locals[alias.index()] => {
                    let component = record(module.local_types[alias.index()]);
                    if is_projection(component) {
                        continue;
                    }
                    result.use_column(world, at.table, component, ColumnUse::Point);
                }
                Exit::Present { input, alias, .. } => {
                    if let Presence::OptionalLocal { source, .. } = input {
                        result.locals[source.index()] = true;
                        continue;
                    }
                    if matches!(input, Presence::Pair { .. }) {
                        continue;
                    }
                    let component = record(module.local_types[alias.index()]);
                    if is_projection(component) {
                        continue;
                    }
                    let address = result.locals[alias.index()];
                    match input {
                        Presence::Dynamic(_) => {
                            *dynamic[component.index()].get_or_insert(false) |= address;
                        }
                        Presence::Pair { .. } | Presence::OptionalLocal { .. } => unreachable!(),
                        Presence::Scan { scan, .. } => {
                            *scan_columns[scan].entry(component.index()).or_insert(false) |=
                                address;
                        }
                    }
                }
                _ => {}
            }
        }
        let creates_tables = module.commands.creates_tables();
        for (scan, mut columns) in module.scans.iter().zip(scan_columns) {
            if scan.pair_driver {
                result.scans.push(ScanUse {
                    source: Handles::Unused,
                    columns: Vec::new(),
                    virtual_sources: false,
                    query_match: 0,
                });
                continue;
            }
            let mut handles = Handles::Unused;
            let virtual_sources = !scan.projections.is_empty()
                || module.host.scans[result.scans.len()].reaction.is_some();
            if virtual_sources {
                for &table in scan.tables.iter() {
                    result.entity_arrays[table] = true;
                }
            }
            if !scan.pairs.is_empty() {
                for &table in scan.tables.iter() {
                    result.entity_arrays[table] = true;
                }
            }
            for &(local, binding) in &scan.bindings {
                if !result.locals[local.index()] {
                    continue;
                }
                match binding {
                    Binding::PairData { .. } | Binding::PairTarget(_) => {}
                    Binding::Column(component) if !is_projection(component) => {
                        columns.insert(component.index(), true);
                    }
                    Binding::Column(_) => {}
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
                        if world.tables[table].contains(component) {
                            present += 1;
                            if address {
                                result.use_column(world, table, component, ColumnUse::Scan);
                            }
                        }
                    }
                    let availability = if creates_tables {
                        let terms = hir.queries[scan.query.index()].terms.clone();
                        terms
                            .filter_map(|index| {
                                let term = hir.terms[index as usize];
                                matches!(term.selector, Match::Component(id) if id == component)
                                    .then_some(term.filter)
                            })
                            .find_map(|filter| match filter {
                                Filter::Required | Filter::Changed => Some(Availability::Always),
                                Filter::Excluded => Some(Availability::Never),
                                _ => None,
                            })
                            .unwrap_or(Availability::Mixed)
                    } else {
                        match present {
                            0 => Availability::Never,
                            n if n == scan.tables.len() => Availability::Always,
                            _ => Availability::Mixed,
                        }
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
                virtual_sources,
                columns,
                query_match: 0,
            });
        }
        let mut candidates: Vec<Vec<_>> = (0..dynamic.len()).map(|_| Vec::new()).collect();
        for (table, storage) in world.tables.iter().enumerate() {
            if storage.signature.iter().any(|component| {
                module
                    .host
                    .row_address_resources
                    .contains(&component.index())
            }) {
                result.entity_arrays[table] = true;
            }
            // Presence-only point accesses include the zero-sized tags that
            // select prefab event handlers. Only data columns have addresses.
            for &component in &storage.signature {
                if dynamic[component.index()].is_some()
                    && (!storage.entities.is_empty()
                        || !module.commands.fixed_membership(component))
                {
                    candidates[component.index()].push(table);
                }
            }
            for (index, col) in storage.columns.iter().enumerate() {
                if dynamic[col.component.index()] == Some(true) {
                    let used = &mut result.columns[table][index];
                    *used = (*used).max(ColumnUse::Point);
                }
            }
        }
        for (index, tables) in candidates.into_iter().enumerate() {
            if let Some(address) = dynamic[index] {
                let route = match tables.as_slice() {
                    [] => Route::Missing,
                    _ => Route::Located(tables.into_boxed_slice()),
                };
                if matches!(route, Route::Located(_)) {
                    result.locations = true;
                    result.location_rows |= address;
                }
                result.routes[index] = Some((route, address));
            }
        }
        let mut matches = HashMap::new();
        for step in &module.steps {
            let Op::QueryRows { query, .. } = step.op else {
                continue;
            };
            result.query_rows.entry(query.index()).or_insert_with(|| {
                *matches.entry(query).or_insert_with(|| {
                    let id = result.query_matches.len();
                    let tables = world.matches(hir, query);
                    result.query_matches.push(query_match(hir, query, tables));
                    id
                })
            });
        }
        result.migration_columns = vec![false; module.records.len()];
        for (index, route) in result.routes.iter().enumerate() {
            if let Some((_, address)) = route {
                result.migration_columns[index] |= *address;
                result.locations = true;
                result.location_rows |= *address;
            }
        }
        for (id, plan) in result.scans.iter_mut().enumerate() {
            if module.scans[id].pair_driver
                || (!creates_tables && module.scans[id].tables.is_empty())
            {
                continue;
            }
            let query = module.scans[id].query;
            plan.query_match = *matches.entry(query).or_insert_with(|| {
                let index = result.query_matches.len();
                result.query_matches.push(query_match(
                    hir,
                    query,
                    module.scans[id].tables.to_vec(),
                ));
                index
            });
            let query = &mut result.query_matches[plan.query_match];
            let changes = &module.host.scans[id];
            query.columns.extend(&changes.changed);
            query.columns.extend(&changes.version_columns);
            for col in &plan.columns {
                let index = col.component.index();
                let address = col.address && col.availability != Availability::Never;
                result.migration_columns[index] |= address;
                if address || col.availability == Availability::Mixed {
                    query.columns.insert(index);
                }
            }
        }
        for (table, columns) in world.tables.iter().zip(&result.columns) {
            for (col, &used) in table.columns.iter().zip(columns) {
                result.migration_columns[col.component.index()] |= used != ColumnUse::Unused;
            }
        }
        for (table, columns) in world.tables.iter().zip(&mut result.columns) {
            for (col, used) in table.columns.iter().zip(columns) {
                if result.migration_columns[col.component.index()] {
                    *used = (*used).max(ColumnUse::Point);
                }
            }
        }
        for field in &hir.persist.world {
            let at = world.location(field.entity);
            result.use_column(world, at.table, field.component, ColumnUse::Point);
            result.writers[field.component.index()] = true;
            result.migration_columns[field.component.index()] = true;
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
