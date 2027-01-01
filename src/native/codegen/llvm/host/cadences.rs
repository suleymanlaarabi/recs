//! Bind phase steps and cadence groups to deadline queues and typed work.
use super::super::cg::*;
use super::super::{Gen, profile::Series};
use crate::native::execution::system_graph::{self, Part};
use crate::ir::Phase;
use crate::native::publication::{Activation, StateTest};
use std::ops::Range;

/// The clocks of the frame being run.
#[derive(Clone, Copy)]
pub(in super::super) struct Tick {
    pub simulation: V,
    /// Wall clock start and period, when repeated steps share a frame budget.
    pub budget: Option<(V, V)>,
}

impl Gen<'_> {
    pub(in super::super) fn has_state_cadences(&self) -> bool {
        self.module.host.timers().any(|(_, timer)| {
            timer
                .activation
                .states
                .iter()
                .any(|state| self.module.host.machines.contains(state))
        })
    }

    pub(in super::super) fn cadence_storage(&mut self) {
        let module = self.module;
        let plan = &module.host;
        self.runtime("recs_now", U64, &[]);
        self.runtime("recs_clock_add", U64, &[U64, U64]);
        if module.time_scale.is_some() {
            self.runtime("recs_scale_frame", U64, &[U64, F32]);
        }
        if plan.time_delta {
            self.global("recs_delta", U64, None);
        }
        if plan.time_elapsed {
            self.global("recs_elapsed", U64, None);
        }
        if plan.wall_clock {
            self.global("recs_frame_start", U64, None);
        }
        if !plan.has_timers() {
            return;
        }
        let timer = self.struct_ty(
            "recs_timer",
            &[
                ("deadline", U64),
                ("period", U64),
                ("tick", U64),
                ("steps", U32),
                ("rank", U32),
                ("index", SIZE),
                ("site", PCHAR),
            ],
        );
        let ptimer = self.ptr(timer);
        let pptimer = self.ptr(ptimer);
        let queue = self.struct_ty("recs_deadlines", &[("heap", pptimer), ("count", SIZE)]);
        let pqueue = self.ptr(queue);
        self.runtime("recs_deadline_down", VOID, &[pqueue, SIZE, ptimer]);
        self.runtime("recs_next_deadline", U64, &[ptimer, U64]);
        self.runtime("recs_enable_timer", VOID, &[pqueue, ptimer, U64]);
        self.runtime("recs_disable_timer", VOID, &[pqueue, ptimer]);
        self.runtime("recs_catch_up", BOOL, &[ptimer, U64, BOOL]);
        self.global("recs_report_lag", BOOL, None);
        if self.has_state_cadences() {
            self.global("recs_simulation", U64, None);
        }
        for (id, data) in plan.timers() {
            let site = self.location(data.span);
            let init = self.const_struct(
                timer,
                &mut [
                    self.u64(0).v,
                    self.u64(data.period).v,
                    self.u64(0).v,
                    self.u32(0).v,
                    self.u32(data.rank as u64).v,
                    self.size(0).v,
                    site.v,
                ],
            );
            self.global(&format!("recs_timer_{id}"), timer, Some(init));
        }
        for (group, data) in plan.cadence_groups.iter().enumerate() {
            if data.timers.len() == 1 {
                continue;
            }
            let length = data.timers.len() as u64 + 1;
            let heap_ty = self.array(ptimer, length);
            let heap = self.global(&format!("recs_due_heap_{group}"), heap_ty, None);
            let init = self.const_struct(queue, &mut [heap.p, self.size(0).v]);
            self.global(&format!("recs_due_{group}"), queue, Some(init));
        }
    }

    pub(in super::super) fn cadence_helpers(&mut self) {
        let module = self.module;
        let plan = &module.host;
        for (id, timer) in plan.timers() {
            let group = timer.group;
            let single = plan.cadence_groups[group].timers.len() == 1;
            let state_dependent = timer
                .activation
                .states
                .iter()
                .any(|state| plan.machines.contains(state));
            let activation = &timer.activation;
            let name = format!("recs_update_timer_{id}");
            self.func(&name, VOID, &[], 0);
            self.define(&name, |g, []| {
                let now = if state_dependent {
                    g.get("recs_simulation")
                } else {
                    g.u64(0)
                };
                let timer = g.var(&format!("recs_timer_{id}"));
                let pointer = g.addr(timer);
                let index = g.member(timer, "index");
                let active = g.emit_activation(activation);
                let enable = if state_dependent {
                    let i = g.load(index);
                    let idle = g.eq(i, g.size(0));
                    g.band(active, idle)
                } else {
                    active
                };
                if single {
                    g.if_(enable, |g| {
                        let next = g.call("recs_next_deadline", &[pointer, now]);
                        g.assign(g.member(timer, "deadline"), next);
                        g.assign(index, g.size(1));
                    });
                    if state_dependent {
                        g.if_(g.not(active), |g| g.assign(index, g.size(0)));
                    }
                } else {
                    let queue = g.var(&format!("recs_due_{group}"));
                    let queue = g.addr(queue);
                    g.if_(enable, |g| {
                        g.call("recs_enable_timer", &[queue, pointer, now]);
                    });
                    if state_dependent {
                        let i = g.load(index);
                        let queued = g.ne(i, g.size(0));
                        let disable = g.band(g.not(active), queued);
                        g.if_(disable, |g| {
                            g.call("recs_disable_timer", &[queue, pointer]);
                        });
                    }
                }
            });
        }
    }

    pub(in super::super) fn emit_activation(&mut self, activation: &Activation) -> V {
        let mut tests: Vec<V> = Vec::new();
        for test in &activation.tests {
            let value = match *test {
                StateTest::Constant(flag) => self.bool(flag),
                StateTest::Variant {
                    machine,
                    variant,
                    equal,
                } => {
                    if self.module.host.machines.contains(&machine) {
                        let state = self.var(&format!("recs_state_{machine}"));
                        let active = self.load(self.member(state, "active"));
                        let v = self.u32(variant.into());
                        if equal {
                            self.eq(active, v)
                        } else {
                            self.ne(active, v)
                        }
                    } else {
                        self.bool((variant == 0) == equal)
                    }
                }
                StateTest::Combine { left, right, all } => {
                    let (a, b) = (tests[left], tests[right]);
                    if all { self.band(a, b) } else { self.bor(a, b) }
                }
            };
            tests.push(value);
        }
        *tests.last().expect("activation test")
    }

    pub(in super::super) fn initialize_cadences(&mut self) {
        let module = self.module;
        for (id, _) in module.host.timers() {
            self.call(&format!("recs_update_timer_{id}"), &[]);
        }
    }

    pub(in super::super) fn tick_phases(&mut self, tick: Tick) {
        // The profile times each phase on its own.
        if self.profile.is_some() {
            self.profiled_phases(tick);
            return;
        }
        for part in system_graph::frame(self.module) {
            match part {
                Part::Slots(slots) => self.run_slots(slots, Some(tick)),
                Part::Cadence {
                    group,
                    phase,
                    slots,
                } => self.cadence_group(group, Some((phase, slots)), tick),
            }
        }
    }

    fn profiled_phases(&mut self, tick: Tick) {
        let module = self.module;
        let plan = &module.host;
        let facts = module.schedule.facts;
        let mut adjacent = facts.adjacent.iter().peekable();
        for phase in &facts.phases {
            let measures_phase = !matches!(phase.phase, Phase::Startup | Phase::Shutdown);
            if measures_phase {
                self.profile_phase_begin(phase.phase);
            }
            if let Phase::Custom(id) = phase.phase
                && let Some(&group) = plan.phase_groups.get(&id.index())
            {
                self.cadence_group(group, Some((id, phase.slots.clone())), tick);
            } else if phase.phase != Phase::Startup && phase.phase != Phase::Shutdown {
                self.run_slots(phase.slots.clone(), Some(tick));
            }
            if let Some((_, slots)) = adjacent.next_if(|entry| entry.0 == phase.phase) {
                self.run_slots(slots.clone(), Some(tick));
            }
            if measures_phase {
                self.profile_end();
            }
        }
    }

    fn work_moves(&self, work: crate::syntax::ast::DeclId) -> bool {
        let module = self.module;
        module.engine.is_some_and(crate::ir::Engine::hierarchy)
            && module
                .engine_changes
                .get(work.index())
                .is_some_and(|flags| flags & crate::ir::Engine::LOCAL != 0)
    }

    /// Whether a step of the phase can write a pose.
    fn phase_moves(&self, mut slots: Range<u32>) -> bool {
        let facts = self.module.schedule.facts;
        slots.any(|rank| match facts.slots[rank as usize].kind {
            crate::ir::SlotKind::Work(id) => self.work_moves(id),
            crate::ir::SlotKind::CadenceGroup => false,
        })
    }

    pub(in super::super) fn cadence_group(
        &mut self,
        group: usize,
        slots: Option<(crate::syntax::ast::DeclId, Range<u32>)>,
        tick: Tick,
    ) {
        let module = self.module;
        let plan = &module.host;
        let data = &plan.cadence_groups[group];
        let single = data.timers.len() == 1;
        let may_rearm = !single
            || plan.works[data.timers[0].index()]
                .timer
                .as_ref()
                .unwrap()
                .activation
                .states
                .iter()
                .any(|state| plan.machines.contains(state));
        self.scope(|g| {
            let simulation = tick.simulation;
            let queue = (!single).then(|| g.var(&format!("recs_due_{group}")));
            let fixed = single.then(|| {
                let work = data.timers[0].index();
                let timer = g.var(&format!("recs_timer_{work}"));
                g.addr(timer)
            });
            let budget = tick
                .budget
                .filter(|_| slots.is_some())
                .map(|(start, period)| (g.spill(g.bool(false)), start, period));
            let body = |g: &mut Self| {
                let timer = match (fixed, queue) {
                    (Some(timer), _) => timer,
                    (None, Some(queue)) => {
                        let heap = g.load(g.member(queue, "heap"));
                        g.load(g.index(heap, g.size(1)))
                    }
                    _ => unreachable!(),
                };
                let deadline = g.load(g.arrow(timer, "deadline"));
                let later = g.gt(deadline, simulation);
                g.if_(later, |g| g.brk());
                // Always make progress. Only sample the wall clock for an
                // additional due step in a real window. Keep its deadline
                // armed if the current frame has exhausted its budget.
                if let Some((ran, start, period)) = budget {
                    let check = g.band(g.load(ran), g.ne(period, g.u64(0)));
                    g.if_(check, |g| {
                        let now = g.call("recs_now", &[]);
                        let elapsed = g.sub(now, start);
                        g.if_(g.ge(elapsed, period), |g| g.brk());
                    });
                    g.store(ran, g.bool(true));
                }
                let first = data.timers[0];
                let moves = match &slots {
                    Some((_, slots)) => g.phase_moves(slots.clone()),
                    None => data.timers.iter().any(|&work| g.work_moves(work)),
                };
                if moves {
                    // Earlier writes of this frame are not part of the step.
                    g.engine_flush_poses(None);
                }
                let lag = g.get("recs_report_lag");
                let ok = g.call("recs_catch_up", &[timer, simulation, lag]);
                g.if_(g.not(ok), |g| g.brk());
                if plan.time_elapsed {
                    g.set("recs_elapsed", deadline);
                }
                if let Some((phase, slots)) = slots.clone() {
                    g.profile_begin(Series::Step(phase));
                    g.run_slots(slots, Some(tick));
                    g.profile_end();
                } else if let [work] = data.timers.as_slice() {
                    g.profile_begin(Series::Cadence(*work));
                    g.invocation(*work);
                    g.profile_end();
                } else {
                    let rank = g.load(g.arrow(timer, "rank"));
                    let s = g.switch(rank);
                    for (rank, &work) in data.timers.iter().enumerate() {
                        g.case(&s, rank as i128);
                        g.profile_begin(Series::Cadence(work));
                        g.invocation(work);
                        g.profile_end();
                        g.brk();
                    }
                    g.end_switch(s);
                }
                if moves {
                    let period = g.load(g.arrow(timer, "period"));
                    let rank = g.load(g.arrow(timer, "rank"));
                    let cadence = g.add(g.u32(plan.cadence_number(first) as u64), rank);
                    g.engine_flush_poses(Some((cadence, deadline, period)));
                }
                let rearm = |g: &mut Self| {
                    let next = g.call("recs_next_deadline", &[timer, deadline]);
                    g.assign(g.arrow(timer, "deadline"), next);
                    if let Some(queue) = queue {
                        let queue = g.addr(queue);
                        let index = g.load(g.arrow(timer, "index"));
                        g.call("recs_deadline_down", &[queue, index, timer]);
                    }
                };
                if may_rearm {
                    let index = g.load(g.arrow(timer, "index"));
                    let queued = g.ne(index, g.size(0));
                    let current = g.load(g.arrow(timer, "deadline"));
                    let same = g.eq(current, deadline);
                    let again = g.band(queued, same);
                    g.if_(again, rearm);
                } else {
                    rearm(g);
                }
            };
            match (fixed, queue) {
                (Some(timer), _) => {
                    let work = data.timers[0].index();
                    if plan.works[work].timer.as_ref().unwrap().activation.tests
                        == [StateTest::Constant(true)]
                    {
                        g.while_(|g| g.bool(true), body);
                    } else {
                        g.while_(
                            |g| {
                                let index = g.load(g.arrow(timer, "index"));
                                g.ne(index, g.size(0))
                            },
                            body,
                        );
                    }
                }
                (None, Some(queue)) => g.while_(
                    |g| {
                        let count = g.load(g.member(queue, "count"));
                        g.ne(count, g.size(0))
                    },
                    body,
                ),
                _ => unreachable!(),
            }
            if plan.time_elapsed {
                // Later work in the frame reads the frame's simulation time.
                g.set("recs_elapsed", simulation);
            }
        });
    }
}
