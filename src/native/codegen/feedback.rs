//! Check concrete feedback dependencies before committing an effect.
use super::c::C;
use crate::native::low::Address;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use crate::syntax::ast::Filter;

impl C<'_, '_> {
    pub(super) fn feedback_storage(&mut self) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        self.line(format_args!("static uint32_t recs_reacting;"));
        if self.has_row_feedback() {
            self.line(format_args!(
                "static const recs_read_log *recs_feedback_row;"
            ));
        }
        self.line(format_args!(
            "static bool recs_feedback_write(const recs_read_log *, const void *, size_t, bool);"
        ));
        if self.module.world.dynamic {
            self.line(format_args!("static bool recs_feedback_replaced_value(const recs_read_log *, uint64_t, uint32_t, uint64_t, const void *, size_t);"));
            self.line(format_args!("static recs_read_log recs_write_bindings;"));
        }
        if self.has_composition_feedback() {
            self.out
                .push_str(include_str!("../runtime/membership_change.c"));
            self.line(format_args!(
                "static bool recs_feedback_composition(const recs_read_log *, const recs_membership_change *);"
            ));
        }
        self.line(format_args!("static bool recs_feedback_membership(const recs_read_log *, uint64_t, uint32_t, uint64_t);"));
    }

    pub(super) fn has_row_feedback(&self) -> bool {
        self.module
            .host
            .feedback
            .iter()
            .any(|work| self.module.host.row_reactions.contains_key(work))
    }

    pub(super) fn has_row_access_feedback(&self) -> bool {
        self.module.world.dynamic
            && !self.module.host.feedback.is_empty()
            && self
                .module
                .world_use
                .query_rows
                .values()
                .any(|plan| !plan.fixed)
    }

    pub(super) fn has_composition_feedback(&self) -> bool {
        !self.feedback_scans.is_empty() || self.has_row_access_feedback()
    }

    pub(super) fn feedback_helpers(&mut self) {
        let plan = &self.module.host;
        if plan.feedback.is_empty() {
            return;
        }
        if self.module.world.dynamic {
            self.out
                .push_str(include_str!("../runtime/feedback_bindings.c"));
        }
        let overlap = |log: &str| {
            let raw = format!("recs_reads_overlap({log}, address, size)");
            if self.module.world.dynamic {
                format!("(bound ? recs_feedback_store_overlap({log}, address, size) : {raw})")
            } else {
                raw
            }
        };
        self.line(format_args!(
            "static bool recs_feedback_write(const recs_read_log *row, const void *address, size_t size, bool bound) {{"
        ));
        self.indent += 1;
        self.line(format_args!("if (row && {}) return true;", overlap("row")));
        self.line(format_args!("switch (recs_reacting) {{"));
        for &work in &plan.feedback {
            let tests = plan
                .feedback_globals
                .get(&work)
                .into_iter()
                .flatten()
                .map(|path| {
                    let path = self.global_path(path);
                    format!("recs_ranges_overlap(address, size, &{path}, sizeof({path}))")
                })
                .chain(
                    plan.feedback_derives
                        .get(&work)
                        .into_iter()
                        .flatten()
                        .map(|derive| overlap(&format!("&recs_reads_{derive}"))),
                )
                .collect::<Vec<_>>();
            if !tests.is_empty() {
                self.line(format_args!(
                    "case {}: return {};",
                    work + 1,
                    tests.join(" || ")
                ));
            }
        }
        self.line(format_args!("default: return false;"));
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("static bool recs_feedback_membership(const recs_read_log *row, uint64_t entity, uint32_t resource, uint64_t target) {{"));
        self.indent += 1;
        self.line(format_args!(
            "if (row && recs_reads_membership(row, entity, resource, target)) return true;"
        ));
        self.line(format_args!("switch (recs_reacting) {{"));
        for (&work, sources) in &plan.feedback_derives {
            let tests = sources
                .iter()
                .map(|id| {
                    format!("recs_reads_membership(&recs_reads_{id}, entity, resource, target)")
                })
                .collect::<Vec<_>>();
            self.line(format_args!(
                "case {}: return {};",
                work + 1,
                tests.join(" || ")
            ));
        }
        self.line(format_args!("default: return false;"));
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn feedback_bound_value_helper(&mut self) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        self.line(format_args!("static bool recs_feedback_replaced_value(const recs_read_log *row, uint64_t entity, uint32_t resource, uint64_t target, const void *address, size_t size) {{"));
        self.indent += 1;
        self.line(format_args!("if (row && recs_reads_replaced_value(row, entity, resource, target, address, size, 0)) return true;"));
        self.line(format_args!("switch (recs_reacting) {{"));
        for (&work, sources) in &self.module.host.feedback_derives {
            let tests = sources.iter().map(|derive| format!("recs_reads_replaced_value(&recs_reads_{derive}, entity, resource, target, address, size, 0)")).collect::<Vec<_>>();
            self.line(format_args!(
                "case {}: return {};",
                work + 1,
                tests.join(" || ")
            ));
        }
        self.line(format_args!("default: return false;"));
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn has_pair_membership_feedback(&self) -> bool {
        self.feedback_scans
            .iter()
            .any(|&id| !self.module.scans[id].pairs.is_empty())
            || self
                .feedback_projections
                .iter()
                .any(|id| !self.module.projections[id].pairs.is_empty())
    }

    pub(super) fn composition_feedback_helpers(&mut self) {
        if self.has_pair_membership_feedback() {
            self.out
                .push_str(include_str!("../runtime/membership_pairs.c"));
        }
        for &projection in self.feedback_projections {
            self.line(format_args!("static bool recs_membership_projection_{projection}(const recs_membership_change *, bool);"));
        }
        for &projection in self.feedback_projections {
            self.feedback_projection_test(projection);
        }
        self.line(format_args!("static inline bool recs_reads_composition(const recs_read_log *reads, const recs_membership_change *change) {{"));
        self.indent += 1;
        {
            self.line(format_args!(
                "for (size_t i = 0; i < reads->membership_count; ++i) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const recs_read_membership read = reads->memberships[i];"
            ));
            self.line(format_args!(
                "if (read.resource != RECS_QUERY_MEMBERSHIP) continue;"
            ));
            self.line(format_args!("switch (read.target) {{"));
            for &id in self.feedback_scans {
                self.line(format_args!("case {id}: {{"));
                self.indent += 1;
                self.feedback_query_test(id);
                self.line(format_args!("break;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            if self.has_row_access_feedback() {
                for (&query, plan) in &self.module.world_use.query_rows {
                    if plan.fixed
                        || (plan.tables.is_empty() && !self.module.commands.creates_tables())
                    {
                        continue;
                    }
                    for ordinal in [false, true] {
                        let id = self.module.scans.len() + 2 * query + usize::from(ordinal);
                        self.line(format_args!("case {id}: {{"));
                        self.indent += 1;
                        self.feedback_rows_test(plan, ordinal);
                        self.line(format_args!("break;"));
                        self.indent -= 1;
                        self.line(format_args!("}}"));
                    }
                }
            }
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.line(format_args!("return false;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("static bool recs_feedback_composition(const recs_read_log *row, const recs_membership_change *change) {{"));
        self.indent += 1;
        self.line(format_args!(
            "if (row && recs_reads_composition(row, change)) return true;"
        ));
        self.line(format_args!("switch (recs_reacting) {{"));
        for (&work, sources) in &self.module.host.feedback_derives {
            let tests = sources
                .iter()
                .map(|derive| format!("recs_reads_composition(&recs_reads_{derive}, change)"))
                .collect::<Vec<_>>();
            self.line(format_args!(
                "case {}: return {};",
                work + 1,
                tests.join(" || ")
            ));
        }
        self.line(format_args!("default: return false;"));
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn feedback_rows_test(&mut self, plan: &crate::native::world::QueryRows, ordinal: bool) {
        let mut before = vec!["!change->spawn".into()];
        let mut after = vec!["(!change->deleted || change->deleted != change->source)".into()];
        if let Some(query) = plan.query_match {
            for (index, &(component, filter)) in self.module.world_use.query_matches[query]
                .filters
                .iter()
                .enumerate()
            {
                let component = component.index();
                let present = format!("present_{index}");
                let required = filter != Filter::Excluded;
                self.line(format_args!("const bool {present} = recs_key_index(recs_tables[change->table], {component}) != UINT32_MAX;"));
                before.push(format!("({present} == {required})"));
                after.push(format!("((change->component == {component} ? change->add_component : {present}) == {required})"));
            }
        } else {
            let tables = plan
                .tables
                .iter()
                .map(|table| format!("change->table == {table}"))
                .collect::<Vec<_>>();
            self.line(format_args!("if (!({})) break;", tables.join(" || ")));
        }
        self.line(format_args!("const bool before = {};", before.join(" && ")));
        self.line(format_args!("const bool after = {};", after.join(" && ")));
        self.line(format_args!("if (before != after) return true;"));
        if ordinal && plan.query_match.is_some() {
            self.line(format_args!(
                "if (before && change->component != UINT32_MAX) return true;"
            ));
        }
    }

    fn feedback_query_test(&mut self, id: usize) {
        let scan = &self.module.scans[id];
        let mut before = vec!["!change->spawn".into()];
        let mut after = vec!["(!change->deleted || change->deleted != change->source)".into()];
        if self.module.commands.migrates() {
            for (index, &(component, required)) in scan
                .membership_filters
                .as_deref()
                .unwrap()
                .iter()
                .enumerate()
            {
                let component = component.index();
                let present = format!("present_{index}");
                self.line(format_args!("const bool {present} = recs_key_index(recs_tables[change->table], {component}) != UINT32_MAX;"));
                before.push(format!("({present} == {required})"));
                after.push(format!("((change->component == {component} ? change->add_component : {present}) == {required})"));
            }
        } else {
            if scan.tables.is_empty() {
                return;
            }
            let matches = scan
                .tables
                .iter()
                .map(|table| format!("change->table == {table}"))
                .collect::<Vec<_>>();
            self.line(format_args!("if (!({})) break;", matches.join(" || ")));
        }
        for &(projection, filter) in &scan.projections {
            if filter == Filter::Optional {
                continue;
            }
            let projection = projection.index();
            let negation = if filter == Filter::Excluded { "!" } else { "" };
            before.push(format!(
                "{negation}recs_membership_projection_{projection}(change, false)"
            ));
            after.push(format!(
                "{negation}recs_membership_projection_{projection}(change, true)"
            ));
        }
        let mut different = Vec::new();
        for term in &scan.pairs {
            let relation = term.relation.index();
            let fixed = term
                .target
                .map_or(0, |target| self.module.world.location(target).handle());
            let pair = format!("pair_{}", term.index);
            self.line(format_args!("const unsigned {pair} = recs_membership_pair(change, &r{relation}, {relation}, UINT64_C({fixed}));"));
            if term.filter != Filter::Optional {
                let negation = if term.filter == Filter::Excluded {
                    "!"
                } else {
                    ""
                };
                before.push(format!("{negation}({pair} & RECS_MATCH_BEFORE)"));
                after.push(format!("{negation}({pair} & RECS_MATCH_AFTER)"));
            }
            if term.filter != Filter::Excluded {
                different.push(format!("({pair} & RECS_MATCH_DIFFERENT)"));
            }
        }
        self.line(format_args!("const bool before = {};", before.join(" && ")));
        self.line(format_args!("const bool after = {};", after.join(" && ")));
        self.line(format_args!("if (before != after) return true;"));
        if !different.is_empty() {
            self.line(format_args!(
                "if (before && ({})) return true;",
                different.join(" || ")
            ));
        }
    }

    fn feedback_projection_test(&mut self, id: usize) {
        let projection = &self.module.projections[&id];
        self.line(format_args!("static bool recs_membership_projection_{id}(const recs_membership_change *change, bool after) {{"));
        self.indent += 1;
        for &(key, filter) in &projection.components {
            if filter == Filter::Optional {
                continue;
            }
            let present = if self.module.projections.contains_key(&key.index()) {
                format!("recs_membership_projection_{}(change, after)", key.index())
            } else {
                self.feedback_component_present(key)
            };
            let excluded = filter == Filter::Excluded;
            self.line(format_args!("if (({present}) == {excluded}) return false;"));
        }
        for term in &projection.pairs {
            if term.filter == Filter::Optional {
                continue;
            }
            let relation = term.relation.index();
            let target = term
                .target
                .map_or(0, |target| self.module.world.location(target).handle());
            let excluded = term.filter == Filter::Excluded;
            self.line(format_args!("if (!!(recs_membership_pair(change, &r{relation}, {relation}, UINT64_C({target})) & (after ? RECS_MATCH_AFTER : RECS_MATCH_BEFORE)) == {excluded}) return false;"));
        }
        self.line(format_args!("return true;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn feedback_component_present(&self, key: DeclId) -> String {
        if self.module.commands.migrates() {
            let key = key.index();
            return format!(
                "(after && change->component == {key} ? change->add_component : recs_key_index(recs_tables[change->table], {key}) != UINT32_MAX)"
            );
        }
        let mut present = vec!["false".into()];
        present.extend(
            self.module
                .world
                .tables
                .iter()
                .enumerate()
                .filter_map(|(id, table)| {
                    table
                        .contains(key)
                        .then(|| format!("change->table == {id}"))
                }),
        );
        present.join(" || ")
    }

    pub(super) fn check_feedback_composition(&mut self, condition: &str, change: &str) {
        if !self.has_composition_feedback() {
            return;
        }
        let row = if self.has_row_feedback() {
            "cmd.feedback"
        } else {
            "NULL"
        };
        self.line(format_args!("if (recs_reacting && ({condition}) && recs_feedback_composition({row}, &(recs_membership_change){{{change}}})) recs_fail(\"R013\", cmd.site, \"reaction changed one of its own sources\");"));
    }

    pub(super) fn check_feedback_store(&mut self, mut place: usize, address: &str, span: Span) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let bound = loop {
            match self.module.places[place].address {
                Address::Local(local)
                    if self.module.storage[local.index()] == crate::native::low::Storage::Value =>
                {
                    return;
                }
                Address::Local(_) => break true,
                Address::Global(_) => break false,
                Address::Field(base, _) | Address::Index(base, _) => place = base.0,
            }
        };
        let row = if self.has_row_feedback() {
            "recs_feedback_row"
        } else {
            "NULL"
        };
        self.fail_if(
            &format!("recs_reacting && recs_feedback_write({row}, &{address}, sizeof({address}), {bound})"),
            "R013",
            "reaction wrote one of its own sources",
            span,
        );
    }

    pub(super) fn check_feedback_replacement(
        &mut self,
        condition: &str,
        resource: usize,
        target: &str,
        address: &str,
    ) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let row = if self.has_row_feedback() {
            "cmd.feedback"
        } else {
            "NULL"
        };
        self.line(format_args!("if (recs_reacting && ({condition}) && recs_feedback_replaced_value({row}, cmd.entity, {resource}, {target}, &({address}), sizeof({address}))) recs_fail(\"R013\", cmd.site, \"reaction wrote one of its own sources\");"));
    }

    pub(super) fn check_feedback_membership(
        &mut self,
        condition: &str,
        resource: &str,
        target: &str,
    ) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let row = if self.has_row_feedback() {
            "cmd.feedback"
        } else {
            "NULL"
        };
        self.line(format_args!("if (recs_reacting && ({condition}) && recs_feedback_membership({row}, cmd.entity, {resource}, {target})) recs_fail(\"R013\", cmd.site, \"reaction changed one of its own sources\");"));
    }

    pub(super) fn capture_membership(&mut self, entity: &str, resource: usize, target: &str) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        self.line(format_args!("if (recs_active_reads) recs_record_membership(recs_active_reads, {entity}, {resource}, {target});"));
    }

    pub(super) fn capture_value_binding(
        &mut self,
        capture: bool,
        entity: &str,
        resource: usize,
        target: &str,
        pointer: &str,
    ) {
        if self.module.host.feedback.is_empty() || !self.module.world.dynamic {
            return;
        }
        if capture {
            self.line(format_args!("if (recs_active_reads && {pointer}) recs_record_binding(recs_active_reads, {entity}, {resource}, {target}, {pointer}, sizeof(*{pointer}));"));
        }
        self.line(format_args!("if (recs_reacting && !recs_active_reads && {pointer}) recs_record_binding(&recs_write_bindings, {entity}, {resource}, {target}, {pointer}, sizeof(*{pointer}));"));
    }

    pub(super) fn reset_row_feedback(&mut self) {
        if self.has_row_feedback() {
            self.line(format_args!("recs_feedback_row = NULL;"));
        }
    }
}
