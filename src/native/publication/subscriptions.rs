//! Select the calculations that need concrete dependency subscriptions.
use super::{Plan, RowSourceRoot, projections::is_fixed_row};
use crate::ir::{
    AccessMode, AccessRoot, Calculation, DeclarationKind, EffectKind, Hir, Site, Type,
};
use crate::native::low::{Address, Module, Op, Storage};
use std::collections::{HashMap, HashSet};

impl Plan {
    pub(super) fn bind_subscriptions(&mut self, hir: &Hir, module: &Module<'_>) {
        let mut sources = HashMap::<_, Vec<_>>::new();
        let mut pending = Vec::new();
        let mut feedback = Vec::new();
        for dependency in &hir.analysis.dependencies {
            let owner = dependency.calculation;
            if !module.has_calculation(hir, owner) {
                continue;
            }
            if dependency.dynamic && matches!(owner, Calculation::Field(_)) {
                pending.push(owner);
            }
            if self.feedback.is_empty() {
                continue;
            }
            let EffectKind::Access(access, AccessMode::Read) =
                hir.analysis.effects[dependency.effect.index()].kind
            else {
                continue;
            };
            let path = &hir.analysis.accesses[access.index()];
            let root = match path.root {
                AccessRoot::Global(id) | AccessRoot::Data { data: id, .. } => id,
                _ => continue,
            };
            self.calculation_sources(
                hir,
                root,
                path.fields.first().copied(),
                sources.entry(owner).or_default(),
            );
        }
        for subscription in &hir.analysis.subscriptions {
            if !self.feedback.contains(&subscription.consumer.index()) {
                continue;
            }
            let path = &hir.analysis.accesses[subscription.access.index()];
            if let AccessRoot::Global(root) | AccessRoot::Data { data: root, .. } = path.root {
                self.calculation_sources(hir, root, path.fields.first().copied(), &mut feedback);
                if let AccessRoot::Global(id) = path.root
                    && !self.derives.contains_key(&id.index())
                    && matches!(
                        hir.declaration_info[id.index()].kind,
                        DeclarationKind::Global { mutable: true }
                    )
                {
                    self.feedback_globals
                        .entry(subscription.consumer.index())
                        .or_default()
                        .insert(super::Path {
                            global: id,
                            fields: path.fields.to_vec(),
                        });
                }
                if let AccessRoot::Global(id) = path.root
                    && self.derives.contains_key(&id.index())
                {
                    self.feedback_derives
                        .entry(subscription.consumer.index())
                        .or_default()
                        .insert(id.index());
                }
            }
        }
        self.logged_derives
            .extend(self.dynamic_derives.iter().copied());
        let mut full = HashSet::new();
        while let Some(node) = feedback.pop() {
            if full.insert(node) {
                if let Some(inputs) = sources.get(&node) {
                    feedback.extend_from_slice(inputs);
                }
                if let Calculation::Field(field) = node {
                    self.projection_fields
                        .entry(field.index())
                        .or_default()
                        .feedback = true;
                }
            }
        }
        full.extend(pending);
        let mut functions = Vec::new();
        let mut ranges = Vec::new();
        for node in full {
            if !module.has_calculation(hir, node) {
                continue;
            }
            match node {
                Calculation::Global(id) => {
                    self.logged_derives.insert(id.index());
                    functions.push(id.index());
                }
                Calculation::Field(field) => {
                    self.projection_fields
                        .entry(field.index())
                        .or_default()
                        .logged = true;
                    let owner = hir.fields[field.index()].owner.index();
                    ranges.extend(
                        module.projections[&owner]
                            .fields
                            .iter()
                            .filter(|(key, _)| *key == field)
                            .map(|(_, expr)| expr.code.clone()),
                    );
                }
                Calculation::Membership(_) => {}
            }
        }
        let mut visited = vec![false; module.functions.len()];
        while !functions.is_empty() || !ranges.is_empty() {
            if let Some(function) = functions.pop() {
                if std::mem::replace(&mut visited[function], true) {
                    continue;
                }
                let function = module.functions[function].as_ref().unwrap();
                ranges.extend(function.expression.iter().map(|expr| expr.code.clone()));
                for block in function.blocks.clone() {
                    self.subscription_blocks.insert(block);
                    ranges.push(module.blocks[block].code.clone());
                }
                continue;
            }
            for index in ranges.pop().unwrap() {
                match module.steps[index].op {
                    Op::Call(_, id, ..) => functions.push(id.index()),
                    Op::ShortCircuit {
                        ref right,
                        ref otherwise,
                        ..
                    } => {
                        ranges.push(right.clone());
                        ranges.extend(otherwise.iter().map(|(range, _)| range.clone()));
                    }
                    Op::State(..) => {
                        self.subscription_reads.insert(index);
                    }
                    Op::Read { mut place, .. } => loop {
                        match module.places[place.0].address {
                            Address::Field(base, _) | Address::Index(base, _) => place = base,
                            Address::Local(local) => {
                                if module.storage[local.index()] != Storage::Value {
                                    self.subscription_reads.insert(index);
                                }
                                break;
                            }
                            Address::Global(global) => {
                                if matches!(
                                    hir.declaration_info[global.index()].kind,
                                    DeclarationKind::Global { mutable: true }
                                ) {
                                    self.subscription_reads.insert(index);
                                }
                                break;
                            }
                        }
                    },
                    _ => {}
                }
            }
        }
        self.bind_projection_read_capture(hir, module);
        for (&work, reaction) in &self.row_reactions {
            if self.feedback.contains(&work) {
                for source in reaction.groups.iter().flat_map(|group| &group.sources) {
                    if let RowSourceRoot::Derived(id) = source.root {
                        debug_assert!(self.logged_derives.contains(&id.index()));
                    }
                    if let RowSourceRoot::Local(local) = source.root
                        && let Type::Record(id) = module.local_types[local.index()]
                        && let Some(projection) = module.projections.get(&id.index())
                    {
                        debug_assert!(
                            projection
                                .fields
                                .iter()
                                .filter(|(field, _)| source
                                    .fields
                                    .first()
                                    .is_none_or(|head| head == field))
                                .all(|(field, _)| self.field(field.index()).logged)
                        );
                    }
                }
            }
        }
    }

    fn bind_projection_read_capture(&mut self, hir: &Hir, module: &Module<'_>) {
        if self.no_field(|f| f.logged) {
            return;
        }
        // The same helper can read a fixed source for one calculation and a
        // selected source for another. Resolve this at each concrete read site.
        let mut sites = HashMap::<Site, HashMap<Calculation, bool>>::new();
        for dependency in &hir.analysis.dependencies {
            let calculation = dependency.calculation;
            let fixed_candidate = match calculation {
                Calculation::Field(field) if self.field(field.index()).logged => {
                    !self.field(field.index()).feedback
                }
                Calculation::Global(id) if self.logged_derives.contains(&id.index()) => false,
                _ => continue,
            };
            let effect = hir.analysis.effects[dependency.effect.index()];
            let EffectKind::Access(access, AccessMode::Read) = effect.kind else {
                continue;
            };
            let root = hir.analysis.accesses[access.index()].root;
            let fixed = fixed_candidate
                && !dependency.dynamic
                && match root {
                    AccessRoot::Global(id) => matches!(
                        hir.declaration_info[id.index()].kind,
                        DeclarationKind::Global { mutable: true }
                    ),
                    _ => {
                        matches!(calculation, Calculation::Field(field) if is_fixed_row(hir, module, field, root))
                    }
                };
            sites
                .entry(effect.site)
                .or_default()
                .entry(calculation)
                .and_modify(|previous| *previous &= fixed)
                .or_insert(fixed);
        }
        let mut scoped = std::collections::BTreeSet::new();
        self.subscription_reads.retain(|index| {
            let Op::Read { place, .. } = module.steps[*index].op else {
                return true;
            };
            let site = Site::Value(module.places[place.0].origin);
            let Some(contexts) = sites.get(&site) else {
                return true;
            };
            let mut excluded: Vec<_> = contexts
                .iter()
                .filter_map(|(calculation, &fixed)| match calculation {
                    Calculation::Field(field) if fixed => Some(field.index()),
                    _ => None,
                })
                .collect();
            if excluded.is_empty() {
                return true;
            }
            if excluded.len() == contexts.len() && !self.dynamic_read_steps.contains(index) {
                return false;
            }
            excluded.sort_unstable();
            scoped.extend(&excluded);
            self.subscription_read_exclusions.insert(*index, excluded);
            true
        });
        for field in scoped {
            self.projection_fields.entry(field).or_default().scoped = true;
        }
    }

    fn calculation_sources(
        &self,
        hir: &Hir,
        id: crate::syntax::ast::DeclId,
        field: Option<crate::ir::FieldId>,
        out: &mut Vec<Calculation>,
    ) {
        match hir.declaration_info[id.index()].kind {
            DeclarationKind::Derive => out.push(Calculation::Global(id)),
            DeclarationKind::Projection => {
                if let Some(field) = field {
                    out.push(Calculation::Field(field));
                } else {
                    out.extend(
                        hir.declarations[id.index()]
                            .fields
                            .clone()
                            .map(|field| Calculation::Field(crate::ir::FieldId(field))),
                    );
                }
            }
            _ => {}
        }
    }

    pub fn uses_subscriptions(&self) -> bool {
        !self.logged_derives.is_empty() || !self.no_field(|f| f.logged) || !self.feedback.is_empty()
    }
}
