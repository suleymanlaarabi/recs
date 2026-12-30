//! Loops over rows that workers share.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::Type;
use crate::native::execution::row_kernels::{Loop, field_path};
use llvm_sys::core::LLVMBuildAtomicRMW;

impl Gen<'_> {
    pub(in super::super) fn row_kernel(&mut self, kernel: &Loop) {
        let scan = kernel.scan;
        let query = self.module.world_use.scans[scan].query_match;
        let name = format!("recs_rows_{}", kernel.work.index());
        self.func(&name, VOID, &[U32, U32, PVOID], 0);
        self.define(&name, |g, [first, end, context]| {
            let matched = g.named(&format!("recs_match_{query}"));
            let ty = g.ptr(matched);
            let pointer = g.cast(context, ty);
            let item = g.deref(pointer);
            let table = g.load(g.member(item, "table"));
            let count = g.load(g.arrow(table, "count"));
            g.row_locals(kernel);
            g.let_(&format!("q{scan}_storage"), table);
            // The dispatching thread opened the tracked columns.
            g.bind_archetype_scan(scan, item, table, count, false);
            g.run_row_range(kernel, first, end);
            if !g.module.scans[scan].pairs.is_empty() {
                // A table without a required relation has no row to visit.
                g.label(&format!("q{scan}_advance"));
            }
        });
        let grain = kernel.grain;
        let count = self.get(&format!("recs_matches_{query}_count"));
        self.runtime("recs_parallel_range", VOID, &[PVOID, U32, U32, U32, PVOID]);
        self.range(SIZE, self.size(0), count, |g, match_index| {
            let item = g.elem(g.var(&format!("recs_matches_{query}")), match_index);
            let table = g.load(g.member(item, "table"));
            let rows = g.load(g.arrow(table, "count"));
            g.profile_kernel_rows(rows);
            let ctx = g.addr(item);
            let ctx = g.cast(ctx, PVOID);
            let some = g.ne(rows, g.u32(0));
            g.if_(some, |g| g.open_scan_changes(scan, item, table, rows));
            // Keep the call visible to LLVM when the table is too small.
            let large = g.ge(rows, g.u32(2 * grain as u64));
            g.if_else(
                large,
                |g| {
                    let body = g.fn_addr(&name);
                    g.call(
                        "recs_parallel_range",
                        &[body, g.u32(0), rows, g.u32(grain as u64), ctx],
                    );
                },
                |g| {
                    g.call(&name, &[g.u32(0), rows, ctx]);
                },
            );
        });
    }

    fn profile_kernel_rows(&mut self, count: V) {
        if self.profile.is_some() {
            let visits = self.cast(count, U64);
            self.call("recs_profile_query_counts", &[visits, visits, self.u64(0)]);
        }
    }

    fn row_locals(&mut self, kernel: &Loop) {
        let index = kernel.work.index();
        let f = self.module.functions[index].as_ref().unwrap();
        self.function_locals(index, f);
        self.temps(f.temps.clone());
        self.scan_locals(kernel.scan);
    }

    fn run_row_range(&mut self, kernel: &Loop, first: V, end: V) {
        // Workers only read the renderer flags of their own range.
        let deferred = std::mem::replace(&mut self.deferred_render_changes, true);
        let counted = std::mem::replace(&mut self.profile_function, false);
        self.let_("recs_render_changes", self.u32(0));
        for block in &kernel.prelude {
            self.steps(self.module.blocks[block.0].code.clone());
        }
        let checks = kernel.deferred_overflows(self.module);
        if checks != 0 {
            let cells = (0..checks)
                .map(|n| {
                    let cell = self.local(&format!("q{}_overflow_{n}", kernel.scan), U32);
                    self.store(cell, self.u32(u32::MAX.into()));
                    cell
                })
                .collect();
            self.deferred_overflows = Some((kernel.scan, cells, Vec::new()));
        }
        self.range(U32, first, end, |g, row| {
            g.set(&format!("q{}_row", kernel.scan), row);
            g.pair_scan_body(kernel.scan);
            g.bind_scan_row(kernel.scan);
            let mut kept = Vec::new();
            for (n, place) in kernel.conditional_fields(g.module).into_iter().enumerate() {
                if g.store_dirty(place) != 0 {
                    continue;
                }
                let column = g.address(place);
                let value = g.local(&format!("row_field_{}_{n}", kernel.scan), column.t);
                g.store(value, g.load(column));
                kept.push((column, value));
                let path = field_path(g.module, place).unwrap();
                g.row_fields.push((path, value));
            }
            for (i, &block) in kernel.body.iter().enumerate() {
                g.label(&format!("b{}", block.0));
                let next = kernel.body.get(i + 1).copied();
                g.emit_block(block, Type::Unit, next);
            }
            g.label(&format!("b{}", kernel.latch.0));
            g.row_fields.clear();
            for (column, value) in kept {
                g.store(column, g.load(value));
            }
            if !g.module.scans[kernel.scan].pairs.is_empty() {
                g.label(&format!("q{}_source_next", kernel.scan));
            }
        });
        self.report_overflows();
        self.deferred_render_changes = deferred;
        self.profile_function = counted;
        if self.module.engine_graphics {
            let changes = self.get("recs_render_changes");
            let changed = self.ne(changes, self.u32(0));
            self.if_(changed, |g| {
                use llvm_sys::{LLVMAtomicOrdering::*, LLVMAtomicRMWBinOp::*};
                let dirty = g.g("eng_dirty");
                unsafe {
                    LLVMBuildAtomicRMW(
                        g.builder(),
                        LLVMAtomicRMWBinOpOr,
                        dirty.p,
                        changes.v,
                        LLVMAtomicOrderingMonotonic,
                        0,
                    );
                }
            });
        }
    }
}
