//! Typed batches with one payload buffer shared by accepting handlers.
use super::Gen;
use super::cg::*;
use crate::ir::{Known, Type};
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
        let stage_guards = module.host.has_event_guards();
        for (&event, handlers) in &module.host.events {
            let ty = self.rty(Type::Record(DeclId::from_index(event)));
            let row = ty;
            let batch_ty = self.opaque_struct(&format!("recs_batch_{event}"));
            let pbatch = self.ptr(batch_ty);
            let rows = self.array(row, 0);
            let mut fields = vec![("count", SIZE), ("capacity", SIZE)];

            if handlers.len() > 1 {
                fields.push(("readers", SIZE));
            }

            fields.push(("rows", rows));
            self.set_body(batch_ty, &fields);
            let empty = self.global(&format!("recs_batch_empty_{event}"), batch_ty, None);
            self.global(&format!("recs_batch_build_{event}"), pbatch, Some(empty.p));
            self.global(&format!("recs_batch_spare_{event}"), pbatch, None);

            for handler in handlers {
                self.global(&format!("recs_queue_{}", handler.index()), queue, None);
            }
            let grow = format!("recs_grow_batch_{event}");
            self.func(&grow, pbatch, &[pbatch, PCHAR], attr::COLD | attr::NOINLINE);
            self.define(&grow, |g, [batch, site]| {
                let batch = g.spill(batch);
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
                    let count = g.spill(count);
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
                });
                let b = g.load(batch);
                g.set(&format!("recs_batch_build_{event}"), b);
                g.ret(Some(b));
            });
            let emit = format!("recs_emit_{event}");
            self.func(&emit, VOID, &[ty, PCHAR], attr::INLINE);
            self.define(&emit, |g, [value, site]| {
                let build = g.get(&format!("recs_batch_build_{event}"));
                let batch = g.spill(build);
                let count = g.load(g.arrow(build, "count"));
                let capacity = g.load(g.arrow(build, "capacity"));
                let full = g.eq(count, capacity);
                g.if_(full, |g| {
                    let grown = g.call(&grow, &[build, site]);
                    g.store(batch, grown);
                });
                let b = g.load(batch);

                let at = g.post_inc(g.arrow(b, "count"));
                let slot = g.elem(g.arrow(b, "rows"), at);
                g.store(slot, value);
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
        let stage_guards = module.host.has_event_guards();
        for (&event, handlers) in &module.host.events {
            let ty = Type::Record(DeclId::from_index(event));
            let pbatch = {
                let batch = self.named(&format!("recs_batch_{event}"));
                self.ptr(batch)
            };
            self.define(&format!("recs_recycle_{event}"), |g, [batch]| {
                if module.layouts.get(ty).owned {
                    let count = g.load(g.arrow(batch, "count"));
                    g.range(SIZE, g.size(0), count, |g, i| {
                        let row = g.elem(g.arrow(batch, "rows"), i);
                        g.drop_value(ty, row);
                    });
                }
                let exits = (module.dense_queries.values()).any(|plan| {
                    plan.stable() && plan.events[1].is_some_and(|e| e.index() == event)
                });
                if exits {
                    let count = g.load(g.arrow(batch, "count"));
                    let row = module.records[event].start + 1;
                    g.range(SIZE, g.size(0), count, |g, i| {
                        let item = g.elem(g.arrow(batch, "rows"), i);
                        let row = g.load(g.member(item, &format!("m{row}")));
                        g.release_dense(event, row);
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
            self.define(&format!("recs_release_{event}"), |g, [batch]| {
                if handlers.len() > 1 {
                    let readers = g.arrow(batch, "readers");
                    let left = g.dec(readers);
                    let busy = g.ne(left, g.size(0));
                    g.if_(busy, |g| g.ret(None));
                }
                g.call(&format!("recs_recycle_{event}"), &[batch]);
            });
            self.define_with(&format!("recs_send_{event}"), |g, params| {
                let empty = g.g(&format!("recs_batch_empty_{event}"));
                let empty = V {
                    v: empty.p,
                    t: pbatch,
                };
                let batch = if let [batch] = params[..] {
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

                if module
                    .engine
                    .and_then(|engine| engine.id(Known::PlaySound))
                    .is_some_and(|id| id.index() == event)
                {
                    let field = module.records[event].start;
                    let count = g.load(g.arrow(batch, "count"));
                    g.range(SIZE, g.size(0), count, |g, index| {
                        let row = g.elem(g.arrow(batch, "rows"), index);
                        let clip = g.load(g.member(row, &format!("m{field}")));
                        g.call("recs_audio_play", &[clip]);
                    });
                }
                if module.engine_graphics
                    && module
                        .engine
                        .and_then(|e| e.id(Known::SpawnParticleBurst))
                        .is_some_and(|id| id.index() == event)
                {
                    let field = module.records[event].start as usize;
                    let count = g.load(g.arrow(batch, "count"));
                    g.range(SIZE, g.size(0), count, |g, index| {
                        let row = g.elem(g.arrow(batch, "rows"), index);
                        let payload = g.member(row, &format!("m{field}"));
                        let mut args = vec![g.get("recs_elapsed")];
                        for i in 0..11 {
                            let (place, ty) =
                                g.engine_member(module.field_types[field], payload, i);
                            args.push(match i {
                                0 | 2 | 4 => g.engine_record(ty, place, "eng_vec", 3),
                                6 => g.engine_record(ty, place, "eng_color", 3),
                                _ => g.load(place),
                            });
                        }
                        g.call("eng_burst", &args);
                    });
                }
                let readers = g.spill(g.size(0));
                for handler in handlers {
                    let index = handler.index();
                    let function = module.functions[index].as_ref().unwrap();
                    let guarded = function.expression.is_some();
                    let accept = |g: &mut Self| {
                        let span = module.host.works[index].handler.unwrap().2;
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

                        let eligible = g.call(&format!("recs_guard_{index}"), &[]);
                        g.ack_changes(*handler);
                        g.if_(eligible, accept);
                    }
                }
                let count = g.load(readers);
                if handlers.len() > 1 {
                    g.store(g.arrow(batch, "readers"), count);
                }
                let none = g.eq(count, g.size(0));
                g.if_(none, |g| {
                    g.call(&format!("recs_recycle_{event}"), &[batch]);
                });
                if stage_guards {
                    let publishes = handlers
                        .iter()
                        .any(|handler| module.host.works[handler.index()].event_guard);
                    g.ret(Some(g.bool(publishes)));
                }
            });
        }
        if stage_guards {
            self.define("recs_flush_guard_effects", |g, []| {
                g.publish_stages(&module.host.event_guard_stages, false);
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
        if plan.has_event_guards() {
            self.scope(|g| {
                let publish = g.spill(g.bool(false));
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
            let captured = g.spill(count);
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

                    g.profile_begin(super::profile::Series::Work(handler));
                    g.begin_changes(handler);
                    let count = g.load(g.arrow(batch, "count"));
                    g.profile_add(super::profile::EVENT_DELIVERIES, count);
                    g.range(SIZE, g.size(0), count, |g, i| {
                        let row = g.elem(g.arrow(batch, "rows"), i);
                        let value = row;
                        let value = g.addr(value);
                        g.call(&format!("f{id}"), &[value]);
                    });

                    g.ack_changes(handler);
                    if let Some(groups) = plan.works[id].reaction.as_ref() {
                        for group in groups {
                            g.set(&format!("recs_eligible_{group}"), g.bool(false));
                        }
                    }
                    g.publish(handler);

                    g.call(&format!("recs_release_{event}"), &[batch]);
                    g.profile_end();
                },
            );
        });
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
