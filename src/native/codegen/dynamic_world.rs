//! Emit generation-aware locations and typed storage for mutable archetypes.
use super::c::{C, c_type};
use super::world::{column, entity_array};
use crate::ir::Type;
use crate::native::{commands::Action, world::ColumnUse};

impl C<'_, '_> {
    pub(super) fn dynamic_storage(&mut self) {
        let world = &self.module.world;
        let plan = &self.module.commands;
        for (used, define) in [
            (plan.has_payloads(), "RECS_COMMAND_PAYLOADS"),
            (plan.commands.len() > 1, "RECS_COMMAND_KIND"),
            (
                plan.needs_application_site() || !self.module.host.feedback.is_empty(),
                "RECS_COMMAND_SITE",
            ),
            (self.has_row_feedback(), "RECS_COMMAND_FEEDBACK"),
        ] {
            if used {
                self.line(format_args!("#define {define}"));
            }
        }
        self.out.push_str(include_str!("../runtime/commands.c"));
        self.line(format_args!("enum {{ RECS_RESERVED = UINT32_MAX, RECS_REUSABLE = UINT32_MAX - 1, RECS_RETIRED = UINT32_MAX - 2 }};"));
        let pairs = if plan.has_despawn() && !self.module.relations.is_empty() {
            self.line(format_args!("#define RECS_PAIR_INCIDENCE"));
            " uint64_t pairs[2];"
        } else {
            ""
        };
        let projection = if self.module.host.reconciles_projections() {
            " bool projection_dirty;"
        } else {
            ""
        };
        self.line(format_args!(
            "typedef struct {{ uint32_t generation, table, row;{pairs}{projection} }} recs_slot;"
        ));
        let slots = world.entities.len();
        let packed = pairs.is_empty()
            && projection.is_empty()
            && self.images.array(
                &mut self.out,
                "",
                "recs_slot",
                "recs_initial_slots",
                slots,
                |bytes| {
                    bytes.resize(slots * 12, 0);
                    super::data::fill_rows(bytes, 12, |row, bytes| {
                        let at = world.location(world.entities[row]);
                        bytes[..4].copy_from_slice(&1u32.to_le_bytes());
                        bytes[4..8].copy_from_slice(&(at.table as u32).to_le_bytes());
                        bytes[8..].copy_from_slice(&at.row.to_le_bytes());
                    });
                    Some(())
                },
            );
        if slots != 0 && !packed {
            self.line(format_args!("static recs_slot recs_initial_slots[] = {{"));
            self.indent += 1;
            for &entity in &world.entities {
                let at = world.location(entity);
                self.line(format_args!("{{1, {}, {}}},", at.table, at.row));
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
        self.line(format_args!(
            "static recs_slot *recs_slots = {};",
            self.slot_image()
        ));
        self.line(format_args!("static uint32_t recs_slot_count = {slots};"));
        if self.module.commands.has_spawn() {
            self.line(format_args!(
                "static uint32_t recs_slot_capacity = {slots};"
            ));
            self.line(format_args!("static uint32_t recs_free_slot = UINT32_MAX;"));
        }
        if self.module.commands.needs_lookup() || self.module.world_use.locations {
            self.out.push_str(include_str!("../runtime/location.c"));
        }
        if self.module.commands.has_spawn() {
            self.line(format_args!(
                "#define RECS_SLOT_IMAGE {}",
                self.slot_image()
            ));
            self.out.push_str(include_str!("../runtime/reserve.c"));
        }
        if self.module.commands.has_despawn() {
            let recycle = if self.module.commands.has_spawn() {
                "    slot->row = recs_free_slot;\n    recs_free_slot = index;\n"
            } else {
                "    (void)index;\n"
            };
            self.line(format_args!(
                "static inline void recs_release_slot(recs_slot *slot, uint32_t index) {{"
            ));
            self.out.push_str("    if (slot->generation == UINT32_MAX) {\n        slot->table = RECS_RETIRED;\n        return;\n    }\n    ++slot->generation;\n    slot->table = RECS_REUSABLE;\n");
            self.out.push_str(recycle);
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn dynamic_columns(&mut self, table: usize) {
        let storage = &self.module.world.tables[table];
        let len = storage.entities.len();
        let grows = self.module.commands.grows(table);
        let count_qualifier = if grows || self.module.commands.erases(table) {
            ""
        } else {
            "const "
        };
        self.line(format_args!(
            "static {count_qualifier}uint32_t w{table}_count = {len};"
        ));
        if grows {
            self.line(format_args!("static uint32_t w{table}_capacity = {len};"));
        }
        for ((col, &used), &initial) in storage
            .columns
            .iter()
            .zip(&self.module.world_use.columns[table])
            .zip(&self.module.world_use.initial[table])
        {
            if used == ColumnUse::Unused {
                continue;
            }
            let ty = Type::Record(col.component);
            self.use_type(ty);
            let cty = c_type(ty);
            let name = column(table, col.component);
            let image = if len == 0 {
                "NULL".into()
            } else {
                let image = format!("{name}_image");
                self.column_image(col, &image, "", initial);
                image
            };
            self.line(format_args!("static {cty} *{name} = {image};"));
        }
        if self.module.world_use.entity_arrays[table] || self.module.commands.erases(table) {
            let name = entity_array(table);
            let image = if len == 0 {
                "NULL".into()
            } else {
                let image = format!("{name}_image");
                self.entity_image(table, &image, "");
                image
            };
            self.line(format_args!("static uint64_t *{name} = {image};"));
        }
        if grows {
            self.table_growth(table, len != 0);
        }
    }

    fn table_growth(&mut self, table: usize, image: bool) {
        self.line(format_args!("static __attribute__((cold, noinline)) void recs_grow_table_{table}(const char *site) {{"));
        self.indent += 1;
        self.line(format_args!(
            "if (w{table}_count == UINT32_MAX) recs_storage_error(site);"
        ));
        self.line(format_args!("const uint32_t capacity = (uint32_t)recs_capacity(w{table}_capacity, (size_t)w{table}_count + 1, UINT32_MAX);"));
        for name in Self::dynamic_buffers(self.module, table) {
            let initial = if image {
                format!("{name}_image")
            } else {
                "NULL".into()
            };
            self.line(format_args!(
                "{name} = RECS_GROW({name}, {initial}, w{table}_count, capacity, site);"
            ));
        }
        self.line(format_args!("w{table}_capacity = capacity;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn dynamic_world_drop(&mut self) {
        for (table, storage) in self.module.world.tables.iter().enumerate() {
            for (col, &used) in storage
                .columns
                .iter()
                .zip(&self.module.world_use.columns[table])
            {
                let ty = Type::Record(col.component);
                if used != ColumnUse::Unused && self.module.layouts.get(ty).owned {
                    let name = column(table, col.component);
                    self.line(format_args!(
                        "for (uint32_t row = 0; row < w{table}_count; ++row) {{"
                    ));
                    self.indent += 1;
                    self.drop_value(ty, &format!("{name}[row]"));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
            }
            if self.module.commands.grows(table) {
                for name in Self::dynamic_buffers(self.module, table) {
                    if !storage.entities.is_empty() {
                        self.line(format_args!("if ({name} != {name}_image) free({name});"));
                    } else {
                        self.line(format_args!("free({name});"));
                    }
                }
            }
        }
        if self.module.commands.has_spawn() {
            let image = self.slot_image();
            self.line(format_args!("if (recs_slots != {image}) free(recs_slots);"));
        }
    }

    pub(super) fn dynamic_buffers<'a>(
        module: &'a crate::native::low::Module<'_>,
        table: usize,
    ) -> impl Iterator<Item = String> + 'a {
        module.world.tables[table]
            .columns
            .iter()
            .zip(&module.world_use.columns[table])
            .filter(|&(_, &used)| used != ColumnUse::Unused)
            .map(move |(col, _)| column(table, col.component))
            .chain(
                (module.world_use.entity_arrays[table] || module.commands.erases(table))
                    .then(|| entity_array(table)),
            )
    }

    pub(super) fn uses_column(&self, table: usize, component: crate::syntax::ast::DeclId) -> bool {
        let cols = &self.module.world.tables[table].columns;
        cols.binary_search_by_key(&component.index(), |col| col.component.index())
            .is_ok_and(|index| self.module.world_use.columns[table][index] != ColumnUse::Unused)
    }

    pub(super) fn spawn_row(&mut self, table: usize, action: &Action) {
        let Action::Spawn { defaults, .. } = action else {
            unreachable!()
        };
        self.line(format_args!(
            "if (w{table}_count == w{table}_capacity) recs_grow_table_{table}(cmd.site);"
        ));
        self.line(format_args!("const uint32_t row = w{table}_count++;"));
        for &(component, id) in defaults {
            if self.uses_column(table, component) {
                let ty = Type::Record(component);
                let name = column(table, component);
                let value = self.prepared(id, ty, false);
                self.line(format_args!("{name}[row] = {value};"));
            }
        }
        if self.module.world_use.entity_arrays[table] || self.module.commands.erases(table) {
            let entities = entity_array(table);
            self.line(format_args!("{entities}[row] = cmd.entity;"));
        }
    }

    pub(super) fn publish_row(&mut self, table: usize) {
        self.line(format_args!(
            "recs_slot *slot = &recs_slots[(uint32_t)cmd.entity];"
        ));
        self.line(format_args!("slot->row = row;"));
        self.line(format_args!("slot->table = {table};"));
    }

    fn slot_image(&self) -> &'static str {
        if self.module.world.entities.is_empty() {
            "NULL"
        } else {
            "recs_initial_slots"
        }
    }
}
