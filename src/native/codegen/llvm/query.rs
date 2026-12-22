//! Table scans: locals, setup, row advance and row bindings.
use super::super::bindings::scan_column;
use super::Gen;
use super::cg::*;
use crate::ir::Site;
use crate::native::low::BlockId;
use crate::native::world::{Availability, Binding, Handles};

impl Gen<'_> {
    pub(super) fn scan_locals(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];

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

        self.change_scan_locals(id);
        if module.host.scans[id].writes_versions() {
            let column = self.named("recs_changed_column");
            let pointer = self.ptr(column);
            for ty in &module.host.scans[id].version_columns {
                self.local(&format!("q{id}_write_version_{ty}"), pointer);
            }
        }
        let plan = &module.world_use.scans[id];
        if plan.virtual_sources {
            let pointer = self.ptr(U64);
            self.local(&format!("q{id}_virtual_sources"), pointer);
        }

        self.local(&format!("q{id}_table"), SIZE);
        self.local(&format!("q{id}_count"), U32);
        match plan.source {
            Handles::Unused => {}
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

        self.begin_change_scan(
            id,
            scan.tables.is_empty() && !module.commands.creates_tables(),
        );
        if scan.pair_driver && (!scan.tables.is_empty() || module.commands.creates_tables()) {
            self.goto(&format!("q{id}_setup"));
            return;
        }

        if scan.tables.is_empty() && !module.commands.creates_tables() {
            self.goto(&next);
            return;
        }
        self.set(&format!("q{id}_table"), self.u64(0));
        self.goto(&format!("q{id}_setup"));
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

        if module.scans[id].pair_driver {
            self.pair_driver_next(id, row, end, repeat);
            return;
        }
        self.pair_scan_advance(id);
        if module.host.scans[id].tracked() {
            self.changed_scan_next(id, row, end, repeat);
            return;
        }
        let end_label = format!("b{}", end.0);
        if module.host.scans[id].changed_pairs || module.host.scans[id].changed_projections {
            self.goto(&format!("q{id}_next_row"));
            self.label(&format!("q{id}_done"));
            self.goto(&end_label);
            self.label(&format!("q{id}_next_row"));
        }
        let count = self.get(&format!("q{id}_count"));
        self.advance_row(id, count, &format!("q{id}_advance"));
        self.label(&format!("q{id}_body"));
        if self.mesh_runs.contains_key(&id) {
            self.skip_mesh_runs(id);
        }
        self.profile_query_row(super::profile::CANDIDATES);
        self.pair_scan_body(id);
        self.bind_scan_row(id);
        self.row_guard(id, &format!("b{}", repeat.0));
        self.profile_query_row(super::profile::YIELDED);
        self.goto(&format!("b{}", row.0));
        self.label(&format!("q{id}_advance"));
        let table = self.var(&format!("q{id}_table"));
        self.inc(table);
        self.archetype_scan_setup(id, end.0);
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
        let matched = module.world_use.query_rows[&query.index()];
        if self.has_row_access_feedback() {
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
            self.assign(out, self.u64(0));
            let count = self.get(&format!("recs_matches_{matched}_count"));
            self.range("table", SIZE, self.size(0), count, |g| {
                let t = g.get("table");
                let matches = g.var(&format!("recs_matches_{matched}"));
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
            self.assign(out, self.u32(0));
            let count = self.get(&format!("recs_matches_{matched}_count"));
            self.range("table", SIZE, self.size(0), count, |g| {
                let t = g.get("table");
                let matches = g.var(&format!("recs_matches_{matched}"));
                let storage = g.load(g.member(g.elem(matches, t), "table"));
                let rows = g.load(g.arrow(storage, "count"));
                let total = g.load(out);
                let sum = g.add(total, rows);
                g.assign(out, sum);
            });
        }
    }

    fn changed_scan_next(&mut self, id: usize, row: BlockId, end: BlockId, repeat: BlockId) {
        self.label(&format!("q{id}_changed_next"));
        let count = self.get(&format!("q{id}_count"));
        let end_label = format!("b{}", end.0);
        self.advance_change_row(id, count);
        self.label(&format!("q{id}_body"));
        self.profile_query_row(super::profile::CANDIDATES);
        self.filter_change_row(id);
        self.pair_scan_body(id);
        self.bind_scan_row(id);
        self.row_guard(id, &format!("b{}", repeat.0));
        self.profile_query_row(super::profile::YIELDED);
        self.goto(&format!("b{}", row.0));
        self.label(&format!("q{id}_advance"));
        let table = self.var(&format!("q{id}_table"));
        self.inc(table);
        self.archetype_scan_setup(id, end.0);
        self.label(&format!("q{id}_done"));
        self.goto(&end_label);
    }

    pub(super) fn row_guard(&mut self, scan: usize, repeat: &str) {
        self.bind_scan_projections(scan, repeat);
        self.row_reaction_guard(scan, repeat);
        let module = self.module;
        let Some(owner) = module.host.scans[scan].guard else {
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

    pub(super) fn bind_scan_row(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];
        let plan = &module.world_use.scans[id];
        match plan.source {
            Handles::Unused => {}
            Handles::Indirect(local) => {
                let row = self.get(&format!("q{id}_row"));
                let base = self.get(&format!("q{id}_entities"));
                let entity = self.load(self.index(base, row));
                self.assign(self.lp(local.index()), entity);
            }
        }
        for &(local, binding) in &scan.bindings {
            if !module.world_use.locals[local.index()] {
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
                        let value =
                            self.ternary(some, |g| g.addr(g.index(base, row)), |g| g.null(base.t));
                        self.assign(target, value);
                    }
                }
                let nullable = col.availability != Availability::Always;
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
