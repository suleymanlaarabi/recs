//! Bind published versions to component columns and consumer cursors.
use super::c::{C, location};
use super::world::column;
use crate::native::low::ChangeMode;
use crate::native::publication::Signal;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::BTreeSet;

impl C<'_, '_> {
    pub(super) fn has_changes(&self) -> bool {
        !self.module.host.changed_scans.is_empty()
            || !self.module.host.changed_pair_scans.is_empty()
            || !self.module.host.changed_projection_scans.is_empty()
    }

    fn dynamic_changes(&self) -> bool {
        self.module.world.dynamic || !self.module.host.versioned_pairs.is_empty()
    }

    pub(super) fn migrating_changes(&self) -> bool {
        self.module.commands.migrates() && !self.module.host.versioned.is_empty()
    }

    pub(super) fn change_runtime(&mut self) {
        if !self.has_changes() {
            return;
        }
        if self.dynamic_changes() {
            self.line(format_args!("#define RECS_DYNAMIC_CHANGES"));
        }
        if self.migrating_changes() {
            self.line(format_args!("#define RECS_MIGRATING_CHANGES"));
        }
        self.out.push_str(include_str!("../runtime/changes.c"));
        if self.migrating_changes() {
            self.out.push_str(include_str!("../runtime/change_heap.c"));
        }
        if self
            .module
            .changes
            .values()
            .any(|mode| matches!(mode, ChangeMode::Whole(_)))
        {
            self.line(format_args!("#define RECS_WHOLE_CHANGES"));
        }
        self.out
            .push_str(include_str!("../runtime/change_publication.c"));
        if self.change_addresses() {
            self.line(format_args!("#define RECS_CHANGE_ADDRESSES"));
            self.out
                .push_str(include_str!("../runtime/change_addresses.c"));
        }
        if self.migrating_changes() {
            for table in 0..self.module.world.tables.len() {
                let tracked: Vec<_> = self.change_columns(table).collect();
                for resource in tracked {
                    self.change_column_storage(table, resource);
                }
            }
        }
    }

    pub(super) fn change_addresses(&self) -> bool {
        !self.module.host.addressed_versions.is_empty()
    }

    pub(super) fn change_address_for(&self, resource: usize) -> bool {
        self.module.host.addressed_versions.contains(&resource)
    }

    pub(super) fn initialize_change_addresses(&mut self) {
        if !self.change_addresses() {
            return;
        }
        for (table, storage) in self.module.world.tables.iter().enumerate() {
            if storage.entities.is_empty() {
                continue;
            }
            for (index, &component) in storage.signature.iter().enumerate() {
                let resource = component.index();
                if !self.change_address_for(resource) || !self.has_change_rows(table, resource) {
                    continue;
                }
                let name = column(table, component);
                self.line(format_args!("recs_add_change_address({name}, sizeof({name}), recs_entries_{table}[{index}].versions, {resource}, \"world initialization\");"));
            }
        }
    }

    pub(super) fn changes_storage(&mut self) {
        let plan = &self.module.host;
        if !self.has_changes() {
            return;
        }
        let dynamic = self.module.world.dynamic;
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
            let mut untracked = false;
            for (table, storage) in self.module.world.tables.iter().enumerate() {
                let count = storage.entities.len();
                if (!dynamic && count == 0) || !storage.contains(component) {
                    continue;
                }
                match self.module.changes[&(table, resource)] {
                    ChangeMode::Whole(_) => {
                        self.line(format_args!("static recs_whole recs_whole_{resource};"));
                        continue;
                    }
                    ChangeMode::Initial => continue,
                    ChangeMode::Untracked => {
                        untracked = true;
                        continue;
                    }
                    ChangeMode::Rows => {}
                }
                if !self.migrating_changes() {
                    self.change_column_storage(table, resource);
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
            let address_needed = if self.migrating_changes() {
                self.change_address_for(resource)
            } else {
                plan.writes
                    .values()
                    .flatten()
                    .any(|write| write.signal == Signal::Version(resource))
            };
            if !address_needed || self.whole_resource(resource) {
                continue;
            }
            self.line(format_args!(
                "static inline void recs_touch_{resource}(const void *address, const char *site) {{"
            ));
            self.indent += 1;
            if self.migrating_changes() {
                self.line(format_args!(
                    "recs_mark_change_address(address, sizeof({}), {resource}, site);",
                    super::c::c_type(crate::ir::Type::Record(component))
                ));
            } else {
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
                if untracked {
                    self.line(format_args!("recs_untracked_write = true;"));
                }
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        for &resource in &plan.versioned_pairs {
            if !self
                .module
                .relations
                .get(&resource)
                .is_some_and(|plan| plan.data)
            {
                continue;
            }
            let ty = super::c::c_type(crate::ir::Type::Record(DeclId::from_index(resource)));
            self.line(format_args!(
                "static inline void recs_touch_{resource}(const void *address, const char *site) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const uintptr_t offset = (uintptr_t)address - (uintptr_t)r{resource}_values;"
            ));
            self.line(format_args!("if (offset < (size_t)r{resource}.count * sizeof({ty})) recs_mark_change(&r{resource}_versions, (uint32_t)(offset / sizeof({ty})), site);"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn change_column_storage(&mut self, table: usize, resource: usize) {
        let count = self.module.world.tables[table].entities.len();
        let dynamic = self.dynamic_changes();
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
    }

    pub(super) fn has_change_rows(&self, table: usize, resource: usize) -> bool {
        self.module.changes.get(&(table, resource)) == Some(&ChangeMode::Rows)
    }

    pub(super) fn change_columns(&self, table: usize) -> impl Iterator<Item = usize> + use<'_> {
        self.module.world.tables[table]
            .signature
            .iter()
            .map(|component| component.index())
            .filter(move |component| self.has_change_rows(table, *component))
    }

    pub(super) fn drop_changes(&mut self) {
        if !self.has_changes() {
            return;
        }
        self.line(format_args!("free(recs_changes);"));
        if self.change_addresses() {
            self.line(format_args!("free(recs_change_ranges);"));
        }
        if self.module.world.dynamic && !self.migrating_changes() {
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

    fn whole_resource(&self, resource: usize) -> bool {
        self.module
            .changes
            .iter()
            .any(|(&(_, key), mode)| key == resource && matches!(mode, ChangeMode::Whole(_)))
    }

    pub(super) fn whole_outputs(&self, scan: usize) -> impl Iterator<Item = usize> + '_ {
        self.module
            .changes
            .iter()
            .filter_map(move |(&(_, key), mode)| (*mode == ChangeMode::Whole(scan)).then_some(key))
    }

    pub(super) fn touch_change(
        &mut self,
        place: usize,
        resource: usize,
        address: &str,
        span: Span,
    ) {
        if self.whole_resource(resource) {
            return;
        }
        let site = location(self.source, &self.lines, span);
        use crate::native::publication::VersionWrite;
        match self
            .module
            .host
            .bound_version_writes
            .get(&(place, resource))
        {
            Some(VersionWrite::Scan(scan)) => self.line(format_args!(
                "recs_mark_change(q{scan}_write_version_{resource}, q{scan}_row, {site});"
            )),
            Some(VersionWrite::Point(local)) => {
                let local = local.index();
                self.line(format_args!(
                    "recs_mark_change(l{local}_versions, l{local}_row, {site});"
                ));
            }
            None => self.line(format_args!("recs_touch_{resource}(&{address}, {site});")),
        }
    }

    pub(super) fn begin_changes(&mut self, work: DeclId) {
        if self.module.world.dynamic && !self.module.host.feedback.is_empty() {
            self.line(format_args!(
                "if (recs_reacting) recs_write_bindings.membership_count = 0;"
            ));
        }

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
        let types = self.module.host.changed_scans.get(&id);
        let pair_driver = self.module.scans[id].pair_driver;
        if types.is_none()
            && !self.module.host.changed_pair_scans.contains(&id)
            && !self.module.host.changed_projection_scans.contains(&id)
        {
            return;
        }
        self.line(format_args!("uint64_t q{id}_last;"));
        self.line(format_args!("bool q{id}_seen;"));
        if types.is_some() && self.contiguous_changes(id) {
            return;
        }
        if types.is_some() || pair_driver {
            self.line(format_args!("bool q{id}_sparse;"));
            if self.migrating_changes() {
                self.line(format_args!("uint32_t q{id}_heap;"));
            }
        }
        if types.is_some_and(|types| types.len() > 1) {
            self.line(format_args!("const recs_changed_column *q{id}_driver;"));
        }
        for ty in types.into_iter().flatten() {
            self.line(format_args!(
                "const recs_changed_column *q{id}_version_{ty};"
            ));
        }
    }

    pub(super) fn begin_change_scan(&mut self, id: usize, empty: bool) {
        let components = self.module.host.changed_scans.contains_key(&id);
        if !components
            && !self.module.host.changed_pair_scans.contains(&id)
            && !self.module.host.changed_projection_scans.contains(&id)
        {
            return;
        }
        let query = self.module.scans[id].query.index();
        let observer = self.module.host.row_reaction_scans.contains_key(&id);
        if observer {
            self.line(format_args!("if (!recs_observe_rows) {{"));
            self.indent += 1;
        }
        self.line(format_args!("recs_cursor_{query}->traversed = true;"));
        if empty {
            if observer {
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            return;
        }
        self.line(format_args!("q{id}_last = recs_cursor_{query}->last;"));
        self.line(format_args!("q{id}_seen = recs_cursor_{query}->seen;"));
        self.line(format_args!(
            "if (q{id}_seen && q{id}_last == recs_change_version) goto q{id}_done;"
        ));
        if !self.module.scans[id].pair_driver {
            let changed: BTreeSet<_> = self.module.scans[id]
                .pairs
                .iter()
                .filter(|term| term.filter == crate::syntax::ast::Filter::Changed)
                .map(|term| term.relation.index())
                .collect();
            for relation in changed {
                self.line(format_args!("if (q{id}_seen && !recs_changed_since(&r{relation}_versions, q{id}_last)) goto q{id}_done;"));
            }
        }
        if observer {
            self.indent -= 1;
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.line(format_args!("q{id}_last = 0; q{id}_seen = false;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn bind_change_table(&mut self, id: usize, table: usize) {
        let Some(types) = self.module.host.changed_scans.get(&id) else {
            return;
        };
        if let [ty] = types.as_slice()
            && matches!(self.module.changes[&(table, *ty)], ChangeMode::Whole(_))
        {
            self.line(format_args!(
                "if (q{id}_seen && recs_whole_{ty}.latest <= q{id}_last) goto q{id}_advance;"
            ));
            return;
        }
        // On first use the shared loop never reads the version pointers.
        // On subsequent uses a single immutable conjunct excludes the table.
        if types
            .iter()
            .any(|&ty| self.module.changes[&(table, ty)] == ChangeMode::Initial)
        {
            self.line(format_args!("if (q{id}_seen) goto q{id}_advance;"));
            if !self.contiguous_changes(id) {
                self.line(format_args!("q{id}_sparse = false;"));
            }
            return;
        }
        for ty in types {
            self.line(format_args!(
                "q{id}_version_{ty} = &recs_versions_{table}_{ty};"
            ));
        }
        let count = if self.module.world.dynamic {
            format!("q{id}_count")
        } else {
            self.module.world.tables[table].entities.len().to_string()
        };
        self.bind_change_driver(id, &count);
    }

    fn contiguous_changes(&self, id: usize) -> bool {
        !self.module.world.dynamic
            && self.module.scans[id].tables.iter().all(|&table| {
                self.module.host.changed_scans[&id]
                    .iter()
                    .any(|&ty| !self.has_change_rows(table, ty))
            })
    }

    fn change_driver(&self, id: usize) -> String {
        let types = &self.module.host.changed_scans[&id];
        if let [component] = types.as_slice() {
            format!("q{id}_version_{component}")
        } else {
            format!("q{id}_driver")
        }
    }

    pub(super) fn bind_change_driver(&mut self, id: usize, count: &str) {
        let types = &self.module.host.changed_scans[&id];
        let driver = self.change_driver(id);
        if types.len() > 1 {
            self.line(format_args!("{driver} = q{id}_version_{};", types[0]));
        }
        self.line(format_args!("q{id}_sparse = false;"));
        self.line(format_args!("if (q{id}_seen) {{"));
        self.indent += 1;
        for (index, ty) in types.iter().enumerate() {
            let column = format!("q{id}_version_{ty}");
            if self.migrating_changes()
                && self.module.scans[id]
                    .tables
                    .iter()
                    .any(|&table| !self.has_change_rows(table, *ty))
            {
                self.line(format_args!("if (!{column}) goto q{id}_advance;"));
            }
            self.line(format_args!(
                "if (!recs_changed_since({column}, q{id}_last)) goto q{id}_advance;"
            ));
            if index > 0 {
                self.line(format_args!(
                    "if ({column}->recent < {driver}->recent) {driver} = {column};"
                ));
            }
        }
        self.line(format_args!(
            "q{id}_sparse = recs_sparse_window({driver}, {count});"
        ));
        if self.migrating_changes() {
            self.line(format_args!(
                "if (q{id}_sparse) {{ q{id}_heap = 0; q{id}_row = {driver}->heap[0]; }}"
            ));
        } else {
            self.line(format_args!(
                "if (q{id}_sparse) q{id}_row = {driver}->newest - 1;"
            ));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn advance_change_row(&mut self, id: usize, count: &str) {
        if self.contiguous_changes(id) {
            self.line(format_args!(
                "if (++q{id}_row == {count}) goto q{id}_advance;"
            ));
            return;
        }
        let driver = self.change_driver(id);
        self.line(format_args!("if (q{id}_sparse) {{"));
        self.indent += 1;
        if self.migrating_changes() {
            self.line(format_args!(
                "q{id}_heap = recs_next_heap_change({driver}, q{id}_heap, q{id}_last);"
            ));
            self.line(format_args!(
                "if (q{id}_heap == UINT32_MAX) goto q{id}_advance;"
            ));
            self.line(format_args!("q{id}_row = {driver}->heap[q{id}_heap];"));
        } else {
            self.line(format_args!(
                "const uint32_t prev = {driver}->rows[q{id}_row].older;"
            ));
            self.line(format_args!(
                "if (!prev || {driver}->rows[prev - 1].version <= q{id}_last) goto q{id}_advance;"
            ));
            self.line(format_args!("q{id}_row = prev - 1;"));
        }
        self.indent -= 1;
        self.line(format_args!(
            "}} else if (++q{id}_row == {count}) goto q{id}_advance;"
        ));
    }

    pub(super) fn filter_change_row(&mut self, id: usize) {
        if let Some(types) = self.module.host.changed_scans.get(&id) {
            if self.contiguous_changes(id) {
                return;
            }
            for (index, ty) in types.iter().enumerate() {
                let dense = if types.len() == 1 && index == 0 {
                    format!(" && !q{id}_sparse")
                } else {
                    String::new()
                };
                let version = if self.migrating_changes() {
                    format!("recs_row_version(q{id}_version_{ty}, q{id}_row)")
                } else {
                    format!("q{id}_version_{ty}->rows[q{id}_row].version")
                };
                self.line(format_args!(
                    "if (q{id}_seen{dense} && {version} <= q{id}_last) goto q{id}_changed_next;"
                ));
            }
        }
    }
}
