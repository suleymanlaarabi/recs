//! Which whole systems can run beside each other, and in what order the
//! others wait. A system that conflicts with an earlier one starts after it,
//! so the results are those of the schedule order.
use super::effects::{Effects, Summaries, row_effects};
use crate::ir::{Phase, SlotKind};
use crate::native::low::{Exit, Module, Op};
use crate::native::publication::Stages;
use crate::syntax::ast::DeclId;
use std::ops::Range;

/// The most systems of one graph. The runtime reserves a slot for each.
pub(in crate::native) const NODES: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct System {
    pub(in crate::native) effects: Effects,
    /// Estimated cost of one row of its scans, or of the whole body without one.
    pub(in crate::native) cost: u32,
    /// The scans whose rows give the size of the work, callees included.
    pub(in crate::native) scans: Vec<usize>,
    /// The body repeats work that no table measures.
    pub(in crate::native) unbounded: bool,
}

impl System {
    /// A system that only reads and writes values: nothing it does is recorded
    /// in a list that another system shares.
    pub(super) fn plan(
        module: &Module<'_>,
        summaries: &mut Summaries,
        work: DeclId,
    ) -> Result<Self, &'static str> {
        let index = work.index();
        let function = module.functions[index]
            .as_ref()
            .ok_or("no native function")?;
        let host = &module.host;
        let plan = &host.works[index];
        if plan.handler.is_some() {
            return Err("handlers run with their events");
        }
        if plan.timer.is_some() {
            return Err("cadences run on their timer");
        }
        if plan.reaction.is_some() || plan.rows.is_some() || plan.slot.is_some() {
            return Err("reactions wait for the changes before them");
        }
        if plan.cascade.is_some() || !plan.change_queries.is_empty() || plan.guard_publishes {
            return Err("change tracking or transitions");
        }
        if function.expression.is_some() && !host.activation_handles_condition(index) {
            return Err("guard");
        }
        if !function.parameters.is_empty() || function.result != crate::ir::Type::Unit {
            return Err("not a system");
        }
        if module
            .engine
            .is_some_and(|e| e.bindings.iter().any(|b| b.writer == work))
        {
            return Err("guard, observer or engine entry point");
        }
        // Marked columns are published once the graph is done.
        let stages = host.for_work(&module.schedule, work);
        let marks = Stages {
            changes: stages.changes,
            ..Stages::default()
        };
        if *stages != marks {
            return Err("publishes commands, events or reactions");
        }
        let effects = row_effects(module, summaries, index)?;
        let mut system = Self {
            effects,
            cost: 0,
            scans: Vec::new(),
            unbounded: false,
        };
        system.measure(module, index, 0);
        let cost = function
            .blocks
            .clone()
            .map(|b| super::row_kernels::cost(module, module.blocks[b].code.clone(), 0))
            .fold(0usize, usize::saturating_add);
        system.cost = cost.clamp(1, u32::MAX as usize) as u32;
        Ok(system)
    }

    fn measure(&mut self, module: &Module<'_>, function: usize, depth: usize) {
        let Some(f) = &module.functions[function] else {
            return;
        };
        self.scans.extend(f.scans.clone());
        for block in f.blocks.clone() {
            let b = &module.blocks[block];
            let repeats = matches!(b.exit, Exit::ParallelFor { .. })
                || (f.scans.is_empty()
                    && b.exit
                        .targets()
                        .into_iter()
                        .flatten()
                        .any(|to| to.0 <= block));
            self.unbounded |= repeats;
            for step in &module.steps[b.code.clone()] {
                if let Op::Call(_, callee, ..) = step.op
                    && depth < 8
                {
                    self.measure(module, callee.index(), depth + 1);
                }
            }
        }
    }
}

/// The consecutive isolated systems from the slot `first`.
pub(in crate::native) fn run(module: &Module<'_>, first: u32, end: u32) -> Vec<DeclId> {
    let dispatch = &module.execution.state_dispatch;
    (first..end)
        .map_while(
            |rank| match module.schedule.facts.slots[rank as usize].kind {
                SlotKind::Work(id)
                    if module.execution.systems.contains_key(&id.index())
                        && !dispatch.contains(id.index())
                        && !dispatch.groups.contains_key(&rank) =>
                {
                    Some(id)
                }
                _ => None,
            },
        )
        .take(NODES)
        .collect()
}

/// A part of the frame, in order.
pub(in crate::native) enum Part {
    /// Slots that one walk runs. Neighbouring phases are joined, so that
    /// their systems overlap too.
    Slots(Range<u32>),
    /// A phase that a cadence repeats.
    Cadence { group: usize, phase: DeclId, slots: Range<u32> },
}

pub(in crate::native) fn frame(module: &Module<'_>) -> Vec<Part> {
    let facts = module.schedule.facts;
    // Bindings are observed once per walk: joining would observe less often.
    let joins = module
        .engine
        .is_none_or(|engine| !engine.bindings.iter().any(|b| b.reactive));
    let mut parts: Vec<Part> = Vec::new();
    let push = |parts: &mut Vec<Part>, slots: Range<u32>| match parts.last_mut() {
        Some(Part::Slots(last)) if joins && last.end == slots.start => last.end = slots.end,
        _ => parts.push(Part::Slots(slots)),
    };
    let mut adjacent = facts.adjacent.iter().peekable();
    for phase in &facts.phases {
        if let Phase::Custom(id) = phase.phase
            && let Some(&group) = module.host.phase_groups.get(&id.index())
        {
            parts.push(Part::Cadence {
                group,
                phase: id,
                slots: phase.slots.clone(),
            });
        } else if phase.phase != Phase::Startup && phase.phase != Phase::Shutdown {
            push(&mut parts, phase.slots.clone());
        }
        if let Some((_, slots)) = adjacent.next_if(|entry| entry.0 == phase.phase) {
            push(&mut parts, slots.clone());
        }
    }
    parts
}

/// The waits of consecutive isolated systems.
#[derive(Debug)]
pub(in crate::native) struct Graph {
    /// For each system, the later ones that wait for it directly.
    pub(in crate::native) successors: Vec<Vec<usize>>,
    /// For each system, how many it waits for directly.
    pub(in crate::native) waits: Vec<u32>,
    /// For each system, the direct waits and the data that causes each.
    pub(in crate::native) causes: Vec<Vec<(usize, DeclId)>>,
}

impl Graph {
    pub(in crate::native) fn new(module: &Module<'_>, works: &[DeclId]) -> Self {
        let system = |i: usize| &module.execution.systems[&works[i].index()];
        let count = works.len();
        // `before[j]` holds every system that ends before `j` starts.
        let mut before: Vec<Vec<bool>> = Vec::with_capacity(count);
        let mut successors = vec![Vec::new(); count];
        let mut waits = vec![0; count];
        let mut causes = vec![Vec::new(); count];
        for j in 0..count {
            let mut done = vec![false; count];
            for i in (0..j).rev() {
                // Already waited for through a later one.
                if done[i] {
                    continue;
                }
                if let Some(data) = system(i).effects.conflict(&system(j).effects, module) {
                    successors[i].push(j);
                    waits[j] += 1;
                    causes[j].push((i, data));
                    done[i] = true;
                    for (k, &earlier) in before[i].iter().enumerate() {
                        done[k] |= earlier;
                    }
                }
            }
            before.push(done);
        }
        Self {
            successors,
            waits,
            causes,
        }
    }

    /// Every system waits for the one before it: nothing can overlap.
    pub(in crate::native) fn is_chain(&self) -> bool {
        self.successors
            .iter()
            .enumerate()
            .take(self.successors.len().saturating_sub(1))
            .all(|(i, next)| next.contains(&(i + 1)))
    }
}
