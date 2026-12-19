//! Walk ready work in compiled rank order between mandatory slots.
use super::c::C;
use crate::ir::SlotKind;
use std::collections::BTreeMap;
use std::ops::Range;

impl C<'_, '_> {
    pub(super) fn ready_storage(&mut self) {
        let plan = &self.module.host;
        for work in plan.work_activation.keys() {
            if !self.state_dispatch.contains(*work) {
                self.line(format_args!("static bool recs_active_{work};"));
            }
        }
        let Some(last) = plan.ready_slots.values().max() else {
            return;
        };
        let words = *last as usize / 64 + 1;
        let mut initial = BTreeMap::<u32, u64>::new();
        for (&work, &rank) in &plan.ready_slots {
            if plan.reactions.contains_key(&work)
                && !plan.handlers.contains_key(&work)
                && !plan.work_activation.contains_key(&work)
            {
                *initial.entry(rank / 64).or_default() |= 1u64 << (rank % 64);
            }
        }
        self.line(format_args!("static uint64_t recs_ready[{words}] = {{"));
        self.indent += 1;
        if initial.is_empty() {
            self.line(format_args!("0,"));
        }
        for (&index, &bits) in &initial {
            self.line(format_args!("[{index}] = UINT64_C({bits}),"));
        }
        self.indent -= 1;
        self.line(format_args!("}};"));
        // Keep a short scan for small schedules. For larger ones, skip empty
        // leaves using one summary bit per word.
        if words > 8 {
            let mut summary = BTreeMap::<u32, u64>::new();
            for index in initial.into_keys() {
                *summary.entry(index / 64).or_default() |= 1u64 << (index % 64);
            }
            let summary_words = words.div_ceil(64);
            self.line(format_args!("#define RECS_READY_SUMMARY"));
            self.line(format_args!(
                "static uint64_t recs_ready_summary[{summary_words}] = {{"
            ));
            self.indent += 1;
            if summary.is_empty() {
                self.line(format_args!("0,"));
            }
            for (index, bits) in summary {
                self.line(format_args!("[{index}] = UINT64_C({bits}),"));
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
        self.out.push_str(include_str!("../runtime/ready.c"));
    }

    pub(super) fn ready_helpers(&mut self) {
        let plan = &self.module.host;
        for (&work, activation) in &plan.work_activation {
            if self.state_dispatch.contains(work) {
                continue;
            }
            self.line(format_args!("static void recs_activate_{work}(void) {{"));
            self.indent += 1;
            let active = self.emit_activation(activation);
            self.line(format_args!("recs_active_{work} = {active};"));
            if plan.ready_slots.contains_key(&work) && !plan.handlers.contains_key(&work) {
                let pending = self.pending_reaction(work);
                self.line(format_args!("if ({active} && ({pending})) {{"));
                self.indent += 1;
                self.set_ready(work, true);
                self.indent -= 1;
                self.line(format_args!("}} else {{"));
                self.indent += 1;
                self.set_ready(work, false);
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn initialize_ready(&mut self) {
        for work in self.module.host.work_activation.keys() {
            if !self.state_dispatch.contains(*work) {
                self.line(format_args!("recs_activate_{work}();"));
            }
        }
    }

    pub(super) fn pending_reaction(&self, work: usize) -> String {
        if self.module.host.row_reactions.contains_key(&work) {
            return format!("recs_pending_rows_{work}");
        }
        self.module.host.reactions[&work]
            .iter()
            .map(|group| format!("recs_eligible_{group}"))
            .collect::<Vec<_>>()
            .join(" || ")
    }

    pub(super) fn run_slots(&mut self, slots: Range<u32>) {
        let facts = self.module.schedule.facts;
        let plan = &self.module.host;
        let mut pending = None;
        let mut observed = false;
        for rank in slots.clone() {
            let slot = facts.slots[rank as usize].kind;
            if !observed
                && let SlotKind::Work(id) = slot
                && self
                    .module
                    .engine
                    .is_some_and(|engine| engine.bindings.iter().any(|b| b.writer == id))
            {
                if let Some(first) = pending.take() {
                    self.run_ready(first..rank);
                }
                self.line(format_args!(
                    "if (recs_bindings_dirty) recs_observe_bindings();"
                ));
                observed = true;
            }
            if matches!(slot, SlotKind::Work(id) if self.module.engine.is_some_and(|engine| engine.host_work.contains(&Some(id))))
            {
                if let Some(first) = pending.take() {
                    self.run_ready(first..rank);
                }
                continue;
            }
            if matches!(slot, SlotKind::Work(work) if plan.ready_slots.contains_key(&work.index()))
            {
                pending.get_or_insert(rank);
                continue;
            }
            if let Some(first) = pending.take() {
                self.run_ready(first..rank);
            }
            if let Some(work) = self.fusions.start(rank) {
                self.line(format_args!("recs_fused_{work}();"));
                continue;
            }
            if let Some(group) = self.state_dispatch.groups.get(&rank) {
                self.run_state_group(group);
                continue;
            }
            match slot {
                SlotKind::Work(id)
                    if self.fusions.contains(id.index())
                        || self.state_dispatch.contains(id.index()) => {}
                SlotKind::Work(id) => self.invocation(id),
                SlotKind::CadenceGroup => self.cadence_group(plan.slot_groups[&rank], None),
            }
        }
        if let Some(first) = pending {
            self.run_ready(first..slots.end);
        }
    }

    fn run_state_group(&mut self, group: &crate::native::execution::state_dispatch::Group) {
        let machine = group.machine;
        if group.dense {
            // Group a dense prefix into pairs. The enclosing ranges let the
            // second case use the complement of the first comparison.
            self.line(format_args!("{{"));
            self.indent += 1;
            self.line(format_args!(
                "const uint32_t active = recs_state_{machine}.active;"
            ));
            for cases in group.cases.chunks(2) {
                let (variant, first) = cases[0];
                let prefix = if variant == 0 { "" } else { "else " };
                if let [_, (last, second)] = cases {
                    let upper = last + 1;
                    self.line(format_args!("{prefix}if (active < {upper}) {{"));
                    self.indent += 1;
                    self.line(format_args!("if (active == {variant}) {{"));
                    self.indent += 1;
                    self.invocation(first);
                    self.indent -= 1;
                    self.line(format_args!("}} else {{"));
                    self.indent += 1;
                    self.invocation(*second);
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                } else {
                    self.line(format_args!("{prefix}if (active == {variant}) {{"));
                    self.indent += 1;
                    self.invocation(first);
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        } else {
            self.line(format_args!("switch (recs_state_{machine}.active) {{"));
            self.indent += 1;
            for &(variant, work) in &group.cases {
                self.line(format_args!("case {variant}: {{"));
                self.indent += 1;
                self.invocation(work);
                self.line(format_args!("break;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn run_ready(&mut self, ranks: Range<u32>) {
        let first = ranks.start;
        let end = ranks.end;
        if ranks.len() == 1 {
            let SlotKind::Work(id) = self.module.schedule.facts.slots[first as usize].kind else {
                unreachable!("indexed work slot");
            };
            self.invocation(id);
            return;
        }
        self.line(format_args!("for (size_t rank = recs_next_ready({first}, {end}); rank < {end}; rank = recs_next_ready(rank + 1, {end})) {{"));
        self.indent += 1;
        self.line(format_args!("switch (rank) {{"));
        self.indent += 1;
        for rank in ranks {
            let SlotKind::Work(id) = self.module.schedule.facts.slots[rank as usize].kind else {
                unreachable!("indexed work slot");
            };
            self.line(format_args!("case {rank}:"));
            self.indent += 1;
            self.invocation(id);
            self.line(format_args!("break;"));
            self.indent -= 1;
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn set_ready(&mut self, work: usize, ready: bool) {
        if let Some(rank) = self.module.host.ready_slots.get(&work) {
            let action = if ready { "set" } else { "clear" };
            self.line(format_args!("recs_{action}_ready({rank});"));
        }
    }

    pub(super) fn wake_reaction(&mut self, group: usize) {
        self.line(format_args!("recs_eligible_{group} = true;"));
        let owner = self.module.host.group_owners[group];
        let plan = &self.module.host;
        if !plan.handlers.contains_key(&owner) {
            let guarded = plan.work_activation.contains_key(&owner);
            if guarded {
                self.line(format_args!("if (recs_active_{owner}) {{"));
                self.indent += 1;
            }
            self.set_ready(owner, true);
            if guarded {
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
    }
}
