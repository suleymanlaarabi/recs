//! Prints the HIR as text.
use std::io::{self, Write};

use super::*;
use crate::source::Source;
use crate::write_table;

impl Hir {
    /// Write the diagnostic view of a verified HIR in table and ID order.
    /// The text format is intended for inspection and may change.
    pub fn dump(&self, out: &mut impl Write, source: &Source<'_>) -> io::Result<()> {
        writeln!(out, "HIR {:?}", source.name())?;
        write_table(
            out,
            "declarations",
            self.declarations
                .iter()
                .zip(&self.declaration_info)
                .map(|(decl, info)| {
                    (
                        decl.name.and_then(|span| source.text().get(span.range())),
                        info,
                        decl,
                    )
                }),
        )?;
        macro_rules! tables {
            ($owner:expr, $($field:ident),+ $(,)?) => {
                $(write_table(out, stringify!($field), &$owner.$field)?;)+
            };
        }
        tables!(
            self,
            instances,
            fields,
            variants,
            locals,
            local_lists,
            values,
            operands,
            record_fields,
            flows,
            terms,
            bindings,
            queries,
            entries,
            initial_entries,
            constants,
            constant_fields,
            orders,
            call_groups
        );

        let facts = &self.analysis;
        tables!(
            facts,
            bodies,
            projection_bodies,
            accesses,
            effects,
            effect_lists,
            loans,
            live_loans,
            loan_ends,
            alias_checks,
            proven_arithmetic,
            dependencies,
            subscriptions,
            dynamic_cycles,
            cadences,
            cadence_owner,
            phases,
            adjacent,
            repeats,
            slots,
            members,
            work_slots
        );
        write_table(out, "schedule_orders", &facts.orders)?;
        tables!(
            facts,
            exit_hooks,
            enter_hooks,
            event_routes,
            initial_hooks,
            hook_routes,
            state_consumers,
            changed_consumers,
            observed_data
        );
        writeln!(out, "execution_defaults {:?}", facts.defaults)?;
        write_table(out, "publication_stages", PUBLICATION_STAGES)?;

        writeln!(out, "value_checks")?;
        for (index, value) in self.values.iter().enumerate() {
            if let Some(check) = value.runtime_check() {
                writeln!(out, "  {index} {check:?}")?;
            }
        }
        writeln!(out, "flow_checks")?;
        let mut proven = facts.proven_arithmetic.iter().peekable();
        for (index, flow) in self.flows.iter().enumerate() {
            if proven.peek().is_some_and(|id| id.index() == index) {
                proven.next();
            } else if let Some(check) = flow.kind.runtime_check(self) {
                writeln!(out, "  {index} {check:?}")?;
            }
        }
        Ok(())
    }
}
