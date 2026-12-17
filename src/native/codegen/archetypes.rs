//! Emit compiled types and seed tables for worlds whose composition can change.
use super::c::{C, c_type};
use super::world::{column, entity_array};
use crate::ir::Type;
use crate::native::commands::{Action, Command};
use crate::syntax::ast::DeclId;
use std::collections::BTreeSet;

fn signature_hash(signature: &[DeclId]) -> u64 {
    signature.iter().fold(0, |hash, &key| hash ^ key_hash(key))
}

fn key_hash(key: DeclId) -> u64 {
    let value = key.index() as u64 + 1;
    let value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

impl C<'_, '_> {
    pub(super) fn archetype_storage(&mut self) {
        if self.module.commands.has_despawn() {
            self.line(format_args!("#define RECS_ARCHETYPE_DESPAWN"));
        }
        let creates_tables = self.module.commands.creates_tables();
        if creates_tables {
            self.line(format_args!("#define RECS_RUNTIME_ARCHETYPES"));
        }
        self.out.push_str(include_str!("../runtime/archetypes.c"));
        let world = &self.module.world;
        let mut keys: BTreeSet<_> = world
            .tables
            .iter()
            .flat_map(|table| table.signature.iter().map(|key| key.index()))
            .collect();
        keys.extend(self.module.commands.commands.iter().filter_map(
            |command| match command.action {
                Action::Mutate { component, .. } => Some(component.index()),
                _ => None,
            },
        ));
        for index in keys {
            let component = DeclId::from_index(index);
            let ops = if self.stores_component(component) {
                self.column_operations(component);
                format!("&recs_ops_{index}")
            } else {
                "NULL".into()
            };
            let hash = if creates_tables {
                format!("UINT64_C({}), ", key_hash(component))
            } else {
                String::new()
            };
            let tracked = self.module.host.versioned.contains(&index);
            let mut observation = String::new();
            if self.migrating_changes() {
                observation = format!(", {tracked}");
                if self.change_addresses() {
                    let stride = if self.change_address_for(index) {
                        format!("sizeof({})", c_type(Type::Record(component)))
                    } else {
                        "0".into()
                    };
                    observation.push_str(&format!(", {stride}"));
                }
            }
            self.line(format_args!(
                "static const recs_key recs_key_{index} = {{ {index}, {hash}{ops}{observation} }};"
            ));
        }

        for (id, table) in world.tables.iter().enumerate() {
            let len = table.entities.len();
            let entities = if len == 0 {
                "NULL".into()
            } else {
                let name = entity_array(id);
                self.entity_image(id, &name, "");
                name
            };
            let mut columns = table
                .columns
                .iter()
                .zip(&self.module.world_use.initial[id])
                .peekable();
            let mut images = Vec::with_capacity(table.signature.len());
            for &component in &table.signature {
                if let Some(&(col, &initial)) = columns.peek()
                    && col.component == component
                {
                    columns.next();
                    if len != 0 && self.stores_component(component) {
                        let name = column(id, component);
                        self.column_image(col, &name, "", initial);
                        images.push(name);
                        continue;
                    }
                }
                images.push("NULL".into());
            }
            let width = table.signature.len();
            let entries = if width > 0 {
                self.line(format_args!("static recs_entry recs_entries_{id}[] = {{"));
                self.indent += 1;
                for (&key, image) in table.signature.iter().zip(images) {
                    let mut versions = String::new();
                    if self.migrating_changes() {
                        let resource = key.index();
                        versions = if self.module.host.versioned.contains(&resource) {
                            format!(", &recs_versions_{id}_{resource}")
                        } else {
                            ", NULL".into()
                        };
                    }
                    self.line(format_args!(
                        "{{ &recs_key_{}, {image}, {image}{versions} }},",
                        key.index()
                    ));
                }
                self.indent -= 1;
                self.line(format_args!("}};"));
                format!("recs_entries_{id}")
            } else {
                "NULL".into()
            };
            let (owned, plain): (Vec<_>, Vec<_>) = table
                .signature
                .iter()
                .enumerate()
                .filter(|&(_, &key)| self.stores_component(key))
                .map(|(index, &key)| (index, self.module.layouts.get(Type::Record(key)).owned))
                .partition(|&(_, owned)| owned);
            let stored_count = owned.len() + plain.len();
            let owned_count = owned.len();
            let columns = if stored_count == 0 {
                "NULL".into()
            } else {
                let name = format!("recs_columns_{id}");
                self.line(format_args!("static const uint32_t {name}[] = {{"));
                self.indent += 1;
                for (index, _) in owned.into_iter().chain(plain) {
                    self.line(format_args!("{index},"));
                }
                self.indent -= 1;
                self.line(format_args!("}};"));
                name
            };
            let hash = if creates_tables {
                format!("UINT64_C({}), ", signature_hash(&table.signature))
            } else {
                String::new()
            };
            let observation = if self.migrating_changes() {
                let tracked: Vec<_> = table
                    .signature
                    .iter()
                    .enumerate()
                    .filter_map(|(index, key)| {
                        self.module
                            .host
                            .versioned
                            .contains(&key.index())
                            .then_some(index)
                    })
                    .collect();
                let count = tracked.len();
                let indices = if count == 0 {
                    "NULL".into()
                } else {
                    let name = format!("recs_version_columns_{id}");
                    let indices = tracked
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.line(format_args!(
                        "static const uint32_t {name}[] = {{ {indices} }};"
                    ));
                    name
                };
                format!(", .tracked = {count}, .version_columns = {indices}")
            } else {
                String::new()
            };
            self.line(format_args!("static recs_table recs_table_{id} = {{ {id}, {len}, {len}, {width}, {stored_count}, {owned_count}, {hash}{entities}, {entities}, {entries}, {columns}{observation} }};"));
        }
        let count = world.tables.len();
        assert_ne!(count, 0, "a migration needs an entity or spawn table");
        let tables = if creates_tables {
            "*recs_table_image"
        } else {
            "*const recs_tables"
        };
        self.line(format_args!("static recs_table {tables}[] = {{"));
        self.indent += 1;
        for id in 0..count {
            self.line(format_args!("&recs_table_{id},"));
        }
        self.indent -= 1;
        self.line(format_args!("}};"));
        if creates_tables {
            self.line(format_args!(
                "static recs_table **recs_tables = recs_table_image;"
            ));
            self.line(format_args!(
                "static uint32_t recs_table_count = {count}, recs_table_capacity = {count};"
            ));
            self.signature_image();
        }
        self.archetype_queries();
        if creates_tables {
            self.out.push_str(include_str!("../runtime/transitions.c"));
        }
    }

    fn signature_image(&mut self) {
        let world = &self.module.world;
        let capacity = (world.tables.len() * 2).next_power_of_two().max(16);
        let mut slots = vec![None; capacity];
        for (id, table) in world.tables.iter().enumerate() {
            let mut slot = signature_hash(&table.signature) as usize & (capacity - 1);
            while slots[slot].is_some() {
                slot = (slot + 1) & (capacity - 1);
            }
            slots[slot] = Some(id);
        }
        self.line(format_args!(
            "static recs_table *recs_signature_image[{capacity}] = {{"
        ));
        self.indent += 1;
        for (slot, id) in slots.into_iter().enumerate() {
            if let Some(id) = id {
                self.line(format_args!("[{slot}] = &recs_table_{id},"));
            }
        }
        self.indent -= 1;
        self.line(format_args!("}};"));
        self.line(format_args!(
            "static recs_table **recs_signatures = recs_signature_image;"
        ));
        self.line(format_args!(
            "static size_t recs_signature_capacity = {capacity};"
        ));
    }

    pub(super) fn stores_component(&self, component: DeclId) -> bool {
        self.module.world_use.migration_columns[component.index()]
    }

    fn column_operations(&mut self, component: DeclId) {
        let index = component.index();
        let ty = Type::Record(component);
        self.use_type(ty);
        let cty = c_type(ty);
        self.line(format_args!("static void *recs_grow_{index}(void *base, const void *image, uint32_t count, uint32_t capacity, const char *site) {{"));
        self.indent += 1;
        self.line(format_args!(
            "return RECS_GROW(({cty} *)base, image, count, capacity, site);"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("static void recs_move_{index}(void *to, uint32_t row, const void *from, uint32_t old) {{"));
        self.indent += 1;
        self.line(format_args!(
            "(({cty} *)to)[row] = ((const {cty} *)from)[old];"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
        // A transfer with hole filling always uses two distinct archetypes.
        self.line(format_args!("static void recs_move_fill_{index}(void *restrict to, uint32_t row, void *restrict from, uint32_t old, uint32_t last) {{"));
        self.indent += 1;
        self.line(format_args!("{cty} *source = from;"));
        self.line(format_args!("(({cty} *)to)[row] = source[old];"));
        self.line(format_args!("source[old] = source[last];"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        let drop = if self.module.layouts.get(ty).owned {
            self.line(format_args!(
                "static void recs_drop_{index}(void *base, uint32_t row) {{"
            ));
            self.indent += 1;
            self.drop_value(ty, &format!("(({cty} *)base)[row]"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            format!("recs_drop_{index}")
        } else {
            "NULL".into()
        };
        self.line(format_args!("static const recs_column_ops recs_ops_{index} = {{ recs_grow_{index}, recs_move_{index}, recs_move_fill_{index}, {drop} }};"));
    }

    pub(super) fn seed_column(&self, table: usize, component: DeclId, row: &str) -> String {
        let index = self.module.world.tables[table]
            .signature_index(component)
            .unwrap();
        let ty = c_type(Type::Record(component));
        format!("(({ty} *)recs_entries_{table}[{index}].base)[{row}]")
    }

    pub(super) fn archetype_route(&mut self, component: DeclId, address: bool) {
        let id = component.index();
        let ty = Type::Record(component);
        let cty = c_type(ty);
        let (result, missing) = if address {
            self.use_type(ty);
            (
                format!("{}{cty} *", self.column_qualifier(component)),
                "NULL",
            )
        } else {
            ("bool".into(), "false")
        };
        let bind = self.module.host.point_version_components.contains(&id);
        let outputs = if bind {
            ", recs_changed_column **versions, uint32_t *row"
        } else {
            ""
        };
        let fixed = self.module.commands.fixed_membership(component);
        let inline = if fixed {
            "__attribute__((always_inline)) "
        } else {
            ""
        };
        let args = if bind { ", versions, row" } else { "" };
        self.line(format_args!(
            "static inline {result} recs_at_{id}(const recs_slot *slot{outputs});"
        ));
        self.line(format_args!(
            "static inline {inline}{result} recs_find_{id}(uint64_t entity{outputs}) {{"
        ));
        self.line(format_args!(
            "    const recs_slot *slot = recs_live_slot(entity);"
        ));
        self.line(format_args!(
            "    return slot ? recs_at_{id}(slot{args}) : {missing};"
        ));
        self.line(format_args!("}}"));
        self.line(format_args!(
            "static inline {inline}{result} recs_at_{id}(const recs_slot *slot{outputs}) {{"
        ));
        self.indent += 1;
        if self.fixed_archetype_route(component, address, bind) {
            self.indent -= 1;
            self.line(format_args!("}}"));
            return;
        }
        self.line(format_args!(
            "const recs_table *table = recs_tables[slot->table];"
        ));
        self.line(format_args!(
            "const uint32_t index = recs_key_index(table, {id});"
        ));
        if address {
            if bind {
                self.line(format_args!("if (index == UINT32_MAX) return NULL;"));
                self.line(format_args!(
                    "const recs_entry *entry = &table->entries[index];"
                ));
                self.line(format_args!(
                    "if (versions) {{ *versions = entry->versions; *row = slot->row; }}"
                ));
                self.line(format_args!("return ({cty} *)entry->base + slot->row;"));
            } else {
                self.line(format_args!("return index == UINT32_MAX ? NULL : ({cty} *)table->entries[index].base + slot->row;"));
            }
        } else {
            self.line(format_args!("return index != UINT32_MAX;"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn fixed_archetype_route(&mut self, component: DeclId, address: bool, bind: bool) -> bool {
        let world = &self.module.world;
        let fallback = self.module.commands.creates_tables()
            && !self.module.commands.fixed_membership(component);
        let count = world.tables.len();
        let matches = world.tables.iter().enumerate().filter_map(|(id, table)| {
            table
                .signature_index(component)
                .ok()
                .map(|column| (id, column))
        });
        if !address && world.tables.len() <= 64 {
            let mask = matches.fold(0u64, |mask, (id, _)| mask | (1 << id));
            self.line(format_args!(
                "if (slot->table < {count}) return (UINT64_C({mask}) >> slot->table) & 1;"
            ));
            if !fallback {
                self.line(format_args!("return false;"));
            }
            return !fallback;
        }
        let matches: Vec<_> = matches.collect();
        if matches.len() > 4 || !address {
            // Column offsets stay valid when the backing arrays grow.
            self.line(format_args!("if (slot->table < {count}) {{"));
            self.indent += 1;
            let width = world
                .tables
                .iter()
                .map(|t| t.signature.len())
                .max()
                .unwrap_or(0);
            let word = if width <= 255 {
                "uint8_t"
            } else if width <= 65535 {
                "uint16_t"
            } else {
                "uint32_t"
            };
            self.line(format_args!("static const {word} columns[{count}] = {{"));
            for (table, column) in matches {
                self.line(format_args!("[{table}] = {},", column + 1));
            }
            self.line(format_args!("}};"));
            if address {
                let ty = c_type(Type::Record(component));
                self.line(format_args!(
                    "const uint32_t offset = columns[slot->table];"
                ));
                self.line(format_args!("if (!offset) return NULL;"));
                self.line(format_args!(
                    "const recs_entry *entry = &recs_tables[slot->table]->entries[offset - 1];"
                ));
                if bind {
                    self.line(format_args!(
                        "if (versions) {{ *versions = entry->versions; *row = slot->row; }}"
                    ));
                }
                self.line(format_args!("return ({ty} *)entry->base + slot->row;"));
            } else {
                self.line(format_args!("return columns[slot->table] != 0;"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
            if !fallback {
                let missing = if address { "NULL" } else { "false" };
                self.line(format_args!("return {missing};"));
            }
            return !fallback;
        }
        let ty = c_type(Type::Record(component));
        self.line(format_args!("switch (slot->table) {{"));
        self.indent += 1;
        for (table, column) in matches {
            self.line(format_args!("case {table}:"));
            self.indent += 1;
            if bind {
                let key = component.index();
                self.line(format_args!("if (versions) {{ *versions = &recs_versions_{table}_{key}; *row = slot->row; }}"));
            }
            self.line(format_args!(
                "return ({ty} *)recs_entries_{table}[{column}].base + slot->row;"
            ));
            self.indent -= 1;
        }
        if fallback {
            self.line(format_args!(
                "default: if (slot->table < {count}) return NULL;"
            ));
        } else {
            self.line(format_args!("default: return NULL;"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        !fallback
    }

    pub(super) fn archetype_spawn(&mut self, id: usize, table: usize, command: &Command) {
        let Action::Spawn { defaults, .. } = &command.action else {
            unreachable!()
        };
        self.line(format_args!(
            "const uint32_t row = recs_append_row(&recs_table_{table}, cmd.entity, cmd.site);"
        ));
        for &(component, value) in defaults {
            if self.stores_component(component) {
                let value = self.prepared(value, Type::Record(component), false);
                let out = self.seed_column(table, component, "row");
                self.line(format_args!("{out} = {value};"));
            }
        }
        self.apply_fields(id, command, table, "row", false);
        self.publish_row(table);
        let tracked: Vec<_> = self.change_columns(table).collect();
        for component in tracked {
            self.line(format_args!(
                "recs_mark_change(&recs_versions_{table}_{component}, row, cmd.site);"
            ));
        }
    }

    pub(super) fn archetype_drop(&mut self) {
        if self.module.commands.creates_tables() {
            self.line(format_args!("recs_drop_archetypes();"));
        } else {
            self.line(format_args!("for (size_t i = 0; i < sizeof(recs_tables) / sizeof(*recs_tables); ++i) recs_drop_table(recs_tables[i]);"));
        }
        if self.module.commands.has_spawn() {
            self.line(format_args!(
                "if (recs_slots != RECS_SLOT_IMAGE) free(recs_slots);"
            ));
        }
    }
}
