//! Bind phase steps and cadence groups to deadline queues and typed work.
use super::c::{C, location};
use crate::ir::Phase;
use crate::native::publication::{Activation, StateTest};
use std::ops::Range;

impl C<'_, '_> {
    pub(super) fn has_state_cadences(&self) -> bool {
        self.module.host.timers.values().any(|timer| {
            timer
                .activation
                .states
                .iter()
                .any(|state| self.module.host.machines.contains(state))
        })
    }

    pub(super) fn cadence_storage(&mut self) {
        let plan = &self.module.host;
        if plan.time_delta {
            self.line(format_args!("static uint64_t recs_delta;"));
        }
        if plan.timers.is_empty() {
            return;
        }
        self.out.push_str(include_str!("../runtime/cadences.c"));
        self.line(format_args!("static bool recs_report_lag;"));
        if plan.time_elapsed {
            self.line(format_args!("static uint64_t recs_elapsed;"));
        }
        if self.has_state_cadences() {
            self.line(format_args!("static uint64_t recs_simulation;"));
        }
        for (&id, timer) in &plan.timers {
            let rank = timer.rank;
            let period = timer.period;
            let site = location(self.source, &self.lines, timer.span);
            self.line(format_args!("static recs_timer recs_timer_{id} = {{ .period = UINT64_C({period}), .rank = UINT32_C({rank}), .site = {site} }};"));
        }
        for (group, data) in plan.cadence_groups.iter().enumerate() {
            if data.timers.len() == 1 {
                continue;
            }
            let length = data.timers.len() + 1;
            self.line(format_args!(
                "static recs_timer *recs_due_heap_{group}[{length}];"
            ));
            self.line(format_args!(
                "static recs_deadlines recs_due_{group} = {{ .heap = recs_due_heap_{group} }};"
            ));
        }
        if self.has_state_cadences() {
            self.line(format_args!(
                "typedef struct {{ bool queued; void (*update)(void); }} recs_timer_update;"
            ));
            self.line(format_args!(
                "static recs_timer_update *recs_updated_timers[{}];",
                plan.timers.len()
            ));
            self.line(format_args!("static size_t recs_updated_timer_count;"));
            for (&id, timer) in &plan.timers {
                if timer
                    .activation
                    .states
                    .iter()
                    .any(|state| plan.machines.contains(state))
                {
                    self.line(format_args!("static void recs_update_timer_{id}(void);"));
                    self.line(format_args!("static recs_timer_update recs_mark_timer_{id} = {{ .update = recs_update_timer_{id} }};"));
                }
            }
            self.line(format_args!(
                "static inline void recs_mark_timer(recs_timer_update *timer) {{"
            ));
            self.indent += 1;
            self.line(format_args!("if (timer->queued) return;"));
            self.line(format_args!("timer->queued = true;"));
            self.line(format_args!(
                "recs_updated_timers[recs_updated_timer_count++] = timer;"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn cadence_helpers(&mut self) {
        let plan = &self.module.host;
        for (&id, timer) in &plan.timers {
            let group = timer.group;
            let single = plan.cadence_groups[group].timers.len() == 1;
            let state_dependent = timer
                .activation
                .states
                .iter()
                .any(|state| plan.machines.contains(state));
            let now = if state_dependent {
                "recs_simulation"
            } else {
                "0"
            };
            self.line(format_args!("static void recs_update_timer_{id}(void) {{"));
            self.indent += 1;
            let active = self.emit_activation(&timer.activation);
            self.line(format_args!("const bool active = {active};"));
            let enable = if state_dependent {
                format!("active && !recs_timer_{id}.index")
            } else {
                "active".into()
            };
            if single {
                self.line(format_args!("if ({enable}) {{"));
                self.indent += 1;
                self.line(format_args!(
                    "recs_timer_{id}.deadline = recs_next_deadline(&recs_timer_{id}, {now});"
                ));
                self.line(format_args!("recs_timer_{id}.index = 1;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                if state_dependent {
                    self.line(format_args!("if (!active) recs_timer_{id}.index = 0;"));
                }
            } else {
                self.line(format_args!(
                    "if ({enable}) recs_enable_timer(&recs_due_{group}, &recs_timer_{id}, {now});"
                ));
                if state_dependent {
                    self.line(format_args!("if (!active && recs_timer_{id}.index) recs_disable_timer(&recs_due_{group}, &recs_timer_{id});"));
                }
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if self.has_state_cadences() {
            self.line(format_args!("static void recs_update_timers(void) {{"));
            self.indent += 1;
            self.line(format_args!(
                "for (size_t i = 0; i < recs_updated_timer_count; ++i) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "recs_timer_update *timer = recs_updated_timers[i];"
            ));
            self.line(format_args!("timer->queued = false;"));
            self.line(format_args!("timer->update();"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("recs_updated_timer_count = 0;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn emit_activation(&mut self, activation: &Activation) -> String {
        for (index, test) in activation.tests.iter().enumerate() {
            let expression = match *test {
                StateTest::Constant(flag) => flag.to_string(),
                StateTest::Variant {
                    machine,
                    variant,
                    equal,
                } => {
                    if self.module.host.machines.contains(&machine) {
                        let comparison = if equal { "==" } else { "!=" };
                        format!("recs_state_{machine}.active {comparison} UINT32_C({variant})")
                    } else {
                        ((variant == 0) == equal).to_string()
                    }
                }
                StateTest::Combine { left, right, all } => {
                    let op = if all { "&&" } else { "||" };
                    format!("test_{left} {op} test_{right}")
                }
            };
            self.line(format_args!("const bool test_{index} = {expression};"));
        }
        let result = activation.tests.len() - 1;
        format!("test_{result}")
    }

    pub(super) fn initialize_cadences(&mut self) {
        for id in self.module.host.timers.keys() {
            self.line(format_args!("recs_update_timer_{id}();"));
        }
    }

    pub(super) fn tick_phases(&mut self) {
        let plan = &self.module.host;
        let facts = self.module.schedule.facts;
        let mut adjacent = facts.adjacent.iter().peekable();
        for phase in &facts.phases {
            if let Phase::Custom(id) = phase.phase
                && let Some(&group) = plan.phase_groups.get(&id.index())
            {
                self.cadence_group(group, Some(phase.slots.clone()));
            } else if phase.phase != Phase::Startup && phase.phase != Phase::Shutdown {
                self.run_slots(phase.slots.clone());
            }
            if let Some((_, slots)) = adjacent.next_if(|entry| entry.0 == phase.phase) {
                self.run_slots(slots.clone());
            }
        }
    }

    pub(super) fn cadence_group(&mut self, group: usize, slots: Option<Range<u32>>) {
        let plan = &self.module.host;
        let data = &plan.cadence_groups[group];
        let single = data.timers.len() == 1;
        let may_rearm = !single
            || plan.timers[&data.timers[0].index()]
                .activation
                .states
                .iter()
                .any(|state| plan.machines.contains(state));
        self.line(format_args!("{{"));
        self.indent += 1;
        if single {
            let work = data.timers[0].index();
            self.line(format_args!(
                "recs_timer *const timer = &recs_timer_{work};"
            ));
            if plan.timers[&work].activation.tests == [StateTest::Constant(true)] {
                self.line(format_args!("for (;;) {{"));
            } else {
                self.line(format_args!("while (timer->index) {{"));
            }
        } else {
            self.line(format_args!("while (recs_due_{group}.count) {{"));
        }
        self.indent += 1;
        if !single {
            self.line(format_args!(
                "recs_timer *timer = recs_due_{group}.heap[1];"
            ));
        }
        self.line(format_args!("const uint64_t deadline = timer->deadline;"));
        self.line(format_args!("if (deadline > simulation) break;"));
        self.line(format_args!(
            "if (!recs_catch_up(timer, simulation, recs_report_lag)) break;"
        ));
        if plan.time_elapsed {
            self.line(format_args!("recs_elapsed = deadline;"));
        }
        if let Some(slots) = slots {
            self.run_slots(slots);
        } else if let [work] = data.timers.as_slice() {
            self.invocation(*work);
        } else {
            self.line(format_args!("switch (timer->rank) {{"));
            self.indent += 1;
            for (rank, &work) in data.timers.iter().enumerate() {
                self.line(format_args!("case {rank}: {{"));
                self.indent += 1;
                self.invocation(work);
                self.line(format_args!("break;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if may_rearm {
            self.line(format_args!(
                "if (timer->index && timer->deadline == deadline) {{"
            ));
            self.indent += 1;
        }
        self.line(format_args!(
            "timer->deadline = recs_next_deadline(timer, deadline);"
        ));
        if !single {
            self.line(format_args!(
                "recs_deadline_down(&recs_due_{group}, timer->index, timer);"
            ));
        }
        if may_rearm {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }
}
