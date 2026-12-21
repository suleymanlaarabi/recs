//! The shared command stream and its typed application paths.
use super::super::bindings::{column, entity_array};
use super::Gen;
use super::cg::*;
use super::dynamic_world::dynamic_buffers;
use crate::ir::Type;
use crate::native::{
    commands::{Action, Command, CommandId, Payload},
    low::Temp,
    publication::Stages,
    world::ColumnUse,
};
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    pub(super) fn command_helpers(&mut self) {
        let module = self.module;
        let plan = &module.commands;
        for (id, command) in plan.commands.iter().enumerate() {
            if command.fields.is_empty() {
                continue;
            }
            let fields: Vec<_> = command
                .fields
                .iter()
                .map(|field| (field.key.name(), self.rty(field.key.ty())))
                .collect();
            let named: Vec<_> = fields
                .iter()
                .map(|(name, ty)| (name.as_str(), *ty))
                .collect();
            let ty = self.struct_ty(&format!("recs_payload_{id}"), &named);
            assert_eq!(
                (self.size_of(ty), self.align_of(ty)),
                (command.size, command.align),
                "command payload layout"
            );
            for field in &command.fields {
                assert_eq!(
                    self.offset_of(ty, &field.key.name()),
                    field.offset,
                    "command payload offset"
                );
            }
        }
        if plan.migrates() {
            self.migration_helpers();
        } else if plan.has_despawn() {
            self.despawn();
        }
        if plan.owns_payloads() {
            self.discard_commands();
        }
        self.func("recs_publish_commands", VOID, &[], 0);
        self.define("recs_publish_commands", &[], |g| {
            if !module.host.feedback.is_empty() {
                let bindings = g.g("recs_write_bindings");
                g.store(g.member(bindings, "membership_count"), g.size(0));
            }
            if !module.projections.is_empty() && plan.has_spawn() {
                let count = g.get("recs_slot_count");
                let what = g.cstr("projection storage");
                g.call("recs_grow_projections", &[count, what]);
            }
            if !module.host.ui_isolated_fields.is_empty() {
                g.let_("ui_model_changed", g.bool(false));
            }
            let cursor = if plan.owns_payloads() {
                g.g("recs_command_next")
            } else {
                g.let_("cursor", g.size(0))
            };
            let command = g.named("recs_command");
            g.do_while(
                |g| {
                    let commands = g.get("recs_commands");
                    let at = g.load(cursor);
                    let value = g.load(g.index(commands, at));
                    let cmd = g.local("cmd", command);
                    g.store(cmd, value);
                    if let [command] = plan.commands.as_slice() {
                        g.apply_command(0, command);
                    } else {
                        let kind = g.load(g.member(cmd, "kind"));
                        let s = g.switch(kind);
                        for (id, command) in plan.commands.iter().enumerate() {
                            g.case(&s, id as i128);
                            g.scope(|g| g.apply_command(id, command));
                            g.brk();
                        }
                        g.default(&s);
                        g.unreachable();
                        g.end_switch(s);
                    }
                },
                |g| {
                    let next = g.inc(cursor);
                    g.lt(next, g.get("recs_command_count"))
                },
            );
            g.commit_dense_queries();
            if g.profile.is_some() {
                let applied = g.load(cursor);
                g.profile_add(super::profile::COMMANDS, applied);
            }
            if plan.owns_payloads() {
                g.store(cursor, g.size(0));
            }
            g.set("recs_command_count", g.size(0));
            if plan.has_payloads() {
                g.set("recs_payload_used", g.size(0));
            }
            if !module.projections.is_empty() {
                g.call("recs_invalidate_projections", &[]);
                if !module.host.ui_isolated_fields.is_empty() {
                    let changed = g.get("ui_model_changed");
                    g.if_(changed, |g| {
                        let structure = g.get("recs_projection_structure");
                        g.set("recs_ui_model_structure", structure);
                    });
                }
            }
            if module.host.reconciles_projections() {
                g.call("recs_reconcile_projections", &[]);
            }
            if !module.host.row_reactions.is_empty() {
                g.set("recs_rows_dirty", g.bool(true));
            }
        });
    }

    /// `cmd.field`
    pub(super) fn cmd(&self, field: &str) -> V {
        let cmd = self.var("cmd");
        self.load(self.member(cmd, field))
    }

    /// `slot->field`
    pub(super) fn slot_field(&self, field: &str) -> V {
        let slot = self.get("slot");
        self.load(self.arrow(slot, field))
    }

    fn apply_command(&mut self, id: usize, command: &Command) {
        let module = self.module;
        if !module.host.ui_isolated_fields.is_empty() {
            let link = module.engine.unwrap().ui_row_source.unwrap();
            match &command.action {
                Action::Spawn { table, .. } if module.world.tables[*table].contains(link) => {}
                Action::Despawn { .. } => {
                    let entity = self.cmd("entity");
                    let slot = self.call("recs_live_slot", &[entity]);
                    let live = self.ne(slot, self.null(slot.t));
                    let changed = self.and(live, |g| {
                        let table = g.load(g.arrow(slot, "table"));
                        let mut outside = g.bool(true);
                        for (i, storage) in module.world.tables.iter().enumerate() {
                            if storage.contains(link) {
                                let other = g.ne(table, g.u32(i as u64));
                                outside = g.band(outside, other);
                            }
                        }
                        outside
                    });
                    self.if_(changed, |g| g.set("ui_model_changed", g.bool(true)));
                }
                _ => self.set("ui_model_changed", self.bool(true)),
            }
        }
        let mut flags = self.engine_command_mask(command);
        if module.pose_tables.is_some() && flags & crate::ir::Engine::LOCAL != 0 {
            // Sticky bit. The precomputed pose table filter is no longer safe.
            flags |= 64;
        }
        if flags & crate::ir::Engine::UI_COLLECTION != 0 {
            let entity = self.cmd("entity");
            self.call("ui_rows_touch", &[entity]);
            flags &= !crate::ir::Engine::UI_COLLECTION;
        }
        if flags & crate::ir::Engine::UI_DIRTY != 0 {
            let engine = module.engine.unwrap();
            match command.action {
                Action::Replace { .. } => {
                    let entity = self.cmd("entity");
                    self.call("ui_mark_delta", &[entity]);
                }
                Action::Spawn { .. } => {
                    self.call("ui_mark_structure", &[]);
                }
                Action::Mutate {
                    component,
                    add: true,
                } if Some(component) == engine.ui_node => {
                    self.call("ui_mark_structure", &[]);
                }
                _ => {
                    let entity = self.cmd("entity");
                    let contained = self.call("ui_contains", &[entity]);
                    self.if_(contained, |g| {
                        g.call("ui_mark_structure", &[]);
                    });
                }
            }
            flags &= !crate::ir::Engine::UI_DIRTY;
        }
        if flags != 0 {
            let dirty = self.g("eng_dirty");
            let flags = self.u32(flags.into());
            self.compound(Arith::Or, dirty, flags);
        }
        match &command.action {
            Action::Spawn { table, pairs, .. } => {
                self.prepare_spawn_pairs(id, pairs);
                self.check_spawn_query_feedback(*table, pairs);
                if module.commands.migrates() {
                    self.archetype_spawn(id, *table, command);
                } else {
                    self.spawn_row(*table, &command.action);
                    let row = self.get("row");
                    self.apply_fields(id, command, *table, row, false);
                    self.publish_row(*table);
                    let tracked: Vec<_> = self.change_columns(*table).collect();
                    for component in tracked {
                        self.mark_change(*table, component, row);
                    }
                }
                self.apply_spawn_pairs(pairs);
                self.touch_dense_spawn(*table, self.cmd("entity"));
            }
            Action::Pair { .. } => self.apply_pair_command(id, command),
            Action::Replace { tables, .. } => {
                self.live_receiver();
                for field in &command.fields {
                    if let Payload::Component(key) = field.key {
                        self.guard_bound_command(DeclId::from_index(key));
                    }
                }
                if command.fields.is_empty() {
                    return;
                }
                let row = self.slot_field("row");
                if let &[table] = tables.as_slice() {
                    self.apply_fields(id, command, table, row, true);
                } else {
                    let table = self.slot_field("table");
                    let s = self.switch(table);
                    for &table in tables {
                        self.case(&s, table as i128);
                        self.scope(|g| g.apply_fields(id, command, table, row, true));
                        self.brk();
                    }
                    self.end_switch(s);
                }
            }
            Action::MutationNoop => self.live_receiver(),
            Action::Mutate { component, add } => {
                self.live_receiver();
                self.guard_bound_command(*component);
                if !add {
                    self.cancel_tweens(Some(*component));
                }
                let change = [
                    ("source", self.cmd("entity")),
                    ("table", self.slot_field("table")),
                    ("component", self.u32(component.index() as u64)),
                    ("relation", self.u32(u32::MAX.into())),
                    ("add_component", self.bool(*add)),
                ];
                let yes = self.bool(true);
                self.check_feedback_composition(yes, &change);
                if module.pose_tables.is_some() && flags & 64 == 0 {
                    // Input snapshots on windows without transforms do not
                    // invalidate the fixed pose table plan.
                    let transform = module.engine.unwrap().transform.unwrap();
                    let mask: Vec<u8> = module
                        .world
                        .tables
                        .iter()
                        .map(|t| u8::from(t.contains(transform)))
                        .collect();
                    let name = format!("recs_has_pose_{id}");
                    let has_pose = self.table_global(&name, U8, &mask, true);
                    let table = self.slot_field("table");
                    let known = self.lt(table, self.u32(mask.len() as u64));
                    let posed = self.ternary(
                        known,
                        |g| {
                            let v = g.load(g.elem(has_pose, table));
                            g.ne(v, g.u8(0))
                        },
                        |g| {
                            let tables = g.decay(g.g("recs_tables"));
                            let storage = g.load(g.index(tables, table));
                            let key = g.u32(transform.index() as u64);
                            let index = g.call("recs_key_index", &[storage, key]);
                            g.ne(index, g.u32(u32::MAX.into()))
                        },
                    );
                    self.if_(posed, |g| {
                        let dirty = g.g("eng_dirty");
                        let bit = g.u32(64);
                        g.compound(Arith::Or, dirty, bit);
                    });
                }
                let cmd = self.load(self.var("cmd"));
                let slot = self.get("slot");
                self.call(&format!("recs_apply_mutation_{id}"), &[cmd, slot]);
                self.touch_dense_mutation(*component, self.cmd("entity"));
                if module
                    .host
                    .projection_membership_components
                    .contains(&component.index())
                {
                    let entity = self.cmd("entity");
                    self.call("recs_mark_projection_membership", &[entity]);
                }
            }
            Action::Despawn { table } => {
                let entity = self.cmd("entity");
                let slot = self.call("recs_live_slot", &[entity]);
                self.let_("slot", slot);
                let live = self.ne(slot, self.null(slot.t));
                self.if_(live, |g| g.despawn_command(*table));
            }
        }
    }

    fn despawn_command(&mut self, table: Option<usize>) {
        let module = self.module;
        let entity = self.cmd("entity");
        let slot = self.get("slot");
        self.cancel_tweens(None);
        let change = [
            ("source", entity),
            ("table", self.slot_field("table")),
            ("component", self.u32(u32::MAX.into())),
            ("relation", self.u32(u32::MAX.into())),
            ("deleted", entity),
        ];
        let yes = self.bool(true);
        self.check_feedback_composition(yes, &change);
        if self.has_pair_membership_feedback() {
            let reacting = self.get("recs_reacting");
            let reacting = self.ne(reacting, self.u32(0));
            self.if_(reacting, |g| {
                let first = g.load(g.elem(g.arrow(slot, "pairs"), g.u32(1)));
                let edge_ref = g.let_("ref", first);
                g.while_(
                    |g| {
                        let r = g.load(edge_ref);
                        g.ne(r, g.u64(0))
                    },
                    |g| {
                        let r = g.load(edge_ref);
                        let edge = g.call("recs_edge_at", &[r]);
                        let next = g.load(g.elem(g.arrow(edge, "next"), g.u32(1)));
                        g.store(edge_ref, next);
                        let source = g.load(g.elem(g.arrow(edge, "endpoint"), g.u32(0)));
                        let slots = g.get("recs_slots");
                        let index = g.cast(source, U32);
                        let table = g.load(g.member(g.index(slots, index), "table"));
                        let other = g.ne(source, entity);
                        let change = [
                            ("source", source),
                            ("table", table),
                            ("component", g.u32(u32::MAX.into())),
                            ("relation", g.u32(u32::MAX.into())),
                            ("deleted", entity),
                        ];
                        g.check_feedback_composition(other, &change);
                    },
                );
            });
        }
        let yes = self.bool(true);
        let resource = self.u32(u32::MAX.into());
        let target = self.u64(0);
        self.check_feedback_membership(yes, resource, target);
        if let Some(engine) = module.engine.filter(|_| module.engine_graphics) {
            let sources: Vec<_> = module
                .world
                .tables
                .iter()
                .enumerate()
                .filter(|(_, table)| {
                    table.signature.iter().any(|id| {
                        engine.resources.get(id).copied().unwrap_or(0)
                            & crate::ir::Engine::UI_COLLECTION
                            != 0
                    })
                })
                .map(|(i, _)| i)
                .collect();
            if !sources.is_empty() {
                let table = self.slot_field("table");
                let mut any = self.bool(false);
                for i in sources {
                    let same = self.eq(table, self.u32(i as u64));
                    any = self.bor(any, same);
                }
                self.if_(any, |g| {
                    g.call("ui_rows_touch", &[entity]);
                });
            }
        }
        let index = self.cast(entity, U32);
        self.clear_projection_rows(index);
        if !module.relations.is_empty() {
            self.call("recs_unlink_entity", &[entity]);
        }
        let row = self.slot_field("row");
        if module.commands.migrates() {
            let table = self.slot_field("table");
            let storage = self.table_at(table);
            self.call("recs_erase_row", &[storage, row]);
        } else if let Some(table) = table {
            self.call(&format!("recs_erase_{table}"), &[row]);
        } else {
            let table = self.slot_field("table");
            self.call("recs_erase", &[table, row]);
        }
        let index = self.cast(entity, U32);
        self.touch_dense_despawn(entity);
        self.call("recs_release_slot", &[slot, index]);
    }

    fn guard_bound_command(&mut self, component: DeclId) {
        let module = self.module;
        let Some(engine) = module.engine else {
            return;
        };
        for binding in engine.bindings.iter().filter(|b| b.component == component) {
            let tag = binding.tag;
            let table = self.slot_field("table");
            let test = if module.commands.creates_tables() {
                let tables = self.decay(self.g("recs_tables"));
                let storage = self.load(self.index(tables, table));
                let key = self.u32(tag.index() as u64);
                let key = self.call("recs_key_index", &[storage, key]);
                Some(self.ne(key, self.u32(u32::MAX.into())))
            } else {
                let mut test = None;
                for (i, storage) in module.world.tables.iter().enumerate() {
                    if storage.contains(tag) {
                        let same = self.eq(table, self.u32(i as u64));
                        test = Some(match test {
                            Some(any) => self.bor(any, same),
                            None => same,
                        });
                    }
                }
                test
            };
            if let Some(test) = test {
                let site = self.cmd("site");
                self.fail_at(
                    test,
                    "R018",
                    "component command conflicts with a bound UI property",
                    site,
                );
            }
        }
    }

    fn live_receiver(&mut self) {
        let entity = self.cmd("entity");
        let slot = self.call("recs_live_slot", &[entity]);
        self.let_("slot", slot);
        let stale = self.eq(slot, self.null(slot.t));
        let site = self.cmd("site");
        self.fail_at(
            stale,
            "N106",
            "component command targets a stale entity handle",
            site,
        );
    }

    /// `recs_mark_change(&recs_versions_{table}_{component}, row, cmd.site)`
    pub(super) fn mark_change(&mut self, table: usize, component: usize, row: V) {
        let versions = self.g(&format!("recs_versions_{table}_{component}"));
        let versions = self.addr(versions);
        let site = self.cmd("site");
        self.call("recs_mark_change", &[versions, row, site]);
    }

    pub(super) fn apply_fields(
        &mut self,
        id: usize,
        command: &Command,
        table: usize,
        row: V,
        replace: bool,
    ) {
        let module = self.module;
        let fields = command.fields.iter().filter_map(|field| match field.key {
            Payload::Component(key) => Some((field, DeclId::from_index(key))),
            _ => None,
        });
        if fields
            .clone()
            .any(|(field, component)| field.owned || self.uses_column(table, component))
        {
            self.payload_pointer(id);
        }
        let spawn_pairs =
            matches!(&command.action, Action::Spawn { pairs, .. } if !pairs.is_empty());
        for (field, component) in fields {
            let ty = field.key.ty();
            let key = component.index();
            if replace {
                let entity = self.cmd("entity");
                let target = self.u64(0);
                let site = self.cmd("site");
                self.record_structural_row_write(key, entity, target, site);
            }
            if replace && module.host.versioned.contains(&key) {
                self.mark_change(table, key, row);
            }
            if !field.owned && !self.uses_column(table, component) {
                continue;
            }
            let payload = self.get("payload");
            let input = self.arrow(payload, &field.key.name());
            if self.uses_column(table, component) {
                let output = if module.commands.migrates() {
                    self.seed_column(table, component, row)
                } else {
                    let column = self.g(&column(table, component));
                    self.elem(column, row)
                };
                if replace {
                    let yes = self.bool(true);
                    let target = self.u64(0);
                    self.check_feedback_replacement(yes, key, target, output);
                    self.drop_value(ty, output);
                }
                self.copy(output, input);
            } else {
                self.drop_value(ty, input);
            }
            if field.owned && spawn_pairs {
                self.clear(input);
            }
        }
    }

    /// `recs_payload_{id} *payload = recs_payloads + cmd.payload;`
    pub(super) fn payload_pointer(&mut self, id: usize) {
        let payloads = self.get("recs_payloads");
        let offset = self.cmd("payload");
        let at = self.index(payloads, offset);
        let at = self.addr(at);
        let ty = self.named(&format!("recs_payload_{id}"));
        let pointer = self.ptr(ty);
        let at = self.cast(at, pointer);
        self.let_("payload", at);
    }

    fn despawn(&mut self) {
        let module = self.module;
        for (table, storage) in module.world.tables.iter().enumerate() {
            if !module.commands.erases(table) {
                continue;
            }
            let name = format!("recs_erase_{table}");
            self.func(&name, VOID, &[U32], attr::INLINE);
            self.define(&name, &["row"], |g| {
                let row = g.get("row");
                let count = g.g(&format!("w{table}_count"));
                let last = g.dec(count);
                let tracked: Vec<_> = g.change_columns(table).collect();
                for component in tracked {
                    let versions = g.g(&format!("recs_versions_{table}_{component}"));
                    let versions = g.addr(versions);
                    g.call("recs_erase_change_row", &[versions, row, last]);
                }
                for (col, &used) in storage.columns.iter().zip(&module.world_use.columns[table]) {
                    if used != ColumnUse::Unused {
                        let ty = Type::Record(col.component);
                        let column = g.g(&column(table, col.component));
                        g.drop_value(ty, g.elem(column, row));
                    }
                }
                let moved = g.ne(row, last);
                g.if_(moved, |g| {
                    for name in dynamic_buffers(module, table) {
                        let buffer = g.g(&name);
                        g.copy(g.elem(buffer, row), g.elem(buffer, last));
                    }
                    let entities = g.g(&entity_array(table));
                    let entity = g.load(g.elem(entities, row));
                    let index = g.cast(entity, U32);
                    let slots = g.get("recs_slots");
                    g.store(g.member(g.index(slots, index), "row"), row);
                });
            });
        }
        if module.commands.has_dynamic_despawn() {
            self.func("recs_erase", VOID, &[U32, U32], attr::INLINE);
            self.define("recs_erase", &["table", "row"], |g| {
                let table = g.get("table");
                let row = g.get("row");
                let s = g.switch(table);
                for table in 0..module.world.tables.len() {
                    g.case(&s, table as i128);
                    g.call(&format!("recs_erase_{table}"), &[row]);
                    g.ret(None);
                }
                g.default(&s);
                g.unreachable();
                g.end_switch(s);
            });
        }
    }

    fn discard_commands(&mut self) {
        let module = self.module;
        self.global("recs_command_next", SIZE, None);
        self.func("recs_discard_commands", VOID, &[], 0);
        let command = self.named("recs_command");
        self.define("recs_discard_commands", &[], |g| {
            let next = g.g("recs_command_next");
            g.for_(
                |g| {
                    let n = g.load(next);
                    g.lt(n, g.get("recs_command_count"))
                },
                |g| {
                    g.inc(next);
                },
                |g| {
                    let commands = g.get("recs_commands");
                    let at = g.load(next);
                    let value = g.load(g.index(commands, at));
                    let cmd = g.local("cmd", command);
                    g.store(cmd, value);
                    let commands = &module.commands.commands;
                    if let [command] = commands.as_slice() {
                        g.drop_payload(0, command);
                    } else {
                        let kind = g.load(g.member(cmd, "kind"));
                        let s = g.switch(kind);
                        for (id, command) in commands.iter().enumerate() {
                            if !command.fields.iter().any(|field| field.owned) {
                                continue;
                            }
                            g.case(&s, id as i128);
                            g.scope(|g| g.drop_payload(id, command));
                            g.brk();
                        }
                        g.end_switch(s);
                    }
                },
            );
            g.release_command_buffers();
        });
    }

    fn drop_payload(&mut self, id: usize, command: &Command) {
        self.payload_pointer(id);
        let payload = self.get("payload");
        for field in command.fields.iter().filter(|field| field.owned) {
            let place = self.arrow(payload, &field.key.name());
            self.drop_value(field.key.ty(), place);
        }
    }

    pub(super) fn release_command_buffers(&mut self) {
        let commands = self.get("recs_commands");
        let commands = self.cast(commands, PVOID);
        self.call("free", &[commands]);
        if self.module.commands.has_payloads() {
            let payloads = self.get("recs_payloads");
            let payloads = self.cast(payloads, PVOID);
            self.call("free", &[payloads]);
        }
    }

    pub(super) fn enqueue_command(
        &mut self,
        id: CommandId,
        out: Option<Temp>,
        target: Option<Temp>,
        payload: &[(Payload, Temp)],
        span: Span,
    ) {
        let site = self.location(span);
        let entity = if let Some(target) = target {
            if let Some(out) = out {
                self.put(out, self.u64(0));
            }
            self.tv(target)
        } else {
            let out = out.expect("spawn result");
            let entity = self.call("recs_reserve", &[site]);
            self.put(out, entity);
            self.tv(out)
        };
        let kind = self.u32(id.0 as u64);
        if payload.is_empty() {
            let offset = self.size(0);
            self.call("recs_append", &[kind, entity, offset, site]);
            return;
        }
        let place = self.enqueue_payload(id, entity, site);
        self.clear(place);
        for &(key, value) in payload {
            let field = self.member(place, &key.name());
            let value = self.tv(value);
            self.assign(field, value);
        }
    }

    pub(super) fn enqueue_payload(&mut self, id: CommandId, entity: V, site: V) -> L {
        let command = &self.module.commands.commands[id.0];
        let size = self.size(command.size);
        let align = self.size(command.align);
        let kind = self.u32(id.0 as u64);
        let at = self.call("recs_enqueue", &[kind, entity, size, align, site]);
        let ty = self.named(&format!("recs_payload_{}", id.0));
        let pointer = self.ptr(ty);
        let at = self.cast(at, pointer);
        self.deref(at)
    }

    pub(super) fn publish_commands(&mut self, id: DeclId) {
        let stages = self.module.host.for_work(&self.module.schedule, id);
        self.publish_stage_commands(stages);
    }

    pub(super) fn publish_stage_commands(&mut self, stages: &Stages) {
        if !stages.structure {
            return;
        }
        let count = self.get("recs_command_count");
        let pending = self.ne(count, self.size(0));
        self.if_(pending, |g| {
            g.call("recs_publish_commands", &[]);
            for id in &stages.structure_derives {
                g.invalidate_derivation(*id);
            }
            let mut events: Vec<_> = g
                .module
                .dense_queries
                .values()
                .flat_map(|plan| plan.events.into_iter().flatten().map(|event| event.index()))
                .collect();
            events.sort_unstable();
            g.publish_events(&events);
        });
    }
}
