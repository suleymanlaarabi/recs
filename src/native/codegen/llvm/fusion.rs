use super::Gen;
use super::cg::*;

impl Gen<'_> {
    pub(super) fn fused_functions(&mut self) {
        for group in self.fusions.groups.values() {
            let name = format!("recs_fused_{}", group.first.work.index());
            self.func(&name, VOID, &[], 0);
            self.define(&name, &[], |g| {
                if g.profile.is_some() {
                    let visits = group
                        .tables
                        .iter()
                        .map(|&(table, first, second)| {
                            let count = g.module.world.tables[table].entities.len() as u64;
                            count * (u64::from(first) + u64::from(second))
                        })
                        .sum();
                    let visits = g.u64(visits);
                    g.call("recs_profile_query_counts", &[visits, visits, g.u64(0)]);
                }
                for kernel in [&group.first, &group.second] {
                    let index = kernel.work.index();
                    let f = g.module.functions[index].as_ref().unwrap();
                    g.function_locals(index, f);
                    g.temps(f.temps.clone());
                    g.scan_locals(kernel.scan);
                }
                for &(table, first, second) in &group.tables {
                    let kernels = [(first, &group.first), (second, &group.second)];
                    for (_, kernel) in kernels.iter().filter(|(matches, _)| *matches) {
                        g.scan_table(kernel.scan, table);
                    }
                    let count = g.module.world.tables[table].entities.len();
                    g.range("row", U32, g.u32(0), g.u32(count as u64), |g| {
                        for (_, kernel) in kernels.iter().filter(|(matches, _)| *matches) {
                            let row = g.get("row");
                            g.set(&format!("q{}_row", kernel.scan), row);
                            g.bind_scan_row(kernel.scan, None);
                            for block in &kernel.body {
                                g.steps(g.module.blocks[block.0].code.clone());
                            }
                        }
                    });
                }
            });
        }
    }
}
