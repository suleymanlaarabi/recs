//! Compile write routes from source paths to projection field caches.
use super::{Path, Plan, ProjectionWriteHandle, Signal};
use crate::ir::{
    AccessMode, AccessRoot, Calculation, DeclarationKind, EffectKind, EntityIdentity, FieldId, Hir,
};
use crate::native::low::{Address, Exit, Module, Presence};
use crate::native::world::Binding;
use crate::syntax::ast::Filter;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Source {
    Global(Path),
    Data(Path, Option<u64>),
    State(usize),
    FrameDelta,
}

#[derive(Clone, Copy)]
struct Reader {
    calculation: Calculation,
    unconditional: bool,
    same_row: bool,
}

pub(super) fn is_fixed_row(
    hir: &Hir,
    module: &Module<'_>,
    field: FieldId,
    root: AccessRoot,
) -> bool {
    let AccessRoot::Data {
        data,
        source: EntityIdentity::Row(_),
        target,
        query: Some(query),
    } = root
    else {
        return false;
    };
    let owner = hir.fields[field.index()].owner.index();
    if hir.declarations[owner].query != Some(query) {
        return false;
    }
    let projection = &module.projections[&owner];
    match target {
        None => projection.components.contains(&(data, Filter::Required)),
        Some(EntityIdentity::Static(target)) => projection.pairs.iter().any(|pair| {
            pair.relation == data && pair.target == Some(target) && pair.filter == Filter::Required
        }),
        _ => false,
    }
}

impl Plan {
    pub(super) fn bind_projection_membership(&mut self, module: &Module<'_>) {
        use crate::ir::Type;
        use crate::native::commands::Action;
        use crate::syntax::ast::{DeclId, Filter};

        self.owned_projections
            .extend(module.projections.keys().copied().filter(|&id| {
                module
                    .layouts
                    .get(Type::Record(DeclId::from_index(id)))
                    .owned
                    || module.projections[&id]
                        .fields
                        .iter()
                        .any(|(field, _)| self.logged_projection_fields.contains(&field.index()))
            }));
        let mut pending = self.owned_projections.clone();
        let mut visited = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let projection = &module.projections[&id];
            for &(component, filter) in &projection.components {
                if filter == Filter::Optional {
                    continue;
                }
                let component = component.index();
                if module.projections.contains_key(&component) {
                    pending.push(component);
                } else {
                    self.projection_membership_components.insert(component);
                }
            }
            for pair in &projection.pairs {
                if pair.filter != Filter::Optional {
                    self.projection_membership_relations
                        .insert(pair.relation.index());
                }
            }
        }
        let mut component_commands = BTreeSet::new();
        let mut relation_commands = BTreeSet::new();
        for command in &module.commands.commands {
            match command.action {
                Action::Mutate { component, .. } => {
                    component_commands.insert(component.index());
                }
                Action::Pair { relation, .. } => {
                    relation_commands.insert(relation.index());
                }
                _ => {}
            }
        }
        self.projection_membership_components
            .retain(|id| component_commands.contains(id));
        if !module.commands.has_despawn() {
            self.projection_membership_relations
                .retain(|id| relation_commands.contains(id));
        }
    }

    pub fn reconciles_projections(&self) -> bool {
        !self.projection_membership_components.is_empty()
            || !self.projection_membership_relations.is_empty()
    }

    pub(super) fn bind_projection_fields(
        &mut self,
        hir: &Hir,
        module: &Module<'_>,
        globals: &mut BTreeSet<(Path, Signal)>,
        data: &mut BTreeSet<(Path, Signal)>,
    ) {
        let mut readers = HashMap::<Calculation, Vec<Reader>>::new();
        let mut inputs = Vec::new();
        let mut scans = HashSet::new();
        for dependency in &hir.analysis.dependencies {
            let owner = dependency.calculation;
            if matches!(owner, Calculation::Membership(_)) || !module.has_calculation(hir, owner) {
                continue;
            }
            let unconditional = !dependency.dynamic;
            let (source, fixed) = match hir.analysis.effects[dependency.effect.index()].kind {
                EffectKind::Access(access, AccessMode::Read) => {
                    let access = &hir.analysis.accesses[access.index()];
                    let path = |global| Path {
                        global,
                        fields: access.fields.to_vec(),
                    };
                    let same_row = match owner {
                        Calculation::Field(field) => is_fixed_row(hir, module, field, access.root),
                        _ => false,
                    };
                    let reader = Reader {
                        calculation: owner,
                        unconditional,
                        same_row,
                    };
                    match access.root {
                        AccessRoot::Global(id) => match hir.declaration_info[id.index()].kind {
                            DeclarationKind::Global { mutable: true } => {
                                (Source::Global(path(id)), unconditional)
                            }
                            DeclarationKind::Derive => {
                                readers
                                    .entry(Calculation::Global(id))
                                    .or_default()
                                    .push(reader);
                                continue;
                            }
                            _ => continue,
                        },
                        AccessRoot::Data { data, target, .. } => {
                            if let Some(projection) = module.projections.get(&data.index()) {
                                for &(field, _) in &projection.fields {
                                    if access.fields.first().is_none_or(|head| *head == field) {
                                        readers
                                            .entry(Calculation::Field(field))
                                            .or_default()
                                            .push(reader);
                                    }
                                }
                                continue;
                            }
                            let target = match target {
                                Some(EntityIdentity::Static(target))
                                    if unconditional && same_row =>
                                {
                                    Some(module.world.location(target).handle())
                                }
                                _ => None,
                            };
                            (Source::Data(path(data), target), unconditional && same_row)
                        }
                        _ => continue,
                    }
                }
                EffectKind::State(state) if self.machines.contains(&state.index()) => {
                    (Source::State(state.index()), true)
                }
                EffectKind::Time { elapsed: false } => (Source::FrameDelta, true),
                EffectKind::Scan(_) => {
                    scans.insert(owner);
                    continue;
                }
                _ => continue,
            };
            inputs.push((source, owner, fixed));
        }

        // A private binding can keep its cache across row recycling when
        // neither it nor its transitive inputs observe the affected tables.
        // Query scans and pair reads conservatively depend on topology.
        if let Some(engine) = module.engine
            && let Some(link) = engine.ui_row_source
            && module.world.tables.iter().any(|t| t.contains(link))
        {
            let row_data: HashSet<_> = module
                .world
                .tables
                .iter()
                .filter(|t| t.contains(link))
                .flat_map(|t| t.signature.iter().copied())
                .collect();
            let mut sensitive = scans.clone();
            for dep in &hir.analysis.dependencies {
                let access = match hir.analysis.effects[dep.effect.index()].kind {
                    EffectKind::Access(id, _) | EffectKind::Acquire(id, _, _) => id,
                    _ => continue,
                };
                if let AccessRoot::Data { data, .. } = hir.analysis.accesses[access.index()].root
                    && data != link
                    && (row_data.contains(&data)
                        || module.relations.contains_key(&data.index())
                        || module.projections.contains_key(&data.index()))
                {
                    sensitive.insert(dep.calculation);
                }
            }
            let mut work: Vec<_> = sensitive.iter().copied().collect();
            while let Some(node) = work.pop() {
                for reader in readers.get(&node).into_iter().flatten() {
                    if sensitive.insert(reader.calculation) {
                        work.push(reader.calculation);
                    }
                }
            }
            let tags: HashSet<_> = engine.bindings.iter().map(|b| b.tag).collect();
            for projection in module.projections.values() {
                if projection
                    .components
                    .iter()
                    .any(|(id, _)| tags.contains(id))
                {
                    for &(field, _) in &projection.fields {
                        if !sensitive.contains(&Calculation::Field(field)) {
                            self.ui_isolated_fields.insert(field.index());
                        }
                    }
                }
            }
        }

        let mut pending = Vec::new();
        let mut visited = HashSet::new();
        let mut fields = BTreeMap::<usize, (BTreeSet<Source>, BTreeSet<Source>)>::new();
        for (source, owner, fixed) in inputs {
            pending.push((owner, fixed));
            visited.clear();
            while let Some((calculation, fixed)) = pending.pop() {
                if !visited.insert((calculation, fixed)) {
                    continue;
                }
                if let Calculation::Field(field) = calculation {
                    let (shared, dynamic) = fields.entry(field.index()).or_default();
                    match &source {
                        Source::Data(path, target) if fixed => {
                            let resource = path.global.index();
                            self.projection_row_fields.insert(field.index());
                            data.insert((
                                path.clone(),
                                Signal::ProjectionRow {
                                    projection: hir.fields[field.index()].owner.index(),
                                    field: field.index(),
                                    resource,
                                    target: *target,
                                },
                            ));
                        }
                        Source::Data(path, _) => {
                            dynamic.insert(Source::Data(path.clone(), None));
                        }
                        _ if fixed => {
                            shared.insert(source.clone());
                        }
                        _ => {
                            dynamic.insert(source.clone());
                        }
                    }
                }
                if let Some(next) = readers.get(&calculation) {
                    pending.extend(next.iter().map(|reader| {
                        let fixed = fixed
                            && reader.unconditional
                            && (!matches!(source, Source::Data(..)) || reader.same_row);
                        (reader.calculation, fixed)
                    }));
                }
            }
        }

        let computed_readers: HashSet<_> = readers
            .values()
            .flatten()
            .map(|reader| reader.calculation)
            .collect();
        // Shared and selectable sources use different routes even when the sets match.
        let mut versions = BTreeMap::<(bool, BTreeSet<Source>), usize>::new();
        for (field, (shared, mut dynamic)) in fields {
            dynamic.retain(|source| !shared.contains(source));
            if !shared.is_empty() {
                let next = versions.len();
                let version = *versions.entry((true, shared)).or_insert(next);
                self.projection_fixed_routes.insert(field, version);
            }
            if !dynamic.is_empty() {
                let next = versions.len();
                let node = Calculation::Field(FieldId(field as u32));
                let point = self.logged_projection_fields.contains(&field)
                    && !computed_readers.contains(&node)
                    && !scans.contains(&node)
                    && dynamic
                        .iter()
                        .all(|source| matches!(source, Source::Data(..) | Source::Global(_)));
                let version = *versions.entry((false, dynamic)).or_insert(next);
                self.projection_field_routes.insert(field, version);
                if point {
                    self.projection_point_fields.insert(field);
                    self.projection_point_versions.insert(version);
                }
            }
        }
        for ((_, sources), version) in versions {
            let signal = Signal::Projection(version);
            for source in sources {
                match source {
                    Source::Global(path) => {
                        globals.insert((path, signal));
                    }
                    Source::Data(path, _) => {
                        data.insert((path, signal));
                    }
                    Source::State(state) => {
                        self.state_projections
                            .entry(state)
                            .or_default()
                            .insert(version);
                    }
                    Source::FrameDelta => {
                        self.projection_delta.insert(version);
                    }
                }
            }
        }
    }

    pub(super) fn bind_static_projection_changes(&mut self, module: &Module<'_>) {
        if module.world.dynamic || module.world.entities.len() < 32 {
            return;
        }
        let mut rows = BTreeMap::<_, BTreeSet<u32>>::new();
        for &id in &self.versioned_projections {
            if module.projections[&id].fields.iter().all(|(field, _)| {
                !self.projection_field_routes.contains_key(&field.index())
                    && !self.projection_fixed_routes.contains_key(&field.index())
                    && !self.logged_projection_fields.contains(&field.index())
            }) {
                rows.insert(id, BTreeSet::new());
            }
        }
        for (&place, writes) in &self.writes {
            for write in writes {
                let Signal::ProjectionRow { projection, .. } = write.signal else {
                    continue;
                };
                let Some(slots) = rows.get_mut(&projection) else {
                    continue;
                };
                if let Some(ProjectionWriteHandle::Static(entity)) =
                    self.projection_write_handles.get(&place)
                {
                    slots.insert(*entity as u32);
                    if slots.len() <= 8 {
                        continue;
                    }
                }
                rows.remove(&projection);
            }
        }
        self.static_projection_changes.extend(
            rows.into_iter()
                .map(|(projection, slots)| (projection, slots.into_iter().collect())),
        );
    }

    pub(super) fn bind_projection_write_handles(&mut self, module: &Module<'_>) {
        if self.projection_row_fields.is_empty() {
            return;
        }
        let mut handles = vec![None; module.local_types.len()];
        let mut scan_sources = vec![None; module.scans.len()];
        for (index, scan) in module.scans.iter().enumerate() {
            if let Some(&(source, _)) = scan
                .bindings
                .iter()
                .find(|(_, binding)| *binding == Binding::Source)
            {
                let handle = ProjectionWriteHandle::Local(source);
                scan_sources[index] = Some(handle);
                for &(local, binding) in &scan.bindings {
                    if matches!(binding, Binding::Column(_)) {
                        handles[local.index()] = Some(handle);
                    }
                }
            }
        }
        for block in &module.blocks {
            match block.exit {
                Exit::StaticPresence {
                    location: Some(at),
                    alias,
                    ..
                } => {
                    handles[alias.index()] = Some(ProjectionWriteHandle::Static(at.handle()));
                }
                Exit::Present {
                    input: Presence::Dynamic(entity),
                    alias,
                    ..
                } => {
                    handles[alias.index()] = Some(ProjectionWriteHandle::Dynamic(entity));
                }
                Exit::Present {
                    input: Presence::Pair { source, target, .. },
                    alias,
                    ..
                } => {
                    handles[alias.index()] = Some(ProjectionWriteHandle::Pair { source, target });
                }
                Exit::Present {
                    input: Presence::Scan { scan, .. },
                    alias,
                    ..
                } => {
                    handles[alias.index()] = scan_sources[scan];
                }
                _ => {}
            }
        }
        self.projection_row_fields.clear();
        for (&place, writes) in &self.writes {
            let mut base = place;
            let handle = loop {
                match module.places[base].address {
                    Address::Local(local) => break handles[local.index()],
                    Address::Global(_) => break None,
                    Address::Field(parent, _) | Address::Index(parent, _) => base = parent.0,
                }
            };
            let handle = handle.filter(|handle| {
                matches!(handle, ProjectionWriteHandle::Pair { .. })
                    || !writes.iter().any(|write| {
                        matches!(
                            write.signal,
                            Signal::ProjectionRow {
                                target: Some(_),
                                ..
                            }
                        )
                    })
            });
            for write in writes {
                if let Signal::ProjectionRow {
                    field, resource, ..
                } = write.signal
                {
                    self.projection_row_fields.insert(field);
                    if let Some(handle) = handle {
                        self.projection_write_handles.insert(place, handle);
                    } else {
                        self.row_address_resources.insert(resource);
                    }
                }
            }
        }
    }
}
