//! Check concrete feedback dependencies before committing an effect.
use super::c::C;
use crate::native::low::Address;
use crate::source::Span;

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
            "static bool recs_feedback_write(const void *, size_t);"
        ));
        self.line(format_args!("static bool recs_feedback_membership(const recs_read_log *, uint64_t, uint32_t, uint64_t);"));
    }

    pub(super) fn has_row_feedback(&self) -> bool {
        self.module
            .host
            .feedback
            .iter()
            .any(|work| self.module.host.row_reactions.contains_key(work))
    }

    pub(super) fn feedback_helpers(&mut self) {
        let plan = &self.module.host;
        if plan.feedback.is_empty() {
            return;
        }
        self.line(format_args!(
            "static bool recs_feedback_write(const void *address, size_t size) {{"
        ));
        self.indent += 1;
        if self.has_row_feedback() {
            self.line(format_args!("if (recs_feedback_row && recs_reads_overlap(recs_feedback_row, address, size)) return true;"));
        }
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
                        .map(|derive| {
                            format!("recs_reads_overlap(&recs_reads_{derive}, address, size)")
                        }),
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

    pub(super) fn check_feedback_store(&mut self, mut place: usize, address: &str, span: Span) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        loop {
            match self.module.places[place].address {
                Address::Local(local)
                    if self.module.storage[local.index()] == crate::native::low::Storage::Value =>
                {
                    return;
                }
                Address::Local(_) | Address::Global(_) => break,
                Address::Field(base, _) => place = base.0,
            }
        }
        self.fail_if(
            &format!("recs_reacting && recs_feedback_write(&{address}, sizeof({address}))"),
            "R013",
            "reaction wrote one of its own sources",
            span,
        );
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

    pub(super) fn reset_row_feedback(&mut self) {
        if self.has_row_feedback() {
            self.line(format_args!("recs_feedback_row = NULL;"));
        }
    }
}
