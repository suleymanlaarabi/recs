use super::Gen;
use super::cg::*;
use crate::native::execution::{
    fusion::{Loop, field_path},
    parallel_table,
};
use crate::ir::Type;
use llvm_sys::core::LLVMBuildAtomicRMW;

impl Gen<'_> {
    pub(super) fn fused_functions(&mut self) {
        for group in self.fusions.groups.values() {
            let name = format!("recs_fused_{}", group.first.work.index());
            self.func(&name, VOID, &[], 0);
            self.define(&name, &[], |g| {
                if g.module.commands.migrates() {
                    g.archetype_row_kernel(&[&group.first, &group.second]);
                    return;
                }
                for &(table, first, second) in &group.tables {
                    let kernels: Vec<_> = [
                        first.then_some(&group.first),
                        second.then_some(&group.second),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    g.row_kernel(table, &kernels);
                }
            });
        }
    }

    pub(super) fn archetype_row_kernel(&mut self, kernels: &[&Loop]) {
        let kernel = kernels[0];
        let scan = kernel.scan;
        let query = self.module.world_use.scans[scan].query_match;
        let name = format!("recs_rows_{}_dynamic", kernel.work.index());
        self.func(&name, VOID, &[U32, U32, PVOID], 0);
        self.define(&name, &["first", "end", "match"], |g| {
            let matched = g.named(&format!("recs_match_{query}"));
            let ty = g.ptr(matched);
            let pointer = g.cast(g.get("match"), ty);
            let item = g.deref(pointer);
            let table = g.load(g.member(item, "table"));
            let count = g.load(g.arrow(table, "count"));
            for kernel in kernels {
                g.row_locals(kernel);
                g.bind_archetype_scan(kernel.scan, item, table, count);
            }
            g.run_row_range(kernels, g.get("first"), g.get("end"));
        });
        let grain = kernels.iter().map(|k| k.grain).min().unwrap();
        let count = self.get(&format!("recs_matches_{query}_count"));
        self.runtime("recs_parallel_range", VOID, &[PVOID, U32, U32, U32, PVOID]);
        self.range("match_index", SIZE, self.size(0), count, |g| {
            let item = g.elem(
                g.var(&format!("recs_matches_{query}")),
                g.get("match_index"),
            );
            let table = g.load(g.member(item, "table"));
            let rows = g.load(g.arrow(table, "count"));
            g.profile_kernel_rows(rows, kernels.len());
            let ctx = g.addr(item);
            let ctx = g.cast(ctx, PVOID);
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

    fn profile_kernel_rows(&mut self, count: V, scans: usize) {
        if self.profile.is_some() {
            let count64 = self.cast(count, U64);
            let visits = self.mul(count64, self.u64(scans as u64));
            self.call("recs_profile_query_counts", &[visits, visits, self.u64(0)]);
        }
    }

    pub(super) fn row_kernel(&mut self, table: usize, kernels: &[&Loop]) {
        let count = if self.module.world.dynamic {
            self.get(&format!("w{table}_count"))
        } else {
            self.u32(self.module.world.tables[table].entities.len() as u64)
        };
        self.profile_kernel_rows(count, kernels.len());
        let grain = kernels.iter().map(|k| k.grain).min().unwrap();
        let name = format!("recs_rows_{}_{}", kernels[0].work.index(), table);
        self.func(&name, VOID, &[U32, U32], 0);
        self.define(&name, &["first", "end"], |g| {
            g.row_range(table, kernels, g.get("first"), g.get("end"));
        });
        if parallel_table(self.module, table, grain) {
            self.runtime("recs_parallel_rows", VOID, &[PVOID, U32, U32]);
            let large = self.ge(count, self.u32(2 * grain as u64));
            self.if_else(
                large,
                |g| {
                    let body = g.fn_addr(&name);
                    g.call("recs_parallel_rows", &[body, count, g.u32(grain as u64)]);
                },
                |g| {
                    g.call(&name, &[g.u32(0), count]);
                },
            );
        } else {
            self.call(&name, &[self.u32(0), count]);
        }
    }

    fn row_range(&mut self, table: usize, kernels: &[&Loop], first: V, end: V) {
        for kernel in kernels {
            self.row_locals(kernel);
            self.bind_scan_columns(kernel.scan, table);
        }
        self.run_row_range(kernels, first, end);
    }

    fn row_locals(&mut self, kernel: &Loop) {
        let index = kernel.work.index();
        let f = self.module.functions[index].as_ref().unwrap();
        self.function_locals(index, f);
        self.temps(f.temps.clone());
        self.scan_locals(kernel.scan);
    }

    fn run_row_range(&mut self, kernels: &[&Loop], first: V, end: V) {
        // Workers only read the renderer flags of their own range.
        let deferred = std::mem::replace(&mut self.deferred_render_changes, true);
        let counted = std::mem::replace(&mut self.profile_function, false);
        self.let_("recs_render_changes", self.u32(0));
        for kernel in kernels {
            for block in &kernel.prelude {
                self.steps(self.module.blocks[block.0].code.clone());
            }
        }
        self.range("row", U32, first, end, |g| {
            for kernel in kernels {
                let row = g.get("row");
                g.set(&format!("q{}_row", kernel.scan), row);
                g.bind_scan_row(kernel.scan, None);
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
                    g.emit_block(block, Type::Unit, next, None);
                }
                g.label(&format!("b{}", kernel.latch.0));
                g.row_fields.clear();
                for (column, value) in kept {
                    g.store(column, g.load(value));
                }
            }
        });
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
