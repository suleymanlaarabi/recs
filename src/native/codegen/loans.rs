use super::c::{C, bytes, location, location_text, t};
use crate::ir::{AccessMode, LocalId, Site, Type, ValueId};
use crate::native::loans::{Check, Parameter, Pointer};
use std::fmt::Write;

fn pointer(pointer: Pointer) -> String {
    match pointer {
        Pointer::Local(local) => format!("l{}", local.index()),
        Pointer::Argument(temp) => t(temp),
        Pointer::Forward(id) => format!("a{id}"),
    }
}

fn comparison(check: &Check, first: &str, second: &str, size: u64, nullable: bool) -> String {
    let mut guard = String::new();
    if nullable {
        write!(guard, "{second} != NULL && ").unwrap();
    }
    let exact = check.offset == Some(0) || (check.offset.is_none() && size == check.first_size);
    if check.nullable && (nullable || !exact) {
        write!(guard, "{first} != NULL && ").unwrap();
    }
    if exact {
        return format!("{guard}(const void *)({first}) == (const void *)({second})");
    }
    if let Some(offset) = check.offset {
        return format!(
            "{guard}(uintptr_t)({first}) + (uintptr_t)({offset}) == (uintptr_t)({second})"
        );
    }
    // C subobjects either contain each other or are disjoint. Unsigned
    // differences avoid pointer ordering and addition overflow.
    format!(
        "{guard}((uintptr_t)({first}) - (uintptr_t)({second}) < {size} || \
         (uintptr_t)({second}) - (uintptr_t)({first}) < {})",
        check.first_size
    )
}

impl C<'_, '_> {
    pub(super) fn loan_argument(&self, call: &mut String, site: ValueId, param: Parameter) {
        let Some(arg) = self.module.loans.arguments.get(&(site, param.id)) else {
            call.push_str(if param.trace { "NULL, NULL" } else { "NULL" });
            return;
        };
        let ptr = pointer(arg.pointer);
        call.push_str(&ptr);
        if param.trace {
            let parent = arg
                .parent
                .map_or_else(|| "NULL".into(), |id| format!("c{id}"));
            let loan = if arg.starts { ptr.as_str() } else { "NULL" };
            let at = location(
                self.source,
                &self.lines,
                self.module.loans.call_locations[&site],
            );
            write!(call, ", &(const recs_loan_frame){{{parent}, {at}, {loan}}}").unwrap();
        }
    }

    pub(super) fn loan_checks(
        &mut self,
        site: Site,
        mode: AccessMode,
        alias: Option<LocalId>,
        second: &str,
        ty: Type,
        nullable: bool,
    ) {
        let Some(checks) = self.module.loans.checks.get(&(site, mode, alias)) else {
            return;
        };
        let size = self.module.layouts.get(ty).size;
        self.services.loan = true;
        for check in checks {
            let first = pointer(check.first);
            let at = location(self.source, &self.lines, check.at);
            let mut notes = String::new();
            let mut add_note = |span, message: &str| {
                let at = location_text(self.source, &self.lines, span);
                writeln!(notes, "  note: {message} at {at}").unwrap();
            };
            add_note(check.start, "loan starts here");
            for &call in &check.calls {
                add_note(call, "effect reaches this call");
            }
            let notes = bytes(&notes);
            if let Some((id, true)) = check.context {
                self.line(format_args!(
                    "for (const recs_loan_frame *frame = c{id}; frame; frame = frame->caller) {{"
                ));
                self.indent += 1;
                let test = comparison(check, "frame->loan", second, size, nullable);
                self.line(format_args!(
                    "if ({test}) recs_fail_loan({at}, {notes}, c{id});"
                ));
                self.indent -= 1;
                self.line(format_args!("}}"));
            } else {
                let context = check
                    .context
                    .map_or_else(|| "NULL".into(), |(id, _)| format!("c{id}"));
                let test = comparison(check, &first, second, size, nullable);
                self.line(format_args!(
                    "if ({test}) recs_fail_loan({at}, {notes}, {context});"
                ));
            }
        }
    }

    pub(super) fn binding_loan_checks(&mut self, site: Site, local: LocalId, nullable: bool) {
        let ty = self.module.local_types[local.index()];
        let address = format!("l{}", local.index());
        for mode in [AccessMode::Read, AccessMode::Write] {
            self.loan_checks(site, mode, Some(local), &address, ty, nullable);
        }
    }
}
