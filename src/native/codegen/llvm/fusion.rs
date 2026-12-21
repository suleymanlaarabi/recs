use super::Gen;
use super::cg::*;
use crate::native::execution::{ROW_GRAIN, fusion::Loop, parallel_table};

impl Gen<'_> {
    pub(super) fn fused_functions(&mut self) {
        for group in self.fusions.groups.values() {
            let name = format!("recs_fused_{}", group.first.work.index());
            self.func(&name, VOID, &[], 0);
            self.define(&name, &[], |g| {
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

    pub(super) fn row_kernel(&mut self, table: usize, kernels: &[&Loop]) {
        let count = if self.module.world.dynamic {
            self.get(&format!("w{table}_count"))
        } else {
            self.u32(self.module.world.tables[table].entities.len() as u64)
        };
        if self.profile.is_some() {
            let count64 = self.cast(count, U64);
            let visits = self.mul(count64, self.u64(kernels.len() as u64));
            self.call("recs_profile_query_counts", &[visits, visits, self.u64(0)]);
        }
        if parallel_table(self.module, table) {
            let name = format!("recs_rows_{}_{}", kernels[0].work.index(), table);
            self.func(&name, VOID, &[U32, U32], 0);
            self.define(&name, &["first", "end"], |g| {
                g.row_range(table, kernels, g.get("first"), g.get("end"));
            });
            self.runtime("recs_parallel_rows", VOID, &[PVOID, U32, U32]);
            self.call(
                "recs_parallel_rows",
                &[self.fn_addr(&name), count, self.u32(ROW_GRAIN as u64)],
            );
        } else {
            self.scope(|g| g.row_range(table, kernels, g.u32(0), count));
        }
    }

    fn row_range(&mut self, table: usize, kernels: &[&Loop], first: V, end: V) {
        for kernel in kernels {
            let index = kernel.work.index();
            let f = self.module.functions[index].as_ref().unwrap();
            self.function_locals(index, f);
            self.temps(f.temps.clone());
            self.scan_locals(kernel.scan);
            self.scan_table(kernel.scan, table);
        }
        self.range("row", U32, first, end, |g| {
            for kernel in kernels {
                let row = g.get("row");
                g.set(&format!("q{}_row", kernel.scan), row);
                g.bind_scan_row(kernel.scan, None);
                for block in &kernel.body {
                    g.steps(g.module.blocks[block.0].code.clone());
                }
            }
        });
    }
}
