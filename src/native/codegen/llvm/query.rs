//! Table scans: locals, setup, row advance and row bindings.
use super::super::bindings::{ScanClone, scan_field};
use super::super::bindings::{column, field_column, scan_column};
use super::Gen;
use super::cg::*;
use crate::ir::{Site, Type};
use crate::native::low::BlockId;
use crate::native::world::{Availability, Binding, Handles, Ranks, Segment, Shape, SmallScan};

impl Gen<'_> {
    /// The handle at `row`, where `base` is the handle of the first row.
    /// Listed ranks read the table `ranks`.
    pub(super) fn shaped_handle(&mut self, shape: &Shape, ranks: Option<L>, base: V, row: V) -> V {
        let period = u64::from(shape.period);
        let row = self.cast(row, U64);
        match shape.ranks {
            Ranks::Run(1) if period == 1 => self.add(base, row),
            Ranks::Run(1) => {
                let step = self.mul(row, self.u64(period));
                self.add(base, step)
            }
            Ranks::Run(width) => {
                let cycles = self.div(row, self.u64(width.into()));
                let gaps = self.mul(cycles, self.u64(period - u64::from(width)));
                let at = self.add(base, row);
                self.add(at, gaps)
            }
            Ranks::Listed(ref list) => {
                let width = self.u64(list.len() as u64);
                let cycles = self.div(row, width);
                let at = self.mul(cycles, self.u64(period));
                let at = self.add(base, at);
                let slot = self.rem(row, width);
                let rank = self.load(self.elem(ranks.expect("rank table"), slot));
                let rank = self.cast(rank, U64);
                self.add(at, rank)
            }
        }
    }

    /// A constant rank table for listed ranks.
    pub(super) fn rank_table(&mut self, ranks: &Ranks, name: &str) -> Option<L> {
        let Ranks::Listed(list) = ranks else {
            return None;
        };
        if self.has_global(name) {
            return Some(self.g(name));
        }
        let bytes: Vec<u8> = list.iter().flat_map(|n| n.to_le_bytes()).collect();
        Some(self.table_global(name, U32, &bytes, true))
    }

    /// The handle of a table row from its segments, `row` being below the
    /// table length. The rank tables are named `{ranks}_{segment}`.
    pub(super) fn segment_handle(&mut self, segments: &[Segment], ranks: &str, row: V) -> V {
        let row = self.cast(row, U64);
        self.segment_at(segments, ranks, row, 0)
    }

    fn segment_at(&mut self, segments: &[Segment], ranks: &str, row: V, index: usize) -> V {
        let segment = &segments[index];
        let handle = |g: &mut Self| {
            let shape = Shape {
                period: segment.period,
                ranks: segment.ranks.clone(),
            };
            let local = g.sub(row, g.u64(segment.row as u64));
            let table = g.rank_table(&segment.ranks, &format!("{ranks}_{index}"));
            g.shaped_handle(&shape, table, g.u64(segment.first_handle()), local)
        };
        if index + 1 == segments.len() {
            return handle(self);
        }
        let inside = self.lt(row, self.u64(segment.end() as u64));
        self.ternary(inside, handle, |g| {
            g.segment_at(segments, ranks, row, index + 1)
        })
    }

    pub(super) fn scan_locals(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];
        if module.world_use.scans[id].cardinality.is_some() {
            return;
        }
        if scan.tables.is_empty() && !module.commands.creates_tables() {
            return;
        }
        if scan.pair_driver {
            self.change_scan_locals(id);
            self.pair_driver_locals(id);
            return;
        }
        self.local(&format!("q{id}_row"), U32);
        if self.mesh_runs.contains_key(&id) {
            self.mesh_run_locals(id);
        }
        if module
            .host
            .row_reaction_scans
            .get(&id)
            .is_some_and(|work| module.host.sparse_row_reactions.contains_key(work))
        {
            let selected = self.ptr(U32);
            self.local(&format!("q{id}_selected"), selected);
            self.local(&format!("q{id}_selected_count"), SIZE);
            self.local(&format!("q{id}_selected_next"), SIZE);
        }
        self.change_scan_locals(id);
        if let Some(types) = module.host.scan_version_columns.get(&id) {
            let column = self.named("recs_changed_column");
            let pointer = self.ptr(column);
            for ty in types {
                self.local(&format!("q{id}_write_version_{ty}"), pointer);
            }
        }
        let plan = &module.world_use.scans[id];
        if plan.virtual_sources {
            let pointer = self.ptr(U64);
            self.local(&format!("q{id}_virtual_sources"), pointer);
        }
        if let Some(shape) = &plan.identity {
            self.rank_table(&shape.ranks, &format!("q{id}_ranks"));
        }
        if self.cloned_scan(id) {
            return;
        }
        if module.commands.migrates() {
            self.local(&format!("q{id}_table"), SIZE);
            self.local(&format!("q{id}_count"), U32);
        } else if scan.tables.len() > 1 {
            self.local(&format!("q{id}_table"), U32);
            self.local(&format!("q{id}_count"), U32);
        } else if module.world.dynamic {
            self.local(&format!("q{id}_count"), U32);
        }
        match plan.source {
            Handles::Unused => {}
            Handles::Computed(_) => {
                self.local(&format!("q{id}_entities"), U64);
            }
            Handles::Indirect(_) => {
                let pointer = self.ptr(U64);
                self.local(&format!("q{id}_entities"), pointer);
            }
        }
        self.pair_scan_locals(id);
        for col in &plan.columns {
            if col.availability == Availability::Never {
                continue;
            }
            let name = scan_column(id, col.component);
            let fields = module.world_use.fields(col.component);
            if col.address && !fields.is_empty() {
                for &field in fields {
                    let ty = self.rty(module.field_types[field.index()]);
                    let pointer = self.ptr(ty);
                    self.local(&scan_field(id, field), pointer);
                }
                continue;
            }
            if col.address {
                let pointer = self.column_pointer(col.component);
                self.local(&name, pointer);
            } else if col.availability == Availability::Mixed {
                self.local(&name, BOOL);
            }
        }
    }

    pub(super) fn scan_start(&mut self, id: usize, next: BlockId) {
        let module = self.module;
        let scan = &module.scans[id];
        let next = format!("b{}", next.0);
        if module.world_use.scans[id].cardinality.is_some() {
            self.goto(&next);
            return;
        }
        self.begin_change_scan(
            id,
            scan.tables.is_empty() && !module.commands.creates_tables(),
        );
        if scan.pair_driver && (!scan.tables.is_empty() || module.commands.creates_tables()) {
            self.goto(&format!("q{id}_setup"));
            return;
        }
        if self.cloned_scan(id) {
            self.goto(&next);
            return;
        }
        if module.commands.migrates()
            && (!scan.tables.is_empty() || module.commands.creates_tables())
        {
            self.set(&format!("q{id}_table"), self.u64(0));
            self.goto(&format!("q{id}_setup"));
            return;
        }
        if module.world.dynamic && scan.tables.len() == 1 {
            self.goto(&format!("q{id}_setup"));
            return;
        }
        match scan.tables.as_ref() {
            [] => self.goto(&next),
            &[table] => {
                self.scan_table(id, table);
                if let Some(&work) = module.host.row_reaction_scans.get(&id)
                    && module.host.sparse_row_reactions.contains_key(&work)
                {
                    self.sparse_scan_start(id, work);
                }
                self.goto(&format!("q{id}_body"));
            }
            _ => {
                self.set(&format!("q{id}_table"), self.u32(0));
                self.goto(&format!("q{id}_setup"));
            }
        }
    }

    fn sparse_scan_start(&mut self, id: usize, work: usize) {
        let selected = self.var(&format!("q{id}_selected"));
        self.store(selected, self.null(selected.t));
        let observe = self.get("recs_observe_rows");
        let initialized = self.get(&format!("recs_sparse_initialized_{work}"));
        let enter = self.or(self.not(observe), |_| initialized);
        self.if_(enter, |g| {
            let dirty = g.get(&format!("recs_sparse_dirty_{work}"));
            let ready = g.get(&format!("recs_sparse_ready_{work}"));
            let rows = g.select(observe, dirty, ready);
            g.assign(selected, rows);
            let dirty = g.get(&format!("recs_sparse_dirty_count_{work}"));
            let ready = g.get(&format!("recs_pending_rows_{work}"));
            let count = g.select(observe, dirty, ready);
            g.set(&format!("q{id}_selected_count"), count);
            let none = g.eq(count, g.zero(count.t));
            g.goto_if(none, &format!("q{id}_done"));
            g.set(&format!("q{id}_selected_next"), g.size(1));
            let rows = g.load(selected);
            let first = g.load(g.index(rows, g.u32(0)));
            g.set(&format!("q{id}_row"), first);
        });
    }

    pub(super) fn scan_table(&mut self, id: usize, table: usize) {
        let module = self.module;
        let world = &module.world;
        let scan = &module.scans[id];
        if let Some((scan, tables)) = &module.pose_tables
            && *scan == id
            && module.scans[id].tables.len() > 1
            && !tables[table]
        {
            let scene = self.var("eng_scene");
            let nodes = self.load(self.member(scene, "node_count"));
            let dirty = self.get("eng_dirty");
            let posed = self.band(dirty, self.u32(64));
            let clean = self.eq(posed, self.u32(0));
            let some = self.ne(nodes, self.zero(nodes.t));
            let skip = self.band(some, clean);
            self.goto_if(skip, &format!("q{id}_advance"));
        }
        self.set(&format!("q{id}_row"), self.u32(0));
        if scan.tables.len() > 1 {
            if world.dynamic {
                let count = self.get(&format!("w{table}_count"));
                self.set(&format!("q{id}_count"), count);
                let none = self.eq(count, self.zero(count.t));
                self.goto_if(none, &format!("q{id}_advance"));
            } else {
                let count = self.u32(world.tables[table].entities.len() as u64);
                self.set(&format!("q{id}_count"), count);
            }
        }
        self.bind_change_table(id, table);
        self.bind_scan_columns(id, table);
    }

    pub(super) fn bind_scan_columns(&mut self, id: usize, table: usize) {
        let module = self.module;
        let world = &module.world;
        let storage = &world.tables[table];
        let plan = &module.world_use.scans[id];
        if plan.virtual_sources {
            let entities = self.var(&format!("w{table}_entities"));
            let entities = self.decay(entities);
            self.set(&format!("q{id}_virtual_sources"), entities);
        }
        match plan.source {
            Handles::Unused => {}
            Handles::Computed(_) => {
                let base = self.u64(world.handle_base(table));
                self.set(&format!("q{id}_entities"), base);
            }
            Handles::Indirect(_) => {
                let entities = self.var(&format!("w{table}_entities"));
                let entities = self.decay(entities);
                self.set(&format!("q{id}_entities"), entities);
            }
        }
        self.bind_pair_sources(id, Some(table));
        self.bind_pair_columns(id, Some(table));
        for col in &plan.columns {
            let name = scan_column(id, col.component);
            let exists = storage.column(col.component).is_some();
            let fields = module.world_use.fields(col.component);
            if col.address && !fields.is_empty() {
                for &field in fields {
                    let base = self.var(&field_column(table, field));
                    let base = self.decay(base);
                    self.set(&scan_field(id, field), base);
                }
                continue;
            }
            match (col.address, col.availability, exists) {
                (_, Availability::Never, _) | (false, Availability::Always, _) => {}
                (true, _, true) => {
                    let base = self.var(&column(table, col.component));
                    let base = self.decay(base);
                    self.set(&name, base);
                }
                (true, _, false) => {
                    let place = self.var(&name);
                    self.store(place, self.null(place.t));
                }
                (false, Availability::Mixed, _) => self.set(&name, self.bool(exists)),
            }
        }
    }

    /// The row count of a single-table scan.
    fn single_count(&mut self, id: usize, table: usize) -> V {
        if self.module.world.dynamic {
            self.get(&format!("q{id}_count"))
        } else {
            self.u32(self.module.world.tables[table].entities.len() as u64)
        }
    }

    /// `if (++q_row == count) goto label;`
    fn advance_row(&mut self, id: usize, count: V, label: &str) {
        let row = self.var(&format!("q{id}_row"));
        let next = self.inc(row);
        let done = self.eq(next, count);
        self.goto_if(done, label);
    }

    pub(super) fn scan_next(&mut self, id: usize, row: BlockId, end: BlockId, repeat: BlockId) {
        let module = self.module;
        if module.world_use.scans[id].cardinality.is_some() {
            self.count_scan(id, end);
            return;
        }
        if module.scans[id].pair_driver {
            self.pair_driver_next(id, row, end, repeat);
            return;
        }
        self.pair_scan_advance(id);
        if module.host.changed_scans.contains_key(&id) {
            self.changed_scan_next(id, row, end, repeat);
            return;
        }
        let end_label = format!("b{}", end.0);
        if module.host.changed_pair_scans.contains(&id)
            || module.host.changed_projection_scans.contains(&id)
        {
            self.goto(&format!("q{id}_next_row"));
            self.label(&format!("q{id}_done"));
            self.goto(&end_label);
            self.label(&format!("q{id}_next_row"));
        }
        if module.commands.migrates() {
            let count = self.get(&format!("q{id}_count"));
            self.advance_row(id, count, &format!("q{id}_advance"));
            self.label(&format!("q{id}_body"));
            if self.mesh_runs.contains_key(&id) {
                self.skip_mesh_runs(id);
            }
            self.profile_query_row(super::profile::CANDIDATES);
            self.pair_scan_body(id);
            self.bind_scan_row(id, None);
            self.row_guard(id, &format!("b{}", repeat.0));
            self.profile_query_row(super::profile::YIELDED);
            self.goto(&format!("b{}", row.0));
            self.label(&format!("q{id}_advance"));
            let table = self.var(&format!("q{id}_table"));
            self.inc(table);
            self.archetype_scan_setup(id, end.0);
            return;
        }
        let scan = &module.scans[id];
        match scan.tables.as_ref() {
            &[table] => {
                let count = self.single_count(id, table);
                if module
                    .host
                    .row_reaction_scans
                    .get(&id)
                    .is_some_and(|work| module.host.sparse_row_reactions.contains_key(work))
                {
                    let selected = self.get(&format!("q{id}_selected"));
                    let some = self.ne(selected, self.null(selected.t));
                    let done = format!("q{id}_done");
                    self.if_else(
                        some,
                        |g| {
                            let next = g.var(&format!("q{id}_selected_next"));
                            let n = g.load(next);
                            let total = g.get(&format!("q{id}_selected_count"));
                            let finished = g.eq(n, total);
                            g.goto_if(finished, &done);
                            let n = g.post_inc(next);
                            let row = g.load(g.index(selected, n));
                            g.set(&format!("q{id}_row"), row);
                        },
                        |g| g.advance_row(id, count, &done),
                    );
                    self.goto(&format!("q{id}_body"));
                    self.label(&done);
                    self.goto(&end_label);
                } else {
                    self.advance_row(id, count, &end_label);
                }
            }
            _ => {
                let count = self.get(&format!("q{id}_count"));
                self.advance_row(id, count, &format!("q{id}_advance"));
            }
        }
        self.label(&format!("q{id}_body"));
        self.profile_query_row(super::profile::CANDIDATES);
        self.pair_scan_body(id);
        self.bind_scan_row(id, None);
        self.row_guard(id, &format!("b{}", repeat.0));
        self.profile_query_row(super::profile::YIELDED);
        self.goto(&format!("b{}", row.0));
        if let &[table] = scan.tables.as_ref()
            && module.world.dynamic
        {
            self.label(&format!("q{id}_setup"));
            let count = self.get(&format!("w{table}_count"));
            self.set(&format!("q{id}_count"), count);
            let none = self.eq(count, self.zero(count.t));
            self.goto_if(none, &end_label);
            self.scan_table(id, table);
            self.goto(&format!("q{id}_body"));
        }
        if scan.tables.len() > 1 {
            self.label(&format!("q{id}_advance"));
            let table = self.var(&format!("q{id}_table"));
            self.inc(table);
            self.label(&format!("q{id}_setup"));
            self.table_switch(id, Some(&end_label));
        }
    }

    /// `switch (q_table)` over the scan's tables, each entering the body.
    fn table_switch(&mut self, id: usize, end: Option<&str>) {
        let tables = &self.module.scans[id].tables;
        let part = self.get(&format!("q{id}_table"));
        let s = self.switch(part);
        for (part, &table) in tables.iter().enumerate() {
            self.case(&s, part as i128);
            self.scan_table(id, table);
            self.goto(&format!("q{id}_body"));
        }
        if let Some(end) = end {
            self.default(&s);
            self.goto(end);
        }
        self.end_switch(s);
    }

    pub(super) fn query_rows(
        &mut self,
        out: crate::native::low::Temp,
        query: crate::ir::QueryId,
        index: Option<crate::native::low::Temp>,
        span: crate::source::Span,
    ) {
        let module = self.module;
        let out = self.output_slot(out);
        let plan = &module.world_use.query_rows[&query.index()];
        let world = &module.world;
        if self.has_row_access_feedback() && !plan.fixed {
            let id = module.scans.len() + 2 * query.index() + usize::from(index.is_some());
            self.record_query_membership(id);
        }
        if module.dense_queries.contains_key(&query.index()) {
            let entities = self.dense_entities(query.index());
            if let Some(index) = index {
                let row = self.tv(index);
                if module.buffers.valid.get(&index.0) != Some(&query.index()) {
                    let count = self.dense_count(query.index());
                    self.fail_if(
                        self.ge(row, count),
                        "N105",
                        "query index out of bounds",
                        span,
                    );
                }
                let handle = self.load(self.elem(self.member(entities, "base"), row));
                self.assign(out, handle);
            } else {
                self.assign(out, self.dense_count(query.index()));
            }
            return;
        }
        if let Some(index) = index {
            let index = self.tp(index);
            let found = self.new_block();
            if let Some(query) = plan.query_match {
                self.assign(out, self.u64(0));
                let count = self.get(&format!("recs_matches_{query}_count"));
                self.range("table", SIZE, self.size(0), count, |g| {
                    let t = g.get("table");
                    let matches = g.var(&format!("recs_matches_{query}"));
                    let storage = g.load(g.member(g.elem(matches, t), "table"));
                    let rows = g.load(g.arrow(storage, "count"));
                    let i = g.load(index);
                    let inside = g.lt(i, rows);
                    g.if_(inside, |g| {
                        let entities = g.load(g.arrow(storage, "entities"));
                        let entity = g.load(g.index(entities, i));
                        g.assign(out, entity);
                        g.brk();
                    });
                    let i = g.load(index);
                    let left = g.sub(i, rows);
                    g.assign(index, left);
                });
                let entity = self.load(out);
                let missing = self.eq(entity, self.zero(entity.t));
                self.fail_if(missing, "N105", "query index out of bounds", span);
            } else {
                for &table in &plan.tables {
                    let (count, entity): (V, Box<dyn Fn(&mut Self, V) -> V>) = if !plan.fixed {
                        let count = self.get(&format!("w{table}_count"));
                        let entity = move |g: &mut Self, i: V| {
                            let entities = g.var(&format!("w{table}_entities"));
                            g.load(g.elem(entities, i))
                        };
                        (count, Box::new(entity))
                    } else {
                        let count = world.tables[table].entities.len();
                        if count == 0 {
                            continue;
                        }
                        let count = self.u64(count as u64);
                        if world.computed(table) {
                            let segments = world.segments(table).unwrap();
                            let entity = move |g: &mut Self, i: V| {
                                g.segment_handle(segments, &format!("ranks_w{table}"), i)
                            };
                            (count, Box::new(entity))
                        } else {
                            let entity = move |g: &mut Self, i: V| {
                                let entities = g.var(&format!("w{table}_entities"));
                                g.load(g.elem(entities, i))
                            };
                            (count, Box::new(entity))
                        }
                    };
                    let i = self.load(index);
                    let inside = self.lt(i, count);
                    self.if_(inside, |g| {
                        let entity = entity(g, i);
                        g.assign(out, entity);
                        g.goto_block(found);
                    });
                    let left = self.sub(i, count);
                    self.assign(index, left);
                }
                let yes = self.bool(true);
                self.fail_if(yes, "N105", "query index out of bounds", span);
            }
            self.br(found);
            self.at(found);
        } else if plan.fixed {
            let count: usize = plan
                .tables
                .iter()
                .map(|&table| world.tables[table].entities.len())
                .sum();
            self.assign(out, self.u32(count as u64));
        } else {
            self.assign(out, self.u32(0));
            if let Some(query) = plan.query_match {
                let count = self.get(&format!("recs_matches_{query}_count"));
                self.range("table", SIZE, self.size(0), count, |g| {
                    let t = g.get("table");
                    let matches = g.var(&format!("recs_matches_{query}"));
                    let storage = g.load(g.member(g.elem(matches, t), "table"));
                    let rows = g.load(g.arrow(storage, "count"));
                    let total = g.load(out);
                    let sum = g.add(total, rows);
                    g.assign(out, sum);
                });
            } else {
                for &table in &plan.tables {
                    let rows = self.get(&format!("w{table}_count"));
                    let total = self.load(out);
                    let sum = self.add(total, rows);
                    self.assign(out, sum);
                }
            }
        }
    }

    fn count_scan(&mut self, id: usize, end: BlockId) {
        let module = self.module;
        let scan = &module.scans[id];
        let plan = &module.world_use.scans[id];
        let count = plan.cardinality.as_ref().unwrap();
        let accumulator = self.lp(count.accumulator.index());
        let rows = if !module.world.dynamic {
            let rows: usize = scan
                .tables
                .iter()
                .map(|&table| module.world.tables[table].entities.len())
                .sum();
            self.u64(rows as u64)
        } else if module.commands.creates_tables()
            || (module.commands.migrates() && scan.tables.len() > 4)
        {
            let query = plan.query_match;
            let rows = self.let_("rows", self.u64(0));
            let count = self.get(&format!("recs_matches_{query}_count"));
            self.range("table", SIZE, self.size(0), count, |g| {
                let t = g.get("table");
                let matches = g.var(&format!("recs_matches_{query}"));
                let storage = g.load(g.member(g.elem(matches, t), "table"));
                let n = g.load(g.arrow(storage, "count"));
                let total = g.load(rows);
                let sum = g.add(total, n);
                g.assign(rows, sum);
            });
            self.load(rows)
        } else {
            let mut rows = self.u64(0);
            for &table in scan.tables.iter() {
                let n = if module.commands.migrates() {
                    let storage = self.var(&format!("recs_table_{table}"));
                    self.load(self.member(storage, "count"))
                } else {
                    self.get(&format!("w{table}_count"))
                };
                let n = self.cast(n, U64);
                rows = self.add(rows, n);
            }
            rows
        };
        self.profile_count_scan(rows);
        let current = self.load(accumulator);
        let Kind::Int(bits, signed) = *self.kind(current.t) else {
            unreachable!()
        };
        let max = u64::MAX >> (64 - bits + u8::from(signed));
        // Sign extension followed by modular subtraction also handles negative starts.
        let wide = self.cast(current, U64);
        let room = self.sub(self.u64(max), wide);
        self.fail_if(
            self.gt(rows, room),
            "N101",
            "integer overflow",
            count.overflow,
        );
        let total = self.add(wide, rows);
        let sum = self.cast(total, current.t);
        self.store(accumulator, sum);
        self.goto(&format!("b{}", end.0));
    }

    fn changed_scan_next(&mut self, id: usize, row: BlockId, end: BlockId, repeat: BlockId) {
        let module = self.module;
        let scan = &module.scans[id];
        self.label(&format!("q{id}_changed_next"));
        let count = match scan.tables.as_ref() {
            [table] if !module.world.dynamic => {
                self.u32(module.world.tables[*table].entities.len() as u64)
            }
            _ => self.get(&format!("q{id}_count")),
        };
        let end_label = format!("b{}", end.0);
        self.advance_change_row(id, count);
        self.label(&format!("q{id}_body"));
        self.profile_query_row(super::profile::CANDIDATES);
        self.filter_change_row(id);
        self.pair_scan_body(id);
        self.bind_scan_row(id, None);
        self.row_guard(id, &format!("b{}", repeat.0));
        self.profile_query_row(super::profile::YIELDED);
        self.goto(&format!("b{}", row.0));
        self.label(&format!("q{id}_advance"));
        if module.commands.migrates() {
            let table = self.var(&format!("q{id}_table"));
            self.inc(table);
            self.archetype_scan_setup(id, end.0);
            self.label(&format!("q{id}_done"));
            self.goto(&end_label);
            return;
        }
        if scan.tables.len() > 1 {
            let table = self.var(&format!("q{id}_table"));
            self.inc(table);
            self.label(&format!("q{id}_setup"));
            self.table_switch(id, None);
        }
        self.label(&format!("q{id}_done"));
        self.goto(&end_label);
        if let [table] = scan.tables.as_ref()
            && module.world.dynamic
        {
            self.label(&format!("q{id}_setup"));
            let count = self.get(&format!("w{table}_count"));
            self.set(&format!("q{id}_count"), count);
            let none = self.eq(count, self.zero(count.t));
            self.goto_if(none, &format!("q{id}_done"));
            self.scan_table(id, *table);
            self.goto(&format!("q{id}_body"));
        }
    }

    /// Whether a scan clones its tables, unless the scan skips unchanged mesh
    /// runs or static poses: those skips save far more than the clone.
    pub(super) fn cloned_scan(&self, id: usize) -> bool {
        self.module.world_use.scans[id].small.is_some()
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
        let module = self.module;
        let scan = &module.scans[id];
        for (part, &table) in scan.tables.iter().enumerate() {
            let clone = ScanClone::new(id, table, part, plan);
            if part != 0 {
                self.label(&format!("q{id}_{part}_start"));
            }
            self.set(&format!("q{id}_row"), self.u32(0));
            self.goto(&format!("q{id}_{part}_body"));
            let next = clone.label(plan.next);
            self.label(&next);
            let after = if part + 1 == scan.tables.len() {
                format!("b{}", end.0)
            } else {
                format!("q{id}_{}_start", part + 1)
            };
            let count = self.u32(module.world.tables[table].entities.len() as u64);
            self.advance_row(id, count, &after);
            self.label(&format!("q{id}_{part}_body"));
            self.profile_query_row(super::profile::CANDIDATES);
            self.bind_scan_row(id, Some(table));
            self.row_guard(id, &next);
            self.profile_query_row(super::profile::YIELDED);
            self.goto(&clone.label(row));
            for &block in &plan.blocks {
                self.label(&clone.label(block));
                self.emit_block(block, result, None, Some(clone));
            }
        }
    }

    pub(super) fn row_guard(&mut self, scan: usize, repeat: &str) {
        self.bind_scan_projections(scan, repeat);
        self.row_reaction_guard(scan, repeat);
        let module = self.module;
        let Some(&owner) = module.host.row_guards.get(&scan) else {
            return;
        };
        if module.host.activation_handles_condition(owner) {
            return;
        }
        let guard = module.functions[owner]
            .as_ref()
            .unwrap()
            .expression
            .as_ref()
            .unwrap();
        self.steps(guard.code.clone());
        let pass = self.tv(guard.result);
        self.goto_if(self.not(pass), repeat);
        self.acknowledge_row_reaction(scan);
    }

    /// The computed handle of the current scan row.
    pub(super) fn scan_handle(&mut self, id: usize, table: Option<usize>) -> V {
        let shape = self.module.world_use.scans[id]
            .identity
            .as_ref()
            .expect("computed scan identity");
        let base = match table {
            None => self.get(&format!("q{id}_entities")),
            Some(table) => self.u64(self.module.world.handle_base(table)),
        };
        let ranks = self.rank_table(&shape.ranks, &format!("q{id}_ranks"));
        let row = self.get(&format!("q{id}_row"));
        self.shaped_handle(shape, ranks, base, row)
    }

    pub(super) fn bind_scan_row(&mut self, id: usize, table: Option<usize>) {
        let module = self.module;
        let scan = &module.scans[id];
        let world = &module.world;
        let plan = &module.world_use.scans[id];
        match plan.source {
            Handles::Unused => {}
            Handles::Computed(local) => {
                let handle = self.scan_handle(id, table);
                self.assign(self.lp(local.index()), handle);
            }
            Handles::Indirect(local) => {
                let row = self.get(&format!("q{id}_row"));
                let entity = match table {
                    None => {
                        let base = self.get(&format!("q{id}_entities"));
                        self.load(self.index(base, row))
                    }
                    Some(table) => {
                        let base = self.var(&format!("w{table}_entities"));
                        self.load(self.elem(base, row))
                    }
                };
                self.assign(self.lp(local.index()), entity);
            }
        }
        for &(local, binding) in &scan.bindings {
            if !module.world_use.locals[local.index()]
                || module.world_use.field_scan(local).is_some()
            {
                continue;
            }
            if self.bind_pair_row(id, local, binding) {
                continue;
            }
            if let Binding::Column(component) = binding
                && !module.projections.contains_key(&component.index())
            {
                let col = plan.column(component);
                let target = self.lp(local.index());
                let row = self.get(&format!("q{id}_row"));
                let nullable = if let Some(table) = table {
                    if world.tables[table].column(component).is_some() {
                        let column = self.var(&column(table, component));
                        let place = self.elem(column, row);
                        let pointer = self.addr(place);
                        self.assign(target, pointer);
                        false
                    } else {
                        self.store(target, self.null(target.t));
                        true
                    }
                } else {
                    match col.availability {
                        Availability::Never => self.store(target, self.null(target.t)),
                        Availability::Always => {
                            let base = self.get(&scan_column(id, component));
                            let place = self.index(base, row);
                            let pointer = self.addr(place);
                            self.assign(target, pointer);
                        }
                        Availability::Mixed => {
                            let base = self.get(&scan_column(id, component));
                            let some = self.ne(base, self.null(base.t));
                            let value = self.ternary(
                                some,
                                |g| g.addr(g.index(base, row)),
                                |g| g.null(base.t),
                            );
                            self.assign(target, value);
                        }
                    }
                    col.availability != Availability::Always
                };
                if self.feedback_scans.binary_search(&id).is_ok() {
                    let sources = self.var(&format!("q{id}_virtual_sources"));
                    let source = self.load(self.elem(sources, row));
                    let zero = self.u64(0);
                    let value = self.load(target);
                    self.capture_value_binding(true, source, component.index(), zero, value);
                }
                self.binding_loan_checks(Site::Flow(scan.next), local, nullable);
            }
        }
    }
}
