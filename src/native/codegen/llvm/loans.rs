//! Dynamic loan checks and the hidden loan arguments of calls.
use super::Gen;
use super::cg::*;
use crate::ir::{AccessMode, LocalId, Site, Type, ValueId};
use crate::native::loans::{Check, Parameter, Pointer};
use std::fmt::Write;

impl Gen<'_> {
    fn loan_pointer(&mut self, pointer: Pointer) -> V {
        let v = match pointer {
            Pointer::Local(local) => self.get(&format!("l{}", local.index())),
            Pointer::Argument(temp) => self.tv(temp),
            Pointer::Forward(id) => self.get(&format!("a{id}")),
        };
        self.cast(v, PVOID)
    }

    fn comparison(&mut self, check: &Check, first: V, second: V, size: u64, nullable: bool) -> V {
        let first = self.cast(first, PVOID);
        let second = self.cast(second, PVOID);
        let mut guards = Vec::new();
        if nullable {
            guards.push(self.ne(second, self.null(PVOID)));
        }
        let exact = check.offset == Some(0) || (check.offset.is_none() && size == check.first_size);
        if check.nullable && (nullable || !exact) {
            guards.push(self.ne(first, self.null(PVOID)));
        }
        let test = if exact {
            self.eq(first, second)
        } else {
            let a = self.cast(first, U64);
            let b = self.cast(second, U64);
            if let Some(offset) = check.offset {
                let moved = self.add(a, self.u64(offset as u64));
                self.eq(moved, b)
            } else {
                // Subobjects either contain each other or are disjoint.
                // Unsigned differences avoid ordering and overflow.
                let forward = self.sub(a, b);
                let inside = self.lt(forward, self.u64(size));
                let backward = self.sub(b, a);
                let contains = self.lt(backward, self.u64(check.first_size));
                self.bor(inside, contains)
            }
        };
        guards
            .into_iter()
            .fold(test, |test, guard| self.band(guard, test))
    }

    pub(super) fn loan_argument(&mut self, out: &mut Vec<V>, site: ValueId, param: Parameter) {
        let Some(arg) = self.module.loans.arguments.get(&(site, param.id)).copied() else {
            out.push(self.null(PVOID));
            if param.trace {
                let frame = self.named("recs_loan_frame");
                let pointer = self.ptr(frame);
                out.push(self.null(pointer));
            }
            return;
        };
        let ptr = self.loan_pointer(arg.pointer);
        out.push(ptr);
        if param.trace {
            let frame = self.named("recs_loan_frame");
            let pointer = self.ptr(frame);
            let parent = match arg.parent {
                Some(id) => self.get(&format!("c{id}")),
                None => self.null(pointer),
            };
            let loan = if arg.starts { ptr } else { self.null(PVOID) };
            let at = self.location(self.module.loans.call_locations[&site]);
            let place = self.temp(frame);
            self.assign(self.member(place, "caller"), parent);
            self.assign(self.member(place, "location"), at);
            self.assign(self.member(place, "loan"), loan);
            out.push(self.addr(place));
        }
    }

    pub(super) fn loan_checks(
        &mut self,
        site: Site,
        mode: AccessMode,
        alias: Option<LocalId>,
        second: V,
        ty: Type,
        nullable: bool,
    ) {
        let Some(checks) = self.module.loans.checks.get(&(site, mode, alias)) else {
            return;
        };
        let size = self.module.layouts.get(ty).size;
        self.services.loan = true;
        for check in checks {
            let at = self.location(check.at);
            let mut notes = String::new();
            let mut add_note = |g: &Self, span, message: &str| {
                let at = super::super::location_text(g.source, &g.lines, span);
                writeln!(notes, "  note: {message} at {at}").unwrap();
            };
            add_note(self, check.start, "loan starts here");
            for &call in &check.calls {
                add_note(self, call, "effect reaches this call");
            }
            let notes = self.cstr(&notes);
            let frame = self.named("recs_loan_frame");
            let pframe = self.ptr(frame);
            if let Some((id, true)) = check.context {
                let start = self.get(&format!("c{id}"));
                self.scope(|g| {
                    let cursor = g.let_("frame", start);
                    g.while_(
                        |g| {
                            let f = g.load(cursor);
                            g.ne(f, g.null(pframe))
                        },
                        |g| {
                            let f = g.load(cursor);
                            let loan = g.load(g.arrow(f, "loan"));
                            let test = g.comparison(check, loan, second, size, nullable);
                            g.if_(test, |g| {
                                g.call("recs_fail_loan", &[at, notes, start]);
                                g.unreachable();
                            });
                            let caller = g.load(g.arrow(f, "caller"));
                            g.store(cursor, caller);
                        },
                    );
                });
            } else {
                let context = match check.context {
                    Some((id, _)) => self.get(&format!("c{id}")),
                    None => self.null(pframe),
                };
                let first = self.loan_pointer(check.first);
                let test = self.comparison(check, first, second, size, nullable);
                self.if_(test, |g| {
                    g.call("recs_fail_loan", &[at, notes, context]);
                    g.unreachable();
                });
            }
        }
    }

    pub(super) fn binding_loan_checks(&mut self, site: Site, local: LocalId, nullable: bool) {
        let ty = self.module.local_types[local.index()];
        for mode in [AccessMode::Read, AccessMode::Write] {
            if !self
                .module
                .loans
                .checks
                .contains_key(&(site, mode, Some(local)))
            {
                continue;
            }
            let address = self.get(&format!("l{}", local.index()));
            self.loan_checks(site, mode, Some(local), address, ty, nullable);
        }
    }
}
