//! Generation-aware locations, the command queue and typed storage for
//! mutable archetypes.
use super::super::bindings::{column, entity_array};
use super::super::data;
use super::Gen;
use super::cg::*;
use crate::ir::Type;
use crate::native::{commands::Action, world::ColumnUse};
use crate::syntax::ast::DeclId;

pub(super) const RESERVED: u64 = u32::MAX as u64;
pub(super) const REUSABLE: u64 = u32::MAX as u64 - 1;
pub(super) const RETIRED: u64 = u32::MAX as u64 - 2;
const PTRDIFF_MAX: u64 = i64::MAX as u64;

impl Gen<'_> {
    pub(super) fn dynamic_storage(&mut self) {
        let module = self.module;
        let world = &module.world;
        let plan = &module.commands;
        self.command_queue();
        let mut fields = vec![("generation", U32), ("table", U32), ("row", U32)];
        let pairs = plan.has_despawn() && !module.relations.is_empty();
        let pair_refs = self.array(U64, 2);
        if pairs {
            fields.push(("pairs", pair_refs));
        }
        if module.host.reconciles_projections() {
            fields.push(("projection_dirty", BOOL));
        }
        let slot = self.struct_ty("recs_slot", &fields);
        let pslot = self.ptr(slot);
        let slots = world.entities.len();
        let image = if slots == 0 {
            self.null(pslot).v
        } else {
            let stride = self.size_of(slot) as usize;
            let mut bytes = vec![0; slots * stride];
            data::fill_rows(&mut bytes, stride, |row, bytes| {
                let at = world.location(world.entities[row]);
                bytes[..4].copy_from_slice(&1u32.to_le_bytes());
                bytes[4..8].copy_from_slice(&(at.table as u32).to_le_bytes());
                bytes[8..12].copy_from_slice(&at.row.to_le_bytes());
            });
            self.table_global("recs_initial_slots", slot, &bytes, false)
                .p
        };
        self.global("recs_slots", pslot, Some(image));
        let count = self.u32(slots as u64).v;
        self.global("recs_slot_count", U32, Some(count));
        if plan.has_spawn() {
            self.global("recs_slot_capacity", U32, Some(count));
            let free = self.u32(u32::MAX.into()).v;
            self.global("recs_free_slot", U32, Some(free));
        }
        if plan.needs_lookup() || module.world_use.locations {
            self.live_slot();
        }
        if plan.has_spawn() {
            self.reserve();
        }
        if plan.has_despawn() {
            self.release_slot();
        }
    }

    /// `RECS_SLOT_IMAGE`: the initial slots, or null.
    fn slot_image(&mut self) -> V {
        if self.module.world.entities.is_empty() {
            self.null(PVOID)
        } else {
            let image = self.g("recs_initial_slots");
            let image = self.addr(image);
            self.cast(image, PVOID)
        }
    }

    /// The shared command stream: headers, payload bytes and their growth.
    fn command_queue(&mut self) {
        let module = self.module;
        let plan = &module.commands;
        let mut fields = vec![("entity", U64)];
        if self.has_row_feedback() {
            let log = self.named("recs_read_log");
            let plog = self.ptr(log);
            fields.push(("feedback", plog));
        }
        if plan.has_payloads() {
            fields.push(("payload", SIZE));
        }
        if plan.needs_application_site() || !module.host.feedback.is_empty() {
            fields.push(("site", PCHAR));
        }
        if plan.commands.len() > 1 {
            fields.push(("kind", U32));
        }
        let command = self.struct_ty("recs_command", &fields);
        let pcommand = self.ptr(command);
        self.global("recs_commands", pcommand, None);
        self.global("recs_command_count", SIZE, None);
        self.global("recs_command_capacity", SIZE, None);
        let cold = attr::COLD | attr::NOINLINE;
        self.func("recs_grow_commands", VOID, &[PCHAR], cold);
        self.define("recs_grow_commands", &["site"], |g| {
            let site = g.get("site");
            let limit = g.size(PTRDIFF_MAX / g.size_of(command));
            let count = g.get("recs_command_count");
            let needed = g.add(count, g.size(1));
            let capacity = g.get("recs_command_capacity");
            let capacity = g.call("recs_capacity", &[capacity, needed, limit]);
            let commands = g.g("recs_commands");
            let null = g.null(PVOID);
            g.grow(commands, null, g.size(0), capacity, site);
            g.set("recs_command_capacity", capacity);
        });
        self.func("recs_append", VOID, &[U32, U64, SIZE, PCHAR], attr::INLINE);
        self.define("recs_append", &["kind", "entity", "offset", "site"], |g| {
            let site = g.get("site");
            let count = g.get("recs_command_count");
            let full = g.eq(count, g.get("recs_command_capacity"));
            g.if_(full, |g| {
                g.call("recs_grow_commands", &[site]);
            });
            let at = g.post_inc(g.g("recs_command_count"));
            let commands = g.get("recs_commands");
            let slot = g.index(commands, at);
            let mut values = vec![("entity", g.get("entity"))];
            if fields.iter().any(|&(name, _)| name == "feedback") {
                values.push(("feedback", g.get("recs_feedback_row")));
            }
            if plan.has_payloads() {
                values.push(("payload", g.get("offset")));
            }
            if fields.iter().any(|&(name, _)| name == "site") {
                values.push(("site", site));
            }
            if plan.commands.len() > 1 {
                values.push(("kind", g.get("kind")));
            }
            let value = g.record(command, &values);
            g.store(slot, value);
        });
        if !plan.has_payloads() {
            return;
        }
        let bytes = self.ptr(U8);
        self.global("recs_payloads", bytes, None);
        self.global("recs_payload_used", SIZE, None);
        self.global("recs_payload_capacity", SIZE, None);
        self.func("recs_grow_payloads", VOID, &[SIZE, PCHAR], cold);
        self.define("recs_grow_payloads", &["end", "site"], |g| {
            let capacity = g.get("recs_payload_capacity");
            let end = g.get("end");
            let limit = g.size(PTRDIFF_MAX);
            let capacity = g.call("recs_capacity", &[capacity, end, limit]);
            let payloads = g.g("recs_payloads");
            let null = g.null(PVOID);
            let site = g.get("site");
            g.grow(payloads, null, g.size(0), capacity, site);
            g.set("recs_payload_capacity", capacity);
        });
        self.func(
            "recs_enqueue",
            PVOID,
            &[U32, U64, SIZE, SIZE, PCHAR],
            attr::INLINE,
        );
        self.define(
            "recs_enqueue",
            &["kind", "entity", "size", "align", "site"],
            |g| {
                // Used bytes and the compiled payload size are at most
                // PTRDIFF_MAX. Rounding up can reach PTRDIFF_MAX + 1, so the
                // sum still fits size_t.
                let align = g.get("align");
                let used = g.get("recs_payload_used");
                let mask = g.sub(align, g.size(1));
                let offset = g.add(used, mask);
                let offset = g.band(offset, g.compl(mask));
                let end = g.add(offset, g.get("size"));
                let site = g.get("site");
                let over = g.gt(end, g.get("recs_payload_capacity"));
                g.if_(over, |g| {
                    g.call("recs_grow_payloads", &[end, site]);
                });
                g.set("recs_payload_used", end);
                let kind = g.get("kind");
                let entity = g.get("entity");
                g.call("recs_append", &[kind, entity, offset, site]);
                let payloads = g.get("recs_payloads");
                let at = g.index(payloads, offset);
                let at = g.addr(at);
                let at = g.cast(at, PVOID);
                g.ret(Some(at));
            },
        );
    }

    fn live_slot(&mut self) {
        let slot = self.named("recs_slot");
        let pslot = self.ptr(slot);
        self.func("recs_live_slot", pslot, &[U64], attr::INLINE);
        self.define("recs_live_slot", &["entity"], |g| {
            let entity = g.get("entity");
            let index = g.cast(entity, U32);
            let outside = g.ge(index, g.get("recs_slot_count"));
            g.if_(outside, |g| {
                let null = g.null(pslot);
                g.ret(Some(null));
            });
            let slots = g.get("recs_slots");
            let place = g.index(slots, index);
            let generation = g.load(g.member(place, "generation"));
            let high = g.shr(entity, g.u64(32));
            let high = g.cast(high, U32);
            let current = g.eq(generation, high);
            let table = g.load(g.member(place, "table"));
            let live = g.lt(table, g.u32(RETIRED));
            let found = g.band(current, live);
            let pointer = g.addr(place);
            let null = g.null(pslot);
            let v = g.select(found, pointer, null);
            g.ret(Some(v));
        });
    }

    fn reserve(&mut self) {
        let slot = self.named("recs_slot");
        self.func("recs_reserve", U64, &[PCHAR], attr::INLINE);
        self.define("recs_reserve", &["site"], |g| {
            let site = g.get("site");
            let free = g.get("recs_free_slot");
            let index = g.let_("index", free);
            let reuse = g.ne(free, g.u32(u32::MAX.into()));
            g.if_(reuse, |g| {
                let slots = g.get("recs_slots");
                let place = g.index(slots, free);
                let next = g.load(g.member(place, "row"));
                g.set("recs_free_slot", next);
                g.store(g.member(place, "table"), g.u32(RESERVED));
                let generation = g.load(g.member(place, "generation"));
                let generation = g.cast(generation, U64);
                let high = g.shl(generation, g.u64(32));
                let low = g.cast(free, U64);
                let handle = g.bor(high, low);
                g.ret(Some(handle));
            });
            let count = g.get("recs_slot_count");
            g.store(index, count);
            let full = g.eq(count, g.get("recs_slot_capacity"));
            g.if_(full, |g| {
                let exhausted = g.eq(count, g.u32(u32::MAX.into()));
                g.if_(exhausted, |g| {
                    g.call("recs_storage_error", &[site]);
                    g.unreachable();
                });
                let capacity = g.get("recs_slot_capacity");
                let capacity = g.cast(capacity, SIZE);
                let needed = g.cast(count, SIZE);
                let needed = g.add(needed, g.size(1));
                let limit = g.size(u32::MAX.into());
                let capacity = g.call("recs_capacity", &[capacity, needed, limit]);
                let capacity = g.cast(capacity, U32);
                let image = g.slot_image();
                let slots = g.g("recs_slots");
                g.grow(slots, image, count, capacity, site);
                g.set("recs_slot_capacity", capacity);
            });
            let value = g.record(
                slot,
                &[("generation", g.u32(1)), ("table", g.u32(RESERVED))],
            );
            let slots = g.get("recs_slots");
            g.store(g.index(slots, count), value);
            let next = g.add(count, g.u32(1));
            g.set("recs_slot_count", next);
            let low = g.cast(count, U64);
            let handle = g.bor(g.u64(1 << 32), low);
            g.ret(Some(handle));
        });
    }

    fn release_slot(&mut self) {
        let slot = self.named("recs_slot");
        let pslot = self.ptr(slot);
        self.func("recs_release_slot", VOID, &[pslot, U32], attr::INLINE);
        let spawn = self.module.commands.has_spawn();
        self.define("recs_release_slot", &["slot", "index"], |g| {
            let slot = g.get("slot");
            let generation = g.arrow(slot, "generation");
            let table = g.arrow(slot, "table");
            let last = g.eq(g.load(generation), g.u32(u32::MAX.into()));
            g.if_(last, |g| {
                g.store(table, g.u32(RETIRED));
                g.ret(None);
            });
            g.inc(generation);
            g.store(table, g.u32(REUSABLE));
            if spawn {
                let free = g.get("recs_free_slot");
                g.store(g.arrow(slot, "row"), free);
                let index = g.get("index");
                g.set("recs_free_slot", index);
            }
        });
    }

    pub(super) fn dynamic_columns(&mut self, table: usize) {
        let module = self.module;
        let storage = &module.world.tables[table];
        let len = storage.entities.len();
        let grows = module.commands.grows(table);
        let count = self.u32(len as u64).v;
        let place = self.global(&format!("w{table}_count"), U32, Some(count));
        if !grows && !module.commands.erases(table) {
            self.constant(place);
        }
        if grows {
            self.global(&format!("w{table}_capacity"), U32, Some(count));
        }
        for ((col, &used), &initial) in storage
            .columns
            .iter()
            .zip(&module.world_use.columns[table])
            .zip(&module.world_use.initial[table])
        {
            if used == ColumnUse::Unused {
                continue;
            }
            let pointer = self.column_pointer(col.component);
            let name = column(table, col.component);
            let image = if len == 0 {
                self.null(pointer).v
            } else {
                self.column_image(col, &format!("{name}_image"), false, initial)
                    .p
            };
            self.global(&name, pointer, Some(image));
        }
        if module.world_use.entity_arrays[table] || module.commands.erases(table) {
            let name = entity_array(table);
            let pointer = self.ptr(U64);
            let image = if len == 0 {
                self.null(pointer).v
            } else {
                self.entity_image(table, &format!("{name}_image"), false).p
            };
            self.global(&name, pointer, Some(image));
        }
        if grows {
            self.table_growth(table, len != 0);
        }
    }

    fn table_growth(&mut self, table: usize, image: bool) {
        let name = format!("recs_grow_table_{table}");
        self.func(&name, VOID, &[PCHAR], attr::COLD | attr::NOINLINE);
        let module = self.module;
        self.define(&name, &["site"], |g| {
            let site = g.get("site");
            let count = g.get(&format!("w{table}_count"));
            let exhausted = g.eq(count, g.u32(u32::MAX.into()));
            g.if_(exhausted, |g| {
                g.call("recs_storage_error", &[site]);
                g.unreachable();
            });
            let capacity = g.get(&format!("w{table}_capacity"));
            let capacity = g.cast(capacity, SIZE);
            let needed = g.cast(count, SIZE);
            let needed = g.add(needed, g.size(1));
            let limit = g.size(u32::MAX.into());
            let capacity = g.call("recs_capacity", &[capacity, needed, limit]);
            let capacity = g.cast(capacity, U32);
            for name in dynamic_buffers(module, table) {
                let initial = if image {
                    let image = g.g(&format!("{name}_image"));
                    let image = g.addr(image);
                    g.cast(image, PVOID)
                } else {
                    g.null(PVOID)
                };
                let buffer = g.g(&name);
                g.grow(buffer, initial, count, capacity, site);
            }
            g.set(&format!("w{table}_capacity"), capacity);
        });
    }

    pub(super) fn dynamic_world_drop(&mut self) {
        let module = self.module;
        for (table, storage) in module.world.tables.iter().enumerate() {
            for (col, &used) in storage.columns.iter().zip(&module.world_use.columns[table]) {
                let ty = Type::Record(col.component);
                if used != ColumnUse::Unused && module.layouts.get(ty).owned {
                    let column = self.g(&column(table, col.component));
                    let count = self.get(&format!("w{table}_count"));
                    self.range("row", U32, self.u32(0), count, |g| {
                        let row = g.get("row");
                        g.drop_value(ty, g.elem(column, row));
                    });
                }
            }
            if module.commands.grows(table) {
                for name in dynamic_buffers(module, table) {
                    let buffer = self.get(&name);
                    let buffer = self.cast(buffer, PVOID);
                    if storage.entities.is_empty() {
                        self.call("free", &[buffer]);
                    } else {
                        let image = self.g(&format!("{name}_image"));
                        let image = self.addr(image);
                        let image = self.cast(image, PVOID);
                        let grown = self.ne(buffer, image);
                        self.if_(grown, |g| {
                            g.call("free", &[buffer]);
                        });
                    }
                }
            }
        }
        if module.commands.has_spawn() {
            self.free_slots();
        }
    }

    /// Free the slot array when it no longer is the initial image.
    pub(super) fn free_slots(&mut self) {
        let slots = self.get("recs_slots");
        let slots = self.cast(slots, PVOID);
        let image = self.slot_image();
        let grown = self.ne(slots, image);
        self.if_(grown, |g| {
            g.call("free", &[slots]);
        });
    }

    pub(super) fn uses_column(&self, table: usize, component: DeclId) -> bool {
        let cols = &self.module.world.tables[table].columns;
        cols.binary_search_by_key(&component.index(), |col| col.component.index())
            .is_ok_and(|index| self.module.world_use.columns[table][index] != ColumnUse::Unused)
    }

    /// Append a row for `cmd.entity` with the spawn defaults.
    pub(super) fn spawn_row(&mut self, table: usize, action: &Action) {
        let Action::Spawn { defaults, .. } = action else {
            unreachable!()
        };
        let module = self.module;
        let cmd = self.var("cmd");
        let site = self.load(self.member(cmd, "site"));
        let count = self.g(&format!("w{table}_count"));
        let full = self.eq(self.load(count), self.get(&format!("w{table}_capacity")));
        self.if_(full, |g| {
            g.call(&format!("recs_grow_table_{table}"), &[site]);
        });
        let row = self.post_inc(count);
        let row = self.let_("row", row);
        let row = self.load(row);
        for &(component, id) in defaults {
            if self.uses_column(table, component) {
                let ty = Type::Record(component);
                let value = self.prepared(id, ty);
                let column = self.g(&column(table, component));
                self.assign(self.elem(column, row), value);
            }
        }
        if module.world_use.entity_arrays[table] || module.commands.erases(table) {
            let entities = self.g(&entity_array(table));
            let entity = self.load(self.member(cmd, "entity"));
            self.store(self.elem(entities, row), entity);
        }
    }

    /// Point the reserved slot of `cmd.entity` at the new row.
    pub(super) fn publish_row(&mut self, table: usize) {
        let cmd = self.var("cmd");
        let entity = self.load(self.member(cmd, "entity"));
        let index = self.cast(entity, U32);
        let slots = self.get("recs_slots");
        let place = self.index(slots, index);
        let pointer = self.addr(place);
        let slot = self.let_("slot", pointer);
        let slot = self.load(slot);
        let row = self.get("row");
        self.store(self.arrow(slot, "row"), row);
        self.store(self.arrow(slot, "table"), self.u32(table as u64));
    }
}

/// The growable buffers of a table: used columns and the entity array.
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
