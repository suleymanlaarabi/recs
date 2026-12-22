//! Select the calculations that need concrete dependency subscriptions.
use super::{Plan, projections::is_fixed_row};
use crate::ir::{AccessMode, AccessRoot, Calculation, DeclarationKind, EffectKind, Hir, Site};
use crate::native::low::{Address, Module, Op, Storage};
use std::collections::{HashMap, HashSet};

impl Plan {
    pub(super) fn bind_subscriptions(&mut self, hir: &Hir, module: &Module<'_>) {
        let logged: HashSet<_> = hir
            .analysis
            .dependencies
            .iter()
            .filter(|dependency| dependency.dynamic)
            .filter_map(|dependency| match dependency.calculation {
                Calculation::Field(field)
                    if module.has_calculation(hir, dependency.calculation) =>
                {
                    Some(field)
                }
                _ => None,
            })
            .collect();
        let mut functions: Vec<usize> = Vec::new();
        let mut ranges = Vec::new();
        for field in logged {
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
                Calculation::Field(field) if self.field(field.index()).logged => true,
                Calculation::Global(id) if self.dynamic_derives.contains(&id.index()) => false,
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

    pub fn uses_subscriptions(&self) -> bool {
        !self.dynamic_derives.is_empty() || !self.no_field(|f| f.logged)
    }
}
