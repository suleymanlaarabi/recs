//! State machines: requests, transition waves, hook routes and activations.
use super::Gen;
use super::cg::*;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

/// The parts of the transition runtime a program uses.
#[derive(Clone, Copy, Default)]
pub(super) struct StateConfig {
    single_hooks: bool,
    merge_hooks: bool,
    row_hook_feedback: bool,
    activation_routes: usize,
    derivation_routes: bool,
    cascade_trace: bool,
    feedback: bool,
    defer_activations: bool,
}

impl Gen<'_> {
    pub(super) fn state_storage(&mut self) {
        let module = self.module;
        let machines = &module.host.machines;
        if machines.is_empty() {
            return;
        }
        let mut config = StateConfig::default();
        if machines
            .iter()
            .any(|&machine| self.machine_hooks(machine).next().is_some())
        {
            config.row_hook_feedback = self.has_row_feedback();
            config.single_hooks = machines.len() == 1;
            config.merge_hooks = machines.len() > 1;
        }
        config.activation_routes = machines
            .iter()
            .filter(|&&machine| self.has_machine_activation(machine))
            .count();
        config.defer_activations = self.activation_queue();
        config.derivation_routes =
            !module.host.state_derives.is_empty() || !module.host.state_projections.is_empty();
        config.cascade_trace = !module.host.cascading_hooks.is_empty();
        config.feedback = !module.host.feedback.is_empty();
        self.state_types(config);
        let machine_ty = self.named("recs_machine");
        let route_ty = config.merge_hooks.then(|| self.named("recs_hook_route"));
        for &machine in machines {
            let mut fields = Vec::new();
            if let Some(route) = route_ty
                && self.machine_hooks(machine).next().is_some()
            {
                let name = format!("recs_route_{machine}");
                self.func(&name, route, &[U32, BOOL], 0);
                fields.push(("route", self.fn_addr(&name)));
            }
            if self.has_machine_activation(machine) {
                let name = format!("recs_changed_{machine}");
                self.func(&name, VOID, &[], 0);
                fields.push(("changed", self.fn_addr(&name)));
            }
            if module.host.state_derives.contains_key(&machine)
                || module.host.state_projections.contains_key(&machine)
            {
                let name = format!("recs_committed_{machine}");
                self.func(&name, VOID, &[], 0);
                fields.push(("committed", self.fn_addr(&name)));
            }
            let init = self.const_fields(machine_ty, &fields);
            self.global(&format!("recs_state_{machine}"), machine_ty, Some(init));
        }
        let request = self.named("recs_state_request");
        let pending = self.array(request, machines.len() as u64);
        self.global("recs_state_pending", pending, None);
        self.global("recs_state_wave", pending, None);
        self.request_state(config);
        self.state_waves(config);
    }

    /// A constant struct with the named fields set and the rest zero.
    pub(super) fn const_fields(&self, ty: Ty, fields: &[(&str, V)]) -> super::Value {
        let Kind::Struct(id) = *self.kind(ty) else {
            unreachable!("struct type")
        };
        let def = &self.ir.structs[id as usize];
        let mut values: Vec<_> = def
            .fields
            .iter()
            .map(|&(ref name, t)| {
                fields
                    .iter()
                    .find(|(field, _)| field == name)
                    .map_or_else(|| self.const_mem(self.zero(t)), |&(_, v)| self.const_mem(v))
            })
            .collect();
        self.const_struct(ty, &mut values)
    }

    fn state_types(&mut self, config: StateConfig) {
        let machine = self.opaque_struct("recs_machine");
        let pmachine = self.ptr(machine);
        let log = config
            .row_hook_feedback
            .then(|| self.named("recs_read_log"));
        if config.merge_hooks {
            let mut hook = vec![("rank", U32), ("run", PVOID)];
            if config.cascade_trace {
                hook.push(("site", PCHAR));
            }
            let hook = self.struct_ty("recs_state_hook", &hook);
            let phook = self.ptr(hook);
            let mut route = vec![("next", phook), ("end", phook)];
            if let Some(log) = log {
                route.push(("feedback", self.ptr(log)));
            }
            if config.cascade_trace {
                route.push(("cause", SIZE));
            }
            self.struct_ty("recs_hook_route", &route);
        }
        let mut fields = vec![
            ("active", U32),
            ("effective", U32),
            ("pending_destination", U32),
            ("requested", BOOL),
        ];
        if config.row_hook_feedback {
            fields.push(("pending_index", SIZE));
        }
        if config.merge_hooks {
            fields.push(("route", PVOID));
        }
        if config.derivation_routes {
            fields.push(("committed", PVOID));
        }
        if config.activation_routes != 0 {
            fields.push(("touched", BOOL));
            fields.push(("previous", U32));
            fields.push(("changed", PVOID));
        }
        self.set_body(machine, &fields);
        let mut request = vec![("machine", pmachine), ("destination", U32), ("site", PCHAR)];
        if let Some(log) = log {
            request.push(("feedback", log));
        }
        if config.cascade_trace {
            request.push(("trace", SIZE));
        }
        self.struct_ty("recs_state_request", &request);
        self.global("recs_state_count", SIZE, None);
        self.global("recs_state_conflict", PCHAR, None);
        if config.feedback {
            self.global("recs_state_feedback", PCHAR, None);
        }
        let note = self.struct_ty(
            "recs_transition_note",
            &[("site", PCHAR), ("hook", PCHAR), ("parent", SIZE)],
        );
        let pnote = self.ptr(note);
        let noreturn = attr::EXTERN | attr::COLD | attr::NORETURN | attr::NOINLINE;
        self.func(
            "recs_transition_limit",
            VOID,
            &[PCHAR, pnote, SIZE],
            noreturn,
        );
        if config.cascade_trace {
            self.global("recs_transition_notes", pnote, None);
            self.global("recs_transition_length", SIZE, None);
            self.global("recs_transition_capacity", SIZE, None);
            let none = self.size(u64::MAX);
            self.global("recs_transition_parent", SIZE, Some(none.v));
            self.global("recs_transition_hook", PCHAR, None);
            self.trace_transition();
        }
        if config.single_hooks {
            self.func("recs_single_state_hooks", VOID, &[U32, BOOL], 0);
        }
    }

    /// `recs_trace_transition(site)` appends a cascade note.
    fn trace_transition(&mut self) {
        self.func("recs_trace_transition", SIZE, &[PCHAR], 0);
        self.define("recs_trace_transition", &["site"], |g| {
            let site = g.get("site");
            let length = g.var("recs_transition_length");
            let capacity = g.var("recs_transition_capacity");
            let notes = g.var("recs_transition_notes");
            let n = g.load(length);
            let c = g.load(capacity);
            let full = g.eq(n, c);
            g.if_(full, |g| {
                let note = g.pointee(notes.t);
                let size = g.size_of(note);
                let limit = g.size(i64::MAX as u64 / size);
                let n = g.load(length);
                let exhausted = g.eq(n, limit);
                g.if_(exhausted, |g| {
                    g.call("recs_storage_error", &[site]);
                    g.unreachable();
                });
                let c = g.load(capacity);
                let needed = g.add(n, g.size(1));
                let next = g.call("recs_capacity", &[c, needed, limit]);
                g.grow(notes, g.null(PVOID), n, next, site);
                g.store(capacity, next);
            });
            let index = g.post_inc(length);
            let array = g.load(notes);
            let note = g.index(array, index);
            g.assign(g.member(note, "site"), site);
            let hook = g.get("recs_transition_hook");
            g.assign(g.member(note, "hook"), hook);
            let parent = g.get("recs_transition_parent");
            g.assign(g.member(note, "parent"), parent);
            g.ret(Some(index));
        });
    }

    /// `pointer = RECS_GROW(pointer, image, used, capacity, site)`: grow a
    /// buffer of the pointer's element type.
    pub(super) fn grow(&mut self, pointer: L, image: V, used: V, capacity: V, site: V) {
        let element = self.pointee(pointer.t);
        let size = self.size_of(element).max(1);
        let capacity = self.convert(capacity, SIZE);
        let limit = self.size(i64::MAX as u64 / size);
        let over = self.gt(capacity, limit);
        self.if_(over, |g| {
            g.call("recs_storage_error", &[site]);
            g.unreachable();
        });
        let base = self.load(pointer);
        let base = self.cast(base, PVOID);
        let image = self.cast(image, PVOID);
        let used = self.convert(used, SIZE);
        let used = self.mul(used, self.size(size));
        let bytes = self.mul(capacity, self.size(size));
        let grown = self.call("recs_grow", &[base, image, used, bytes, site]);
        self.assign(pointer, grown);
        if self.profile.is_some() {
            use super::profile::{GROWTH, GROWTH_BYTES, GROWTH_STATIC_COPY};
            let copied = self.select(self.eq(base, image), used, self.size(0));
            self.profile_add(GROWTH, self.u64(1));
            self.profile_add(GROWTH_BYTES, bytes);
            self.profile_add(GROWTH_STATIC_COPY, copied);
        }
    }

    fn request_state(&mut self, config: StateConfig) {
        let machine = self.named("recs_machine");
        let pmachine = self.ptr(machine);
        self.func(
            "recs_request_state",
            VOID,
            &[pmachine, U32, PCHAR],
            attr::INLINE,
        );
        self.define(
            "recs_request_state",
            &["machine", "destination", "site"],
            |g| {
                let machine = g.get("machine");
                let destination = g.get("destination");
                let site = g.get("site");
                // Exit hooks observe the old state but request against the next wave's state.
                let effective = g.load(g.arrow(machine, "effective"));
                let same = g.eq(effective, destination);
                g.if_(same, |g| g.ret(None));
                let requested = g.arrow(machine, "requested");
                let pending = g.arrow(machine, "pending_destination");
                let r = g.load(requested);
                g.if_else(
                    g.not(r),
                    |g| {
                        g.store(requested, g.bool(true));
                        let count = g.var("recs_state_count");
                        if config.row_hook_feedback {
                            let n = g.load(count);
                            g.assign(g.arrow(machine, "pending_index"), n);
                        }
                        let index = g.post_inc(count);
                        let all = g.var("recs_state_pending");
                        let slot = g.elem(all, index);
                        g.clear(slot);
                        g.assign(g.member(slot, "machine"), machine);
                        g.assign(g.member(slot, "destination"), destination);
                        g.assign(g.member(slot, "site"), site);
                        if config.cascade_trace {
                            let trace = g.call("recs_trace_transition", &[site]);
                            g.assign(g.member(slot, "trace"), trace);
                        }
                        g.store(pending, destination);
                    },
                    |g| {
                        let p = g.load(pending);
                        let differs = g.ne(p, destination);
                        let conflict = g.var("recs_state_conflict");
                        let c = g.load(conflict);
                        let first = g.eq(c, g.null(PCHAR));
                        let both = g.band(differs, first);
                        g.if_(both, |g| g.store(conflict, site));
                    },
                );
                if config.row_hook_feedback {
                    let row = g.get("recs_feedback_row");
                    let some = g.ne(row, g.null(row.t));
                    let p = g.load(pending);
                    let same = g.eq(p, destination);
                    let merge = g.band(some, same);
                    g.if_(merge, |g| {
                        let index = g.load(g.arrow(machine, "pending_index"));
                        let all = g.var("recs_state_pending");
                        let log = g.member(g.elem(all, index), "feedback");
                        let epoch = g.load(g.member(log, "epoch"));
                        let log = g.addr(log);
                        let fresh = g.eq(epoch, g.u64(0));
                        g.if_(fresh, |g| {
                            g.call("recs_begin_reads", &[log]);
                        });
                        let row = g.cast(row, log.t);
                        g.call("recs_merge_reads", &[log, row]);
                    });
                }
            },
        );
    }

    fn run_state_hooks(&mut self, config: StateConfig, wave: V, count: V, entering: bool) {
        if config.single_hooks {
            let first = self.index(wave, self.size(0));
            if config.cascade_trace {
                let trace = self.load(self.member(first, "trace"));
                self.set("recs_transition_parent", trace);
            }
            if config.row_hook_feedback {
                let log = self.member(first, "feedback");
                let epoch = self.load(self.member(log, "epoch"));
                let some = self.ne(epoch, self.u64(0));
                let pointer = self.addr(log);
                let row_ty = self.var("recs_feedback_row").t;
                let value = self.select(some, self.cast(pointer, row_ty), self.null(row_ty));
                self.set("recs_feedback_row", value);
            }
            let machine = self.load(self.member(first, "machine"));
            let active = self.load(self.arrow(machine, "active"));
            let entering = self.bool(entering);
            self.call("recs_single_state_hooks", &[active, entering]);
            if config.row_hook_feedback {
                let row_ty = self.var("recs_feedback_row").t;
                self.set("recs_feedback_row", self.null(row_ty));
            }
        } else if config.merge_hooks {
            let entering = self.bool(entering);
            self.call("recs_merge_state_hooks", &[wave, count, entering]);
        }
    }

    /// Run the hooks of a wave in their global rank order.
    fn merge_state_hooks(&mut self, config: StateConfig) {
        let machines = self.module.host.machines.len() as u64;
        let route = self.named("recs_hook_route");
        let ready_ty = self.array(route, machines);
        let ready = self.global("recs_ready_routes", ready_ty, None);
        let request = self.named("recs_state_request");
        let prequest = self.ptr(request);
        let route_fn = self.fn_ty(route, vec![U32, BOOL]);
        let hook_fn = self.fn_ty(VOID, vec![]);
        self.func("recs_merge_state_hooks", VOID, &[prequest, SIZE, BOOL], 0);
        self.define(
            "recs_merge_state_hooks",
            &["wave", "count", "entering"],
            |g| {
                let wave = g.get("wave");
                let count = g.get("count");
                let entering = g.get("entering");
                let length = g.let_("length", g.size(0));
                let rank_of = |g: &mut Self, route: L| {
                    let next = g.load(g.member(route, "next"));
                    g.load(g.arrow(next, "rank"))
                };
                g.range("i", SIZE, g.size(0), count, |g| {
                    let i = g.get("i");
                    let item = g.index(wave, i);
                    let machine = g.load(g.member(item, "machine"));
                    let callee = g.load(g.arrow(machine, "route"));
                    let none = g.eq(callee, g.null(PVOID));
                    g.if_(none, |g| g.cont());
                    let active = g.load(g.arrow(machine, "active"));
                    let found = g.call_ptr(callee, route_fn, &[active, entering]);
                    let route_place = g.spill(found);
                    let next = g.load(g.member(route_place, "next"));
                    let empty = g.eq(next, g.null(next.t));
                    g.if_(empty, |g| g.cont());
                    if config.row_hook_feedback {
                        let log = g.member(item, "feedback");
                        let epoch = g.load(g.member(log, "epoch"));
                        let some = g.ne(epoch, g.u64(0));
                        let pointer = g.addr(log);
                        let field = g.member(route_place, "feedback");
                        let value = g.select(some, pointer, g.null(field.t));
                        g.assign(field, value);
                    }
                    if config.cascade_trace {
                        let trace = g.load(g.member(item, "trace"));
                        g.assign(g.member(route_place, "cause"), trace);
                    }
                    let at_init = g.post_inc(length);
                    let at = g.let_("at", at_init);
                    let rank = rank_of(g, route_place);
                    g.while_(
                        |g| {
                            let a = g.load(at);
                            g.ne(a, g.size(0))
                        },
                        |g| {
                            let a = g.load(at);
                            let parent = g.sub(a, g.size(1));
                            let parent = g.div(parent, g.size(2));
                            let upper = g.elem(ready, parent);
                            let upper_rank = rank_of(g, upper);
                            let before = g.lt(upper_rank, rank);
                            g.if_(before, |g| g.brk());
                            g.copy(g.elem(ready, a), upper);
                            g.store(at, parent);
                        },
                    );
                    let a = g.load(at);
                    g.copy(g.elem(ready, a), route_place);
                });
                let current = g.temp(route);
                g.while_(
                    |g| {
                        let n = g.load(length);
                        g.ne(n, g.size(0))
                    },
                    |g| {
                        g.copy(current, g.elem(ready, g.size(0)));
                        if config.cascade_trace {
                            let cause = g.load(g.member(current, "cause"));
                            g.set("recs_transition_parent", cause);
                            let next = g.load(g.member(current, "next"));
                            let site = g.load(g.arrow(next, "site"));
                            g.set("recs_transition_hook", site);
                        }
                        if config.row_hook_feedback {
                            let log = g.load(g.member(current, "feedback"));
                            g.set("recs_feedback_row", log);
                        }
                        let next = g.member(current, "next");
                        let hook = g.load(next);
                        let run = g.load(g.arrow(hook, "run"));
                        g.call_ptr(run, hook_fn, &[]);
                        let advanced = g.inc(next);
                        let end = g.load(g.member(current, "end"));
                        let done = g.eq(advanced, end);
                        g.if_(done, |g| {
                            let n = g.dec(length);
                            g.copy(current, g.elem(ready, n));
                        });
                        let n = g.load(length);
                        let empty = g.eq(n, g.size(0));
                        g.if_(empty, |g| g.brk());
                        let at = g.let_("at", g.size(0));
                        let rank = rank_of(g, current);
                        g.while_(
                            |g| {
                                let a = g.load(at);
                                let half = g.div(n, g.size(2));
                                g.lt(a, half)
                            },
                            |g| {
                                let a = g.load(at);
                                let child = g.mul(a, g.size(2));
                                let child_init = g.add(child, g.size(1));
                                let child = g.let_("child", child_init);
                                let c = g.load(child);
                                let right = g.add(c, g.size(1));
                                let has_right = g.lt(right, n);
                                g.if_(has_right, |g| {
                                    let r = rank_of(g, g.elem(ready, right));
                                    let l = rank_of(g, g.elem(ready, c));
                                    let smaller = g.lt(r, l);
                                    g.if_(smaller, |g| g.store(child, right));
                                });
                                let c = g.load(child);
                                let child_rank = rank_of(g, g.elem(ready, c));
                                let first = g.lt(rank, child_rank);
                                g.if_(first, |g| g.brk());
                                g.copy(g.elem(ready, a), g.elem(ready, c));
                                g.store(at, c);
                            },
                        );
                        let a = g.load(at);
                        g.copy(g.elem(ready, a), current);
                    },
                );
                if config.row_hook_feedback {
                    let row_ty = g.var("recs_feedback_row").t;
                    g.set("recs_feedback_row", g.null(row_ty));
                }
            },
        );
    }

    fn state_waves(&mut self, config: StateConfig) {
        if config.merge_hooks {
            self.merge_state_hooks(config);
        }
        let limit = self.module.host.max_transition_waves;
        let machine = self.named("recs_machine");
        let pmachine = self.ptr(machine);
        let changed_fn = self.fn_ty(VOID, vec![]);
        self.func("recs_state_waves", VOID, &[BOOL], 0);
        self.define("recs_state_waves", &["initial_wave"], |g| {
            let initial = g.get("initial_wave");
            let touched = (config.activation_routes != 0).then(|| {
                let array = g.array(pmachine, config.activation_routes as u64);
                let touched = g.local("touched", array);
                let count = g.let_("touched_count", g.size(0));
                (touched, count)
            });
            let wave = g.g("recs_state_wave");
            let pending = g.g("recs_state_pending");
            let state_count = g.g("recs_state_count");
            let first_waves = g.select(initial, g.u32(1), g.u32(0));
            let waves = g.let_("waves", first_waves);
            g.while_(
                |g| {
                    let n = g.load(state_count);
                    g.ne(n, g.size(0))
                },
                |g| {
                    let conflict = g.get("recs_state_conflict");
                    let some = g.ne(conflict, g.null(PCHAR));
                    g.fail_at(
                        some,
                        "R012",
                        "conflicting state transition requests",
                        conflict,
                    );
                    let w = g.load(waves);
                    let over = g.eq(w, g.u32(limit.into()));
                    g.if_(over, |g| {
                        let first = g.elem(pending, g.size(0));
                        let site = g.load(g.member(first, "site"));
                        let (notes, trace) = if config.cascade_trace {
                            let notes = g.get("recs_transition_notes");
                            let trace = g.load(g.member(first, "trace"));
                            (notes, trace)
                        } else {
                            let note = g.named("recs_transition_note");
                            let pnote = g.ptr(note);
                            (g.null(pnote), g.size(u64::MAX))
                        };
                        g.call("recs_transition_limit", &[site, notes, trace]);
                        g.unreachable();
                    });
                    if config.feedback {
                        let feedback = g.get("recs_state_feedback");
                        let some = g.ne(feedback, g.null(PCHAR));
                        g.fail_at(
                            some,
                            "R013",
                            "reaction changed one of its own sources",
                            feedback,
                        );
                    }
                    g.inc(waves);
                    let count_init = g.load(state_count);
                    let count = g.let_("count", count_init);
                    let count = g.load(count);
                    g.range("i", SIZE, g.size(0), count, |g| {
                        let i = g.get("i");
                        let item = g.elem(wave, i);
                        let source = g.elem(pending, i);
                        g.copy(item, source);
                        if config.row_hook_feedback {
                            let log = g.member(source, "feedback");
                            g.clear(log);
                            let log = g.member(item, "feedback");
                            let log = g.addr(log);
                            g.call("recs_finish_reads", &[log]);
                        }
                        let machine = g.load(g.member(item, "machine"));
                        g.assign(g.arrow(machine, "requested"), g.bool(false));
                        let destination = g.load(g.member(item, "destination"));
                        g.assign(g.arrow(machine, "effective"), destination);
                        if let Some((touched, touched_count)) = touched {
                            let changed = g.load(g.arrow(machine, "changed"));
                            let has = g.ne(changed, g.null(PVOID));
                            let was = g.load(g.arrow(machine, "touched"));
                            let fresh = g.band(g.not(initial), has);
                            let fresh = g.band(fresh, g.not(was));
                            g.if_(fresh, |g| {
                                let active = g.load(g.arrow(machine, "active"));
                                g.assign(g.arrow(machine, "previous"), active);
                                g.assign(g.arrow(machine, "touched"), g.bool(true));
                                let n = g.post_inc(touched_count);
                                g.assign(g.elem(touched, n), machine);
                            });
                        }
                    });
                    g.store(state_count, g.size(0));
                    let first = g.decay(wave);
                    g.run_state_hooks(config, first, count, false);
                    g.range("i", SIZE, g.size(0), count, |g| {
                        let i = g.get("i");
                        let item = g.elem(wave, i);
                        let machine = g.load(g.member(item, "machine"));
                        let destination = g.load(g.member(item, "destination"));
                        g.assign(g.arrow(machine, "active"), destination);
                    });
                    if config.derivation_routes {
                        g.range("i", SIZE, g.size(0), count, |g| {
                            let i = g.get("i");
                            let item = g.elem(wave, i);
                            let machine = g.load(g.member(item, "machine"));
                            let committed = g.load(g.arrow(machine, "committed"));
                            let has = g.ne(committed, g.null(PVOID));
                            g.if_(has, |g| {
                                g.call_ptr(committed, changed_fn, &[]);
                            });
                        });
                    }
                    g.run_state_hooks(config, first, count, true);
                    if config.row_hook_feedback {
                        g.range("i", SIZE, g.size(0), count, |g| {
                            let i = g.get("i");
                            let item = g.elem(wave, i);
                            let log = g.member(item, "feedback");
                            let pointer = g.addr(log);
                            g.call("recs_drop_reads", &[pointer]);
                            g.clear(log);
                        });
                    }
                },
            );
            if let Some((touched, touched_count)) = touched {
                let n = g.load(touched_count);
                g.range("i", SIZE, g.size(0), n, |g| {
                    let i = g.get("i");
                    let machine = g.load(g.elem(touched, i));
                    g.assign(g.arrow(machine, "touched"), g.bool(false));
                    let active = g.load(g.arrow(machine, "active"));
                    let previous = g.load(g.arrow(machine, "previous"));
                    let moved = g.ne(active, previous);
                    g.if_(moved, |g| {
                        let changed = g.load(g.arrow(machine, "changed"));
                        g.call_ptr(changed, changed_fn, &[]);
                    });
                });
                if config.defer_activations {
                    g.call("recs_flush_activations", &[]);
                }
            }
            if config.cascade_trace {
                g.set("recs_transition_length", g.size(0));
                g.set("recs_transition_parent", g.size(u64::MAX));
                g.set("recs_transition_hook", g.null(PCHAR));
            }
        });
    }

    fn machine_hooks(
        &self,
        machine: usize,
    ) -> impl Iterator<Item = crate::ir::HookRoute> + use<'_> {
        let routes = &self.module.schedule.facts.hook_routes;
        let first = routes.partition_point(|route| route.state.index() < machine);
        routes[first..]
            .iter()
            .take_while(move |route| route.state.index() == machine)
            .copied()
    }

    fn machine_timers(&self, machine: usize) -> impl Iterator<Item = usize> + use<'_> {
        self.module
            .host
            .state_timers
            .get(&machine)
            .into_iter()
            .flatten()
            .copied()
    }

    fn has_machine_activation(&self, machine: usize) -> bool {
        self.module.host.state_timers.contains_key(&machine)
            || self
                .module
                .host
                .state_work
                .get(&machine)
                .is_some_and(|works| {
                    works
                        .iter()
                        .any(|&work| !self.state_dispatch.contains(work))
                })
    }

    fn deferred_state_work(&self) -> impl Iterator<Item = usize> + use<'_> {
        let plan = &self.module.host;
        plan.work_activation
            .iter()
            .filter_map(|(&work, activation)| {
                (activation
                    .states
                    .intersection(&plan.machines)
                    .nth(1)
                    .is_some())
                .then_some(work)
            })
    }

    /// Activation updates deferred to the end of a transition. Returns
    /// whether there are any.
    fn activation_queue(&mut self) -> bool {
        let module = self.module;
        let plan = &module.host;
        let timers = plan.timers.iter().filter_map(|(&id, timer)| {
            timer
                .activation
                .states
                .intersection(&plan.machines)
                .next()
                .map(|_| (format!("timer_{id}"), format!("recs_update_timer_{id}")))
        });
        let work = self
            .deferred_state_work()
            .map(|id| (format!("work_{id}"), format!("recs_activate_{id}")));
        let updates: Vec<_> = timers.chain(work).collect();
        if updates.is_empty() {
            return false;
        }
        let activation = self.struct_ty("recs_activation", &[("queued", BOOL), ("run", PVOID)]);
        let pactivation = self.ptr(activation);
        let queue = self.array(pactivation, updates.len() as u64);
        let queue = self.global("recs_activations", queue, None);
        let count = self.global("recs_activation_count", SIZE, None);
        for (name, run) in &updates {
            self.func(run, VOID, &[], 0);
            let init = self.const_fields(activation, &[("run", self.fn_addr(run))]);
            self.global(&format!("recs_activation_{name}"), activation, Some(init));
        }
        self.func("recs_mark_activation", VOID, &[pactivation], attr::INLINE);
        self.define("recs_mark_activation", &["activation"], |g| {
            let activation = g.get("activation");
            let queued = g.arrow(activation, "queued");
            let q = g.load(queued);
            g.if_(q, |g| g.ret(None));
            g.store(queued, g.bool(true));
            let n = g.post_inc(count);
            g.assign(g.elem(queue, n), activation);
        });
        let run_fn = self.fn_ty(VOID, vec![]);
        self.func("recs_flush_activations", VOID, &[], 0);
        self.define("recs_flush_activations", &[], |g| {
            let n = g.load(count);
            g.range("i", SIZE, g.size(0), n, |g| {
                let i = g.get("i");
                let activation = g.load(g.elem(queue, i));
                g.assign(g.arrow(activation, "queued"), g.bool(false));
                let run = g.load(g.arrow(activation, "run"));
                g.call_ptr(run, run_fn, &[]);
            });
            g.store(count, g.size(0));
        });
        true
    }

    pub(super) fn state_routes(&mut self) {
        let module = self.module;
        let deferred: std::collections::BTreeSet<_> = self.deferred_state_work().collect();
        for &machine in &module.host.machines {
            let timers: Vec<_> = self.machine_timers(machine).collect();
            if self.has_machine_activation(machine) {
                let name = format!("recs_changed_{machine}");
                self.define(&name, &[], |g| {
                    for id in timers {
                        let activation = g.var(&format!("recs_activation_timer_{id}"));
                        let activation = g.addr(activation);
                        g.call("recs_mark_activation", &[activation]);
                    }
                    if let Some(works) = module.host.state_work.get(&machine) {
                        for &work in works {
                            if g.state_dispatch.contains(work) {
                                continue;
                            }
                            if deferred.contains(&work) {
                                let activation = g.var(&format!("recs_activation_work_{work}"));
                                let activation = g.addr(activation);
                                g.call("recs_mark_activation", &[activation]);
                            } else {
                                g.call(&format!("recs_activate_{work}"), &[]);
                            }
                        }
                    }
                });
            }
            let derives = module.host.state_derives.get(&machine);
            let projections = module.host.state_projections.get(&machine);
            if derives.is_some() || projections.is_some() {
                let name = format!("recs_committed_{machine}");
                self.define(&name, &[], |g| {
                    for id in derives.into_iter().flatten() {
                        g.invalidate_derivation(*id);
                    }
                    for field in projections.into_iter().flatten() {
                        let epoch = g.call("recs_next_projection_epoch", &[]);
                        g.set(&format!("recs_projection_version_{field}"), epoch);
                    }
                });
            }
            let mut routes = BTreeMap::<_, Vec<_>>::new();
            for route in self.machine_hooks(machine) {
                routes
                    .entry((route.entering, route.variant))
                    .or_default()
                    .push(route);
            }
            if routes.is_empty() {
                continue;
            }
            let single = module.host.machines.len() == 1;
            let mut arrays = BTreeMap::new();
            for ((entering, variant), hooks) in &routes {
                let entering = u8::from(*entering);
                for route in hooks {
                    let hook = route.hook.index();
                    if self.wrap_state_hook(route.hook) {
                        let name = format!("recs_hook_{hook}");
                        self.func(&name, VOID, &[], 0);
                        self.define(&name, &[], |g| {
                            g.begin_changes(route.hook);
                            g.call(&format!("f{hook}"), &[]);
                            g.ack_changes(route.hook);
                            g.publish_commands(route.hook);
                        });
                    }
                }
                if single {
                    continue;
                }
                let hook_ty = self.named("recs_state_hook");
                let mut items = Vec::new();
                for route in hooks {
                    let hook = route.hook.index();
                    let function = if self.wrap_state_hook(route.hook) {
                        format!("recs_hook_{hook}")
                    } else {
                        format!("f{hook}")
                    };
                    let mut fields = vec![
                        ("rank", self.u32(route.rank.into())),
                        ("run", self.fn_addr(&function)),
                    ];
                    if !module.host.cascading_hooks.is_empty() {
                        let site = match module.host.cascading_hooks.get(&hook) {
                            Some(&span) => self.location(span),
                            None => self.null(PCHAR),
                        };
                        fields.push(("site", site));
                    }
                    items.push(self.const_fields(hook_ty, &fields));
                }
                let length = items.len() as u64;
                let init = self.const_array(hook_ty, &mut items);
                let ty = self.array(hook_ty, length);
                let name = format!("recs_hooks_{machine}_{entering}_{variant}");
                let array = self.global(&name, ty, Some(init));
                self.constant(array);
                arrays.insert((entering, *variant), (array, length));
            }
            if single {
                self.single_state_hooks(routes);
                continue;
            }
            let name = format!("recs_route_{machine}");
            self.define(&name, &["variant", "entering"], |g| {
                let route_ty = g.named("recs_hook_route");
                let variant = g.get("variant");
                let entering = g.get("entering");
                let key = g.cast(variant, U64);
                let key = g.mul(key, g.u64(2));
                let entering = g.cast(entering, U64);
                let key = g.add(key, entering);
                let s = g.switch(key);
                for (&(entering, variant), &(array, length)) in &arrays {
                    let key = u64::from(variant) * 2 + u64::from(entering);
                    g.case(&s, key.into());
                    let first = g.decay(array);
                    let end = g.add(first, g.i64(length as i64));
                    let route = g.record(route_ty, &[("next", first), ("end", end)]);
                    g.ret(Some(route));
                }
                g.end_switch(s);
                let none = g.record(route_ty, &[]);
                g.ret(Some(none));
            });
        }
    }

    fn wrap_state_hook(&self, hook: DeclId) -> bool {
        let host = &self.module.host;
        host.for_work(&self.module.schedule, hook).structure
            || host.change_queries.contains_key(&hook.index())
    }

    fn single_state_hooks(&mut self, routes: BTreeMap<(bool, u32), Vec<crate::ir::HookRoute>>) {
        let module = self.module;
        self.func("recs_single_state_hooks", VOID, &[U32, BOOL], 0);
        self.define("recs_single_state_hooks", &["variant", "entering"], |g| {
            let variant = g.get("variant");
            let entering = g.get("entering");
            let key = g.cast(variant, U64);
            let key = g.mul(key, g.u64(2));
            let entering = g.cast(entering, U64);
            let key = g.add(key, entering);
            let s = g.switch(key);
            for ((entering, variant), hooks) in routes {
                let key = u64::from(variant) * 2 + u64::from(entering);
                g.case(&s, key.into());
                for route in hooks {
                    let hook = route.hook.index();
                    let cascading = &module.host.cascading_hooks;
                    if !cascading.is_empty() {
                        let site = match cascading.get(&hook) {
                            Some(&span) => g.location(span),
                            None => g.null(PCHAR),
                        };
                        g.set("recs_transition_hook", site);
                    }
                    let name = if g.wrap_state_hook(route.hook) {
                        format!("recs_hook_{hook}")
                    } else {
                        format!("f{hook}")
                    };
                    g.call(&name, &[]);
                }
                g.brk();
            }
            g.end_switch(s);
        });
    }

    pub(super) fn request_transition(&mut self, machine: DeclId, variant: u32, span: Span) {
        let machine = machine.index();
        let site = self.location(span);
        let state = self.var(&format!("recs_state_{machine}"));
        if !self.module.host.feedback.is_empty() {
            let reacting = self.get("recs_reacting");
            let feedback = self.var("recs_state_feedback");
            let reacting = self.ne(reacting, self.u32(0));
            let f = self.load(feedback);
            let clear = self.eq(f, self.null(PCHAR));
            let previous = self.load(self.member(state, "effective"));
            let differs = self.ne(previous, self.u32(variant.into()));
            let candidate = self.band(reacting, clear);
            let candidate = self.band(candidate, differs);
            let has_row = self.has_row_feedback();
            self.if_(candidate, |g| {
                let row = if has_row {
                    g.get("recs_feedback_row")
                } else {
                    let log = g.named("recs_read_log");
                    let plog = g.ptr(log);
                    g.null(plog)
                };
                let machine_key = g.u32(machine as u64);
                let previous = g.cast(previous, U64);
                let old = g.add(previous, g.u64(1));
                let zero = g.u64(0);
                let hit = g.call("recs_feedback_membership", &[row, zero, machine_key, old]);
                let hit = g.or(hit, |g| {
                    let next = g.u64(u64::from(variant) + 1);
                    g.call("recs_feedback_membership", &[row, zero, machine_key, next])
                });
                g.if_(hit, |g| g.store(feedback, site));
            });
        }
        let pointer = self.addr(state);
        let destination = self.u32(variant.into());
        self.call("recs_request_state", &[pointer, destination, site]);
    }
}
