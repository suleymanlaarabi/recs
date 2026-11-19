//! Bind published versions to component columns and consumer cursors.
use super::c::{C, location};
use super::world::column;
use crate::native::publication::Signal;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::BTreeSet;

impl C<'_, '_> {
    pub(super) fn changes_storage(&mut self) {
        let plan = &self.module.host;
        if plan.changed_scans.is_empty() {
            return;
        }
        let dynamic = self.module.world.dynamic;
        if dynamic {
            self.line(format_args!("#define RECS_DYNAMIC_CHANGES"));
        }
        self.out.push_str(include_str!("../runtime/changes.c"));
        let mut queries = BTreeSet::new();
        for (&work, required) in &plan.change_queries {
            for &query in required {
                queries.insert(query);
                self.line(format_args!(
                    "static recs_change_cursor recs_window_{work}_{query};"
                ));
            }
        }
        for query in queries {
            self.line(format_args!(
                "static recs_change_cursor *recs_cursor_{query};"
            ));
        }
        for &resource in &plan.versioned {
            let component = DeclId::from_index(resource);
            let mut ranges = Vec::new();
            for (table, storage) in self.module.world.tables.iter().enumerate() {
                let count = storage.entities.len();
                if (!dynamic && count == 0) || !storage.contains(component) {
                    continue;
                }
                let image = if count == 0 {
                    "NULL".into()
                } else {
                    let image = format!("recs_version_rows_{table}_{resource}");
                    self.line(format_args!("static recs_changed_row {image}[{count}];"));
                    image
                };
                if dynamic {
                    self.line(format_args!("static recs_changed_column recs_versions_{table}_{resource} = {{ .rows = {image}, .image = {image}, .capacity = {count} }};"));
                } else {
                    let words = count.div_ceil(64);
                    self.line(format_args!(
                        "static uint64_t recs_version_pending_{table}_{resource}[{words}];"
                    ));
                    self.line(format_args!("static recs_changed_column recs_versions_{table}_{resource} = {{ .rows = {image}, .pending = recs_version_pending_{table}_{resource} }};"));
                }
                let index = storage
                    .columns
                    .iter()
                    .position(|col| col.component == component);
                if index.is_some_and(|index| {
                    self.module.world_use.columns[table][index]
                        != crate::native::world::ColumnUse::Unused
                }) {
                    ranges.push((table, column(table, component)));
                }
            }
            if !plan
                .writes
                .values()
                .flatten()
                .any(|write| write.signal == Signal::Version(resource))
            {
                continue;
            }
            self.line(format_args!(
                "static inline void recs_touch_{resource}(const void *address, const char *site) {{"
            ));
            self.indent += 1;
            for (table, base) in ranges {
                self.line(format_args!(
                    "const uintptr_t offset_{table} = (uintptr_t)address - (uintptr_t){base};"
                ));
                let size = if dynamic {
                    format!("(size_t)w{table}_count * sizeof({base}[0])")
                } else {
                    format!("sizeof({base})")
                };
                self.line(format_args!("if (offset_{table} < {size}) {{"));
                self.indent += 1;
                self.line(format_args!("recs_mark_change(&recs_versions_{table}_{resource}, (uint32_t)(offset_{table} / sizeof({base}[0])), site);"));
                self.line(format_args!("return;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn change_columns(&self, table: usize) -> impl Iterator<Item = usize> + use<'_> {
        self.module.world.tables[table]
            .signature
            .iter()
            .map(|component| component.index())
            .filter(|component| self.module.host.versioned.contains(component))
    }

    pub(super) fn drop_changes(&mut self) {
        if self.module.host.changed_scans.is_empty() {
            return;
        }
        self.line(format_args!("free(recs_changes);"));
        if self.module.world.dynamic {
            for table in 0..self.module.world.tables.len() {
                if !self.module.commands.grows(table) {
                    continue;
                }
                let tracked: Vec<_> = self.change_columns(table).collect();
                for component in tracked {
                    let column = format!("recs_versions_{table}_{component}");
                    self.line(format_args!(
                        "if ({column}.rows != {column}.image) free({column}.rows);"
                    ));
                }
            }
        }
    }

    pub(super) fn touch_change(&mut self, resource: usize, address: &str, span: Span) {
        let site = location(self.source, &self.lines, span);
        self.line(format_args!("recs_touch_{resource}(&{address}, {site});"));
    }

    pub(super) fn begin_changes(&mut self, work: DeclId) {
        let work = work.index();
        if let Some(queries) = self.module.host.change_queries.get(&work) {
            for query in queries {
                self.line(format_args!(
                    "recs_cursor_{query} = &recs_window_{work}_{query};"
                ));
            }
        }
    }

    pub(super) fn ack_changes(&mut self, work: DeclId) {
        let work = work.index();
        if let Some(queries) = self.module.host.change_queries.get(&work) {
            for query in queries {
                let cursor = format!("recs_window_{work}_{query}");
                self.line(format_args!("if ({cursor}.traversed) {{"));
                self.indent += 1;
                self.line(format_args!("{cursor} = (recs_change_cursor){{ .last = recs_change_version, .seen = true }};"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
    }

    pub(super) fn change_scan_locals(&mut self, id: usize) {
        let Some(types) = self.module.host.changed_scans.get(&id) else {
            return;
        };
        self.line(format_args!("uint64_t q{id}_last;"));
        self.line(format_args!("bool q{id}_seen, q{id}_sparse;"));
        for ty in types {
            self.line(format_args!(
                "const recs_changed_column *q{id}_version_{ty};"
            ));
        }
    }

    pub(super) fn begin_change_scan(&mut self, id: usize, empty: bool) {
        if !self.module.host.changed_scans.contains_key(&id) {
            return;
        }
        let query = self.module.scans[id].query.index();
        self.line(format_args!("recs_cursor_{query}->traversed = true;"));
        if empty {
            return;
        }
        self.line(format_args!("q{id}_last = recs_cursor_{query}->last;"));
        self.line(format_args!("q{id}_seen = recs_cursor_{query}->seen;"));
        self.line(format_args!(
            "if (q{id}_seen && q{id}_last == recs_change_version) goto q{id}_done;"
        ));
    }

    pub(super) fn bind_change_table(&mut self, id: usize, table: usize) {
        let Some(types) = self.module.host.changed_scans.get(&id) else {
            return;
        };
        for ty in types {
            self.line(format_args!(
                "q{id}_version_{ty} = &recs_versions_{table}_{ty};"
            ));
        }
        let driver = format!("q{id}_version_{}", types[0]);
        let threshold = if self.module.world.dynamic {
            format!("(q{id}_count / 2 + (q{id}_count & 1))")
        } else {
            self.module.world.tables[table]
                .entities
                .len()
                .div_ceil(2)
                .to_string()
        };
        self.line(format_args!(
            "if (q{id}_seen && {driver}->latest <= q{id}_last) goto q{id}_advance;"
        ));
        self.line(format_args!(
            "q{id}_sparse = q{id}_seen && {driver}->recent < {threshold};"
        ));
        self.line(format_args!(
            "if (q{id}_sparse) q{id}_row = {driver}->newest - 1;"
        ));
    }

    pub(super) fn advance_change_row(&mut self, id: usize, count: &str) {
        let driver = self.module.host.changed_scans[&id][0];
        self.line(format_args!("if (q{id}_sparse) {{"));
        self.indent += 1;
        self.line(format_args!(
            "const uint32_t prev = q{id}_version_{driver}->rows[q{id}_row].older;"
        ));
        self.line(format_args!("if (!prev || q{id}_version_{driver}->rows[prev - 1].version <= q{id}_last) goto q{id}_advance;"));
        self.line(format_args!("q{id}_row = prev - 1;"));
        self.indent -= 1;
        self.line(format_args!(
            "}} else if (++q{id}_row == {count}) goto q{id}_advance;"
        ));
    }

    pub(super) fn filter_change_row(&mut self, id: usize) {
        if let Some(types) = self.module.host.changed_scans.get(&id) {
            for ty in types {
                self.line(format_args!("if (q{id}_seen && q{id}_version_{ty}->rows[q{id}_row].version <= q{id}_last) goto q{id}_changed_next;"));
            }
        }
    }
}
