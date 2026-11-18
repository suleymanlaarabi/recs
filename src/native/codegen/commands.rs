//! Emit the shared command stream and its typed application paths.
use super::c::{C, c_type, location, t};
use super::world::{column, entity_array};
use crate::ir::Type;
use crate::native::{
    commands::{Action, Command, CommandId},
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
                let ty = Type::Record(field.component);
                self.use_type(ty);
                self.line(format_args!("{} c{};", c_type(ty), field.component.index()));
            }
            self.indent -= 1;
            self.line(format_args!("}} recs_payload_{id};"));
            self.line(format_args!("_Static_assert(sizeof(recs_payload_{id}) == {} && _Alignof(recs_payload_{id}) == {}, \"command payload layout\");", command.size, command.align));
            for field in &command.fields {
                self.line(format_args!("_Static_assert(offsetof(recs_payload_{id}, c{}) == {}, \"command payload offset\");", field.component.index(), field.offset));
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
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn apply_command(&mut self, id: usize, command: &Command) {
        match &command.action {
            Action::Spawn { table, .. } if self.module.commands.migrates() => {
                self.archetype_spawn(id, *table, command);
            }
            Action::Spawn { table, .. } => {
                self.spawn_row(*table, &command.action);
                self.apply_fields(id, command, *table, "row", false);
                self.publish_row(*table);
            }
            Action::Replace { tables, .. } => {
                self.live_receiver();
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
                self.mutate_component(id, command, *component, *add);
            }
            Action::Despawn { table } => {
                self.line(format_args!(
                    "recs_slot *slot = recs_live_slot(cmd.entity);"
                ));
                self.line(format_args!("if (slot) {{"));
                self.indent += 1;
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
        if command
            .fields
            .iter()
            .any(|field| field.owned || self.uses_column(table, field.component))
        {
            self.payload_pointer(id);
        }
        for field in &command.fields {
            let ty = Type::Record(field.component);
            let input = format!("payload->c{}", field.component.index());
            if self.uses_column(table, field.component) {
                let output = if self.module.commands.migrates() {
                    self.seed_column(table, field.component, row)
                } else {
                    format!("{}[{row}]", column(table, field.component))
                };
                if replace {
                    self.drop_value(ty, &output);
                }
                self.line(format_args!("{output} = {input};"));
            } else {
                self.drop_value(ty, &input);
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
            self.drop_value(
                Type::Record(field.component),
                &format!("payload->c{}", field.component.index()),
            );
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
        payload: &[(DeclId, Temp)],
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
            for &(component, value) in payload {
                self.line(format_args!(".c{} = {},", component.index(), t(value)));
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
    }

    pub(super) fn publish_commands(&mut self, id: DeclId) {
        if self
            .module
            .host
            .for_work(&self.module.schedule, id)
            .structure
        {
            self.line(format_args!(
                "if (recs_command_count) recs_publish_commands();"
            ));
        }
    }
}
