//! Emit the shared command stream and its typed application paths.
use super::c::{C, c_type, location, t};
use super::world::{column, entity_array};
use crate::ir::Type;
use crate::native::{
    commands::{Action, Command, CommandId, Payload},
    low::Temp,
    world::ColumnUse,
};
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn command_helpers(&mut self) {
        let plan = &self.module.commands;
        for (id, command) in plan.commands.iter().enumerate() {
            if command.fields.is_empty() {
                continue;
            }
            self.line(format_args!("typedef struct {{"));
            self.indent += 1;
            for field in &command.fields {
                let ty = field.key.ty();
                self.use_type(ty);
                self.line(format_args!("{} {};", c_type(ty), field.key.name()));
            }
            self.indent -= 1;
            self.line(format_args!("}} recs_payload_{id};"));
            self.line(format_args!("_Static_assert(sizeof(recs_payload_{id}) == {} && _Alignof(recs_payload_{id}) == {}, \"command payload layout\");", command.size, command.align));
            for field in &command.fields {
                self.line(format_args!("_Static_assert(offsetof(recs_payload_{id}, {}) == {}, \"command payload offset\");", field.key.name(), field.offset));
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
        self.line(format_args!("static void recs_publish_commands(void) {{"));
        self.indent += 1;
        if !self.module.host.feedback.is_empty() {
            self.line(format_args!("recs_write_bindings.membership_count = 0;"));
        }
        if !self.module.projections.is_empty() && plan.has_spawn() {
            self.line(format_args!(
                "recs_grow_projections(recs_slot_count, \"projection storage\");"
            ));
        }
        if !self.module.host.ui_isolated_fields.is_empty() {
            self.line(format_args!("bool ui_model_changed = false;"));
        }
        let cursor = if plan.owns_payloads() {
            "recs_command_next"
        } else {
            self.line(format_args!("size_t cursor = 0;"));
            "cursor"
        };
        self.line(format_args!("do {{"));
        self.indent += 1;
        self.line(format_args!(
            "const recs_command cmd = recs_commands[{cursor}];"
        ));
        if let [command] = plan.commands.as_slice() {
            self.apply_command(0, command);
        } else {
            self.line(format_args!("switch (cmd.kind) {{"));
            self.indent += 1;
            for (id, command) in plan.commands.iter().enumerate() {
                self.line(format_args!("case {id}: {{"));
                self.indent += 1;
                self.apply_command(id, command);
                self.line(format_args!("break;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.line(format_args!("default: __builtin_unreachable();"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.indent -= 1;
        self.line(format_args!("}} while (++{cursor} < recs_command_count);"));
        if plan.owns_payloads() {
            self.line(format_args!("recs_command_next = 0;"));
        }
        self.line(format_args!("recs_command_count = 0;"));
        if plan.has_payloads() {
            self.line(format_args!("recs_payload_used = 0;"));
        }
        if !self.module.projections.is_empty() {
            self.line(format_args!("recs_invalidate_projections();"));
            if !self.module.host.ui_isolated_fields.is_empty() {
                self.line(format_args!(
                    "if (ui_model_changed) recs_ui_model_structure = recs_projection_structure;"
                ));
            }
        }
        if self.module.host.reconciles_projections() {
            self.line(format_args!("recs_reconcile_projections();"));
        }
        if !self.module.host.row_reactions.is_empty() {
            self.line(format_args!("recs_rows_dirty = true;"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn apply_command(&mut self, id: usize, command: &Command) {
        if !self.module.host.ui_isolated_fields.is_empty() {
            let link = self.module.engine.unwrap().ui_row_source.unwrap();
            match &command.action {
                Action::Spawn { table, .. } if self.module.world.tables[*table].contains(link) => {}
                Action::Despawn { .. } => {
                    let rows = self
                        .module
                        .world
                        .tables
                        .iter()
                        .enumerate()
                        .filter(|(_, table)| table.contains(link))
                        .map(|(i, _)| format!("s->table != {i}"))
                        .collect::<Vec<_>>();
                    self.line(format_args!("{{const recs_slot *s = recs_live_slot(cmd.entity); if (s && {}) ui_model_changed = true;}}", rows.join(" && ")));
                }
                _ => self.line(format_args!("ui_model_changed = true;")),
            }
        }
        let mut flags = self.engine_command_mask(command);
        if self.module.pose_tables.is_some() && flags & crate::ir::Engine::LOCAL != 0 {
            // Sticky bit. The precomputed pose table filter is no longer safe.
            flags |= 64;
        }
        if flags & crate::ir::Engine::UI_COLLECTION != 0 {
            self.line(format_args!("ui_rows_touch(cmd.entity);"));
            flags &= !crate::ir::Engine::UI_COLLECTION;
        }
        if flags & crate::ir::Engine::UI_DIRTY != 0 {
            let engine = self.module.engine.unwrap();
            match command.action {
                Action::Replace { .. } => self.line(format_args!("ui_mark_delta(cmd.entity);")),
                Action::Spawn { .. } => self.line(format_args!("ui_mark_structure();")),
                Action::Mutate {
                    component,
                    add: true,
                } if Some(component) == engine.ui_node => {
                    self.line(format_args!("ui_mark_structure();"));
                }
                _ => self.line(format_args!(
                    "if (ui_contains(cmd.entity)) ui_mark_structure();"
                )),
            }
            flags &= !crate::ir::Engine::UI_DIRTY;
        }
        if flags != 0 {
            self.line(format_args!("eng_dirty |= {flags}u;"));
        }
        match &command.action {
            Action::Spawn { table, pairs, .. } => {
                self.prepare_spawn_pairs(id, pairs);
                self.check_spawn_query_feedback(*table, pairs);
                if self.module.commands.migrates() {
                    self.archetype_spawn(id, *table, command);
                } else {
                    self.spawn_row(*table, &command.action);
                    self.apply_fields(id, command, *table, "row", false);
                    self.publish_row(*table);
                    let tracked: Vec<_> = self.change_columns(*table).collect();
                    for component in tracked {
                        self.line(format_args!(
                            "recs_mark_change(&recs_versions_{table}_{component}, row, cmd.site);"
                        ));
                    }
                }
                self.apply_spawn_pairs(pairs);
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
                if let &[table] = tables.as_slice() {
                    self.apply_fields(id, command, table, "slot->row", true);
                } else {
                    self.line(format_args!("switch (slot->table) {{"));
                    self.indent += 1;
                    for &table in tables {
                        self.line(format_args!("case {table}: {{"));
                        self.indent += 1;
                        self.apply_fields(id, command, table, "slot->row", true);
                        self.line(format_args!("break;"));
                        self.indent -= 1;
                        self.line(format_args!("}}"));
                    }
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
            }
            Action::MutationNoop => self.live_receiver(),
            Action::Mutate { component, add } => {
                self.live_receiver();
                self.guard_bound_command(*component);
                if !add {
                    self.cancel_tweens(Some(*component));
                }
                self.check_feedback_composition(
                    "true",
                    &format!(".source = cmd.entity, .table = slot->table, .component = {}, .relation = UINT32_MAX, .add_component = {add}", component.index()),
                );
                if self.module.pose_tables.is_some() && flags & 64 == 0 {
                    // Input snapshots on windows without transforms do not
                    // invalidate the fixed pose table plan.
                    let transform = self.module.engine.unwrap().transform.unwrap();
                    let mask = self
                        .module
                        .world
                        .tables
                        .iter()
                        .map(|t| if t.contains(transform) { "1" } else { "0" })
                        .collect::<Vec<_>>()
                        .join(",");
                    self.line(format_args!(
                        "static const uint8_t has_pose[] = {{{mask}}};"
                    ));
                    self.line(format_args!("if (slot->table < sizeof(has_pose) ? has_pose[slot->table] : recs_key_index(recs_tables[slot->table], {}) != UINT32_MAX) eng_dirty |= 64u;", transform.index()));
                }
                self.line(format_args!("recs_apply_mutation_{id}(cmd, slot);"));
                if self
                    .module
                    .host
                    .projection_membership_components
                    .contains(&component.index())
                {
                    self.line(format_args!("recs_mark_projection_membership(cmd.entity);"));
                }
            }
            Action::Despawn { table } => {
                self.line(format_args!(
                    "recs_slot *slot = recs_live_slot(cmd.entity);"
                ));
                self.line(format_args!("if (slot) {{"));
                self.indent += 1;
                self.cancel_tweens(None);
                self.check_feedback_composition("true", ".source = cmd.entity, .table = slot->table, .component = UINT32_MAX, .relation = UINT32_MAX, .deleted = cmd.entity");
                if self.has_pair_membership_feedback() {
                    self.line(format_args!(
                        "if (recs_reacting) for (uint64_t ref = slot->pairs[1]; ref; ) {{"
                    ));
                    self.indent += 1;
                    self.line(format_args!("const recs_pair *edge = recs_edge_at(ref);"));
                    self.line(format_args!("ref = edge->next[1];"));
                    self.line(format_args!("const uint64_t source = edge->endpoint[0];"));
                    self.check_feedback_composition("source != cmd.entity", ".source = source, .table = recs_slots[(uint32_t)source].table, .component = UINT32_MAX, .relation = UINT32_MAX, .deleted = cmd.entity");
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
                self.check_feedback_membership("true", "UINT32_MAX", "0");
                if let Some(engine) = self.module.engine.filter(|_| self.module.engine_graphics) {
                    let sources = self
                        .module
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
                        .map(|(i, _)| format!("slot->table == {i}"))
                        .collect::<Vec<_>>();
                    if !sources.is_empty() {
                        self.line(format_args!(
                            "if ({}) ui_rows_touch(cmd.entity);",
                            sources.join(" || ")
                        ));
                    }
                }
                self.clear_projection_rows("(uint32_t)cmd.entity");
                if !self.module.relations.is_empty() {
                    self.line(format_args!("recs_unlink_entity(cmd.entity);"));
                }
                if self.module.commands.migrates() {
                    self.line(format_args!(
                        "recs_erase_row(recs_tables[slot->table], slot->row);"
                    ));
                } else if let Some(table) = table {
                    self.line(format_args!("recs_erase_{table}(slot->row);"));
                } else {
                    self.line(format_args!("recs_erase(slot->table, slot->row);"));
                }
                self.line(format_args!(
                    "recs_release_slot(slot, (uint32_t)cmd.entity);"
                ));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
    }

    fn guard_bound_command(&mut self, component: DeclId) {
        let Some(engine) = self.module.engine else {
            return;
        };
        for binding in engine.bindings.iter().filter(|b| b.component == component) {
            let tag = binding.tag;
            let test = if self.module.commands.creates_tables() {
                format!(
                    "recs_key_index(recs_tables[slot->table],{})!=UINT32_MAX",
                    tag.index()
                )
            } else {
                self.module
                    .world
                    .tables
                    .iter()
                    .enumerate()
                    .filter(|(_, table)| table.contains(tag))
                    .map(|(i, _)| format!("slot->table=={i}"))
                    .collect::<Vec<_>>()
                    .join(" || ")
            };
            if !test.is_empty() {
                self.line(format_args!("if ({test}) recs_fail(\"R018\",cmd.site,\"component command conflicts with a bound UI property\");"));
            }
        }
    }

    fn live_receiver(&mut self) {
        self.line(format_args!(
            "recs_slot *slot = recs_live_slot(cmd.entity);"
        ));
        self.line(format_args!("if (!slot) recs_fail(\"N106\", cmd.site, \"component command targets a stale entity handle\");"));
    }

    pub(super) fn apply_fields(
        &mut self,
        id: usize,
        command: &Command,
        table: usize,
        row: &str,
        replace: bool,
    ) {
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
        for (field, component) in fields {
            let ty = field.key.ty();
            let key = component.index();
            if replace {
                self.record_structural_row_write(key, "cmd.entity", "0", "cmd.site");
            }
            if replace && self.module.host.versioned.contains(&key) {
                self.line(format_args!(
                    "recs_mark_change(&recs_versions_{table}_{key}, {row}, cmd.site);"
                ));
            }
            let input = format!("payload->{}", field.key.name());
            if self.uses_column(table, component) {
                let output = if self.module.commands.migrates() {
                    self.seed_column(table, component, row)
                } else {
                    format!("{}[{row}]", column(table, component))
                };
                if replace {
                    self.check_feedback_replacement("true", key, "0", &output);
                    self.drop_value(ty, &output);
                }
                self.line(format_args!("{output} = {input};"));
                if field.owned
                    && matches!(&command.action, Action::Spawn { pairs, .. } if !pairs.is_empty())
                {
                    self.line(format_args!("{input} = ({}){{0}};", c_type(ty)));
                }
            } else {
                self.drop_value(ty, &input);
                if field.owned
                    && matches!(&command.action, Action::Spawn { pairs, .. } if !pairs.is_empty())
                {
                    self.line(format_args!("{input} = ({}){{0}};", c_type(ty)));
                }
            }
        }
    }

    pub(super) fn payload_pointer(&mut self, id: usize) {
        self.line(format_args!(
            "recs_payload_{id} *payload = (void *)(recs_payloads + cmd.payload);"
        ));
    }

    fn despawn(&mut self) {
        for (table, storage) in self.module.world.tables.iter().enumerate() {
            if !self.module.commands.erases(table) {
                continue;
            }
            self.line(format_args!(
                "static inline void recs_erase_{table}(uint32_t row) {{"
            ));
            self.indent += 1;
            self.line(format_args!("const uint32_t last = --w{table}_count;"));
            let tracked: Vec<_> = self.change_columns(table).collect();
            for component in tracked {
                self.line(format_args!(
                    "recs_erase_change_row(&recs_versions_{table}_{component}, row, last);"
                ));
            }
            for (col, &used) in storage
                .columns
                .iter()
                .zip(&self.module.world_use.columns[table])
            {
                if used != ColumnUse::Unused {
                    let ty = Type::Record(col.component);
                    let name = column(table, col.component);
                    self.drop_value(ty, &format!("{name}[row]"));
                }
            }
            self.line(format_args!("if (row != last) {{"));
            self.indent += 1;
            for name in Self::dynamic_buffers(self.module, table) {
                self.line(format_args!("{name}[row] = {name}[last];"));
            }
            let entities = entity_array(table);
            self.line(format_args!(
                "recs_slots[(uint32_t){entities}[row]].row = row;"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if self.module.commands.has_dynamic_despawn() {
            self.line(format_args!(
                "static inline void recs_erase(uint32_t table, uint32_t row) {{"
            ));
            self.indent += 1;
            self.line(format_args!("switch (table) {{"));
            self.indent += 1;
            for table in 0..self.module.world.tables.len() {
                self.line(format_args!(
                    "case {table}: recs_erase_{table}(row); return;"
                ));
            }
            self.line(format_args!("default: __builtin_unreachable();"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn discard_commands(&mut self) {
        self.line(format_args!("static size_t recs_command_next;"));
        self.line(format_args!("static void recs_discard_commands(void) {{"));
        self.indent += 1;
        self.line(format_args!(
            "for (; recs_command_next < recs_command_count; ++recs_command_next) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            "const recs_command cmd = recs_commands[recs_command_next];"
        ));
        let commands = &self.module.commands.commands;
        if let [command] = commands.as_slice() {
            self.drop_payload(0, command);
        } else {
            self.line(format_args!("switch (cmd.kind) {{"));
            self.indent += 1;
            for (id, command) in commands.iter().enumerate() {
                if !command.fields.iter().any(|field| field.owned) {
                    continue;
                }
                self.line(format_args!("case {id}: {{"));
                self.indent += 1;
                self.drop_payload(id, command);
                self.line(format_args!("break;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.release_command_buffers();
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn drop_payload(&mut self, id: usize, command: &Command) {
        self.payload_pointer(id);
        for field in command.fields.iter().filter(|field| field.owned) {
            self.drop_value(field.key.ty(), &format!("payload->{}", field.key.name()));
        }
    }

    pub(super) fn release_command_buffers(&mut self) {
        self.line(format_args!("free(recs_commands);"));
        if self.module.commands.has_payloads() {
            self.line(format_args!("free(recs_payloads);"));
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
        let command = &self.module.commands.commands[id.0];
        let site = location(self.source, &self.lines, span);
        let entity = if let Some(target) = target {
            if let Some(out) = out {
                self.line(format_args!("{} = 0;", t(out)));
            }
            t(target)
        } else {
            let out = t(out.expect("spawn result"));
            self.line(format_args!("{out} = recs_reserve({site});"));
            out
        };
        if payload.is_empty() {
            self.line(format_args!("recs_append({}, {entity}, 0, {site});", id.0));
        } else {
            let enqueue = format!(
                "recs_enqueue({}, {entity}, {}, {}, {site})",
                id.0, command.size, command.align
            );
            let id = id.0;
            self.line(format_args!(
                "*(recs_payload_{id} *){enqueue} = (recs_payload_{id}) {{"
            ));
            self.indent += 1;
            for &(key, value) in payload {
                self.line(format_args!(".{} = {},", key.name(), t(value)));
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
    }

    pub(super) fn publish_commands(&mut self, id: DeclId) {
        let stages = self.module.host.for_work(&self.module.schedule, id);
        self.publish_stage_commands(stages);
    }

    pub(super) fn publish_stage_commands(&mut self, stages: &crate::native::publication::Stages) {
        if !stages.structure {
            return;
        }
        if stages.structure_derives.is_empty() {
            self.line(format_args!(
                "if (recs_command_count) recs_publish_commands();"
            ));
            return;
        }
        self.line(format_args!("if (recs_command_count) {{"));
        self.indent += 1;
        self.line(format_args!("recs_publish_commands();"));
        for id in &stages.structure_derives {
            self.invalidate_derivation(*id);
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }
}
