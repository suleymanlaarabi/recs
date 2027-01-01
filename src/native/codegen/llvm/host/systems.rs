//! Consecutive systems that workers run at the same time.
use super::super::Gen;
use super::super::cg::*;
use crate::native::execution::system_graph::Graph;
use crate::syntax::ast::DeclId;
use std::ops::Range;

/// The work that has to overlap before waking a worker pays off, in the units
/// of the row costs. Measured: about ten microseconds of simple rows.
const OVERLAP: u64 = 524_288;

/// The work that justifies one more participant.
const SHARE: u64 = 524_288;

impl Gen<'_> {
    /// Run `works`, overlapping those whose data never meets. Returns false,
    /// without emitting anything, when each one waits for the one before it.
    pub(in super::super) fn system_graph(&mut self, works: &[DeclId], slots: Range<u32>) -> bool {
        if works.len() < 2 {
            return false;
        }
        let graph = Graph::new(self.module, works);
        if graph.is_chain() {
            return false;
        }
        for &work in works {
            self.system_task(work);
        }
        // A range of slots can be emitted at several places.
        let name = format!("recs_graph_{}_{}", slots.start, self.graphs);
        self.graphs += 1;
        self.func(&name, VOID, &[U32], 0);
        self.define(&name, |g, [node]| {
            let s = g.switch(node);
            for (index, work) in works.iter().enumerate() {
                g.case(&s, index as i128);
                g.call(&format!("recs_system_{}", work.index()), &[]);
                g.brk();
            }
            g.default(&s);
            g.unreachable();
            g.end_switch(s);
        });
        let words = |values: &mut dyn Iterator<Item = u32>| {
            values.flat_map(u32::to_le_bytes).collect::<Vec<u8>>()
        };
        let mut offset = 0;
        let offsets = std::iter::once(0).chain(graph.successors.iter().map(|next| {
            offset += next.len() as u32;
            offset
        }));
        let tables = [
            ("waits", words(&mut graph.waits.iter().copied())),
            ("first", words(&mut offsets.into_iter())),
            (
                "next",
                words(&mut graph.successors.iter().flatten().map(|&i| i as u32)),
            ),
        ]
        .map(|(table, bytes)| {
            let global = self.table_global(&format!("{name}_{table}"), U32, &bytes, true);
            let pointer = self.addr(global);
            self.cast(pointer, PVOID)
        });

        // Small worlds stay on this thread.
        let total = self.spill(self.u64(0));
        let largest = self.spill(self.u64(0));
        for &work in works {
            let weight = self.system_weight(work);
            let sum = self.add(self.load(total), weight);
            self.store(total, sum);
            let more = self.gt(weight, self.load(largest));
            self.if_(more, |g| g.store(largest, weight));
        }
        let overlap = self.sub(self.load(total), self.load(largest));
        let worth = self.ge(overlap, self.u64(OVERLAP));
        self.runtime(
            "recs_parallel_graph",
            VOID,
            &[PVOID, U32, PVOID, PVOID, PVOID, U32],
        );
        self.if_else(
            worth,
            |g| {
                let task = g.fn_addr(&name);
                let count = g.u32(works.len() as u64);
                let [waits, first, next] = tables;
                let shares = g.div(g.load(total), g.u64(SHARE));
                let parts = g.add(shares, g.u64(1));
                let many = g.gt(parts, g.u64(64));
                let parts = g.select(many, g.u64(64), parts);
                let parts = g.cast(parts, U32);
                g.call(
                    "recs_parallel_graph",
                    &[task, count, waits, first, next, parts],
                );
            },
            |g| {
                for work in works {
                    g.call(&format!("recs_system_{}", work.index()), &[]);
                }
            },
        );
        // Nothing observes these systems: this only keeps the order of the
        // publications of the schedule.
        for &work in works {
            self.publish(work);
        }
        true
    }

    /// `recs_system_N`: the invocation of an isolated system.
    fn system_task(&mut self, work: DeclId) {
        if !self.system_tasks.insert(work.index()) {
            return;
        }
        let module = self.module;
        let index = work.index();
        let name = format!("recs_system_{index}");
        self.func(&name, VOID, &[], 0);
        self.define(&name, |g, []| {
            let run = |g: &mut Self| {
                g.profile_work(work, |g| {
                    g.call(&format!("f{index}"), &[]);
                });
            };
            if module.host.works[index].activation.is_some() {
                let active = g.get(&format!("recs_active_{index}"));
                g.if_(active, run);
            } else {
                run(g);
            }
        });
    }

    /// The estimated cost of one call.
    fn system_weight(&mut self, work: DeclId) -> V {
        let module = self.module;
        let system = &module.execution.systems[&work.index()];
        if system.unbounded {
            return self.u64(OVERLAP);
        }
        let rows = self.spill(self.u64(u64::from(system.scans.is_empty())));
        for &scan in &system.scans {
            let query = module.world_use.scans[scan].query_match;
            let count = self.get(&format!("recs_matches_{query}_count"));
            self.range(SIZE, self.size(0), count, |g, at| {
                let item = g.elem(g.var(&format!("recs_matches_{query}")), at);
                let table = g.load(g.member(item, "table"));
                let count = g.load(g.arrow(table, "count"));
                let count = g.cast(count, U64);
                let sum = g.add(g.load(rows), count);
                g.store(rows, sum);
            });
        }
        let weight = self.mul(self.load(rows), self.u64(system.cost.into()));
        if module.host.works[work.index()].activation.is_none() {
            return weight;
        }
        let active = self.get(&format!("recs_active_{}", work.index()));
        let value = self.spill(self.u64(0));
        self.if_(active, |g| g.store(value, weight));
        self.load(value)
    }
}
