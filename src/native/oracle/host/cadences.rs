//! Reference scheduling by scanning each cadence group for its next deadline.
use super::{Fault, Machine, Result};
use crate::ir::{Cadence, Flow, LocalId, Operation, Phase, SlotKind, ValueId};
use crate::native::ecs;
use crate::syntax::ast::{DeclId, Unary};
use std::ops::Range;

#[derive(Clone, Copy, Default)]
pub(super) struct Timer {
    deadline: Option<u64>,
    steps: u32,
}

impl Machine<'_> {
    pub(super) fn tick(&mut self, module: &ecs::Module<'_>, budget: u32) -> Result<()> {
        for timer in &mut self.host.timers {
            timer.steps = 0;
        }
        let facts = module.schedule.facts;
        let mut adjacent = facts.adjacent.iter().peekable();
        for phase in &facts.phases {
            match phase.phase {
                Phase::Custom(id) if facts.cadences[id.index()].is_some() => {
                    self.run_deadlines(module, &[id], budget, Some(&phase.slots))?;
                }
                Phase::Startup | Phase::Shutdown => {}
                _ => self.run_slots(module, phase.slots.clone(), budget)?,
            }
            if let Some((_, slots)) = adjacent.next_if(|entry| entry.0 == phase.phase) {
                self.run_slots(module, slots.clone(), budget)?;
            }
        }
        Ok(())
    }

    fn run_slots(
        &mut self,
        module: &ecs::Module<'_>,
        slots: Range<u32>,
        budget: u32,
    ) -> Result<()> {
        let facts = module.schedule.facts;
        let pieces = facts.pieces(slots);
        let walk = pieces.into_iter().flat_map(|(slots, repeat)| {
            let times = repeat.map_or(1, |repeat| repeat.times);
            (0..times).flat_map(move |_| slots.clone())
        });
        for index in walk {
            let slot = &facts.slots[index as usize];
            match slot.kind {
                SlotKind::Work(id) => self.invoke(module, id, true)?,
                SlotKind::CadenceGroup => self.run_deadlines(
                    module,
                    &facts.members[slot.members.start as usize..slot.members.end as usize],
                    budget,
                    None,
                )?,
            }
        }
        Ok(())
    }

    fn run_deadlines(
        &mut self,
        module: &ecs::Module<'_>,
        members: &[DeclId],
        budget: u32,
        phase: Option<&Range<u32>>,
    ) -> Result<()> {
        let now = self.host.simulation;
        loop {
            let Some((deadline, _, owner)) = members
                .iter()
                .enumerate()
                .filter_map(|(rank, &id)| {
                    self.host.timers[id.index()]
                        .deadline
                        .map(|deadline| (deadline, rank, id))
                })
                .min_by_key(|&(deadline, rank, _)| (deadline, rank))
            else {
                break;
            };
            if deadline > now {
                break;
            }
            let cadence = self.hir.analysis.cadences[owner.index()].unwrap();
            let timer = &mut self.host.timers[owner.index()];
            if timer.steps == budget {
                break;
            }
            timer.steps += 1;
            self.host.elapsed = deadline;
            if let Some(slots) = phase {
                self.run_slots(module, slots.clone(), budget)?;
            } else {
                self.invoke(module, owner, true)?;
            }
            if self.host.timers[owner.index()].deadline == Some(deadline) {
                self.host.timers[owner.index()].deadline =
                    Some(self.next_deadline(owner, cadence, deadline)?);
            }
        }
        self.host.elapsed = now;
        Ok(())
    }

    /// Simulation time since the last deadline of a periodic system.
    pub(in crate::native::oracle) fn since(&self, system: DeclId) -> u64 {
        let period = self.hir.analysis.cadences[system.index()].map_or(0, |c| c.period_ns);
        match self.host.timers[system.index()].deadline {
            Some(next) => (self.host.elapsed + period).saturating_sub(next),
            None => 0,
        }
    }

    fn next_deadline(&self, id: DeclId, cadence: Cadence, origin: u64) -> Result<u64> {
        let source = self.hir.declarations[id.index()].period.unwrap();
        origin.checked_add(cadence.period_ns).ok_or(Fault {
            code: "R011",
            span: self.hir.values[source.index()].span,
        })
    }

    pub(super) fn update_cadences(&mut self) -> Result<()> {
        for (index, cadence) in self.hir.analysis.cadences.iter().copied().enumerate() {
            let Some(cadence) = cadence else {
                continue;
            };
            let condition = self.hir.declarations[index].condition;
            let active = condition
                .and_then(|value| self.state_condition(value, &mut Vec::new(), None))
                .unwrap_or(true);
            if !active {
                self.host.timers[index].deadline = None;
            } else if self.host.timers[index].deadline.is_none() {
                let now = self.host.simulation;
                self.host.timers[index].deadline =
                    Some(self.next_deadline(DeclId::from_index(index), cadence, now)?);
            }
        }
        Ok(())
    }

    fn state_condition(
        &self,
        value: ValueId,
        calls: &mut Vec<DeclId>,
        locals: Option<&[(LocalId, bool)]>,
    ) -> Option<bool> {
        if let Some(flag) = self.hir.known_bool(value) {
            return Some(flag);
        }
        match self.hir.values[value.index()].operation {
            Operation::Variant { state, index } => Some(self.host.state(state) == index),
            Operation::Local(local) => locals?
                .iter()
                .find_map(|&(id, value)| (id == local).then_some(value)),
            Operation::Unary(Unary::Not, input) => self
                .state_condition(input, calls, locals)
                .map(|value| !value),
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
                otherwise: None,
            } => {
                let left = self.state_condition(left, calls, locals);
                let right = self.state_condition(right, calls, locals);
                match (left, right) {
                    (Some(a), Some(b)) => Some(if evaluate_right_on { a && b } else { a || b }),
                    (Some(flag), None) | (None, Some(flag))
                        if locals.is_none() && flag != evaluate_right_on =>
                    {
                        Some(flag)
                    }
                    _ => None,
                }
            }
            Operation::Call(id, ref args) if args.is_empty() && !calls.contains(&id) => {
                calls.push(id);
                let result = self.state_function(id, calls);
                calls.pop();
                result
            }
            _ => None,
        }
    }

    fn state_function(&self, id: DeclId, calls: &mut Vec<DeclId>) -> Option<bool> {
        let mut flow = self.hir.declarations[id.index()].root?;
        let mut locals = Vec::new();
        loop {
            match self.hir.flows[flow.index()].kind {
                Flow::Bind(local, origin, next) => {
                    let value = self.state_condition(origin, calls, Some(&locals))?;
                    locals.push((local, value));
                    flow = next;
                }
                Flow::Return(Some(value), _) => {
                    return self.state_condition(value, calls, Some(&locals));
                }
                _ => return None,
            }
        }
    }
}
