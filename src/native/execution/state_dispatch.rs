//! Groups the systems that one state variant enables.
use crate::ir::SlotKind;
use crate::native::{ecs::Stage, low::Module, publication::StateTest};
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Group {
    pub machine: usize,
    pub cases: Vec<(u32, DeclId)>,
    pub dense: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::native) struct StateDispatch {
    pub groups: BTreeMap<u32, Group>,
    members: BTreeSet<usize>,
}

impl StateDispatch {
    pub fn plan(module: &Module<'_>) -> Self {
        let mut result = Self::default();
        let host = &module.host;
        if host.activations().next().is_none() || host.machines.is_empty() {
            return result;
        }
        let facts = module.schedule.facts;
        for stage in [Stage::Startup, Stage::Tick, Stage::Shutdown] {
            for slots in module.schedule.stage_slots(stage) {
                let mut pending: Option<(u32, Group)> = None;
                let mut variants = BTreeSet::new();
                for rank in slots {
                    let case = match facts.slots[rank as usize].kind {
                        SlotKind::Work(id) => Self::case(module, id),
                        SlotKind::CadenceGroup => None,
                    };
                    if let Some((machine, variant, id)) = case {
                        if let Some((_, group)) = &mut pending
                            && machine == group.machine
                            && variants.insert(variant)
                        {
                            group.cases.push((variant, id));
                        } else {
                            result.finish(pending.take());
                            variants.clear();
                            variants.insert(variant);
                            pending = Some((
                                rank,
                                Group {
                                    machine,
                                    cases: vec![(variant, id)],
                                    dense: false,
                                },
                            ));
                        }
                    } else {
                        result.finish(pending.take());
                        variants.clear();
                    }
                }
                result.finish(pending);
            }
        }
        result
    }

    fn case(module: &Module<'_>, id: DeclId) -> Option<(usize, u32, DeclId)> {
        let host = &module.host;
        let index = id.index();
        let activation = host.works[index].activation.as_ref()?;
        let [
            StateTest::Variant {
                machine,
                variant,
                equal: true,
            },
        ] = activation.tests[..]
        else {
            return None;
        };
        let publication = host.for_work(&module.schedule, id);
        // A routed event can run an effectful guard before the next slot.
        if activation.exact
            && host.machines.contains(&machine)
            && !host.works[index].slot.is_some()
            && !host.works[index].handler.is_some()
            && !publication.transitions
            && publication.events.is_empty()
        {
            Some((machine, variant, id))
        } else {
            None
        }
    }

    fn finish(&mut self, pending: Option<(u32, Group)>) {
        if let Some((slot, mut group)) = pending
            && group.cases.len() > 1
        {
            group.cases.sort_unstable_by_key(|&(variant, _)| variant);
            group.dense = (3..=8).contains(&group.cases.len())
                && group
                    .cases
                    .iter()
                    .enumerate()
                    .all(|(index, &(variant, _))| index == variant as usize);
            self.members
                .extend(group.cases.iter().map(|&(_, work)| work.index()));
            self.groups.insert(slot, group);
        }
    }

    pub fn contains(&self, work: usize) -> bool {
        self.members.contains(&work)
    }
}
