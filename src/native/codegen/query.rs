use super::c::{C, c_type, location, t};
use super::world::{column, field_column, scan_column};
use crate::ir::{FieldId, Site, Type};
use crate::native::low::BlockId;
use crate::native::world::{Availability, Binding, Handles, Ranks, Segment, Shape, SmallScan};
use std::fmt::Write;

/// The handle at `row`, where `base` is the handle of the first row. Listed
/// ranks read the array `ranks`. Divisors are constants.
pub(super) fn shaped_handle(shape: &Shape, ranks: &str, base: &str, row: &str) -> String {
    let period = shape.period;
    match shape.ranks {
        Ranks::Run(1) if period == 1 => format!("{base} + {row}"),
        Ranks::Run(1) => format!("{base} + {row} * UINT64_C({period})"),
        Ranks::Run(width) => format!(
            "{base} + {row} + ({row} / {width}u) * UINT64_C({})",
            period - width
        ),
        Ranks::Listed(ref list) => {
            let width = list.len();
            format!("{base} + ({row} / {width}u) * UINT64_C({period}) + {ranks}[{row} % {width}u]")
        }
    }
}

/// A static rank table for listed ranks.
pub(super) fn rank_table(ranks: &Ranks, name: &str) -> Option<String> {
    let Ranks::Listed(list) = ranks else {
        return None;
    };
    let items: Vec<_> = list.iter().map(u32::to_string).collect();
    Some(format!(
        "static const uint32_t {name}[{}] = {{{}}};",
        list.len(),
        items.join(", ")
    ))
}

/// The handle of a table row from its segments, `row` being below the table
/// length. The rank tables are named `{ranks}_{segment}`.
pub(super) fn segment_handle(segments: &[Segment], ranks: &str, row: &str) -> String {
    let mut out = String::new();
    for (index, segment) in segments.iter().enumerate() {
        let shape = Shape {
            period: segment.period,
            ranks: segment.ranks.clone(),
        };
        let local = if segment.row == 0 {
            row.to_string()
        } else {
            format!("({row} - {}u)", segment.row)
        };
        let handle = shaped_handle(
            &shape,
            &format!("{ranks}_{index}"),
            &format!("UINT64_C({})", segment.first_handle()),
            &local,
        );
        if index + 1 == segments.len() {
            out.push_str(&handle);
        } else {
            write!(out, "{row} < {}u ? {handle} : ", segment.end()).unwrap();
        }
    }
    out
}

pub(super) fn scan_field(scan: usize, field: FieldId) -> String {
    format!("q{scan}_field_{}", field.index())
}

#[derive(Clone, Copy)]
pub(super) struct ScanClone<'a> {
    pub scan: usize,
    pub table: usize,
    part: usize,
    plan: &'a SmallScan,
}

impl ScanClone<'_> {
    pub fn label(self, block: BlockId) -> String {
        let scan = self.scan;
        let part = self.part;
        if block == self.plan.next {
            format!("q{scan}_{part}_next")
        } else if self
            .plan
            .blocks
            .binary_search_by_key(&block.0, |id| id.0)
            .is_ok()
        {
            format!("q{scan}_{part}_b{}", block.0)
        } else {
            format!("b{}", block.0)
        }
    }
}

impl C<'_, '_> {
    pub(super) fn scan_locals(&mut self, id: usize) {
        let scan = &self.module.scans[id];
        if self.module.world_use.scans[id].cardinality.is_some() {
            return;
        }
        if scan.tables.is_empty() && !self.module.commands.creates_tables() {
            return;
        }
        if scan.pair_driver {
            self.change_scan_locals(id);
            self.pair_driver_locals(id);
            return;
        }
        self.line(format_args!("uint32_t q{id}_row;"));
        if let Some(runs) = self.mesh_runs.get(&id) {
            writeln!(self.out, "    static eng_mesh_run q{id}_runs[] = {{").unwrap();
            for (i, run) in runs.iter().enumerate() {
                if i > 0 && runs[i - 1].table != run.table {
                    writeln!(self.out, "        {{.first=UINT32_MAX}},").unwrap();
                }
                writeln!(
                    self.out,
                    "        {{.first={}, .count={}, .mesh={}, .casts={}}},",
                    run.first, run.count, run.mesh, run.casts
                )
                .unwrap();
            }
            self.line(format_args!("{{.first=UINT32_MAX}} }};"));
            self.line(format_args!("eng_mesh_run *q{id}_run;"));
        }
        if self
            .module
            .host
            .row_reaction_scans
            .get(&id)
            .is_some_and(|work| self.module.host.sparse_row_reactions.contains_key(work))
        {
            self.line(format_args!("const uint32_t *q{id}_selected;"));
            self.line(format_args!(
                "size_t q{id}_selected_count, q{id}_selected_next;"
            ));
        }
        self.change_scan_locals(id);
        if let Some(types) = self.module.host.scan_version_columns.get(&id) {
            for ty in types {
                self.line(format_args!(
                    "recs_changed_column *q{id}_write_version_{ty};"
                ));
            }
        }
        let plan = &self.module.world_use.scans[id];
        if plan.virtual_sources {
            self.line(format_args!("const uint64_t *q{id}_virtual_sources;"));
        }
        if let Some(table) = plan
            .identity
            .as_ref()
            .and_then(|shape| rank_table(&shape.ranks, &format!("q{id}_ranks")))
        {
            self.line(format_args!("{table}"));
        }
        if self.cloned_scan(id) {
            return;
        }
        if self.module.commands.migrates() {
            self.line(format_args!("size_t q{id}_table;"));
            self.line(format_args!("uint32_t q{id}_count;"));
        } else if scan.tables.len() > 1 {
            self.line(format_args!("uint32_t q{id}_table, q{id}_count;"));
        } else if self.module.world.dynamic {
            self.line(format_args!("uint32_t q{id}_count;"));
        }
        match plan.source {
            Handles::Unused => {}
            Handles::Computed(_) => self.line(format_args!("uint64_t q{id}_entities;")),
            Handles::Indirect(_) => self.line(format_args!("const uint64_t *q{id}_entities;")),
        }
        self.pair_scan_locals(id);
        for col in &plan.columns {
            if col.availability == Availability::Never {
                continue;
            }
            let name = scan_column(id, col.component);
            let fields = self.module.world_use.fields(col.component);
            if col.address && !fields.is_empty() {
                let qualifier = self.column_qualifier(col.component);
                for &field in fields {
                    let name = scan_field(id, field);
                    let ty = c_type(self.module.field_types[field.index()]);
                    self.line(format_args!("{qualifier}{ty} *{name};"));
                }
                continue;
            }
            if col.address {
                let ty = c_type(Type::Record(col.component));
                let qualifier = self.column_qualifier(col.component);
                self.line(format_args!("{qualifier}{ty} *{name};"));
            } else if col.availability == Availability::Mixed {
                self.line(format_args!("bool {name};"));
            }
        }
    }

    pub(super) fn scan_start(&mut self, id: usize, next: BlockId) {
        let scan = &self.module.scans[id];
        if self.module.world_use.scans[id].cardinality.is_some() {
            self.line(format_args!("goto b{};", next.0));
            return;
        }
        self.begin_change_scan(
            id,
            scan.tables.is_empty() && !self.module.commands.creates_tables(),
        );
        if scan.pair_driver && (!scan.tables.is_empty() || self.module.commands.creates_tables()) {
            self.line(format_args!("goto q{id}_setup;"));
            return;
        }
        if self.cloned_scan(id) {
            self.line(format_args!("goto b{};", next.0));
            return;
        }
        if self.module.commands.migrates()
            && (!scan.tables.is_empty() || self.module.commands.creates_tables())
        {
            self.line(format_args!("q{id}_table = 0;"));
            self.line(format_args!("goto q{id}_setup;"));
            return;
        }
        if self.module.world.dynamic && scan.tables.len() == 1 {
            self.line(format_args!("goto q{id}_setup;"));
            return;
        }
        match scan.tables.as_ref() {
            [] => self.line(format_args!("goto b{};", next.0)),
            &[table] => {
                self.scan_table(id, table);
                if let Some(&work) = self.module.host.row_reaction_scans.get(&id)
                    && self.module.host.sparse_row_reactions.contains_key(&work)
                {
                    self.line(format_args!("q{id}_selected = NULL;"));
                    self.line(format_args!(
                        "if (!recs_observe_rows || recs_sparse_initialized_{work}) {{"
                    ));
                    self.indent += 1;
                    self.line(format_args!("q{id}_selected = recs_observe_rows ? recs_sparse_dirty_{work} : recs_sparse_ready_{work};"));
                    self.line(format_args!("q{id}_selected_count = recs_observe_rows ? recs_sparse_dirty_count_{work} : recs_pending_rows_{work};"));
                    self.line(format_args!("if (!q{id}_selected_count) goto q{id}_done;"));
                    self.line(format_args!("q{id}_selected_next = 1;"));
                    self.line(format_args!("q{id}_row = q{id}_selected[0];"));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
                self.line(format_args!("goto q{id}_body;"));
            }
            _ => {
                self.line(format_args!("q{id}_table = 0;"));
                self.line(format_args!("goto q{id}_setup;"));
            }
        }
    }

    pub(super) fn scan_table(&mut self, id: usize, table: usize) {
        let world = &self.module.world;
        let scan = &self.module.scans[id];
        let storage = &world.tables[table];
        if let Some((scan, tables)) = &self.module.pose_tables
            && *scan == id
            && self.module.scans[id].tables.len() > 1
            && !tables[table]
        {
            self.line(format_args!(
                "if (eng_scene.node_count && !(eng_dirty & 64u)) goto q{id}_advance;"
            ));
        }
        self.line(format_args!("q{id}_row = 0;"));
        if scan.tables.len() > 1 {
            if world.dynamic {
                self.line(format_args!("q{id}_count = w{table}_count;"));
                self.line(format_args!("if (!q{id}_count) goto q{id}_advance;"));
            } else {
                self.line(format_args!("q{id}_count = {};", storage.entities.len()));
            }
        }
        self.bind_change_table(id, table);
        let plan = &self.module.world_use.scans[id];
        if plan.virtual_sources {
            self.line(format_args!("q{id}_virtual_sources = w{table}_entities;"));
        }
        match plan.source {
            Handles::Unused => {}
            Handles::Computed(_) => self.line(format_args!(
                "q{id}_entities = UINT64_C({});",
                world.handle_base(table)
            )),
            Handles::Indirect(_) => self.line(format_args!("q{id}_entities = w{table}_entities;")),
        }
        self.bind_pair_sources(id, Some(table));
        self.bind_pair_columns(id, Some(table));
        for col in &plan.columns {
            let name = scan_column(id, col.component);
            let exists = storage.column(col.component).is_some();
            let fields = self.module.world_use.fields(col.component);
            if col.address && !fields.is_empty() {
                for &field in fields {
                    let name = scan_field(id, field);
                    let base = field_column(table, field);
                    self.line(format_args!("{name} = {base};"));
                }
                continue;
            }
            match (col.address, col.availability, exists) {
                (_, Availability::Never, _) | (false, Availability::Always, _) => {}
                (true, _, true) => {
                    let base = column(table, col.component);
                    self.line(format_args!("{name} = {base};"));
                }
                (true, _, false) => self.line(format_args!("{name} = NULL;")),
                (false, Availability::Mixed, _) => self.line(format_args!("{name} = {exists};")),
            }
        }
    }

    pub(super) fn scan_next(&mut self, id: usize, row: BlockId, end: BlockId, repeat: BlockId) {
        if self.module.world_use.scans[id].cardinality.is_some() {
            self.count_scan(id, end);
            return;
        }
        if self.module.scans[id].pair_driver {
            self.pair_driver_next(id, row, end, repeat);
            return;
        }
        self.pair_scan_advance(id);
        if self.module.host.changed_scans.contains_key(&id) {
            self.changed_scan_next(id, row, end, repeat);
            return;
        }
        if self.module.host.changed_pair_scans.contains(&id)
            || self.module.host.changed_projection_scans.contains(&id)
        {
            self.line(format_args!("goto q{id}_next_row;"));
            writeln!(self.out, "q{id}_done:;").unwrap();
            self.line(format_args!("goto b{};", end.0));
            writeln!(self.out, "q{id}_next_row:;").unwrap();
        }
        if self.module.commands.migrates() {
            self.line(format_args!(
                "if (++q{id}_row == q{id}_count) goto q{id}_advance;"
            ));
            writeln!(self.out, "q{id}_body:;").unwrap();
            if self.mesh_runs.contains_key(&id) {
                self.line(format_args!(
                    "if (q{id}_run->first == q{id}_row && eng_reuse_meshes(q{id}_run++)) {{"
                ));
                self.line(format_args!("q{id}_row += q{id}_run[-1].count;"));
                self.line(format_args!(
                    "if (q{id}_row == q{id}_count) goto q{id}_advance;"
                ));
                self.line(format_args!("}}"));
            }
            self.pair_scan_body(id);
            self.bind_scan_row(id, None);
            self.row_guard(id, &format!("b{}", repeat.0));
            self.line(format_args!("goto b{};", row.0));
            writeln!(self.out, "q{id}_advance:;").unwrap();
            self.line(format_args!("++q{id}_table;"));
            self.archetype_scan_setup(id, end.0);
            return;
        }
        let scan = &self.module.scans[id];
        let world = &self.module.world;
        match scan.tables.as_ref() {
            &[table] => {
                let count = if world.dynamic {
                    format!("q{id}_count")
                } else {
                    world.tables[table].entities.len().to_string()
                };
                if self
                    .module
                    .host
                    .row_reaction_scans
                    .get(&id)
                    .is_some_and(|work| self.module.host.sparse_row_reactions.contains_key(work))
                {
                    self.line(format_args!("if (q{id}_selected) {{"));
                    self.indent += 1;
                    self.line(format_args!(
                        "if (q{id}_selected_next == q{id}_selected_count) goto q{id}_done;"
                    ));
                    self.line(format_args!(
                        "q{id}_row = q{id}_selected[q{id}_selected_next++];"
                    ));
                    self.indent -= 1;
                    self.line(format_args!(
                        "}} else if (++q{id}_row == {count}) goto q{id}_done;"
                    ));
                    self.line(format_args!("goto q{id}_body;"));
                    writeln!(self.out, "q{id}_done:;").unwrap();
                    self.line(format_args!("goto b{};", end.0));
                } else if self.whole_outputs(id).next().is_none() {
                    self.line(format_args!("if (++q{id}_row == {count}) goto b{};", end.0));
                } else {
                    self.line(format_args!("if (++q{id}_row == {count}) {{"));
                    for key in self.whole_outputs(id).collect::<Vec<_>>() {
                        self.line(format_args!("    recs_mark_whole(&recs_whole_{key});"));
                    }
                    self.line(format_args!("    goto b{};", end.0));
                    self.line(format_args!("}}"));
                }
            }
            _ => {
                self.line(format_args!(
                    "if (++q{id}_row == q{id}_count) goto q{id}_advance;"
                ));
            }
        }
        writeln!(self.out, "q{id}_body:;").unwrap();
        self.pair_scan_body(id);
        self.bind_scan_row(id, None);
        self.row_guard(id, &format!("b{}", repeat.0));
        self.line(format_args!("goto b{};", row.0));
        if let &[table] = scan.tables.as_ref()
            && world.dynamic
        {
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!("q{id}_count = w{table}_count;"));
            self.line(format_args!("if (!q{id}_count) goto b{};", end.0));
            self.scan_table(id, table);
            self.line(format_args!("goto q{id}_body;"));
        }
        if scan.tables.len() > 1 {
            writeln!(self.out, "q{id}_advance:;").unwrap();
            self.line(format_args!("++q{id}_table;"));
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!("switch (q{id}_table) {{"));
            self.indent += 1;
            for (part, &table) in scan.tables.iter().enumerate() {
                self.line(format_args!("case {part}:"));
                self.indent += 1;
                self.scan_table(id, table);
                self.line(format_args!("goto q{id}_body;"));
                self.indent -= 1;
            }
            self.line(format_args!("default: goto b{};", end.0));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn query_rows(
        &mut self,
        out: crate::native::low::Temp,
        query: crate::ir::QueryId,
        index: Option<crate::native::low::Temp>,
        span: crate::source::Span,
    ) {
        let out = t(out);
        let plan = &self.module.world_use.query_rows[&query.index()];
        let world = &self.module.world;
        if self.has_row_access_feedback() && !plan.fixed {
            let id = self.module.scans.len() + 2 * query.index() + usize::from(index.is_some());
            self.line(format_args!("if (recs_active_reads) recs_record_membership(recs_active_reads, 0, RECS_QUERY_MEMBERSHIP, {id});"));
        }
        if let Some(index) = index {
            let index = t(index);
            self.line(format_args!("do {{"));
            self.indent += 1;
            if let Some(query) = plan.query_match {
                self.line(format_args!("{out} = 0;"));
                self.line(format_args!(
                    "for (size_t table = 0; table < recs_matches_{query}_count; ++table) {{"
                ));
                self.indent += 1;
                self.line(format_args!(
                    "const recs_table *storage = recs_matches_{query}[table].table;"
                ));
                self.line(format_args!(
                    "if ({index} < storage->count) {{ {out} = storage->entities[{index}]; break; }}"
                ));
                self.line(format_args!("{index} -= storage->count;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                self.fail_if(
                    &format!("!{out}"),
                    "N105",
                    "query index out of bounds",
                    span,
                );
            } else {
                for &table in &plan.tables {
                    if plan.fixed && world.computed(table) {
                        let segments = world.segments(table).unwrap();
                        for (part, segment) in segments.iter().enumerate() {
                            if let Some(ranks) =
                                rank_table(&segment.ranks, &format!("ranks_w{table}_{part}"))
                            {
                                self.line(format_args!("{ranks}"));
                            }
                        }
                    }
                    let (count, entity) = if !plan.fixed {
                        (
                            format!("w{table}_count"),
                            format!("w{table}_entities[{index}]"),
                        )
                    } else {
                        let count = world.tables[table].entities.len();
                        if count == 0 {
                            continue;
                        }
                        let entity = if world.computed(table) {
                            segment_handle(
                                world.segments(table).unwrap(),
                                &format!("ranks_w{table}"),
                                &index,
                            )
                        } else {
                            format!("w{table}_entities[{index}]")
                        };
                        (count.to_string(), entity)
                    };
                    self.line(format_args!(
                        "if ({index} < {count}) {{ {out} = {entity}; break; }}"
                    ));
                    self.line(format_args!("{index} -= {count};"));
                }
                self.fail_if("true", "N105", "query index out of bounds", span);
            }
            self.indent -= 1;
            self.line(format_args!("}} while (0);"));
        } else if plan.fixed {
            let count: usize = plan
                .tables
                .iter()
                .map(|&table| world.tables[table].entities.len())
                .sum();
            self.line(format_args!("{out} = UINT32_C({count});"));
        } else {
            self.line(format_args!("{out} = 0;"));
            if let Some(query) = plan.query_match {
                self.line(format_args!(
                    "for (size_t table = 0; table < recs_matches_{query}_count; ++table)"
                ));
                self.line(format_args!(
                    "    {out} += recs_matches_{query}[table].table->count;"
                ));
            } else {
                for &table in &plan.tables {
                    self.line(format_args!("{out} += w{table}_count;"));
                }
            }
        }
    }

    fn count_scan(&mut self, id: usize, end: BlockId) {
        let scan = &self.module.scans[id];
        let plan = &self.module.world_use.scans[id];
        let count = plan.cardinality.as_ref().unwrap();
        let accumulator = count.accumulator.index();
        let site = location(self.source, &self.lines, count.overflow);
        self.services.failure = true;
        self.line(format_args!("{{"));
        self.indent += 1;
        if !self.module.world.dynamic {
            let rows: usize = scan
                .tables
                .iter()
                .map(|&table| self.module.world.tables[table].entities.len())
                .sum();
            self.line(format_args!("const uint64_t rows = UINT64_C({rows});"));
        } else if self.module.commands.creates_tables()
            || (self.module.commands.migrates() && scan.tables.len() > 4)
        {
            let query = plan.query_match;
            self.line(format_args!("uint64_t rows = 0;"));
            self.line(format_args!(
                "for (size_t table = 0; table < recs_matches_{query}_count; ++table)"
            ));
            self.line(format_args!(
                "    rows += recs_matches_{query}[table].table->count;"
            ));
        } else {
            self.line(format_args!("uint64_t rows = 0;"));
            for &table in scan.tables.iter() {
                if self.module.commands.migrates() {
                    self.line(format_args!("rows += recs_table_{table}.count;"));
                } else {
                    self.line(format_args!("rows += w{table}_count;"));
                }
            }
        }
        self.line(format_args!("if (__builtin_add_overflow(l{accumulator}, rows, &l{accumulator})) recs_fail(\"N101\", {site}, \"integer overflow\");"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("goto b{};", end.0));
    }

    fn changed_scan_next(&mut self, id: usize, row: BlockId, end: BlockId, repeat: BlockId) {
        let scan = &self.module.scans[id];
        let count = match scan.tables.as_ref() {
            [table] if !self.module.world.dynamic => {
                self.module.world.tables[*table].entities.len().to_string()
            }
            _ => format!("q{id}_count"),
        };
        writeln!(self.out, "q{id}_changed_next:;").unwrap();
        self.advance_change_row(id, &count);
        writeln!(self.out, "q{id}_body:;").unwrap();
        self.filter_change_row(id);
        self.pair_scan_body(id);
        self.bind_scan_row(id, None);
        self.row_guard(id, &format!("b{}", repeat.0));
        self.line(format_args!("goto b{};", row.0));
        writeln!(self.out, "q{id}_advance:;").unwrap();
        if self.module.commands.migrates() {
            self.line(format_args!("++q{id}_table;"));
            self.archetype_scan_setup(id, end.0);
            writeln!(self.out, "q{id}_done:;").unwrap();
            self.line(format_args!("goto b{};", end.0));
            return;
        }
        if scan.tables.len() > 1 {
            self.line(format_args!("++q{id}_table;"));
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!("switch (q{id}_table) {{"));
            self.indent += 1;
            for (part, &table) in scan.tables.iter().enumerate() {
                self.line(format_args!("case {part}:"));
                self.indent += 1;
                self.scan_table(id, table);
                self.line(format_args!("goto q{id}_body;"));
                self.indent -= 1;
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        writeln!(self.out, "q{id}_done:;").unwrap();
        self.line(format_args!("goto b{};", end.0));
        if let [table] = scan.tables.as_ref()
            && self.module.world.dynamic
        {
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!("q{id}_count = w{table}_count;"));
            self.line(format_args!("if (!q{id}_count) goto q{id}_done;"));
            self.scan_table(id, *table);
            self.line(format_args!("goto q{id}_body;"));
        }
    }

    /// Whether a scan clones its tables, unless the scan skips unchanged mesh
    /// runs or static poses: those skips save far more than the clone.
    pub(super) fn cloned_scan(&self, id: usize) -> bool {
        self.module.world_use.scans[id].small.is_some()
            && self.whole_outputs(id).next().is_none()
            && !self.mesh_runs.contains_key(&id)
            && self
                .module
                .pose_tables
                .as_ref()
                .is_none_or(|(pose, _)| *pose != id)
    }

    pub(super) fn small_scan(
        &mut self,
        id: usize,
        plan: &SmallScan,
        row: BlockId,
        end: BlockId,
        result: Type,
    ) {
        let scan = &self.module.scans[id];
        for (part, &table) in scan.tables.iter().enumerate() {
            let clone = ScanClone {
                scan: id,
                table,
                part,
                plan,
            };
            if part != 0 {
                writeln!(self.out, "q{id}_{part}_start:;").unwrap();
            }
            self.line(format_args!("q{id}_row = 0;"));
            self.line(format_args!("goto q{id}_{part}_body;"));
            let next = clone.label(plan.next);
            writeln!(self.out, "{next}:;").unwrap();
            let after = if part + 1 == scan.tables.len() {
                format!("b{}", end.0)
            } else {
                format!("q{id}_{}_start", part + 1)
            };
            let count = self.module.world.tables[table].entities.len();
            self.line(format_args!("if (++q{id}_row == {count}) goto {after};"));
            writeln!(self.out, "q{id}_{part}_body:;").unwrap();
            self.bind_scan_row(id, Some(table));
            self.row_guard(id, &next);
            self.line(format_args!("goto {};", clone.label(row)));
            for &block in &plan.blocks {
                writeln!(self.out, "{}:;", clone.label(block)).unwrap();
                self.emit_block(block, result, None, Some(clone));
            }
        }
    }

    pub(super) fn row_guard(&mut self, scan: usize, repeat: &str) {
        self.bind_scan_projections(scan, repeat);
        self.row_reaction_guard(scan, repeat);
        let Some(&owner) = self.module.host.row_guards.get(&scan) else {
            return;
        };
        if self.module.host.activation_handles_condition(owner) {
            return;
        }
        let guard = self.module.functions[owner]
            .as_ref()
            .unwrap()
            .expression
            .as_ref()
            .unwrap();
        self.steps(guard.code.clone());
        self.line(format_args!("if (!{}) goto {repeat};", t(guard.result)));
        self.acknowledge_row_reaction(scan);
    }

    /// The computed handle of the current scan row.
    pub(super) fn scan_handle(&self, id: usize, table: Option<usize>) -> String {
        let shape = self.module.world_use.scans[id]
            .identity
            .as_ref()
            .expect("computed scan identity");
        let base = table.map_or_else(
            || format!("q{id}_entities"),
            |table| format!("UINT64_C({})", self.module.world.handle_base(table)),
        );
        shaped_handle(shape, &format!("q{id}_ranks"), &base, &format!("q{id}_row"))
    }

    pub(super) fn bind_scan_row(&mut self, id: usize, table: Option<usize>) {
        let scan = &self.module.scans[id];
        let world = &self.module.world;
        let plan = &self.module.world_use.scans[id];
        match plan.source {
            Handles::Unused => {}
            Handles::Computed(local) => {
                let handle = self.scan_handle(id, table);
                self.line(format_args!("l{} = {handle};", local.index()));
            }
            Handles::Indirect(local) => {
                let base = table.map_or_else(
                    || format!("q{id}_entities"),
                    |table| format!("w{table}_entities"),
                );
                self.line(format_args!("l{} = {base}[q{id}_row];", local.index()));
            }
        }
        for &(local, binding) in &scan.bindings {
            if !self.module.world_use.locals[local.index()]
                || self.module.world_use.field_scan(local).is_some()
            {
                continue;
            }
            if self.bind_pair_row(id, local, binding) {
                continue;
            }
            if let Binding::Column(component) = binding
                && !self.module.projections.contains_key(&component.index())
            {
                let col = plan.column(component);
                let (value, nullable) = if let Some(table) = table {
                    if world.tables[table].column(component).is_some() {
                        (format!("{} + q{id}_row", column(table, component)), false)
                    } else {
                        ("NULL".into(), true)
                    }
                } else {
                    let base = scan_column(id, component);
                    let value = match col.availability {
                        Availability::Never => "NULL".into(),
                        Availability::Always => format!("{base} + q{id}_row"),
                        Availability::Mixed => format!("{base} ? {base} + q{id}_row : NULL"),
                    };
                    (value, col.availability != Availability::Always)
                };
                self.line(format_args!("l{} = {value};", local.index()));
                if self.feedback_scans.binary_search(&id).is_ok() {
                    self.capture_value_binding(
                        true,
                        &format!("q{id}_virtual_sources[q{id}_row]"),
                        component.index(),
                        "0",
                        &format!("l{}", local.index()),
                    );
                }
                self.binding_loan_checks(Site::Flow(scan.next), local, nullable);
            }
        }
    }
}
