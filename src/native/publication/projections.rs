//! Compile write routes from source paths to projection field caches.
use super::{Path, Plan, Signal};
use crate::ir::{AccessMode, AccessRoot, Calculation, DeclarationKind, EffectKind, Hir};
use crate::native::low::Module;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Source {
    Global(Path),
    Data(Path),
    State(usize),
    FrameDelta,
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
        let mut readers = HashMap::<Calculation, Vec<Calculation>>::new();
        let mut inputs = Vec::new();
        for dependency in &hir.analysis.dependencies {
            let owner = dependency.calculation;
            if matches!(owner, Calculation::Membership(_)) {
                continue;
            }
            let source = match hir.analysis.effects[dependency.effect.index()].kind {
                EffectKind::Access(access, AccessMode::Read) => {
                    let access = &hir.analysis.accesses[access.index()];
                    let path = |global| Path {
                        global,
                        fields: access.fields.to_vec(),
                    };
                    match access.root {
                        AccessRoot::Global(id) => match hir.declaration_info[id.index()].kind {
                            DeclarationKind::Global { mutable: true } => Source::Global(path(id)),
                            DeclarationKind::Derive => {
                                readers
                                    .entry(Calculation::Global(id))
                                    .or_default()
                                    .push(owner);
                                continue;
                            }
                            _ => continue,
                        },
                        AccessRoot::Data { data, .. } => {
                            if let Some(projection) = module.projections.get(&data.index()) {
                                if let Some(&field) = access.fields.first() {
                                    readers
                                        .entry(Calculation::Field(field))
                                        .or_default()
                                        .push(owner);
                                } else {
                                    for &(field, _) in &projection.fields {
                                        readers
                                            .entry(Calculation::Field(field))
                                            .or_default()
                                            .push(owner);
                                    }
                                }
                                continue;
                            }
                            Source::Data(path(data))
                        }
                        _ => continue,
                    }
                }
                EffectKind::State(state) if self.machines.contains(&state.index()) => {
                    Source::State(state.index())
                }
                EffectKind::Time { elapsed: false } => Source::FrameDelta,
                _ => continue,
            };
            inputs.push((source, owner));
        }

        let mut pending = Vec::new();
        let mut visited = HashSet::new();
        let mut fields = BTreeMap::<usize, BTreeSet<Source>>::new();
        for (source, owner) in inputs {
            pending.push(owner);
            visited.clear();
            while let Some(calculation) = pending.pop() {
                if !visited.insert(calculation) {
                    continue;
                }
                if let Calculation::Field(field) = calculation {
                    fields
                        .entry(field.index())
                        .or_default()
                        .insert(source.clone());
                }
                if let Some(next) = readers.get(&calculation) {
                    pending.extend_from_slice(next);
                }
            }
        }

        // Fields observing the same source paths share one version word.
        let mut versions = BTreeMap::<BTreeSet<Source>, usize>::new();
        for (field, sources) in fields {
            let next = versions.len();
            self.projection_field_routes
                .insert(field, *versions.entry(sources).or_insert(next));
        }
        for (sources, version) in versions {
            let signal = Signal::Projection(version);
            for source in sources {
                match source {
                    Source::Global(path) => {
                        globals.insert((path, signal));
                    }
                    Source::Data(path) => {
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
}
