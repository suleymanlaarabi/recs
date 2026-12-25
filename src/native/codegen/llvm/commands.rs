//! The shared command stream and its typed application paths.
use super::Gen;
use super::cg::*;
use crate::native::{
    commands::{Action, Command, CommandId, Payload},
    low::Temp,
    publication::Stages,
};
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    pub(super) fn command_helpers(&mut self) {
        let module = self.module;
        let plan = &module.commands;
        if plan.commands.is_empty() {
            return;
        }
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
        self.migration_helpers();
        self.batch_helpers();
        if plan.owns_payloads() {
            self.discard_commands();
        }
        self.func("recs_publish_commands", VOID, &[], 0);
        self.define("recs_publish_commands", |g, []| {
            if !module.projections.is_empty() && plan.has_spawn() {
                let count = g.get("recs_slot_count");
                let what = g.cstr("projection storage");
                g.call("recs_grow_projections", &[count, what]);
            }
            let ui_model = module
                .host
                .isolates_ui_fields()
                .then(|| g.spill(g.bool(false)));
            let cursor = if plan.owns_payloads() {
                g.g("recs_command_next")
            } else {
                g.spill(g.size(0))
            };
            let command = g.named("recs_command");
            g.do_while(
                |g| {
                    let commands = g.get("recs_commands");
                    let at = g.load(cursor);
                    let value = g.load(g.index(commands, at));
                    let cmd = g.temp(command);
                    g.store(cmd, value);
                    if let [command] = plan.commands.as_slice() {
                        g.try_batch(0, command, cursor);
                        g.apply_command(0, command, cmd, ui_model);
                    } else {
                        let kind = g.load(g.member(cmd, "kind"));
                        let s = g.switch(kind);
                        for (id, command) in plan.commands.iter().enumerate() {
                            g.case(&s, id as i128);
                            g.scope(|g| {
                                g.try_batch(id, command, cursor);
                                g.apply_command(id, command, cmd, ui_model)
                            });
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
                if let Some(changed) = ui_model {
                    let changed = g.load(changed);
                    g.if_(changed, |g| {
                        let structure = g.get("recs_projection_structure");
                        g.set("recs_ui_model_structure", structure);
                    });
                }
            }
            if module.host.reconciles_projections() {
                g.call("recs_reconcile_projections", &[]);
            }
            if module.host.has_row_reactions() {
                g.set("recs_rows_dirty", g.bool(true));
            }
        });
    }

    fn apply_command(&mut self, id: usize, command: &Command, cmd: L, ui_model: Option<L>) {
        let module = self.module;
        if let Some(ui_model) = ui_model {
            let link = module.engine.unwrap().ui_row_source.unwrap();
            match &command.action {
                Action::Spawn { table, .. } if module.world.tables[*table].contains(link) => {}
                Action::Despawn => {
                    let entity = self.field(cmd, "entity");
                    let slot = self.call("recs_live_slot", &[entity]);
                    let live = self.ne(slot, self.null(slot.t));
                    let changed = self.and(live, |g| {
                        let table = g.slot_table(slot);
                        let mut outside = g.bool(true);
                        for (i, storage) in module.world.tables.iter().enumerate() {
                            if storage.contains(link) {
                                let other = g.ne(table, g.u32(i as u64));
                                outside = g.band(outside, other);
                            }
                        }
                        outside
                    });
                    self.if_(changed, |g| g.store(ui_model, g.bool(true)));
                }
                _ => self.store(ui_model, self.bool(true)),
            }
        }
        let mut flags = self.engine_command_mask(command);
        if module.pose_tables.is_some() && flags & crate::ir::Engine::LOCAL != 0 {
            // Sticky bit. The precomputed pose table filter is no longer safe.
            flags |= 64;
        }
        if flags & crate::ir::Engine::UI_COLLECTION != 0 {
            let entity = self.field(cmd, "entity");
            self.call("ui_rows_touch", &[entity]);
            flags &= !crate::ir::Engine::UI_COLLECTION;
        }
        if flags & crate::ir::Engine::UI_DIRTY != 0 {
            let engine = module.engine.unwrap();
            match command.action {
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
                    let entity = self.field(cmd, "entity");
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
                let payload = self.prepare_spawn_pairs(id, pairs, cmd);
                self.archetype_spawn(id, *table, command, cmd);
                self.apply_spawn_pairs(pairs, cmd, payload);
                let entity = self.field(cmd, "entity");
                self.touch_dense_spawn(*table, entity);
                if self.audio_table(*table) {
                    self.audio_touch(entity, true, false);
                }
            }
            Action::Pair { .. } => self.apply_pair_command(id, command, cmd),
            Action::Mutate { component, add } => {
                let slot = self.live_receiver(cmd);
                self.guard_bound_command(*component, cmd, slot);
                if !add {
                    self.cancel_tweens(Some(*component), self.field(cmd, "entity"));
                }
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
                    let table = self.slot_table(slot);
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
                let value = self.load(cmd);
                self.call(&format!("recs_apply_mutation_{id}"), &[value, slot]);
                let entity = self.field(cmd, "entity");
                self.touch_dense_mutation(*component, entity);
                if let Some(engine) = module.engine.filter(|_| module.uses_spatial_audio()) {
                    if Some(*component) == engine.transform
                        || Some(*component) == engine.spatial_sound
                    {
                        self.audio_touch(entity, Some(*component) == engine.spatial_sound, !add);
                    }
                    if Some(*component) == engine.audio_listener {
                        self.audio_touch(entity, *add, false);
                    }
                }
                if module
                    .host
                    .projection_membership_components
                    .contains(&component.index())
                {
                    let entity = self.field(cmd, "entity");
                    self.call("recs_mark_projection_membership", &[entity]);
                }
            }
            Action::Despawn => {
                let entity = self.field(cmd, "entity");
                let slot = self.call("recs_live_slot", &[entity]);
                let live = self.ne(slot, self.null(slot.t));
                self.if_(live, |g| g.despawn_command(entity, slot));
            }
        }
    }

    fn despawn_command(&mut self, entity: V, slot: V) {
        let module = self.module;
        self.cancel_tweens(None, entity);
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
                let table = self.slot_table(slot);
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
        let row = self.slot_row(slot);
        let table = self.slot_table(slot);
        let storage = self.table_at(table);
        self.call("recs_erase_row", &[storage, row]);
        let index = self.cast(entity, U32);
        self.touch_dense_despawn(entity);
        if module.uses_spatial_audio() {
            self.audio_touch(entity, false, true);
        }
        self.call("recs_release_slot", &[slot, index]);
    }

    fn guard_bound_command(&mut self, component: DeclId, cmd: L, slot: V) {
        let module = self.module;
        let Some(engine) = module.engine else {
            return;
        };
        for binding in engine.bindings.iter().filter(|b| b.component == component) {
            let tag = binding.tag;
            let table = self.slot_table(slot);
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
                let site = self.field(cmd, "site");
                self.fail_at(
                    test,
                    "R018",
                    "component command conflicts with a bound UI property",
                    site,
                );
            }
        }
    }

    fn live_receiver(&mut self, cmd: L) -> V {
        let entity = self.field(cmd, "entity");
        let slot = self.call("recs_live_slot", &[entity]);
        let stale = self.eq(slot, self.null(slot.t));
        let site = self.field(cmd, "site");
        self.fail_at(
            stale,
            "N106",
            "component command targets a stale entity handle",
            site,
        );
        slot
    }

    /// `recs_mark_change(&recs_versions_{table}_{component}, row, site)`
    pub(super) fn mark_change(&mut self, table: usize, component: usize, row: V, site: V) {
        let versions = self.g(&format!("recs_versions_{table}_{component}"));
        let versions = self.addr(versions);
        self.call("recs_mark_change", &[versions, row, site]);
    }

    pub(super) fn apply_fields(
        &mut self,
        id: usize,
        command: &Command,
        table: usize,
        row: V,
        cmd: L,
    ) {
        let fields = command.fields.iter().filter_map(|field| match field.key {
            Payload::Component(key) => Some((field, DeclId::from_index(key))),
            _ => None,
        });
        let mut payload = None;
        let spawn_pairs =
            matches!(&command.action, Action::Spawn { pairs, .. } if !pairs.is_empty());
        for (field, component) in fields {
            let ty = field.key.ty();
            if !field.owned && !self.uses_column(table, component) {
                continue;
            }
            let payload = *payload.get_or_insert_with(|| self.payload_pointer(id, cmd));
            let input = self.arrow(payload, &field.key.name());
            if self.uses_column(table, component) {
                let output = self.seed_column(table, component, row);
                self.copy(output, input);
            } else {
                self.drop_value(ty, input);
            }
            if field.owned && spawn_pairs {
                self.clear(input);
            }
        }
    }

    /// `(recs_payload_{id} *)(recs_payloads + cmd.payload)`
    pub(super) fn payload_pointer(&mut self, id: usize, cmd: L) -> V {
        let payloads = self.get("recs_payloads");
        let offset = self.field(cmd, "payload");
        let at = self.index(payloads, offset);
        let at = self.addr(at);
        let ty = self.named(&format!("recs_payload_{id}"));
        let pointer = self.ptr(ty);
        self.cast(at, pointer)
    }

    fn discard_commands(&mut self) {
        let module = self.module;
        self.global("recs_command_next", SIZE, None);
        self.func("recs_discard_commands", VOID, &[], 0);
        let command = self.named("recs_command");
        self.define("recs_discard_commands", |g, []| {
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
                    let cmd = g.temp(command);
                    g.store(cmd, value);
                    let commands = &module.commands.commands;
                    if let [command] = commands.as_slice() {
                        g.drop_payload(0, command, cmd);
                    } else {
                        let kind = g.load(g.member(cmd, "kind"));
                        let s = g.switch(kind);
                        for (id, command) in commands.iter().enumerate() {
                            if !command.fields.iter().any(|field| field.owned) {
                                continue;
                            }
                            g.case(&s, id as i128);
                            g.scope(|g| g.drop_payload(id, command, cmd));
                            g.brk();
                        }
                        g.end_switch(s);
                    }
                },
            );
            g.release_command_buffers();
        });
    }

    fn drop_payload(&mut self, id: usize, command: &Command, cmd: L) {
        let payload = self.payload_pointer(id, cmd);
        for field in command.fields.iter().filter(|field| field.owned) {
            let place = self.arrow(payload, &field.key.name());
            self.drop_value(field.key.ty(), place);
        }
    }

    pub(super) fn release_command_buffers(&mut self) {
        let commands = self.get("recs_commands");
        let commands = self.cast(commands, PVOID);
        self.call("free", &[commands]);
        if self.batches_moves() {
            let rows = self.get("recs_batch_rows");
            let rows = self.cast(rows, PVOID);
            self.call("free", &[rows]);
        }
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
