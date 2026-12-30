//! Generation-aware locations, the command queue and typed storage for
//! mutable archetypes.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::Type;
use crate::native::codegen::bindings::scan_column;
use crate::native::codegen::data;
use crate::native::world::{ColumnUse, LAST_GENERATION};
use crate::syntax::ast::DeclId;

/// A slot packs a row, a table and a generation into one word, so that a
/// lookup reads and compares it once.
const ROW_BITS: u64 = 28;
const TABLE_BITS: u64 = 16;
/// How many rows earlier a scan asks for the slot of a lookup.
const AHEAD: u64 = 32;
/// Ends the list of reusable slots, which are linked through their rows. It
/// also bounds the slots and the rows of a table.
pub(in super::super) const NO_ROW: u64 = (1 << ROW_BITS) - 1;
const RESERVED: u64 = (1 << TABLE_BITS) - 1;
const REUSABLE: u64 = RESERVED - 1;
pub(in super::super) const RETIRED: u64 = RESERVED - 2;
const PTRDIFF_MAX: u64 = i64::MAX as u64;

impl Gen<'_> {
    pub(in super::super) fn dynamic_storage(&mut self) {
        let module = self.module;
        let world = &module.world;
        let plan = &module.commands;
        if !plan.commands.is_empty() {
            self.command_queue();
        }
        let mut fields = vec![("at", U64)];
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
        assert!(slots as u64 <= NO_ROW && world.tables.len() as u64 <= RETIRED);
        let image = if slots == 0 {
            self.null(pslot).v
        } else {
            let stride = self.size_of(slot) as usize;
            let mut bytes = vec![0; slots * stride];
            data::fill_rows(&mut bytes, stride, |row, bytes| {
                let at = world.location(world.entities[row]);
                let word = 1 << (ROW_BITS + TABLE_BITS)
                    | (at.table as u64) << ROW_BITS
                    | u64::from(at.row);
                bytes[..8].copy_from_slice(&word.to_le_bytes());
            });
            self.table_global("recs_initial_slots", slot, &bytes, false)
                .p
        };
        self.global("recs_slots", pslot, Some(image));
        let count = self.u32(slots as u64).v;
        self.global("recs_slot_count", U32, Some(count));
        if plan.has_spawn() {
            self.global("recs_slot_capacity", U32, Some(count));
            let free = self.u32(NO_ROW).v;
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

        if plan.has_payloads() {
            fields.push(("payload", SIZE));
        }
        if plan.needs_application_site() {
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
        self.define("recs_grow_commands", |g, [site]| {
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
        self.define("recs_append", |g, [kind, entity, offset, site]| {
            let count = g.get("recs_command_count");
            let full = g.eq(count, g.get("recs_command_capacity"));
            g.if_(full, |g| {
                g.call("recs_grow_commands", &[site]);
            });
            let at = g.post_inc(g.g("recs_command_count"));
            let commands = g.get("recs_commands");
            let slot = g.index(commands, at);
            let mut values = vec![("entity", entity)];
            if plan.has_payloads() {
                values.push(("payload", offset));
            }
            if fields.iter().any(|&(name, _)| name == "site") {
                values.push(("site", site));
            }
            if plan.commands.len() > 1 {
                values.push(("kind", kind));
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
        self.define("recs_grow_payloads", |g, [end, site]| {
            let capacity = g.get("recs_payload_capacity");
            let limit = g.size(PTRDIFF_MAX);
            let capacity = g.call("recs_capacity", &[capacity, end, limit]);
            let payloads = g.g("recs_payloads");
            let null = g.null(PVOID);
            g.grow(payloads, null, g.size(0), capacity, site);
            g.set("recs_payload_capacity", capacity);
        });
        self.func(
            "recs_enqueue",
            PVOID,
            &[U32, U64, SIZE, SIZE, PCHAR],
            attr::INLINE,
        );
        self.define("recs_enqueue", |g, [kind, entity, size, align, site]| {
            // Used bytes and the compiled payload size are at most
            // PTRDIFF_MAX. Rounding up can reach PTRDIFF_MAX + 1, so the
            // sum still fits size_t.
            let used = g.get("recs_payload_used");
            let mask = g.sub(align, g.size(1));
            let offset = g.add(used, mask);
            let offset = g.band(offset, g.compl(mask));
            let end = g.add(offset, size);
            let over = g.gt(end, g.get("recs_payload_capacity"));
            g.if_(over, |g| {
                g.call("recs_grow_payloads", &[end, site]);
            });
            g.set("recs_payload_used", end);
            g.call("recs_append", &[kind, entity, offset, site]);
            let payloads = g.get("recs_payloads");
            let at = g.index(payloads, offset);
            let at = g.addr(at);
            let at = g.cast(at, PVOID);
            g.ret(Some(at));
        });
    }

    fn live_slot(&mut self) {
        let slot = self.named("recs_slot");
        let pslot = self.ptr(slot);
        self.func("recs_live_slot", pslot, &[U64], attr::INLINE);
        self.define("recs_live_slot", |g, [entity]| {
            let index = g.cast(entity, U32);
            let outside = g.ge(index, g.get("recs_slot_count"));
            g.if_(outside, |g| {
                let null = g.null(pslot);
                g.ret(Some(null));
            });
            let slots = g.get("recs_slots");
            let place = g.index(slots, index);
            // The difference is the table when the generations match, and
            // out of range otherwise.
            let word = g.load(g.member(place, "at"));
            let tagged = g.shr(word, g.u64(ROW_BITS));
            let expected = g.shr(entity, g.u64(32));
            let expected = g.shl(expected, g.u64(TABLE_BITS));
            let table = g.sub(tagged, expected);
            let found = g.lt(table, g.u64(RETIRED));
            let pointer = g.addr(place);
            let null = g.null(pslot);
            let v = g.select(found, pointer, null);
            g.ret(Some(v));
        });
    }

    fn reserve(&mut self) {
        let slot = self.named("recs_slot");
        self.func("recs_reserve", U64, &[PCHAR], attr::INLINE);
        self.define("recs_reserve", |g, [site]| {
            let free = g.get("recs_free_slot");
            let index = g.spill(free);
            let reuse = g.ne(free, g.u32(NO_ROW));
            g.if_(reuse, |g| {
                let slots = g.get("recs_slots");
                let place = g.index(slots, free);
                let slot = g.addr(place);
                let next = g.slot_row(slot);
                g.set("recs_free_slot", next);
                let generation = g.slot_generation(slot);
                g.set_slot(slot, generation, g.u32(RESERVED), g.u32(NO_ROW));
                let high = g.shl(generation, g.u64(32));
                let low = g.cast(free, U64);
                let handle = g.bor(high, low);
                g.ret(Some(handle));
            });
            let count = g.get("recs_slot_count");
            g.store(index, count);
            let full = g.eq(count, g.get("recs_slot_capacity"));
            g.if_(full, |g| {
                let exhausted = g.eq(count, g.u32(NO_ROW));
                g.if_(exhausted, |g| {
                    g.call("recs_storage_error", &[site]);
                    g.unreachable();
                });
                let capacity = g.get("recs_slot_capacity");
                let capacity = g.cast(capacity, SIZE);
                let needed = g.cast(count, SIZE);
                let needed = g.add(needed, g.size(1));
                let limit = g.size(NO_ROW);
                let capacity = g.call("recs_capacity", &[capacity, needed, limit]);
                let capacity = g.cast(capacity, U32);
                let image = g.slot_image();
                let slots = g.g("recs_slots");
                g.grow(slots, image, count, capacity, site);
                g.set("recs_slot_capacity", capacity);
            });
            let slots = g.get("recs_slots");
            let place = g.index(slots, count);
            g.store(place, g.zero(slot));
            let place = g.addr(place);
            g.set_slot(place, g.u64(1), g.u32(RESERVED), g.u32(NO_ROW));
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
        self.define("recs_release_slot", |g, [slot, index]| {
            let generation = g.slot_generation(slot);
            let last = g.eq(generation, g.u64(LAST_GENERATION.into()));
            g.if_(last, |g| {
                g.set_slot(slot, generation, g.u32(RETIRED), g.u32(NO_ROW));
                g.ret(None);
            });
            let generation = g.add(generation, g.u64(1));
            let next = if spawn {
                g.get("recs_free_slot")
            } else {
                g.u32(NO_ROW)
            };
            g.set_slot(slot, generation, g.u32(REUSABLE), next);
            if spawn {
                g.set("recs_free_slot", index);
            }
        });
    }

    /// Free the slot array when it no longer is the initial image.
    pub(in super::super) fn free_slots(&mut self) {
        let slots = self.get("recs_slots");
        let slots = self.cast(slots, PVOID);
        let image = self.slot_image();
        let grown = self.ne(slots, image);
        self.if_(grown, |g| {
            g.call("free", &[slots]);
        });
    }

    pub(in super::super) fn uses_column(&self, table: usize, component: DeclId) -> bool {
        let cols = &self.module.world.tables[table].columns;
        cols.binary_search_by_key(&component.index(), |col| col.component.index())
            .is_ok_and(|index| self.module.world_use.columns[table][index] != ColumnUse::Unused)
    }

    /// Point the reserved slot of `entity` at the new row.
    pub(in super::super) fn publish_row(&mut self, table: usize, row: V, entity: V) {
        let index = self.cast(entity, U32);
        let slots = self.get("recs_slots");
        let slot = self.addr(self.index(slots, index));
        self.move_slot(slot, entity, self.u32(table as u64), row);
    }

    /// The row of a live `entity` if it is in `table`, and a larger number
    /// otherwise: one comparison covers the generation and the table. The
    /// index of the entity must be in range.
    pub(in super::super) fn row_in_table(&mut self, entity: V, table: usize) -> V {
        let slots = self.get("recs_slots");
        let index = self.cast(entity, U32);
        let word = self.load(self.member(self.index(slots, index), "at"));
        let generation = self.shr(entity, self.u64(32));
        let high = self.shl(generation, self.u64(ROW_BITS + TABLE_BITS));
        let place = self.bor(high, self.u64((table as u64) << ROW_BITS));
        self.arith(Arith::Xor, word, place)
    }

    pub(in super::super) fn slot_table(&mut self, slot: V) -> V {
        let word = self.follow(slot, "at");
        let tagged = self.shr(word, self.u64(ROW_BITS));
        let table = self.band(tagged, self.u64(RESERVED));
        self.cast(table, U32)
    }

    pub(in super::super) fn slot_row(&mut self, slot: V) -> V {
        let word = self.follow(slot, "at");
        let row = self.band(word, self.u64(NO_ROW));
        self.cast(row, U32)
    }

    pub(in super::super) fn slot_generation(&mut self, slot: V) -> V {
        let word = self.follow(slot, "at");
        self.shr(word, self.u64(ROW_BITS + TABLE_BITS))
    }

    fn set_slot(&mut self, slot: V, generation: V, table: V, row: V) {
        let table = self.cast(table, U64);
        let row = self.cast(row, U64);
        let high = self.shl(generation, self.u64(ROW_BITS + TABLE_BITS));
        let table = self.shl(table, self.u64(ROW_BITS));
        let place = self.bor(high, table);
        let word = self.bor(place, row);
        self.store(self.arrow(slot, "at"), word);
    }

    /// Point the slot of the live `entity` at a row.
    pub(in super::super) fn move_slot(&mut self, slot: V, entity: V, table: V, row: V) {
        let generation = self.shr(entity, self.u64(32));
        self.set_slot(slot, generation, table, row);
    }

    /// The address of an element that may not exist.
    fn distant(&mut self, base: V, index: V, stride: u64) -> V {
        let base = self.cast(base, U64);
        let offset = self.mul(index, self.u64(stride));
        let address = self.add(base, offset);
        self.cast(address, PVOID)
    }

    /// The rows of a table from which a lookup is worth prefetching.
    pub(in super::super) fn bind_prefetch(&mut self, scan: usize, rows: V) {
        if self.module.scan_lookups(scan).is_empty() {
            return;
        }
        let slots = self.get("recs_slot_count");
        let large = self.gt(slots, self.u32(1 << 15));
        let long = self.gt(rows, self.u32(AHEAD));
        let useful = self.band(large, long);
        let ahead = self.sub(rows, self.u32(AHEAD));
        let ahead = self.select(useful, ahead, self.u32(0));
        self.set(&format!("q{scan}_ahead"), ahead);
    }

    /// Fetch what the lookups of a scan body read a few rows ahead: first the
    /// slot of the entity, later its row. Small worlds stay in the cache.
    pub(in super::super) fn prefetch_lookups(&mut self, scan: usize) {
        let lookups = self.module.scan_lookups(scan);
        if lookups.is_empty() {
            return;
        }
        let row = self.get(&format!("q{scan}_row"));
        let slots = self.get("recs_slot_count");
        let far = self.add(row, self.u32(AHEAD));
        let useful = self.lt(row, self.get(&format!("q{scan}_ahead")));
        let stride = self.size_of(self.named("recs_slot"));
        self.if_(useful, |g| {
            for lookup in &lookups {
                let base = g.get(&scan_column(scan, lookup.column));
                let handle = |g: &mut Self, at: V| {
                    let mut place = g.index(base, at);
                    for field in &lookup.fields {
                        place = g.member(place, &format!("m{}", field.index()));
                    }
                    let entity = g.load(place);
                    g.cast(entity, U32)
                };
                let index = handle(g, far);
                let index = g.cast(index, U64);
                let all = g.get("recs_slots");
                let slot = g.distant(all, index, stride);
                g.prefetch(slot);
                let near = g.add(row, g.u32(AHEAD / 2));
                let index = handle(g, near);
                let known = g.lt(index, slots);
                let index = g.select(known, index, g.u32(0));
                let slot = g.addr(g.index(all, index));
                let table = g.slot_table(slot);
                let at = g.slot_row(slot);
                let at = g.cast(at, U64);
                for &(id, column) in &lookup.targets {
                    let entries = g.g(&format!("recs_entries_{id}"));
                    let entry = g.elem(entries, g.u32(column as u64));
                    let base = g.load(g.member(entry, "base"));
                    let same = g.eq(table, g.u32(id as u64));
                    let base = g.select(same, base, g.null(base.t));
                    let ty = g.rty(Type::Record(lookup.component));
                    let size = g.size_of(ty);
                    let target = g.distant(base, at, size);
                    g.prefetch(target);
                }
            }
        });
    }
}
