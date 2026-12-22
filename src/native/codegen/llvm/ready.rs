//! Walk ready work in compiled rank order between mandatory slots.
use super::Gen;
use super::cg::*;
use crate::ir::SlotKind;
use std::collections::BTreeMap;
use std::ops::Range;

impl Gen<'_> {
    pub(super) fn ready_storage(&mut self) {
        let module = self.module;
        let plan = &module.host;
        for work in plan.work_activation.keys() {
            if !self.state_dispatch.contains(*work) {
                self.global(&format!("recs_active_{work}"), BOOL, None);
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
        let bits = |g: &mut Self, name: &str, words: usize, set: &BTreeMap<u32, u64>| {
            let mut bytes = vec![0u8; words * 8];
            for (&index, &bits) in set {
                bytes[index as usize * 8..][..8].copy_from_slice(&bits.to_le_bytes());
            }
            g.table_global(name, U64, &bytes, false);
        };
        bits(self, "recs_ready", words, &initial);
        // Keep a short scan for small schedules. For larger ones, skip empty
        // leaves using one summary bit per word.
        if words > 8 {
            let mut summary = BTreeMap::<u32, u64>::new();
            for &index in initial.keys() {
                *summary.entry(index / 64).or_default() |= 1u64 << (index % 64);
            }
            bits(self, "recs_ready_summary", words.div_ceil(64), &summary);
        }
        self.ready_runtime(words);
    }

    fn summary(&self) -> bool {
        self.has_global("recs_ready_summary")
    }

    /// `recs_next_bit` and `recs_next_ready`.
    fn ready_runtime(&mut self, words: usize) {
        let pwords = self.ptr(U64);
        self.func("recs_next_bit", SIZE, &[pwords, SIZE, SIZE], attr::INLINE);
        self.define("recs_next_bit", &["words", "first", "end"], |g| {
            let first = g.get("first");
            let end = g.get("end");
            let past = g.ge(first, end);
            g.if_(past, |g| g.ret(Some(end)));
            let index_init = g.div(first, g.size(64));
            let index = g.let_("index", index_init);
            let last = g.sub(end, g.size(1));
            let last = g.div(last, g.size(64));
            let words = g.get("words");
            let i = g.load(index);
            let word = g.load(g.index(words, i));
            let shift = g.rem(first, g.size(64));
            let mask = g.shl(g.u64(u64::MAX), shift);
            let ready_init = g.band(word, mask);
            let ready = g.let_("ready", ready_init);
            g.while_(
                |g| {
                    let r = g.load(ready);
                    g.eq(r, g.u64(0))
                },
                |g| {
                    let i = g.load(index);
                    let at_last = g.eq(i, last);
                    g.if_(at_last, |g| g.ret(Some(end)));
                    let i = g.inc(index);
                    let word = g.load(g.index(words, i));
                    g.store(ready, word);
                },
            );
            let r = g.load(ready);
            let low = g.ctz(r);
            let i = g.load(index);
            let base = g.mul(i, g.size(64));
            let rank = g.add(base, low);
            let inside = g.lt(rank, end);
            let v = g.select(inside, rank, end);
            g.ret(Some(v));
        });
        self.func("recs_next_ready", SIZE, &[SIZE, SIZE], attr::INLINE);
        let summary = self.summary();
        self.define("recs_next_ready", &["first", "end"], |g| {
            let first = g.get("first");
            let end = g.get("end");
            let ready = g.g("recs_ready");
            let ready = g.decay(ready);
            if !summary {
                let v = g.call("recs_next_bit", &[ready, first, end]);
                g.ret(Some(v));
                return;
            }
            let past = g.ge(first, end);
            g.if_(past, |g| g.ret(Some(end)));
            let index = g.div(first, g.size(64));
            let word = g.load(g.index(ready, index));
            let shift = g.rem(first, g.size(64));
            let mask = g.shl(g.u64(u64::MAX), shift);
            let bits = g.band(word, mask);
            let some = g.ne(bits, g.u64(0));
            g.if_(some, |g| {
                let low = g.ctz(bits);
                let base = g.mul(index, g.size(64));
                let rank = g.add(base, low);
                let inside = g.lt(rank, end);
                let v = g.select(inside, rank, end);
                g.ret(Some(v));
            });
            let last = g.sub(end, g.size(1));
            let last = g.div(last, g.size(64));
            let last = g.add(last, g.size(1));
            let summary = g.g("recs_ready_summary");
            let summary = g.decay(summary);
            let after = g.add(index, g.size(1));
            let next = g.call("recs_next_bit", &[summary, after, last]);
            let none = g.eq(next, last);
            g.if_(none, |g| g.ret(Some(end)));
            let word = g.load(g.index(ready, next));
            let low = g.ctz(word);
            let base = g.mul(next, g.size(64));
            let rank = g.add(base, low);
            let inside = g.lt(rank, end);
            let v = g.select(inside, rank, end);
            g.ret(Some(v));
        });
        let _ = words;
    }

    /// Count trailing zeros of a nonzero word.
    pub(super) fn ctz(&mut self, word: V) -> V {
        let word = self.convert(word, U64);
        unsafe {
            use llvm_sys::core::*;
            let name = c"llvm.cttz";
            let id = LLVMLookupIntrinsicID(name.as_ptr(), name.count_bytes());
            let mut raw = self.raw(U64);
            let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut raw, 1);
            let mut args = [word.v, self.bool(true).v];
            V {
                v: LLVMBuildCall2(
                    self.builder(),
                    LLVMGlobalGetValueType(f),
                    f,
                    args.as_mut_ptr(),
                    2,
                    super::EMPTY,
                ),
                t: U64,
            }
        }
    }

    pub(super) fn ready_helpers(&mut self) {
        let module = self.module;
        let plan = &module.host;
        for (&work, activation) in &plan.work_activation {
            if self.state_dispatch.contains(work) {
                continue;
            }
            let name = format!("recs_activate_{work}");
            self.func(&name, VOID, &[], 0);
            self.define(&name, &[], |g| {
                if g.hooks().activation == Some(work) {
                    g.runtime("recs_test_count", VOID, &[]);
                    g.call("recs_test_count", &[]);
                }
                let active = g.emit_activation(activation);
                g.set(&format!("recs_active_{work}"), active);
                if plan.ready_slots.contains_key(&work) && !plan.handlers.contains_key(&work) {
                    let pending = g.pending_reaction(work);
                    let ready = g.band(active, pending);
                    g.if_else(
                        ready,
                        |g| g.set_ready(work, true),
                        |g| g.set_ready(work, false),
                    );
                }
            });
        }
    }

    pub(super) fn initialize_ready(&mut self) {
        let module = self.module;
        for work in module.host.work_activation.keys() {
            if !self.state_dispatch.contains(*work) {
                self.call(&format!("recs_activate_{work}"), &[]);
            }
        }
    }

    pub(super) fn pending_reaction(&mut self, work: usize) -> V {
        let module = self.module;
        if module.host.row_reactions.contains_key(&work) {
            let rows = self.get(&format!("recs_pending_rows_{work}"));
            return self.ne(rows, self.zero(rows.t));
        }
        let mut any = self.bool(false);
        for group in &module.host.reactions[&work] {
            let eligible = self.get(&format!("recs_eligible_{group}"));
            any = self.bor(any, eligible);
        }
        any
    }

    pub(super) fn system_graphs(&mut self) {
        // The profiler uses a single ordered stack of invocations.
        if self.profile.is_some() || self.module.execution.systems.is_empty() {
            return;
        }
        self.runtime(
            "recs_parallel_systems",
            U32,
            &[PVOID, PVOID, U64, U32, U32],
        );
        for (&rank, graph) in &self.module.execution.systems {
            let edges = graph
                .tasks
                .iter()
                .flat_map(|t| [t.predecessors, t.successors])
                .flat_map(u64::to_le_bytes)
                .collect::<Vec<_>>();
            self.table_global(&format!("recs_edges_{rank}"), U64, &edges, true);
            let name = format!("recs_systems_{rank}");
            self.func(&name, U32, &[U32], 0);
            self.define(&name, &["task"], |g| {
                let switch = g.switch(g.get("task"));
                for (i, task) in graph.tasks.iter().enumerate() {
                    g.case(&switch, i as i128);
                    if task.render_changes {
                        let mask = g.call(&format!("recs_render_work_{}", task.work.index()), &[]);
                        g.ret(Some(mask));
                        continue;
                    }
                    let prefix = if task.fused.is_some() {
                        "recs_fused_"
                    } else {
                        "f"
                    };
                    g.call(&format!("{prefix}{}", task.work.index()), &[]);
                    g.ret(Some(g.u32(0)));
                }
                g.end_switch(switch);
                g.ret(Some(g.u32(0)));
            });
        }
    }

    pub(super) fn run_slots(&mut self, slots: Range<u32>) {
        let module = self.module;
        let facts = module.schedule.facts;
        let plan = &module.host;
        let mut pending = None;
        let mut observed = false;
        let mut skip = slots.start;
        for rank in slots.clone() {
            if rank < skip {
                continue;
            }
            if self.profile.is_none()
                && let Some(graph) = module.execution.systems.get(&rank)
            {
                if let Some(first) = pending.take() {
                    self.run_ready(first..rank);
                }
                let edges = self.addr(self.g(&format!("recs_edges_{rank}")));
                let participants = if let Some(id) = graph.work_buffer {
                    let buffer = self.g(&format!("g{id}"));
                    let count = self.load(self.member(buffer, "count"));
                    self.div(count, self.u32(super::program::RANGE_GRAIN))
                } else {
                    self.u32(graph.participants.into())
                };
                let changes = self.call(
                    "recs_parallel_systems",
                    &[
                        self.fn_addr(&format!("recs_systems_{rank}")),
                        self.cast(edges, PVOID),
                        self.u64(graph.roots),
                        self.u32(graph.tasks.len() as u64),
                        participants,
                    ],
                );
                if graph.render_changes {
                    self.merge_render_changes(changes);
                }
                skip = graph.end;
                continue;
            }
            let slot = facts.slots[rank as usize].kind;
            if !observed
                && let SlotKind::Work(id) = slot
                && module
                    .engine
                    .is_some_and(|engine| engine.bindings.iter().any(|b| b.writer == id))
            {
                if let Some(first) = pending.take() {
                    self.run_ready(first..rank);
                }
                let dirty = self.get("recs_bindings_dirty");
                self.if_(dirty, |g| {
                    g.call("recs_observe_bindings", &[]);
                });
                observed = true;
            }
            if matches!(slot, SlotKind::Work(id) if module.engine.is_some_and(|engine| engine.host_work.contains(&Some(id))))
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
            if let Some(group) = self.fusions.groups.get(&rank) {
                self.profile_begin(super::profile::Series::Fused(
                    group.first.work,
                    group.second.work,
                ));
                self.call(&format!("recs_fused_{}", group.first.work.index()), &[]);
                self.profile_end();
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
        let state = self.var(&format!("recs_state_{machine}"));
        let active = self.load(self.member(state, "active"));
        if group.dense {
            // Group a dense prefix into pairs. The enclosing ranges let the
            // second case use the complement of the first comparison.
            let end = self.new_block();
            for cases in group.cases.chunks(2) {
                let (variant, first) = cases[0];
                if let [_, (last, second)] = cases {
                    let below = self.lt(active, self.u32(u64::from(*last) + 1));
                    self.if_(below, |g| {
                        let same = g.eq(active, g.u32(variant.into()));
                        g.if_else(same, |g| g.invocation(first), |g| g.invocation(*second));
                        g.goto_block(end);
                    });
                } else {
                    let same = self.eq(active, self.u32(variant.into()));
                    self.if_(same, |g| {
                        g.invocation(first);
                        g.goto_block(end);
                    });
                }
            }
            self.br(end);
            self.at(end);
        } else {
            let s = self.switch(active);
            for &(variant, work) in &group.cases {
                self.case(&s, variant.into());
                self.invocation(work);
                self.brk();
            }
            self.end_switch(s);
        }
    }

    fn run_ready(&mut self, ranks: Range<u32>) {
        let module = self.module;
        let first = ranks.start;
        let end = ranks.end;
        if ranks.len() == 1 {
            let SlotKind::Work(id) = module.schedule.facts.slots[first as usize].kind else {
                unreachable!("indexed work slot");
            };
            self.invocation(id);
            return;
        }
        let end_v = self.size(end.into());
        self.scope(|g| {
            let start = g.call("recs_next_ready", &[g.size(first.into()), end_v]);
            let rank = g.let_("rank", start);
            g.for_(
                |g| {
                    let r = g.load(rank);
                    g.lt(r, end_v)
                },
                |g| {
                    let r = g.load(rank);
                    let next = g.add(r, g.size(1));
                    let next = g.call("recs_next_ready", &[next, end_v]);
                    g.store(rank, next);
                },
                |g| {
                    let r = g.load(rank);
                    let s = g.switch(r);
                    for rank in ranks {
                        let SlotKind::Work(id) = module.schedule.facts.slots[rank as usize].kind
                        else {
                            unreachable!("indexed work slot");
                        };
                        g.case(&s, rank.into());
                        g.invocation(id);
                        g.brk();
                    }
                    g.end_switch(s);
                },
            );
        });
    }

    pub(super) fn set_ready(&mut self, work: usize, ready: bool) {
        let Some(&rank) = self.module.host.ready_slots.get(&work) else {
            return;
        };
        let index = u64::from(rank / 64);
        let bit = 1u64 << (rank % 64);
        let words = self.g("recs_ready");
        let word = self.elem(words, self.u64(index));
        let summary = self.summary().then(|| {
            let summary = self.g("recs_ready_summary");
            self.elem(summary, self.u64(index / 64))
        });
        let summary_bit = self.u64(1 << (index % 64));
        if ready {
            if let Some(summary) = summary {
                let w = self.load(word);
                let empty = self.eq(w, self.u64(0));
                self.if_(empty, |g| {
                    let s = g.load(summary);
                    let set = g.bor(s, summary_bit);
                    g.store(summary, set);
                });
            }
            let w = self.load(word);
            let set = self.bor(w, self.u64(bit));
            self.store(word, set);
        } else {
            let w = self.load(word);
            let cleared = self.band(w, self.u64(!bit));
            self.store(word, cleared);
            if let Some(summary) = summary {
                let empty = self.eq(cleared, self.u64(0));
                self.if_(empty, |g| {
                    let s = g.load(summary);
                    let cleared = g.band(s, g.compl(summary_bit));
                    g.store(summary, cleared);
                });
            }
        }
    }

    pub(super) fn wake_reaction(&mut self, group: usize) {
        self.set(&format!("recs_eligible_{group}"), self.bool(true));
        let module = self.module;
        let owner = module.host.group_owners[group];
        let plan = &module.host;
        if !plan.handlers.contains_key(&owner) {
            if plan.work_activation.contains_key(&owner) {
                let active = self.get(&format!("recs_active_{owner}"));
                self.if_(active, |g| g.set_ready(owner, true));
            } else {
                self.set_ready(owner, true);
            }
        }
    }
}
