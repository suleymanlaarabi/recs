//! Compile routes and identify storage required by reachable native code.
use super::{Binding, Initial, SmallScan, World, cardinality, record, small_scan};
use crate::ir::{Hir, LocalId, Match, Origin, Type};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Eq, PartialEq)]
pub(in crate::native) enum Route {
    Missing,
    Regular {
        table: usize,
        first: u64,
        shift: u32,
    },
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
    pub pair_sources_indirect: bool,
    pub virtual_sources: bool,
    pub columns: Vec<ScanColumn>,
    pub query_match: usize,
    pub small: Option<SmallScan>,
    pub cardinality: Option<cardinality::Cardinality>,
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

#[derive(Debug, PartialEq)]
pub(in crate::native) struct QueryRows {
    pub tables: Vec<usize>,
    pub query_match: Option<usize>,
    pub fixed: bool,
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
    pub query_rows: BTreeMap<usize, QueryRows>,
    pub field_columns: HashMap<DeclId, Vec<crate::ir::FieldId>>,
    pub field_scans: Vec<Option<usize>>,
    pub shared_slots: HashMap<LocalId, LocalId>,
    pub point_fields: HashMap<LocalId, usize>,
    pub lookups: HashMap<usize, super::lookup::Lookup>,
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

impl World {
    pub fn first_handle(&self, table: usize) -> Option<u64> {
        let entities = &self.tables[table].entities;
        let first = self.location(*entities.first()?).handle();
        let last = self.location(*entities.last()?).handle();
        (last - first + 1 == entities.len() as u64).then_some(first)
    }

    fn route_shift(&self, table: usize) -> Option<u32> {
        let entities = &self.tables[table].entities;
        let [first, .., last] = entities.as_slice() else {
            return Some(0);
        };
        let first = self.location(*first).index;
        let distance = self.location(*last).index - first;
        let last_row = (entities.len() - 1) as u32;
        let stride = distance / last_row;
        // Slots increase strictly, so consecutive endpoints prove a dense range.
        if stride == 1 && distance == last_row {
            return Some(0);
        }
        if !stride.is_power_of_two() || stride * last_row != distance {
            return None;
        }
        entities[1..entities.len() - 1]
            .iter()
            .enumerate()
            .all(|(row, &entity)| self.location(entity).index == first + stride * (row as u32 + 1))
            .then_some(stride.trailing_zeros())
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
        for handle in module.host.projection_write_handles.values() {
            if let crate::native::publication::ProjectionWriteHandle::Local(local) = handle {
                result.locals[local.index()] = true;
            }
        }
        for source in module
            .host
            .row_reactions
            .values()
            .flatten()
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
        let mut scan_columns = vec![BTreeMap::new(); module.scans.len()];
        let mut membership_sources = vec![false; module.scans.len()];
        for scan in module.feedback_scans() {
            membership_sources[scan] =
                module.scans[scan].bindings.iter().any(|&(local, binding)| {
                    matches!(binding, Binding::Column(key) if !is_projection(key))
                        && result.locals[local.index()]
                });
        }
        for (index, block) in module.blocks.iter().enumerate() {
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
                            if world.dynamic
                                && !module.host.feedback.is_empty()
                                && module.host.subscription_blocks.contains(&index)
                            {
                                membership_sources[scan] = true;
                            }
                            *scan_columns[scan].entry(component.index()).or_insert(false) |=
                                address;
                        }
                    }
                }
                _ => {}
            }
        }
        let migrates = module.commands.migrates();
        let creates_tables = module.commands.creates_tables();
        for (scan, mut columns) in module.scans.iter().zip(scan_columns) {
            if scan.pair_driver {
                result.scans.push(ScanUse {
                    source: Handles::Unused,
                    columns: Vec::new(),
                    pair_sources_indirect: false,
                    virtual_sources: false,
                    query_match: 0,
                    small: None,
                    cardinality: None,
                });
                continue;
            }
            let mut handles = Handles::Unused;
            let virtual_sources = membership_sources[result.scans.len()]
                || !scan.projections.is_empty()
                || module
                    .host
                    .row_reaction_scans
                    .contains_key(&result.scans.len());
            if virtual_sources {
                for &table in scan.tables.iter() {
                    result.entity_arrays[table] = true;
                }
            }
            let pair_sources_indirect = !scan.pairs.is_empty()
                && (world.dynamic
                    || scan
                        .tables
                        .iter()
                        .any(|&table| world.first_handle(table).is_none()));
            if pair_sources_indirect {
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
                    Binding::Source
                        if !world.dynamic
                            && scan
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
                pair_sources_indirect,
                virtual_sources,
                columns,
                query_match: 0,
                small: None,
                cardinality: None,
            });
        }
        let mut incoming = None;
        for (index, block) in module.blocks.iter().enumerate() {
            if let Exit::ScanNext { scan, row, end } = block.exit
                && module.scans[scan].pairs.is_empty()
                && module.scans[scan].projections.is_empty()
                && !module.host.row_reaction_scans.contains_key(&scan)
                && !module.host.row_guards.contains_key(&scan)
                && !hir.queries[module.scans[scan].query.index()].changed
            {
                let plan = &mut result.scans[scan];
                if plan.columns.is_empty()
                    && plan.source == Handles::Unused
                    && !plan.virtual_sources
                {
                    let incoming = incoming.get_or_insert_with(|| {
                        let mut counts = vec![0u8; module.blocks.len()];
                        for block in &module.blocks {
                            for target in block.exit.targets().into_iter().flatten() {
                                counts[target.0] = counts[target.0].saturating_add(1);
                            }
                        }
                        counts
                    });
                    plan.cardinality = cardinality::plan(module, incoming, BlockId(index), row);
                }
                let fixed = module.commands.migrates()
                    && !plan.virtual_sources
                    && !module.host.scan_version_columns.contains_key(&scan)
                    && module.scans[scan].tables.iter().all(|&id| !world.tables[id].entities.is_empty())
                    && hir.queries[module.scans[scan].query.index()].terms.clone().any(|i| {
                        let term = hir.terms[i as usize];
                        matches!(term.selector, Match::Component(id) if term.filter == Filter::Required && !is_projection(id) && module.commands.fixed_membership(id))
                    });
                if !world.dynamic || fixed {
                    plan.small = small_scan::plan(module, scan, plan, BlockId(index), row, end);
                }
            }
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
            for (index, col) in storage.columns.iter().enumerate() {
                if let Some(address) = dynamic[col.component.index()] {
                    // A seeded transition can describe a table which no
                    // entity carrying this component can ever enter.
                    if !storage.entities.is_empty()
                        || !module.commands.fixed_membership(col.component)
                    {
                        candidates[col.component.index()].push(table);
                    }
                    if address {
                        let used = &mut result.columns[table][index];
                        *used = (*used).max(ColumnUse::Point);
                    }
                }
            }
        }
        let mut route_shifts = None;
        for (index, tables) in candidates.into_iter().enumerate() {
            if let Some(address) = dynamic[index] {
                let route = match tables.as_slice() {
                    [] => Route::Missing,
                    &[table]
                        if (!module.commands.grows(table) && !module.commands.erases(table))
                            || (migrates
                                && !world.tables[table].entities.is_empty()
                                && module.commands.fixed_membership(DeclId::from_index(index))
                                && !module.host.point_version_components.contains(&index)) =>
                    {
                        let shifts =
                            route_shifts.get_or_insert_with(|| vec![None; world.tables.len()]);
                        match *shifts[table].get_or_insert_with(|| world.route_shift(table)) {
                            Some(shift) => Route::Regular {
                                table,
                                first: world.location(world.tables[table].entities[0]).handle(),
                                shift,
                            },
                            None => Route::Located(tables.into_boxed_slice()),
                        }
                    }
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
            let Op::QueryRows { query, index, .. } = step.op else {
                continue;
            };
            let plan = result.query_rows.entry(query.index()).or_insert_with(|| {
                let tables = world.matches(hir, query);
                let fixed = !world.dynamic || hir.queries[query.index()].terms.clone().any(|term| {
                    let term = hir.terms[term as usize];
                    matches!(term.selector, Match::Component(id) if term.filter == Filter::Required
                        && module.commands.fixed_membership(id))
                });
                let query_match = (migrates && !fixed).then(|| {
                    let id = result.query_matches.len();
                    matches.insert(query, id);
                    result
                        .query_matches
                        .push(query_match(hir, query, tables.clone()));
                    id
                });
                QueryRows {
                    tables,
                    query_match,
                    fixed,
                }
            });
            if index.is_some() && !migrates {
                for &table in &plan.tables {
                    if !plan.fixed || world.first_handle(table).is_none() {
                        result.entity_arrays[table] = true;
                    }
                }
            }
        }
        if migrates {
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
                if let Some(tracked) = module.host.changed_scans.get(&id) {
                    query.columns.extend(tracked);
                }
                if let Some(tracked) = module.host.scan_version_columns.get(&id) {
                    query.columns.extend(tracked);
                }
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
        }
        if migrates {
            result.shared_slots = shared_slots(module, &result);
        }
        for (id, function) in module.functions.iter().enumerate() {
            if let Some(f) = function
                && let Some(plan) = super::lookup::plan(hir, module, &result, f)
            {
                result.lookups.insert(id, plan);
            }
        }
        super::fields::plan(hir, module, &mut result);
        result.initial = result.initialization(hir, module);
        result
    }

    pub fn fields(&self, component: DeclId) -> &[crate::ir::FieldId] {
        self.field_columns
            .get(&component)
            .map_or(&[], Vec::as_slice)
    }

    pub fn field_scan(&self, local: LocalId) -> Option<usize> {
        self.field_scans.get(local.index()).copied().flatten()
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

// Consecutive successful component probes may reuse one live slot. Only
// follow single-entry edges containing exactly the same receiver read.
fn shared_slots(
    module: &crate::native::low::Module<'_>,
    used: &WorldUse,
) -> HashMap<LocalId, LocalId> {
    use crate::native::low::{Address, Exit, Op, Presence};
    let mut incoming = vec![0u32; module.blocks.len()];
    for block in &module.blocks {
        for target in block.exit.targets().into_iter().flatten() {
            incoming[target.0] += 1;
        }
    }
    let probe = |block: &crate::native::low::Block| {
        let Exit::Present {
            input: Presence::Dynamic(temp),
            alias,
            yes,
            ..
        } = block.exit
        else {
            return None;
        };
        let key = record(module.local_types[alias.index()]).index();
        if module.projections.contains_key(&key)
            || matches!(used.routes[key], Some((Route::Regular { .. }, _)))
        {
            return None;
        }
        let [step] = &module.steps[block.code.clone()] else {
            return None;
        };
        let Op::Read { out, place, .. } = step.op else {
            return None;
        };
        (out == temp).then_some((alias, place, yes))
    };
    let mut slots = HashMap::new();
    for (i, block) in module.blocks.iter().enumerate() {
        let Some((alias, mut a, yes)) = probe(block) else {
            continue;
        };
        if incoming[yes.0] != 1 {
            continue;
        }
        let Some((second, mut b, _)) = probe(&module.blocks[yes.0]) else {
            continue;
        };
        let same = loop {
            match (module.places[a.0].address, module.places[b.0].address) {
                (Address::Field(x, f), Address::Field(y, g)) if f == g => {
                    a = x;
                    b = y;
                }
                (Address::Local(x), Address::Local(y)) => break x == y,
                (Address::Global(x), Address::Global(y)) => break x == y,
                _ => break false,
            }
        };
        if same && yes.0 > i {
            let root = *slots.entry(alias).or_insert(alias);
            slots.insert(second, root);
        }
    }
    slots
}
