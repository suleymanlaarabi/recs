//! Expand pair terms within a source row. Table setup still binds component
//! columns once. The innermost wildcard advances first.
use super::c::C;
use crate::ir::{LocalId, Site};
use crate::native::{
    low::BlockId,
    world::{Binding, Handles},
};
use crate::syntax::ast::Filter;
use std::fmt::Write;

impl C<'_, '_> {
    pub(super) fn pair_driver_locals(&mut self, id: usize) {
        let term = self.module.scans[id].pairs[0];
        if self.module.relations[&term.relation.index()].direct {
            self.line(format_args!("uint32_t q{id}_slot;"));
        }
        self.line(format_args!("uint32_t q{id}_p{};", term.index));
    }

    pub(super) fn pair_driver_next(
        &mut self,
        id: usize,
        row: BlockId,
        end: BlockId,
        repeat: BlockId,
    ) {
        let scan = &self.module.scans[id];
        let term = scan.pairs[0];
        let relation = term.relation.index();
        let pair = format!("q{id}_p{}", term.index);
        if self.module.relations[&relation].direct {
            // Initial rows were collected in source slot order. Preserve that
            // order while skipping absent links in the dense column.
            let count = self.module.world.entities.len();
            let base = crate::native::world::STATIC_HANDLE_BASE;
            let target = self.target_at(relation, &format!("q{id}_slot"));
            self.line(format_args!("++q{id}_slot;"));
            self.line(format_args!("goto q{id}_body;"));
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!("q{id}_slot = 0;"));
            writeln!(self.out, "q{id}_body:;").unwrap();
            self.line(format_args!("if (q{id}_slot == {count}) goto b{};", end.0));
            self.line(format_args!("{pair} = {target};"));
            self.line(format_args!("if (!{pair}) goto b{};", repeat.0));
            for &(local, binding) in &scan.bindings {
                if self.module.world_use.locals[local.index()] {
                    if binding == Binding::Source {
                        self.line(format_args!(
                            "l{} = UINT64_C({base}) | q{id}_slot;",
                            local.index()
                        ));
                    } else {
                        self.bind_pair_row(id, local, binding);
                    }
                }
            }
            self.row_guard(id, &format!("b{}", repeat.0));
            self.line(format_args!("goto b{};", row.0));
            return;
        }
        if term.filter == Filter::Changed {
            writeln!(self.out, "q{id}_pair_next:;").unwrap();
            self.changed_pair_driver(id, &pair, term, end.0);
        } else if let Some(target) = term.target {
            let target = self.module.world.location(target).handle();
            self.line(format_args!("{pair} = recs_pair_next(&r{relation}, 1, UINT64_C({target}), r{relation}.rows[{pair} - 1].link[1].next);"));
            self.line(format_args!("goto q{id}_body;"));
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!(
                "{pair} = recs_pair_first(&r{relation}, 1, UINT64_C({target}));"
            ));
            writeln!(self.out, "q{id}_body:;").unwrap();
            self.line(format_args!("if (!{pair}) goto b{};", end.0));
        } else {
            self.line(format_args!("++{pair};"));
            self.line(format_args!("goto q{id}_body;"));
            writeln!(self.out, "q{id}_setup:;").unwrap();
            self.line(format_args!("{pair} = 1;"));
            writeln!(self.out, "q{id}_body:;").unwrap();
            self.line(format_args!(
                "if ({pair} > r{relation}.count) goto b{};",
                end.0
            ));
        }
        for &(local, binding) in &scan.bindings {
            if !self.module.world_use.locals[local.index()] {
                continue;
            }
            if binding == Binding::Source {
                self.line(format_args!(
                    "l{} = r{relation}.rows[{pair} - 1].endpoint[0];",
                    local.index()
                ));
            } else {
                self.bind_pair_row(id, local, binding);
            }
        }
        self.row_guard(id, &format!("b{}", repeat.0));
        self.line(format_args!("goto b{};", row.0));
    }

    fn changed_pair_driver(
        &mut self,
        id: usize,
        pair: &str,
        term: crate::native::world::PairTerm,
        end: usize,
    ) {
        let relation = term.relation.index();
        let column = format!("r{relation}_versions");
        let target = term
            .target
            .map(|target| self.module.world.location(target).handle());
        self.line(format_args!("if (q{id}_sparse) {{"));
        self.indent += 1;
        if self.migrating_changes() {
            self.line(format_args!(
                "q{id}_heap = recs_next_heap_change(&{column}, q{id}_heap, q{id}_last);"
            ));
            self.line(format_args!(
                "if (q{id}_heap == UINT32_MAX) goto q{id}_done;"
            ));
            self.line(format_args!("{pair} = {column}.heap[q{id}_heap] + 1;"));
        } else {
            self.line(format_args!("{pair} = {column}.rows[{pair} - 1].older;"));
            self.line(format_args!(
                "if (!{pair} || {column}.rows[{pair} - 1].version <= q{id}_last) goto q{id}_done;"
            ));
        }
        self.indent -= 1;
        self.line(format_args!("}} else {{"));
        self.indent += 1;
        if let Some(target) = target {
            self.line(format_args!("{pair} = recs_pair_next(&r{relation}, 1, UINT64_C({target}), r{relation}.rows[{pair} - 1].link[1].next);"));
        } else {
            self.line(format_args!("++{pair};"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("goto q{id}_body;"));
        writeln!(self.out, "q{id}_done:;").unwrap();
        self.line(format_args!("goto b{end};"));
        writeln!(self.out, "q{id}_setup:;").unwrap();
        self.line(format_args!(
            "if (q{id}_seen && !recs_changed_since(&{column}, q{id}_last)) goto q{id}_done;"
        ));
        self.line(format_args!(
            "q{id}_sparse = q{id}_seen && recs_sparse_window(&{column}, r{relation}.count);"
        ));
        self.line(format_args!("if (q{id}_sparse) {{"));
        self.indent += 1;
        if self.migrating_changes() {
            self.line(format_args!(
                "q{id}_heap = 0; {pair} = {column}.heap[0] + 1;"
            ));
        } else {
            self.line(format_args!("{pair} = {column}.newest;"));
        }
        self.indent -= 1;
        self.line(format_args!("}} else {{"));
        self.indent += 1;
        if let Some(target) = target {
            self.line(format_args!(
                "{pair} = recs_pair_first(&r{relation}, 1, UINT64_C({target}));"
            ));
        } else {
            self.line(format_args!("{pair} = 1;"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        writeln!(self.out, "q{id}_body:;").unwrap();
        if let Some(target) = target {
            self.line(format_args!("if (!{pair}) goto q{id}_done;"));
            self.line(format_args!("if (q{id}_sparse && r{relation}.rows[{pair} - 1].endpoint[1] != UINT64_C({target})) goto q{id}_pair_next;"));
        } else {
            self.line(format_args!(
                "if ({pair} > r{relation}.count) goto q{id}_done;"
            ));
        }
        self.line(format_args!("if (q{id}_seen && !q{id}_sparse && recs_row_version(&{column}, {pair} - 1) <= q{id}_last) goto q{id}_pair_next;"));
    }

    pub(super) fn pair_scan_locals(&mut self, id: usize) {
        let scan = &self.module.scans[id];
        if scan.pairs.is_empty() {
            return;
        }
        let plan = &self.module.world_use.scans[id];
        if plan.source == Handles::Unused {
            if plan.pair_sources_indirect {
                self.line(format_args!("const uint64_t *q{id}_entities;"));
            } else {
                self.line(format_args!("uint64_t q{id}_entities;"));
            }
        }
        self.line(format_args!("uint64_t q{id}_source;"));
        for term in &scan.pairs {
            if term.filter != Filter::Excluded {
                self.line(format_args!("uint32_t q{id}_p{};", term.index));
            }
            if self.module.relations[&term.relation.index()].column {
                self.line(format_args!("const uint32_t *q{id}_k{};", term.index));
            }
        }
    }

    /// Bind the target column of each column relation for the current table.
    /// A table without sources has no column. A required term then skips the
    /// whole table when the scan advances tables at run time.
    pub(super) fn bind_pair_columns(&mut self, id: usize, table: Option<usize>) {
        let scan = &self.module.scans[id];
        for term in &scan.pairs {
            let relation = term.relation.index();
            if !self.module.relations[&relation].column {
                continue;
            }
            let index = term.index;
            match table {
                Some(table) => {
                    let has = self.module.relations[&relation]
                        .initial
                        .iter()
                        .any(|&(source, _)| self.module.world.location(source).table == table);
                    let column = if has {
                        format!("r{relation}_t{table}")
                    } else {
                        "NULL".into()
                    };
                    self.line(format_args!("q{id}_k{index} = {column};"));
                }
                None => {
                    let count = self.module.world.tables.len();
                    self.line(format_args!("q{id}_k{index} = q{id}_storage->id < {count} ? r{relation}_columns[q{id}_storage->id] : NULL;"));
                    if term.filter == Filter::Required {
                        self.line(format_args!("if (!q{id}_k{index}) goto q{id}_advance;"));
                    }
                }
            }
        }
    }

    /// The pair row of a column relation: the target slot plus one, or zero.
    fn column_pair(&self, id: usize, term: &crate::native::world::PairTerm) -> String {
        let index = term.index;
        if self.module.commands.migrates() && term.filter == Filter::Required {
            format!("q{id}_k{index}[q{id}_row]")
        } else {
            format!("(q{id}_k{index} ? q{id}_k{index}[q{id}_row] : 0)")
        }
    }

    pub(super) fn bind_pair_sources(&mut self, id: usize, table: Option<usize>) {
        let scan = &self.module.scans[id];
        let plan = &self.module.world_use.scans[id];
        if scan.pairs.is_empty() || plan.source != Handles::Unused {
            return;
        }
        match table {
            None => self.line(format_args!("q{id}_entities = q{id}_storage->entities;")),
            Some(table) if plan.pair_sources_indirect => {
                self.line(format_args!("q{id}_entities = w{table}_entities;"))
            }
            Some(table) => {
                let first = self.module.world.handle_base(table);
                self.line(format_args!("q{id}_entities = UINT64_C({first});"));
            }
        }
    }

    pub(super) fn pair_scan_advance(&mut self, id: usize) {
        let scan = &self.module.scans[id];
        if scan.pairs.is_empty() {
            return;
        }
        let mut previous = format!("q{id}_source_next");
        let mut wildcards = scan.pairs.iter().filter(|term| wildcard(term));
        if let Some(last) = wildcards.next_back() {
            self.line(format_args!("goto q{id}_step{};", last.index));
            for term in scan.pairs.iter().filter(|term| wildcard(term)) {
                let index = term.index;
                let relation = term.relation.index();
                writeln!(self.out, "q{id}_step{index}:;").unwrap();
                if term.filter == Filter::Optional {
                    self.line(format_args!("if (!q{id}_p{index}) goto {previous};"));
                }
                if !self.module.relations[&relation].exclusive {
                    self.line(format_args!("q{id}_p{index} = recs_pair_next(&r{relation}, 0, q{id}_source, r{relation}.rows[q{id}_p{index} - 1].link[0].next);"));
                    self.line(format_args!(
                        "if (q{id}_p{index}) goto q{id}_resume{index};"
                    ));
                }
                self.line(format_args!("goto {previous};"));
                previous = format!("q{id}_step{index}");
            }
        }
        writeln!(self.out, "q{id}_source_next:;").unwrap();
    }

    pub(super) fn pair_scan_body(&mut self, id: usize) {
        let scan = &self.module.scans[id];
        if scan.pairs.is_empty() {
            return;
        }
        let plan = &self.module.world_use.scans[id];
        let indirect = matches!(plan.source, Handles::Indirect(_))
            || (plan.source == Handles::Unused && plan.pair_sources_indirect);
        if indirect {
            self.line(format_args!("q{id}_source = q{id}_entities[q{id}_row];"));
        } else {
            let handle = self.scan_handle(id, None);
            self.line(format_args!("q{id}_source = {handle};"));
        }
        for term in scan.pairs.iter().filter(|term| !wildcard(term)) {
            let index = term.index;
            let relation = term.relation.index();
            let find = if self.module.relations[&relation].direct {
                self.fixed_target(relation, id)
            } else if self.module.relations[&relation].column {
                self.column_pair(id, term)
            } else {
                match term.target {
                    Some(target) => format!(
                        "recs_pair_find(&r{relation}, q{id}_source, UINT64_C({}), {})",
                        self.module.world.location(target).handle(),
                        self.module.relations[&relation].exclusive
                    ),
                    None => format!("recs_pair_first(&r{relation}, 0, q{id}_source)"),
                }
            };
            match term.filter {
                Filter::Excluded => self.line(format_args!("if ({find}) goto q{id}_source_next;")),
                Filter::Required | Filter::Optional | Filter::Changed => {
                    self.line(format_args!("q{id}_p{index} = {find};"));
                    if term.filter != Filter::Optional {
                        self.line(format_args!("if (!q{id}_p{index}) goto q{id}_source_next;"));
                    }
                    if term.filter == Filter::Changed {
                        self.filter_pair_change(id, *term, &format!("q{id}_source_next"));
                    }
                }
            }
        }
        for term in scan.pairs.iter().filter(|term| wildcard(term)) {
            let index = term.index;
            let relation = term.relation.index();
            let find = if self.module.relations[&relation].direct {
                self.fixed_target(relation, id)
            } else if self.module.relations[&relation].column {
                self.column_pair(id, term)
            } else {
                format!("recs_pair_first(&r{relation}, 0, q{id}_source)")
            };
            self.line(format_args!("q{id}_p{index} = {find};"));
            // Another term has no choices for this source. Advancing the
            // prefix cannot change that, so skip the entire source.
            if term.filter != Filter::Optional {
                self.line(format_args!("if (!q{id}_p{index}) goto q{id}_source_next;"));
            }
            if !self.module.relations[&relation].exclusive {
                writeln!(self.out, "q{id}_resume{index}:;").unwrap();
            }
            if term.filter == Filter::Changed {
                self.filter_pair_change(id, *term, &format!("q{id}_step{index}"));
            }
        }
    }

    fn fixed_target(&self, relation: usize, scan: usize) -> String {
        self.target_at(relation, &format!("(uint32_t)q{scan}_source"))
    }

    fn target_at(&self, relation: usize, slot: &str) -> String {
        if self.fixed_parent == Some(relation) {
            format!("eng_fixed_nodes[{slot}].parent")
        } else {
            format!("r{relation}_targets[{slot}]")
        }
    }

    fn filter_pair_change(&mut self, id: usize, term: crate::native::world::PairTerm, skip: &str) {
        let index = term.index;
        let relation = term.relation.index();
        self.line(format_args!("if (q{id}_seen && recs_row_version(&r{relation}_versions, q{id}_p{index} - 1) <= q{id}_last) goto {skip};"));
    }

    pub(super) fn bind_pair_row(&mut self, id: usize, local: LocalId, binding: Binding) -> bool {
        let scan = &self.module.scans[id];
        let index = match binding {
            Binding::PairData { term, .. } | Binding::PairTarget(term) => term,
            _ => return false,
        };
        let term = scan.pairs.iter().find(|term| term.index == index).unwrap();
        let relation = term.relation.index();
        let name = format!("q{id}_p{index}");
        let local_id = local.index();
        let optional = term.filter == Filter::Optional;
        let (value, empty) = match binding {
            Binding::PairData { .. } => (format!("r{relation}_values + {name} - 1"), "NULL"),
            Binding::PairTarget(_) if !self.module.relations[&relation].graph() => {
                let base = crate::native::world::STATIC_HANDLE_BASE;
                (format!("UINT64_C({base}) | ({name} - 1u)"), "0")
            }
            Binding::PairTarget(_) => (format!("r{relation}.rows[{name} - 1].endpoint[1]"), "0"),
            _ => unreachable!(),
        };
        if optional {
            self.line(format_args!("l{local_id} = {name} ? {value} : {empty};"));
        } else {
            self.line(format_args!("l{local_id} = {value};"));
        }
        if matches!(binding, Binding::PairData { .. }) {
            if self.feedback_scans.binary_search(&id).is_ok() {
                self.capture_value_binding(
                    true,
                    &format!("r{relation}.rows[{name} - 1].endpoint[0]"),
                    relation,
                    &format!("r{relation}.rows[{name} - 1].endpoint[1]"),
                    &format!("l{local_id}"),
                );
            }
            self.binding_loan_checks(Site::Flow(scan.next), local, optional);
        }
        true
    }
}

fn wildcard(term: &crate::native::world::PairTerm) -> bool {
    term.target.is_none() && term.filter != Filter::Excluded
}
