use super::c::C;

impl C<'_, '_> {
    pub(super) fn fused_functions(&mut self) {
        for group in self.fusions.groups.values() {
            self.line(format_args!(
                "static void recs_fused_{}(void) {{",
                group.first.work.index()
            ));
            self.indent += 1;
            for kernel in [&group.first, &group.second] {
                let function = self.module.functions[kernel.work.index()].as_ref().unwrap();
                self.function_locals(kernel.work.index(), function);
                self.temps(function.temps.clone());
                self.scan_locals(kernel.scan);
            }
            for &(table, first, second) in &group.tables {
                let kernels = [(first, &group.first), (second, &group.second)];
                for (_, kernel) in kernels.iter().filter(|(matches, _)| *matches) {
                    self.scan_table(kernel.scan, table);
                }
                let count = self.module.world.tables[table].entities.len();
                self.line(format_args!(
                    "for (uint32_t row = 0; row < {count}; ++row) {{"
                ));
                self.indent += 1;
                for (_, kernel) in kernels.iter().filter(|(matches, _)| *matches) {
                    self.line(format_args!("q{}_row = row;", kernel.scan));
                    self.bind_scan_row(kernel.scan, None);
                    for &block in &kernel.body {
                        self.steps(self.module.blocks[block.0].code.clone());
                    }
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }
}
