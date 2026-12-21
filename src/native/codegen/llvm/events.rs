//! Typed batches with one payload buffer shared by accepting handlers.
use super::Gen;
use super::cg::*;
use crate::ir::Type;
use crate::native::low::Temp;
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    /// `recs_storage_error(site)`, which does not return.
    pub(super) fn storage_error(&mut self, site: V) {
        self.call("recs_storage_error", &[site]);
        self.unreachable();
    }

    pub(super) fn event_storage(&mut self) {
        let module = self.module;
        if module.host.events.is_empty() {
            return;
        }
        let pitems = self.ptr(PVOID);
        let queue = self.struct_ty(
            "recs_event_queue",
            &[
                ("items", pitems),
                ("head", SIZE),
                ("count", SIZE),
                ("capacity", SIZE),
            ],
        );
        let pqueue = self.ptr(queue);
        self.runtime("recs_queue_event", VOID, &[pqueue, PVOID, PCHAR]);
        self.runtime("recs_take_event", PVOID, &[pqueue]);
        let stage_guards = !module.host.event_guard_effects.is_empty();
        for (&event, handlers) in &module.host.events {
            let ty = self.rty(Type::Record(DeclId::from_index(event)));
            let row_feedback = self.event_row_feedback(event);
            let row = if row_feedback {
                let log = self.named("recs_read_log");
                self.struct_ty(
                    &format!("recs_event_row_{event}"),
                    &[("value", ty), ("feedback", log)],
                )
            } else {
                ty
            };
            let guard_feedback = self.event_guard_row_feedback(event);
            let batch_ty = self.opaque_struct(&format!("recs_batch_{event}"));
            let pbatch = self.ptr(batch_ty);
            let rows = self.array(row, 0);
            let mut fields = vec![("count", SIZE), ("capacity", SIZE)];
            if guard_feedback {
                fields.push(("guard_feedback", self.named("recs_read_log")));
                fields.push(("discard_next", pbatch));
            }
            if handlers.len() > 1 {
                fields.push(("readers", SIZE));
            }
            if module.host.feedback_events.contains(&event) {
                fields.push(("reaction", U32));
            }
            fields.push(("rows", rows));
            self.set_body(batch_ty, &fields);
            let empty = self.global(&format!("recs_batch_empty_{event}"), batch_ty, None);
            self.global(&format!("recs_batch_build_{event}"), pbatch, Some(empty.p));
            self.global(&format!("recs_batch_spare_{event}"), pbatch, None);
            if guard_feedback {
                self.global(&format!("recs_guard_discards_{event}"), pbatch, None);
            }
            for handler in handlers {
                self.global(&format!("recs_queue_{}", handler.index()), queue, None);
            }
            let grow = format!("recs_grow_batch_{event}");
            self.func(&grow, pbatch, &[pbatch, PCHAR], attr::COLD | attr::NOINLINE);
            self.define(&grow, &["batch", "site"], |g| {
                let batch = g.var("batch");
                let site = g.get("site");
                let spare = g.g(&format!("recs_batch_spare_{event}"));
                let b = g.load(batch);
                let is_empty = g.eq(
                    b,
                    V {
                        v: empty.p,
                        t: pbatch,
                    },
                );
                g.if_(is_empty, |g| {
                    let s = g.load(spare);
                    g.store(batch, s);
                    g.store(spare, g.null(pbatch));
                });
                let b = g.load(batch);
                let none = g.eq(b, g.null(pbatch));
                let full = g.or(none, |g| {
                    let count = g.load(g.arrow(b, "count"));
                    let capacity = g.load(g.arrow(b, "capacity"));
                    g.eq(count, capacity)
                });
                g.if_(full, |g| {
                    let header = g.size_of(batch_ty);
                    let stride = g.size_of(row).max(1);
                    let limit = g.size((i64::MAX as u64 - header) / stride);
                    let b = g.load(batch);
                    let some = g.ne(b, g.null(pbatch));
                    let count = g.ternary(some, |g| g.load(g.arrow(b, "count")), |g| g.size(0));
                    let count = g.let_("count", count);
                    let c = g.load(count);
                    let over = g.ge(c, limit);
                    g.if_(over, |g| g.storage_error(site));
                    let used = g.ternary(some, |g| g.load(g.arrow(b, "capacity")), |g| g.size(0));
                    let wanted = g.add(c, g.size(1));
                    let capacity = g.call("recs_capacity", &[used, wanted, limit]);
                    let rows = g.mul(capacity, g.size(g.size_of(row)));
                    let bytes = g.add(rows, g.size(header));
                    let raw = g.cast(b, PVOID);
                    let grown = g.call("realloc", &[raw, bytes]);
                    let grown = g.cast(grown, pbatch);
                    g.store(batch, grown);
                    let failed = g.eq(grown, g.null(pbatch));
                    g.if_(failed, |g| g.storage_error(site));
                    g.store(g.arrow(grown, "count"), c);
                    g.store(g.arrow(grown, "capacity"), capacity);
                    if guard_feedback {
                        let first = g.eq(c, g.size(0));
                        g.if_(first, |g| g.clear(g.arrow(grown, "guard_feedback")));
                    }
                });
                let b = g.load(batch);
                g.set(&format!("recs_batch_build_{event}"), b);
                g.ret(Some(b));
            });
            let emit = format!("recs_emit_{event}");
            self.func(&emit, VOID, &[ty, PCHAR], attr::INLINE);
            self.define(&emit, &["value", "site"], |g| {
                let build = g.get(&format!("recs_batch_build_{event}"));
                let batch = g.let_("batch", build);
                let count = g.load(g.arrow(build, "count"));
                let capacity = g.load(g.arrow(build, "capacity"));
                let full = g.eq(count, capacity);
                g.if_(full, |g| {
                    let site = g.get("site");
                    let grown = g.call(&grow, &[build, site]);
                    g.store(batch, grown);
                });
                let b = g.load(batch);
                if module.host.feedback_events.contains(&event) {
                    let count = g.load(g.arrow(b, "count"));
                    let first = g.eq(count, g.size(0));
                    g.if_(first, |g| {
                        let reacting = g.get("recs_reacting");
                        g.store(g.arrow(b, "reaction"), reacting);
                    });
                }
                let at = g.post_inc(g.arrow(b, "count"));
                let slot = g.elem(g.arrow(b, "rows"), at);
                let value = g.get("value");
                if row_feedback {
                    g.clear(slot);
                    g.store(g.member(slot, "value"), value);
                    let active = g.get("recs_feedback_row");
                    let some = g.ne(active, g.null(active.t));
                    g.if_(some, |g| {
                        let feedback = g.member(slot, "feedback");
                        let feedback = g.addr(feedback);
                        g.call("recs_begin_reads", &[feedback]);
                        g.call("recs_merge_reads", &[feedback, active]);
                        g.call("recs_finish_reads", &[feedback]);
                    });
                } else {
                    g.store(slot, value);
                }
            });
            self.func(&format!("recs_recycle_{event}"), VOID, &[pbatch], 0);
            self.func(
                &format!("recs_release_{event}"),
                VOID,
                &[pbatch],
                attr::INLINE,
            );
            if stage_guards {
                self.func(&format!("recs_send_{event}"), BOOL, &[pbatch], 0);
            } else {
                self.func(&format!("recs_send_{event}"), VOID, &[], 0);
            }
        }
        if stage_guards {
            self.func("recs_flush_guard_effects", VOID, &[], 0);
        }
    }

    pub(super) fn event_routes(&mut self) {
        let module = self.module;
        let stage_guards = !module.host.event_guard_effects.is_empty();
        for (&event, handlers) in &module.host.events {
            let ty = Type::Record(DeclId::from_index(event));
            let row_feedback = self.event_row_feedback(event);
            let guard_feedback = self.event_guard_row_feedback(event);
            let pbatch = {
                let batch = self.named(&format!("recs_batch_{event}"));
                self.ptr(batch)
            };
            self.define(&format!("recs_recycle_{event}"), &["batch"], |g| {
                let batch = g.get("batch");
                if guard_feedback {
                    let feedback = g.arrow(batch, "guard_feedback");
                    let pointer = g.addr(feedback);
                    g.call("recs_drop_reads", &[pointer]);
                    g.clear(feedback);
                }
                if module.layouts.get(ty).owned || row_feedback {
                    let count = g.load(g.arrow(batch, "count"));
                    g.range("i", SIZE, g.size(0), count, |g| {
                        let i = g.get("i");
                        let row = g.elem(g.arrow(batch, "rows"), i);
                        if row_feedback {
                            let feedback = g.member(row, "feedback");
                            let pointer = g.addr(feedback);
                            g.call("recs_drop_reads", &[pointer]);
                            g.drop_value(ty, g.member(row, "value"));
                        } else {
                            g.drop_value(ty, row);
                        }
                    });
                }
                g.store(g.arrow(batch, "count"), g.size(0));
                let spare_place = g.g(&format!("recs_batch_spare_{event}"));
                let spare = g.load(spare_place);
                let some = g.ne(spare, g.null(pbatch));
                let roomy = g.and(some, |g| {
                    let have = g.load(g.arrow(spare, "capacity"));
                    let need = g.load(g.arrow(batch, "capacity"));
                    g.ge(have, need)
                });
                g.if_else(
                    roomy,
                    |g| {
                        let raw = g.cast(batch, PVOID);
                        g.call("free", &[raw]);
                    },
                    |g| {
                        let raw = g.cast(spare, PVOID);
                        g.call("free", &[raw]);
                        g.store(spare_place, batch);
                    },
                );
            });
            self.define(&format!("recs_release_{event}"), &["batch"], |g| {
                let batch = g.get("batch");
                if handlers.len() > 1 {
                    let readers = g.arrow(batch, "readers");
                    let left = g.dec(readers);
                    let busy = g.ne(left, g.size(0));
                    g.if_(busy, |g| g.ret(None));
                }
                g.call(&format!("recs_recycle_{event}"), &[batch]);
            });
            let params: &[&str] = if stage_guards { &["batch"] } else { &[] };
            self.define(&format!("recs_send_{event}"), params, |g| {
                let empty = g.g(&format!("recs_batch_empty_{event}"));
                let empty = V {
                    v: empty.p,
                    t: pbatch,
                };
                let batch = if stage_guards {
                    let batch = g.get("batch");
                    let none = g.eq(batch, empty);
                    g.if_(none, |g| g.ret(Some(g.bool(false))));
                    batch
                } else {
                    let batch = g.get(&format!("recs_batch_build_{event}"));
                    let count = g.load(g.arrow(batch, "count"));
                    let none = g.eq(count, g.size(0));
                    g.if_(none, |g| g.ret(None));
                    g.set(&format!("recs_batch_build_{event}"), empty);
                    batch
                };
                if g.profile.is_some() {
                    let count = g.load(g.arrow(batch, "count"));
                    g.profile_add(super::profile::PUBLISHED_EVENTS, count);
                }
                if guard_feedback {
                    let reaction = g.load(g.arrow(batch, "reaction"));
                    let attributed = g.ne(reaction, g.u32(0));
                    g.if_(attributed, |g| {
                        let feedback = g.arrow(batch, "guard_feedback");
                        let feedback = g.addr(feedback);
                        g.call("recs_begin_reads", &[feedback]);
                        let count = g.load(g.arrow(batch, "count"));
                        g.range("i", SIZE, g.size(0), count, |g| {
                            let i = g.get("i");
                            let row = g.elem(g.arrow(batch, "rows"), i);
                            let reads = g.member(row, "feedback");
                            let reads = g.addr(reads);
                            g.call("recs_merge_reads", &[feedback, reads]);
                        });
                        g.call("recs_finish_reads", &[feedback]);
                    });
                }
                let readers = g.let_("readers", g.size(0));
                for handler in handlers {
                    let index = handler.index();
                    let function = module.functions[index].as_ref().unwrap();
                    let guarded = function.expression.is_some();
                    let accept = |g: &mut Self| {
                        let span = module.host.handlers[&index].2;
                        let site = g.location(span);
                        let queue = g.g(&format!("recs_queue_{index}"));
                        let queue = g.addr(queue);
                        let raw = g.cast(batch, PVOID);
                        g.call("recs_queue_event", &[queue, raw, site]);
                        g.set_ready(index, true);
                        g.inc(readers);
                    };
                    if !guarded {
                        accept(g);
                    } else if module.host.activation_handles_condition(index) {
                        let active = g.get(&format!("recs_active_{index}"));
                        g.if_(active, accept);
                    } else {
                        g.begin_changes(*handler);
                        if guard_feedback {
                            let reaction = g.load(g.arrow(batch, "reaction"));
                            let attributed = g.ne(reaction, g.u32(0));
                            let feedback = g.arrow(batch, "guard_feedback");
                            let feedback = g.addr(feedback);
                            let row = g.select(attributed, feedback, g.null(feedback.t));
                            g.set("recs_feedback_row", row);
                        }
                        let eligible = g.call(&format!("recs_guard_{index}"), &[]);
                        let eligible = g.let_(&format!("eligible_{index}"), eligible);
                        if guard_feedback {
                            g.reset_row_feedback();
                        }
                        g.ack_changes(*handler);
                        let eligible = g.load(eligible);
                        g.if_(eligible, accept);
                    }
                }
                let count = g.load(readers);
                if handlers.len() > 1 {
                    g.store(g.arrow(batch, "readers"), count);
                }
                let none = g.eq(count, g.size(0));
                if guard_feedback {
                    g.if_(none, |g| {
                        let discards = g.g(&format!("recs_guard_discards_{event}"));
                        let head = g.load(discards);
                        g.store(g.arrow(batch, "discard_next"), head);
                        g.store(discards, batch);
                    });
                } else {
                    g.if_(none, |g| {
                        g.call(&format!("recs_recycle_{event}"), &[batch]);
                    });
                }
                if stage_guards {
                    let publishes = handlers
                        .iter()
                        .any(|handler| module.host.event_guard_effects.contains(&handler.index()));
                    g.ret(Some(g.bool(publishes)));
                }
            });
        }
        if stage_guards {
            self.define("recs_flush_guard_effects", &[], |g| {
                g.publish_stages(&module.host.event_guard_stages, false);
                for &event in module.host.events.keys() {
                    if g.event_guard_row_feedback(event) {
                        let discards = g.g(&format!("recs_guard_discards_{event}"));
                        g.while_(
                            |g| {
                                let head = g.load(discards);
                                g.ne(head, g.null(head.t))
                            },
                            |g| {
                                let batch = g.load(discards);
                                let next = g.load(g.arrow(batch, "discard_next"));
                                g.store(discards, next);
                                g.call(&format!("recs_recycle_{event}"), &[batch]);
                            },
                        );
                    }
                }
            });
        }
    }

    pub(super) fn emit_event(&mut self, event: DeclId, args: &[Temp], span: Span) {
        let id = event.index();
        if !self.module.host.events.contains_key(&id) {
            for &arg in args {
                self.drop_temp(arg);
            }
            return;
        }
        let ty = self.rty(Type::Record(event));
        let members = self.module.records[id].clone();
        let names: Vec<String> = members.map(|raw| format!("m{raw}")).collect();
        let values: Vec<V> = args.iter().map(|&arg| self.tv(arg)).collect();
        let fields: Vec<(&str, V)> = names.iter().map(String::as_str).zip(values).collect();
        let value = self.record(ty, &fields);
        let site = self.location(span);
        self.call(&format!("recs_emit_{id}"), &[value, site]);
    }

    pub(super) fn publish_events(&mut self, events: &[usize]) {
        if events.is_empty() {
            return;
        }
        let module = self.module;
        let plan = &module.host;
        if !plan.event_guard_effects.is_empty() {
            self.scope(|g| {
                let publish = g.let_("publish_guards", g.bool(false));
                g.capture_and_route_events(events, publish);
                let mut next = plan.event_guard_stages.events.clone();
                for &event in &plan.transition.events {
                    if let Err(index) = next.binary_search(&event) {
                        next.insert(index, event);
                    }
                }
                g.while_(
                    |g| g.load(publish),
                    |g| {
                        g.call("recs_flush_guard_effects", &[]);
                        g.store(publish, g.bool(false));
                        g.capture_and_route_events(&next, publish);
                    },
                );
            });
            return;
        }
        for event in events {
            self.call(&format!("recs_send_{event}"), &[]);
        }
    }

    fn capture_and_route_events(&mut self, events: &[usize], publish: L) {
        let mut batches = Vec::new();
        for event in events {
            let build = self.g(&format!("recs_batch_build_{event}"));
            let batch = self.load(build);
            let empty = self.g(&format!("recs_batch_empty_{event}"));
            self.store(
                build,
                V {
                    v: empty.p,
                    t: batch.t,
                },
            );
            batches.push(batch);
        }
        for (event, batch) in events.iter().zip(batches) {
            let sent = self.call(&format!("recs_send_{event}"), &[batch]);
            let any = self.load(publish);
            let any = self.bor(any, sent);
            self.store(publish, any);
        }
    }

    pub(super) fn invoke_handler(&mut self, handler: DeclId, event: DeclId) {
        let module = self.module;
        let event = event.index();
        if !module.host.events.contains_key(&event) {
            return;
        }
        let id = handler.index();
        self.set_ready(id, false);
        let pbatch = {
            let batch = self.named(&format!("recs_batch_{event}"));
            self.ptr(batch)
        };
        let queue = self.g(&format!("recs_queue_{id}"));
        let count = self.load(self.member(queue, "count"));
        self.scope(|g| {
            let captured = g.let_("captured", count);
            g.for_(
                |g| {
                    let c = g.load(captured);
                    g.ne(c, g.size(0))
                },
                |g| {
                    g.dec(captured);
                },
                |g| {
                    let pointer = g.addr(queue);
                    let raw = g.call("recs_take_event", &[pointer]);
                    let batch = g.cast(raw, pbatch);
                    let plan = &module.host;
                    let attributed = plan.feedback_events.contains(&event);
                    if attributed {
                        let reaction = g.load(g.arrow(batch, "reaction"));
                        g.set("recs_reacting", reaction);
                    }
                    g.profile_begin(super::profile::Series::Work(handler));
                    g.begin_changes(handler);
                    let count = g.load(g.arrow(batch, "count"));
                    g.profile_add(super::profile::EVENT_DELIVERIES, count);
                    let row_feedback = g.event_row_feedback(event);
                    g.range("i", SIZE, g.size(0), count, |g| {
                        let i = g.get("i");
                        let row = g.elem(g.arrow(batch, "rows"), i);
                        let value = if row_feedback {
                            let feedback = g.member(row, "feedback");
                            let epoch = g.load(g.member(feedback, "epoch"));
                            let some = g.ne(epoch, g.u64(0));
                            let reads = g.addr(feedback);
                            let reads = g.select(some, reads, g.null(reads.t));
                            g.set("recs_feedback_row", reads);
                            g.member(row, "value")
                        } else {
                            row
                        };
                        let value = g.addr(value);
                        g.call(&format!("f{id}"), &[value]);
                    });
                    if row_feedback {
                        g.reset_row_feedback();
                    }
                    g.ack_changes(handler);
                    if let Some(groups) = plan.reactions.get(&id) {
                        for group in groups {
                            g.set(&format!("recs_eligible_{group}"), g.bool(false));
                        }
                    }
                    g.publish(handler);
                    if attributed {
                        g.set("recs_reacting", g.u32(0));
                    }
                    g.call(&format!("recs_release_{event}"), &[batch]);
                    g.profile_end();
                },
            );
        });
    }

    fn event_row_feedback(&self, event: usize) -> bool {
        self.module.host.feedback_events.contains(&event) && self.has_row_feedback()
    }

    fn event_guard_row_feedback(&self, event: usize) -> bool {
        self.event_row_feedback(event)
            && self.module.host.events[&event].iter().any(|handler| {
                self.module
                    .host
                    .event_guard_effects
                    .contains(&handler.index())
            })
    }

    pub(super) fn drop_events(&mut self) {
        let module = self.module;
        for (&event, handlers) in &module.host.events {
            let pbatch = {
                let batch = self.named(&format!("recs_batch_{event}"));
                self.ptr(batch)
            };
            for handler in handlers {
                let id = handler.index();
                let queue = self.g(&format!("recs_queue_{id}"));
                self.while_(
                    |g| {
                        let count = g.load(g.member(queue, "count"));
                        g.ne(count, g.size(0))
                    },
                    |g| {
                        let pointer = g.addr(queue);
                        let raw = g.call("recs_take_event", &[pointer]);
                        let batch = g.cast(raw, pbatch);
                        g.call(&format!("recs_release_{event}"), &[batch]);
                    },
                );
                let items = self.load(self.member(queue, "items"));
                let items = self.cast(items, PVOID);
                self.call("free", &[items]);
            }
            let spare = self.get(&format!("recs_batch_spare_{event}"));
            let spare = self.cast(spare, PVOID);
            self.call("free", &[spare]);
        }
    }
}
