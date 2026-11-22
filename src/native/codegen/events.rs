//! Emit typed batches with one payload buffer shared by accepting handlers.
use super::c::{C, c_type, location, t};
use crate::ir::Type;
use crate::native::low::Temp;
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn event_storage(&mut self) {
        if self.module.host.events.is_empty() {
            return;
        }
        self.out.push_str(include_str!("../runtime/events.c"));
        for (&event, handlers) in &self.module.host.events {
            let ty = Type::Record(DeclId::from_index(event));
            self.use_type(ty);
            let ty = c_type(ty);
            self.line(format_args!("typedef struct {{"));
            self.indent += 1;
            self.line(format_args!("size_t count, capacity;"));
            if handlers.len() > 1 {
                self.line(format_args!("size_t readers;"));
            }
            self.line(format_args!("{ty} rows[];"));
            self.indent -= 1;
            self.line(format_args!("}} recs_batch_{event};"));
            self.line(format_args!(
                "static recs_batch_{event} recs_batch_empty_{event};"
            ));
            self.line(format_args!(
                "static recs_batch_{event} *recs_batch_build_{event} = &recs_batch_empty_{event};"
            ));
            self.line(format_args!(
                "static recs_batch_{event} *recs_batch_spare_{event};"
            ));
            for handler in handlers {
                self.line(format_args!(
                    "static recs_event_queue recs_queue_{};",
                    handler.index()
                ));
            }
            self.line(format_args!("static __attribute__((cold, noinline)) recs_batch_{event} *recs_grow_batch_{event}(recs_batch_{event} *batch, const char *site) {{"));
            self.indent += 1;
            self.line(format_args!("if (batch == &recs_batch_empty_{event}) {{"));
            self.indent += 1;
            self.line(format_args!("batch = recs_batch_spare_{event};"));
            self.line(format_args!("recs_batch_spare_{event} = NULL;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!(
                "if (!batch || batch->count == batch->capacity) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "const size_t limit = (PTRDIFF_MAX - sizeof(*batch)) / sizeof(batch->rows[0]);"
            ));
            self.line(format_args!(
                "const size_t count = batch ? batch->count : 0;"
            ));
            self.line(format_args!(
                "if (count >= limit) recs_storage_error(site);"
            ));
            self.line(format_args!("const size_t capacity = recs_capacity(batch ? batch->capacity : 0, count + 1, limit);"));
            self.line(format_args!(
                "batch = realloc(batch, sizeof(*batch) + capacity * sizeof(batch->rows[0]));"
            ));
            self.line(format_args!("if (!batch) recs_storage_error(site);"));
            self.line(format_args!("batch->count = count;"));
            self.line(format_args!("batch->capacity = capacity;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("recs_batch_build_{event} = batch;"));
            self.line(format_args!("return batch;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!(
                "static inline void recs_emit_{event}({ty} value, const char *site) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "recs_batch_{event} *batch = recs_batch_build_{event};"
            ));
            self.line(format_args!("if (__builtin_expect(batch->count == batch->capacity, 0)) batch = recs_grow_batch_{event}(batch, site);"));
            self.line(format_args!("batch->rows[batch->count++] = value;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn event_routes(&mut self) {
        let stage_guards = !self.module.host.event_guard_effects.is_empty();
        for (&event, handlers) in &self.module.host.events {
            let ty = Type::Record(DeclId::from_index(event));
            self.line(format_args!(
                "static void recs_recycle_{event}(recs_batch_{event} *batch) {{"
            ));
            self.indent += 1;
            if self.module.layouts.get(ty).owned {
                self.line(format_args!("for (size_t i = 0; i < batch->count; ++i) {{"));
                self.indent += 1;
                self.drop_value(ty, "batch->rows[i]");
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.line(format_args!("batch->count = 0;"));
            self.line(format_args!(
                "recs_batch_{event} *spare = recs_batch_spare_{event};"
            ));
            self.line(format_args!(
                "if (spare && spare->capacity >= batch->capacity) {{"
            ));
            self.indent += 1;
            self.line(format_args!("free(batch);"));
            self.indent -= 1;
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.line(format_args!("free(spare);"));
            self.line(format_args!("recs_batch_spare_{event} = batch;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!(
                "static inline void recs_release_{event}(recs_batch_{event} *batch) {{"
            ));
            self.indent += 1;
            if handlers.len() > 1 {
                self.line(format_args!("if (--batch->readers) return;"));
            }
            self.line(format_args!("recs_recycle_{event}(batch);"));
            self.indent -= 1;
            self.line(format_args!("}}"));

            if stage_guards {
                self.line(format_args!(
                    "static bool recs_send_{event}(recs_batch_{event} *batch) {{"
                ));
            } else {
                self.line(format_args!("static void recs_send_{event}(void) {{"));
            }
            self.indent += 1;
            if stage_guards {
                self.line(format_args!(
                    "if (batch == &recs_batch_empty_{event}) return false;"
                ));
            } else {
                self.line(format_args!(
                    "recs_batch_{event} *batch = recs_batch_build_{event};"
                ));
                self.line(format_args!("if (!batch->count) return;"));
                self.line(format_args!(
                    "recs_batch_build_{event} = &recs_batch_empty_{event};"
                ));
            }
            self.line(format_args!("size_t readers = 0;"));
            for handler in handlers {
                let index = handler.index();
                let function = self.module.functions[index].as_ref().unwrap();
                let guarded = function.expression.is_some();
                if guarded {
                    if self.module.host.activation_handles_condition(index) {
                        self.line(format_args!("if (recs_active_{index}) {{"));
                    } else {
                        self.begin_changes(*handler);
                        self.line(format_args!(
                            "const bool eligible_{index} = recs_guard_{index}();"
                        ));
                        self.ack_changes(*handler);
                        self.line(format_args!("if (eligible_{index}) {{"));
                    }
                    self.indent += 1;
                }
                let span = self.module.host.handlers[&index].2;
                let site = location(self.source, &self.lines, span);
                self.line(format_args!(
                    "recs_queue_event(&recs_queue_{index}, batch, {site});"
                ));
                self.set_ready(index, true);
                self.line(format_args!("++readers;"));
                if guarded {
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
            }
            if handlers.len() > 1 {
                self.line(format_args!("batch->readers = readers;"));
            }
            self.line(format_args!("if (!readers) recs_recycle_{event}(batch);"));
            if stage_guards {
                let publishes = handlers.iter().any(|handler| {
                    self.module
                        .host
                        .event_guard_effects
                        .contains(&handler.index())
                });
                self.line(format_args!("return {publishes};"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if stage_guards {
            self.line(format_args!(
                "static void recs_flush_guard_effects(void) {{"
            ));
            self.indent += 1;
            self.publish_stages(&self.module.host.event_guard_stages, false);
            self.indent -= 1;
            self.line(format_args!("}}"));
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
        let ty = c_type(Type::Record(event));
        let site = location(self.source, &self.lines, span);
        let values = if args.is_empty() {
            "0".into()
        } else {
            args.iter()
                .map(|&arg| t(arg))
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.line(format_args!(
            "recs_emit_{id}(({ty}){{ {values} }}, {site});"
        ));
    }

    pub(super) fn publish_events(&mut self, events: &[usize]) {
        if events.is_empty() {
            return;
        }
        let plan = &self.module.host;
        if !plan.event_guard_effects.is_empty() {
            self.line(format_args!("{{"));
            self.indent += 1;
            self.line(format_args!("bool publish_guards = false;"));
            self.capture_and_route_events(events);
            let mut next = plan.event_guard_stages.events.clone();
            for &event in &plan.transition.events {
                if let Err(index) = next.binary_search(&event) {
                    next.insert(index, event);
                }
            }
            self.line(format_args!("while (publish_guards) {{"));
            self.indent += 1;
            self.line(format_args!("recs_flush_guard_effects();"));
            self.line(format_args!("publish_guards = false;"));
            self.capture_and_route_events(&next);
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            return;
        }
        for event in events {
            self.line(format_args!("recs_send_{event}();"));
        }
    }

    fn capture_and_route_events(&mut self, events: &[usize]) {
        for event in events {
            self.line(format_args!(
                "recs_batch_{event} *batch_{event} = recs_batch_build_{event};"
            ));
            self.line(format_args!(
                "recs_batch_build_{event} = &recs_batch_empty_{event};"
            ));
        }
        for event in events {
            self.line(format_args!(
                "publish_guards |= recs_send_{event}(batch_{event});"
            ));
        }
    }

    pub(super) fn invoke_handler(&mut self, handler: DeclId, event: DeclId) {
        let event = event.index();
        if !self.module.host.events.contains_key(&event) {
            return;
        }
        let id = handler.index();
        self.set_ready(id, false);
        self.line(format_args!(
            "for (size_t captured = recs_queue_{id}.count; captured; --captured) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            "recs_batch_{event} *batch = recs_take_event(&recs_queue_{id});"
        ));
        let plan = &self.module.host;
        if plan.feedback.contains(&id) {
            self.line(format_args!("recs_reacting = UINT32_C({});", id + 1));
        }
        self.begin_changes(handler);
        self.line(format_args!(
            "for (size_t i = 0; i < batch->count; ++i) f{id}(&batch->rows[i]);"
        ));
        self.ack_changes(handler);
        if let Some(groups) = plan.reactions.get(&id) {
            for group in groups {
                self.line(format_args!("recs_eligible_{group} = false;"));
            }
        }
        self.publish(handler);
        if plan.feedback.contains(&id) {
            self.line(format_args!("recs_reacting = 0;"));
        }
        self.line(format_args!("recs_release_{event}(batch);"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn drop_events(&mut self) {
        for (&event, handlers) in &self.module.host.events {
            for handler in handlers {
                let id = handler.index();
                self.line(format_args!("while (recs_queue_{id}.count) recs_release_{event}(recs_take_event(&recs_queue_{id}));"));
                self.line(format_args!("free(recs_queue_{id}.items);"));
            }
            self.line(format_args!("free(recs_batch_spare_{event});"));
        }
    }
}
