//! Compiled types, seed tables and the archetype runtime for worlds whose
//! composition can change. Table ids and column indices survive growth; only
//! the backing arrays move.
use super::super::Gen;
use super::super::Value;
use super::super::cg::*;
use super::super::world::dynamic::NO_ROW;
use crate::ir::Type;
use crate::native::codegen::bindings::{column, entity_array};
use crate::native::commands::{Action, Command};
use crate::syntax::ast::DeclId;
use std::collections::BTreeSet;

const PTRDIFF_MAX: u64 = i64::MAX as u64;

fn signature_hash(signature: &[DeclId]) -> u64 {
    signature.iter().fold(0, |hash, &key| hash ^ key_hash(key))
}

fn key_hash(key: DeclId) -> u64 {
    let value = key.index() as u64 + 1;
    let value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

/// The function types behind `recs_column_ops` and edge transfers.
pub(in super::super) struct OpTypes {
    pub grow: Ty,
    pub move_: Ty,
    pub move_fill: Ty,
    pub drop: Ty,
}

impl Gen<'_> {
    pub(in super::super) fn op_types(&mut self) -> OpTypes {
        OpTypes {
            grow: self.fn_ty(PVOID, vec![PVOID, PVOID, U32, U32, PCHAR]),
            move_: self.fn_ty(VOID, vec![PVOID, U32, PVOID, U32]),
            move_fill: self.fn_ty(VOID, vec![PVOID, U32, PVOID, U32, U32]),
            drop: self.fn_ty(VOID, vec![PVOID, U32]),
        }
    }

    /// `recs_tables[index]`
    pub(in super::super) fn table_at(&mut self, index: V) -> V {
        let tables = self.var("recs_tables");
        self.load(self.elem(tables, index))
    }

    /// `&table->entries[index]`
    pub(in super::super) fn entry_at(&mut self, table: V, index: V) -> V {
        let entries = self.load(self.arrow(table, "entries"));
        let entry = self.index(entries, index);
        self.addr(entry)
    }

    /// `table->columns[index]`
    fn column_at(&mut self, table: V, index: V) -> V {
        let columns = self.load(self.arrow(table, "columns"));
        self.load(self.index(columns, index))
    }

    fn archetype_types(&mut self) {
        let creates = self.module.commands.creates_tables();
        let migrating = self.tracks_components();
        let addresses = self.change_addresses();
        let ops = self.struct_ty(
            "recs_column_ops",
            &[
                ("grow", PVOID),
                ("move", PVOID),
                ("move_fill", PVOID),
                ("drop", PVOID),
            ],
        );
        let pops = self.ptr(ops);
        let mut fields = vec![("id", U32)];
        if creates {
            fields.push(("hash", U64));
        }
        fields.push(("ops", pops));
        if migrating {
            fields.push(("tracked", BOOL));
            fields.push(("readers", U32));
            fields.push(("first_reader", U32));
        }
        if addresses {
            fields.push(("tracked_stride", SIZE));
        }
        let key = self.struct_ty("recs_key", &fields);
        let pkey = self.ptr(key);
        let mut fields = vec![("key", pkey), ("base", PVOID), ("image", PVOID)];
        let pversions = if migrating {
            let versions = self.named("recs_changed_column");
            let pversions = self.ptr(versions);
            fields.push(("versions", pversions));
            Some(pversions)
        } else {
            None
        };
        let entry = self.struct_ty("recs_entry", &fields);
        let pentry = self.ptr(entry);
        let pu64 = self.ptr(U64);
        let pu32 = self.ptr(U32);
        let mut fields = vec![
            ("id", U32),
            ("count", U32),
            ("capacity", U32),
            ("width", U32),
            ("stored", U32),
            ("owned", U32),
        ];
        if creates {
            fields.push(("hash", U64));
        }
        fields.extend([
            ("entities", pu64),
            ("image", pu64),
            ("entries", pentry),
            ("columns", pu32),
        ]);
        if let Some(pversions) = pversions {
            fields.push(("tracked", U32));
            fields.push(("version_columns", pu32));
            if creates {
                fields.push(("allocated_versions", pversions));
            }
        }
        let table = self.struct_ty("recs_table", &fields);
        let ptable = self.ptr(table);
        let transfer = self.struct_ty(
            "recs_transfer",
            &[
                ("from", U32),
                ("to", U32),
                ("move", PVOID),
                ("move_fill", PVOID),
            ],
        );
        let ptransfer = self.ptr(transfer);
        self.struct_ty(
            "recs_edge",
            &[
                ("target", ptable),
                ("column", U32),
                ("retained", U32),
                ("transfers", ptransfer),
            ],
        );
    }

    /// The table runtime: key lookup, growth, appends, erasure and
    /// migration along an edge.
    fn archetype_runtime(&mut self) {
        self.key_lookup();
        self.row_growth();
        self.row_erasure();
        self.row_migration();
        self.table_drop();
    }

    /// Finds the column of a component in a table.
    fn key_lookup(&mut self) {
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        self.func("recs_key_lower_bound", U32, &[ptable, U32], 0);
        self.define("recs_key_lower_bound", |g, [table, key]| {
            let low = g.spill(g.u32(0));
            let width = g.load(g.arrow(table, "width"));
            let high = g.spill(width);
            g.while_(
                |g| g.lt(g.load(low), g.load(high)),
                |g| {
                    let l = g.load(low);
                    let h = g.load(high);
                    let half = g.sub(h, l);
                    let half = g.div(half, g.u32(2));
                    let mid = g.add(l, half);
                    let entry = g.entry_at(table, mid);
                    let k = g.load(g.arrow(entry, "key"));
                    let id = g.load(g.arrow(k, "id"));
                    let below = g.lt(id, key);
                    g.if_else(
                        below,
                        |g| {
                            let next = g.add(mid, g.u32(1));
                            g.store(low, next);
                        },
                        |g| g.store(high, mid),
                    );
                },
            );
            let v = g.load(low);
            g.ret(Some(v));
        });

        self.func("recs_key_index", U32, &[ptable, U32], attr::INLINE);
        self.define("recs_key_index", |g, [table, key]| {
            let index = g.call("recs_key_lower_bound", &[table, key]);
            let width = g.load(g.arrow(table, "width"));
            let inside = g.lt(index, width);
            let found = g.and(inside, |g| {
                let entry = g.entry_at(table, index);
                let k = g.load(g.arrow(entry, "key"));
                let id = g.load(g.arrow(k, "id"));
                g.eq(id, key)
            });
            let v = g.select(found, index, g.u32(u32::MAX.into()));
            g.ret(Some(v));
        });
    }

    /// Appends a row, and repairs the slot of a moved one.
    fn row_growth(&mut self) {
        let addresses = self.change_addresses();
        let types = self.op_types();
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        let cold = attr::COLD | attr::NOINLINE;
        self.func("recs_grow_archetype", VOID, &[ptable, U32, PCHAR], cold);
        self.define("recs_grow_archetype", |g, [table, needed, site]| {
            let count = g.load(g.arrow(table, "count"));
            let full = g.eq(count, g.u32(NO_ROW));
            g.if_(full, |g| {
                g.call("recs_storage_error", &[site]);
                g.unreachable();
            });
            let capacity = g.load(g.arrow(table, "capacity"));
            let capacity = g.cast(capacity, SIZE);
            let needed = g.cast(needed, SIZE);
            let limit = g.size(NO_ROW);
            let capacity = g.call("recs_capacity", &[capacity, needed, limit]);
            let capacity = g.cast(capacity, U32);
            let image = g.load(g.arrow(table, "image"));
            g.grow(g.arrow(table, "entities"), image, count, capacity, site);
            let stored = g.load(g.arrow(table, "stored"));
            g.range(U32, g.u32(0), stored, |g, i| {
                let column = g.column_at(table, i);
                let entry = g.entry_at(table, column);
                let key = g.load(g.arrow(entry, "key"));
                let base = g.arrow(entry, "base");
                let stride = if addresses {
                    let stride = g.load(g.arrow(key, "tracked_stride"));
                    // Only a table with marks has addresses to find.
                    let versions = g.load(g.arrow(entry, "versions"));
                    let marked = g.ne(versions, g.null(versions.t));
                    let stride = g.select(marked, stride, g.size(0));
                    let tracked = g.ne(stride, g.size(0));
                    let present = g.ne(g.load(base), g.null(PVOID));
                    let remove = g.band(tracked, present);
                    g.if_(remove, |g| {
                        let address = g.cast(g.load(base), U64);
                        g.call("recs_remove_change_address", &[address]);
                    });
                    Some(stride)
                } else {
                    None
                };
                let ops = g.load(g.arrow(key, "ops"));
                let grow = g.load(g.arrow(ops, "grow"));
                let old = g.load(base);
                let entry_image = g.load(g.arrow(entry, "image"));
                let grown =
                    g.call_ptr(grow, types.grow, &[old, entry_image, count, capacity, site]);
                g.store(base, grown);
                if let Some(stride) = stride {
                    let tracked = g.ne(stride, g.size(0));
                    g.if_(tracked, |g| {
                        let bytes = g.cast(capacity, SIZE);
                        let bytes = g.mul(bytes, stride);
                        let versions = g.load(g.arrow(entry, "versions"));
                        let id = g.load(g.arrow(key, "id"));
                        g.call(
                            "recs_add_change_address",
                            &[grown, bytes, versions, id, site],
                        );
                    });
                }
            });
            g.store(g.arrow(table, "capacity"), capacity);
        });

        self.func("recs_append_row", U32, &[ptable, U64, PCHAR], attr::INLINE);
        self.define("recs_append_row", |g, [table, entity, site]| {
            let count = g.load(g.arrow(table, "count"));
            let capacity = g.load(g.arrow(table, "capacity"));
            let full = g.eq(count, capacity);
            g.if_(full, |g| {
                let needed = g.add(count, g.u32(1));
                g.call("recs_grow_archetype", &[table, needed, site]);
            });
            let row = g.post_inc(g.arrow(table, "count"));
            let entities = g.load(g.arrow(table, "entities"));
            g.store(g.index(entities, row), entity);
            g.ret(Some(row));
        });

        self.func("recs_repair_row", VOID, &[ptable, U32, U32], attr::INLINE);
        self.define("recs_repair_row", |g, [table, row, last]| {
            let entities = g.load(g.arrow(table, "entities"));
            let entity = g.load(g.index(entities, last));
            g.store(g.index(entities, row), entity);
            let slots = g.get("recs_slots");
            let index = g.cast(entity, U32);
            let word = g.member(g.index(slots, index), "at");
            let place = g.load(word);
            let place = g.band(place, g.u64(!NO_ROW));
            let row = g.cast(row, U64);
            let place = g.bor(place, row);
            g.store(word, place);
        });
    }

    /// `recs_despawn_row(table, row)`: the columns of a compiled table are
    /// known, so its rows move without reading a description of the table.
    pub(in super::super) fn typed_erasure(&mut self) {
        if !self.module.commands.has_despawn() {
            return;
        }
        let count = self.module.world.tables.len();
        for table in 0..count {
            let name = format!("recs_erase_row_{table}");
            self.func(&name, VOID, &[U32], 0);
            self.define(&name, |g, [row]| g.erase_seed_row(table, row));
        }
        self.func("recs_despawn_row", VOID, &[U32, U32], attr::INLINE);
        self.define("recs_despawn_row", |g, [table, row]| {
            let s = g.switch(table);
            for id in 0..count {
                g.case(&s, id as i128);
                g.call(&format!("recs_erase_row_{id}"), &[row]);
                g.brk();
            }
            g.default(&s);
            if g.module.commands.creates_tables() {
                let storage = g.table_at(table);
                g.call("recs_erase_row", &[storage, row]);
                g.brk();
            } else {
                g.unreachable();
            }
            g.end_switch(s);
        });
    }

    fn erase_seed_row(&mut self, table: usize, row: V) {
        let module = self.module;
        let stored: Vec<_> = module.world.tables[table]
            .signature
            .iter()
            .copied()
            .filter(|&component| self.stores_component(component))
            .collect();
        for &component in &stored {
            let ty = Type::Record(component);
            if module.layouts.get(ty).owned {
                let place = self.seed_column(table, component, row);
                self.drop_value(ty, place);
            }
        }
        let storage = self.addr(self.g(&format!("recs_table_{table}")));
        let last = self.dec(self.arrow(storage, "count"));
        let tracked: Vec<_> = self.change_columns(table).collect();
        for resource in tracked {
            let versions = self.addr(self.g(&format!("recs_versions_{table}_{resource}")));
            self.erase_changes(resource, &[versions, row, last]);
        }
        self.if_(self.eq(row, last), |g| g.ret(None));
        for component in stored {
            let hole = self.seed_column(table, component, row);
            let tail = self.seed_column(table, component, last);
            self.copy(hole, tail);
        }
        self.call("recs_repair_row", &[storage, row, last]);
    }

    /// Erases a row of a table that appeared at run time.
    fn row_erasure(&mut self) {
        let migrating = self.tracks_components();
        let types = self.op_types();
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        if self.module.commands.has_despawn() && self.module.commands.creates_tables() {
            self.func("recs_erase_row", VOID, &[ptable, U32], 0);
            self.define("recs_erase_row", |g, [table, row]| {
                let owned = g.load(g.arrow(table, "owned"));
                g.range(U32, g.u32(0), owned, |g, i| {
                    let column = g.column_at(table, i);
                    let entry = g.entry_at(table, column);
                    let key = g.load(g.arrow(entry, "key"));
                    let ops = g.load(g.arrow(key, "ops"));
                    let drop = g.load(g.arrow(ops, "drop"));
                    let base = g.load(g.arrow(entry, "base"));
                    g.call_ptr(drop, types.drop, &[base, row]);
                });
                let last = g.dec(g.arrow(table, "count"));
                if migrating {
                    let tracked = g.load(g.arrow(table, "tracked"));
                    g.range(U32, g.u32(0), tracked, |g, i| {
                        let columns = g.load(g.arrow(table, "version_columns"));
                        let index = g.load(g.index(columns, i));
                        let entry = g.entry_at(table, index);
                        let versions = g.load(g.arrow(entry, "versions"));
                        g.call("recs_erase_change_row", &[versions, row, last]);
                    });
                }
                let same = g.eq(row, last);
                g.if_(same, |g| g.ret(None));
                let stored = g.load(g.arrow(table, "stored"));
                g.range(U32, g.u32(0), stored, |g, i| {
                    let column = g.column_at(table, i);
                    let entry = g.entry_at(table, column);
                    let key = g.load(g.arrow(entry, "key"));
                    let ops = g.load(g.arrow(key, "ops"));
                    let move_ = g.load(g.arrow(ops, "move"));
                    let base = g.load(g.arrow(entry, "base"));
                    g.call_ptr(move_, types.move_, &[base, row, base, last]);
                });
                g.call("recs_repair_row", &[table, row, last]);
            });
        }
    }

    /// Moves a row to the table that has one component more or less.
    fn row_migration(&mut self) {
        let migrating = self.tracks_components();
        let types = self.op_types();
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        let edge = self.named("recs_edge");
        let pedge = self.ptr(edge);
        let slot = self.named("recs_slot");
        let pslot = self.ptr(slot);
        self.func(
            "recs_migrate",
            U32,
            &[pedge, ptable, pslot, U64, BOOL, PVOID, PVOID, PCHAR],
            attr::INLINE,
        );
        self.define(
            "recs_migrate",
            |g, [edge, source, slot, entity, add, drop, fill_removed, site]| {
                let target = g.load(g.arrow(edge, "target"));
                let to = g.call("recs_append_row", &[target, entity, site]);
                let from = g.slot_row(slot);
                let removed = g.load(g.arrow(edge, "column"));
                let has_drop = g.ne(drop, g.null(PVOID));
                g.if_(has_drop, |g| {
                    let entry = g.entry_at(source, removed);
                    let base = g.load(g.arrow(entry, "base"));
                    g.call_ptr(drop, types.drop, &[base, from]);
                });
                let last = g.dec(g.arrow(source, "count"));
                if migrating {
                    let tracked = g.load(g.arrow(source, "tracked"));
                    g.range(U32, g.u32(0), tracked, |g, i| {
                        let columns = g.load(g.arrow(source, "version_columns"));
                        let index = g.load(g.index(columns, i));
                        let entry = g.entry_at(source, index);
                        let versions = g.load(g.arrow(entry, "versions"));
                        let edited = g.eq(index, removed);
                        let erase = g.band(g.not(add), edited);
                        g.if_else(
                            erase,
                            |g| {
                                g.call("recs_erase_change_row", &[versions, from, last]);
                            },
                            |g| {
                                let after = g.ge(index, removed);
                                let after = g.cast(after, U32);
                                let inserted = g.add(index, after);
                                let beyond = g.gt(index, removed);
                                let beyond = g.cast(beyond, U32);
                                let shifted = g.sub(index, beyond);
                                let output = g.select(add, inserted, shifted);
                                let out = g.entry_at(target, output);
                                let out = g.load(g.arrow(out, "versions"));
                                let transfer = |g: &mut Self| {
                                    let args = [out, to, versions, from, last, site];
                                    g.call("recs_transfer_change_row", &args);
                                };
                                if g.skips_marks() {
                                    let marked = g.ne(out, g.null(out.t));
                                    g.if_else(marked, transfer, |g| {
                                        g.call("recs_erase_change_row", &[versions, from, last]);
                                    });
                                } else {
                                    transfer(g);
                                }
                            },
                        );
                    });
                }
                let retained = g.load(g.arrow(edge, "retained"));
                let transfers = g.load(g.arrow(edge, "transfers"));
                let at_end = g.eq(from, last);
                g.if_else(
                    at_end,
                    |g| {
                        g.range(U32, g.u32(0), retained, |g, i| {
                            let transfer = g.index(transfers, i);
                            let output = g.load(g.member(transfer, "to"));
                            let input = g.load(g.member(transfer, "from"));
                            let move_ = g.load(g.member(transfer, "move"));
                            let out = g.entry_at(target, output);
                            let out = g.load(g.arrow(out, "base"));
                            let inp = g.entry_at(source, input);
                            let inp = g.load(g.arrow(inp, "base"));
                            g.call_ptr(move_, types.move_, &[out, to, inp, from]);
                        });
                    },
                    |g| {
                        // Fill the hole while each retained column is in use.
                        g.range(U32, g.u32(0), retained, |g, i| {
                            let transfer = g.index(transfers, i);
                            let output = g.load(g.member(transfer, "to"));
                            let input = g.load(g.member(transfer, "from"));
                            let fill = g.load(g.member(transfer, "move_fill"));
                            let out = g.entry_at(target, output);
                            let out = g.load(g.arrow(out, "base"));
                            let inp = g.entry_at(source, input);
                            let inp = g.load(g.arrow(inp, "base"));
                            g.call_ptr(fill, types.move_fill, &[out, to, inp, from, last]);
                        });
                        let has_fill = g.ne(fill_removed, g.null(PVOID));
                        g.if_(has_fill, |g| {
                            let entry = g.entry_at(source, removed);
                            let base = g.load(g.arrow(entry, "base"));
                            g.call_ptr(fill_removed, types.move_, &[base, from, base, last]);
                        });
                        g.call("recs_repair_row", &[source, from, last]);
                    },
                );
                let id = g.load(g.arrow(target, "id"));
                g.move_slot(slot, entity, id, to);
                g.ret(Some(to));
            },
        );
    }

    /// Frees what a table owns.
    fn table_drop(&mut self) {
        let migrating = self.tracks_components();
        let types = self.op_types();
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        let creates = self.module.commands.creates_tables();
        self.func("recs_drop_table", VOID, &[ptable], 0);
        self.define("recs_drop_table", |g, [table]| {
            if migrating {
                let tracked = g.load(g.arrow(table, "tracked"));
                g.range(U32, g.u32(0), tracked, |g, i| {
                    let columns = g.load(g.arrow(table, "version_columns"));
                    let index = g.load(g.index(columns, i));
                    let entry = g.entry_at(table, index);
                    let versions = g.load(g.arrow(entry, "versions"));
                    g.call("recs_drop_change_column", &[versions]);
                });
                if creates {
                    let allocated = g.load(g.arrow(table, "allocated_versions"));
                    let allocated = g.cast(allocated, PVOID);
                    g.call("free", &[allocated]);
                }
            }
            let owned = g.load(g.arrow(table, "owned"));
            let count = g.load(g.arrow(table, "count"));
            g.range(U32, g.u32(0), owned, |g, i| {
                let column = g.column_at(table, i);
                let entry = g.entry_at(table, column);
                let key = g.load(g.arrow(entry, "key"));
                let ops = g.load(g.arrow(key, "ops"));
                let drop = g.load(g.arrow(ops, "drop"));
                let base = g.load(g.arrow(entry, "base"));
                g.range(U32, g.u32(0), count, |g, row| {
                    g.call_ptr(drop, types.drop, &[base, row]);
                });
            });
            let stored = g.load(g.arrow(table, "stored"));
            g.range(U32, g.u32(0), stored, |g, i| {
                let column = g.column_at(table, i);
                let entry = g.entry_at(table, column);
                let base = g.load(g.arrow(entry, "base"));
                let image = g.load(g.arrow(entry, "image"));
                let grown = g.ne(base, image);
                g.if_(grown, |g| {
                    g.call("free", &[base]);
                });
            });
            let entities = g.load(g.arrow(table, "entities"));
            let image = g.load(g.arrow(table, "image"));
            let grown = g.ne(entities, image);
            g.if_(grown, |g| {
                let entities = g.cast(entities, PVOID);
                g.call("free", &[entities]);
            });
        });
    }

    pub(in super::super) fn archetype_storage(&mut self) {
        let module = self.module;
        let creates_tables = module.commands.creates_tables();
        self.archetype_types();
        self.archetype_runtime();
        self.component_keys();
        let table_ty = self.named("recs_table");
        let ptable = self.ptr(table_ty);
        for (id, table) in module.world.tables.iter().enumerate() {
            self.initial_table(id, table);
        }
        let count = module.world.tables.len();
        let mut items: Vec<Value> = (0..count)
            .map(|id| self.g(&format!("recs_table_{id}")).p)
            .collect();
        let init = self.const_array(ptable, &mut items);
        let array = self.array(ptable, count as u64);
        if creates_tables {
            let image = self.global("recs_table_image", array, Some(init));
            let pptable = self.ptr(ptable);
            self.global("recs_tables", pptable, Some(image.p));
            let n = self.u32(count as u64).v;
            self.global("recs_table_count", U32, Some(n));
            self.global("recs_table_capacity", U32, Some(n));
            self.signature_image();
        } else {
            let place = self.global("recs_tables", array, Some(init));
            self.constant(place);
        }
        self.archetype_queries();
        if creates_tables {
            self.transitions_runtime();
        }
    }

    /// The initial rows and columns of a table.
    fn initial_table(&mut self, id: usize, table: &crate::native::world::Table) {
        let module = self.module;
        let creates_tables = module.commands.creates_tables();
        let migrating = self.tracks_components();
        let entry_ty = self.named("recs_entry");
        let table_ty = self.named("recs_table");
        let pu64 = self.ptr(U64);
        let pu32 = self.ptr(U32);
        let pentry = self.ptr(entry_ty);
        let len = table.entities.len();
        let entities = if len == 0 {
            self.null(pu64).v
        } else {
            self.entity_image(id, &entity_array(id), false).p
        };
        let mut columns = table
            .columns
            .iter()
            .zip(&module.world_use.initial[id])
            .peekable();
        let mut images = Vec::with_capacity(table.signature.len());
        for &component in &table.signature {
            if let Some(&(col, &initial)) = columns.peek()
                && col.component == component
            {
                columns.next();
                if len != 0 && self.stores_component(component) {
                    let name = column(id, component);
                    images.push(self.column_image(col, &name, false, initial).p);
                    continue;
                }
            }
            images.push(self.null(PVOID).v);
        }
        let width = table.signature.len();
        let entries = if width > 0 {
            let mut items = Vec::with_capacity(width);
            for (&key, image) in table.signature.iter().zip(images) {
                let key_place = self.g(&format!("recs_key_{}", key.index()));
                let mut fields = vec![key_place.p, image, image];
                if migrating {
                    let resource = key.index();
                    fields.push(if self.has_change_rows(id, resource) {
                        self.g(&format!("recs_versions_{id}_{resource}")).p
                    } else {
                        let versions = self.named("recs_changed_column");
                        let pversions = self.ptr(versions);
                        self.null(pversions).v
                    });
                }
                items.push(self.const_struct(entry_ty, &mut fields));
            }
            let init = self.const_array(entry_ty, &mut items);
            let array = self.array(entry_ty, width as u64);
            self.global(&format!("recs_entries_{id}"), array, Some(init))
                .p
        } else {
            self.null(pentry).v
        };
        let (owned, plain): (Vec<_>, Vec<_>) = table
            .signature
            .iter()
            .enumerate()
            .filter(|&(_, &key)| self.stores_component(key))
            .map(|(index, &key)| (index, module.layouts.get(Type::Record(key)).owned))
            .partition(|&(_, owned)| owned);
        let stored_count = owned.len() + plain.len();
        let owned_count = owned.len();
        let column_list = if stored_count == 0 {
            self.null(pu32).v
        } else {
            let bytes: Vec<u8> = owned
                .into_iter()
                .chain(plain)
                .flat_map(|(index, _)| (index as u32).to_le_bytes())
                .collect();
            self.table_global(&format!("recs_columns_{id}"), U32, &bytes, true)
                .p
        };
        let u32v = |g: &Self, n: usize| g.u32(n as u64).v;
        let mut fields = vec![
            u32v(self, id),
            u32v(self, len),
            u32v(self, len),
            u32v(self, width),
            u32v(self, stored_count),
            u32v(self, owned_count),
        ];
        if creates_tables {
            fields.push(self.u64(signature_hash(&table.signature)).v);
        }
        fields.extend([entities, entities, entries, column_list]);
        if migrating {
            let tracked: Vec<_> = table
                .signature
                .iter()
                .enumerate()
                .filter_map(|(index, key)| self.has_change_rows(id, key.index()).then_some(index))
                .collect();
            fields.push(u32v(self, tracked.len()));
            fields.push(if tracked.is_empty() {
                self.null(pu32).v
            } else {
                let bytes: Vec<u8> = tracked
                    .iter()
                    .flat_map(|&i| (i as u32).to_le_bytes())
                    .collect();
                let name = format!("recs_version_columns_{id}");
                self.table_global(&name, U32, &bytes, true).p
            });
            if creates_tables {
                let versions = self.named("recs_changed_column");
                let pversions = self.ptr(versions);
                fields.push(self.null(pversions).v);
            }
        }
        let init = self.const_struct(table_ty, &mut fields);
        self.global(&format!("recs_table_{id}"), table_ty, Some(init));
    }

    /// Describes each component that a table or a change uses.
    fn component_keys(&mut self) {
        let module = self.module;
        let creates_tables = module.commands.creates_tables();
        let migrating = self.tracks_components();
        let addresses = self.change_addresses();
        let world = &module.world;
        let mut keys: BTreeSet<_> = world
            .tables
            .iter()
            .flat_map(|table| table.signature.iter().map(|key| key.index()))
            .collect();
        keys.extend(
            module
                .commands
                .commands
                .iter()
                .filter_map(|command| match command.action {
                    Action::Mutate { component, .. } => Some(component.index()),
                    _ => None,
                }),
        );
        let key_ty = self.named("recs_key");
        let ops_ty = self.named("recs_column_ops");
        let pops = self.ptr(ops_ty);
        for index in keys {
            let component = DeclId::from_index(index);
            let ops = if self.stores_component(component) {
                self.column_operations(component);
                self.g(&format!("recs_ops_{index}")).p
            } else {
                self.null(pops).v
            };
            let mut fields = vec![self.u32(index as u64).v];
            if creates_tables {
                fields.push(self.u64(key_hash(component)).v);
            }
            fields.push(ops);
            if migrating {
                let tracked = self.bool(module.host.versioned.contains(&index));
                fields.push(self.const_mem(tracked));
                fields.push(self.u32(self.change_readers(index).len() as u64).v);
                fields.push(self.u32(self.first_reader(index) as u64).v);
            }
            if addresses {
                let stride = if self.change_address_for(index) {
                    let ty = self.rty(Type::Record(component));
                    self.size_of(ty)
                } else {
                    0
                };
                fields.push(self.size(stride).v);
            }
            let init = self.const_struct(key_ty, &mut fields);
            let place = self.global(&format!("recs_key_{index}"), key_ty, Some(init));
            self.constant(place);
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
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        let mut items: Vec<Value> = slots
            .into_iter()
            .map(|id| match id {
                Some(id) => self.g(&format!("recs_table_{id}")).p,
                None => self.null(ptable).v,
            })
            .collect();
        let init = self.const_array(ptable, &mut items);
        let array = self.array(ptable, capacity as u64);
        let image = self.global("recs_signature_image", array, Some(init));
        let pptable = self.ptr(ptable);
        self.global("recs_signatures", pptable, Some(image.p));
        let capacity = self.size(capacity as u64).v;
        self.global("recs_signature_capacity", SIZE, Some(capacity));
    }

    pub(in super::super) fn stores_component(&self, component: DeclId) -> bool {
        self.module.world_use.migration_columns[component.index()]
    }

    fn column_operations(&mut self, component: DeclId) {
        let index = component.index();
        let ty = Type::Record(component);
        let element = self.rty(ty);
        let pointer = self.ptr(element);
        let size = self.size_of(element).max(1);
        let grow = format!("recs_grow_{index}");
        self.func(&grow, PVOID, &[PVOID, PVOID, U32, U32, PCHAR], 0);
        self.define(&grow, |g, [base, image, count, capacity, site]| {
            let capacity = g.cast(capacity, SIZE);
            let over = g.gt(capacity, g.size(PTRDIFF_MAX / size));
            g.if_(over, |g| {
                g.call("recs_storage_error", &[site]);
                g.unreachable();
            });
            let used = g.cast(count, SIZE);
            let used = g.mul(used, g.size(size));
            let bytes = g.mul(capacity, g.size(size));
            let align = g.align_of(element);
            let v = if align > 16 {
                g.call(
                    "recs_grow_aligned",
                    &[base, image, used, bytes, g.size(align), site],
                )
            } else {
                g.call("recs_grow", &[base, image, used, bytes, site])
            };
            g.ret(Some(v));
        });
        let move_ = format!("recs_move_{index}");
        self.func(&move_, VOID, &[PVOID, U32, PVOID, U32], 0);
        self.define(&move_, |g, [to, row, from, old]| {
            let to = g.cast(to, pointer);
            let from = g.cast(from, pointer);
            let out = g.index(to, row);
            let input = g.index(from, old);
            g.copy(out, input);
        });
        // A transfer with hole filling always uses two distinct archetypes.
        let fill = format!("recs_move_fill_{index}");
        let f = self.func(&fill, VOID, &[PVOID, U32, PVOID, U32, U32], 0);
        self.param_attr(f, 0, "noalias");
        self.param_attr(f, 2, "noalias");
        self.define(&fill, |g, [to, row, from, old, last]| {
            let to = g.cast(to, pointer);
            let source = g.cast(from, pointer);
            let old = g.index(source, old);
            g.copy(g.index(to, row), old);
            let last = g.index(source, last);
            g.copy(old, last);
        });
        let ops_ty = self.named("recs_column_ops");
        let drop = if self.module.layouts.get(ty).owned {
            let name = format!("recs_drop_{index}");
            self.func(&name, VOID, &[PVOID, U32], 0);
            self.define(&name, |g, [base, row]| {
                let base = g.cast(base, pointer);
                let place = g.index(base, row);
                g.drop_value(ty, place);
            });
            self.fn_sym(&name).v
        } else {
            self.null(PVOID).v
        };
        let mut fields = [
            self.fn_sym(&grow).v,
            self.fn_sym(&move_).v,
            self.fn_sym(&fill).v,
            drop,
        ];
        let init = self.const_struct(ops_ty, &mut fields);
        let place = self.global(&format!("recs_ops_{index}"), ops_ty, Some(init));
        self.constant(place);
    }

    /// `((T *)recs_entries_{table}[index].base)[row]`
    pub(in super::super) fn seed_column(&mut self, table: usize, component: DeclId, row: V) -> L {
        let index = self.module.world.tables[table]
            .signature_index(component)
            .unwrap();
        let entries = self.g(&format!("recs_entries_{table}"));
        let entry = self.elem(entries, self.u32(index as u64));
        let base = self.load(self.member(entry, "base"));
        let pointer = self.column_pointer(component);
        let base = self.cast(base, pointer);
        self.index(base, row)
    }

    /// The component of a row that exists. A stored column then has a base, so
    /// callers of a lookup test the row alone.
    fn found_column(&mut self, table: usize, component: DeclId, row: V) -> L {
        let place = self.seed_column(table, component, row);
        if self.stores_component(component) {
            self.assume_base(place);
        }
        place
    }

    pub(in super::super) fn archetype_route(&mut self, component: DeclId, address: bool) {
        let id = component.index();
        let (result, missing) = if address {
            let pointer = self.column_pointer(component);
            (pointer, self.null(pointer))
        } else {
            (BOOL, self.bool(false))
        };
        let bind = self.module.host.point_version_components.contains(&id);
        let slot = self.named("recs_slot");
        let pslot = self.ptr(slot);
        let mut find_params = vec![U64];
        let mut at_params = vec![pslot];
        if bind {
            let versions = self.named("recs_changed_column");
            let pversions = self.ptr(versions);
            let ppversions = self.ptr(pversions);
            let prow = self.ptr(U32);
            find_params.extend([ppversions, prow]);
            at_params.extend([ppversions, prow]);
        }
        let fixed = self.module.commands.fixed_membership(component);
        let flags = if fixed {
            attr::ALWAYS_INLINE
        } else {
            attr::INLINE
        };
        let find = format!("recs_find_{id}");
        let at = format!("recs_at_{id}");
        self.func(&at, result, &at_params, flags);
        self.func(&find, result, &find_params, flags);
        // `versions` and `row` receive the column history when requested.
        self.define_with(&find, |g, mut params| {
            if address && !bind && g.single_table_find(component, params[0], missing) {
                return;
            }
            let slot = g.call("recs_live_slot", &[params[0]]);
            let live = g.ne(slot, g.null(slot.t));
            g.if_(live, |g| {
                params[0] = slot;
                let v = g.call(&at, &params);
                g.ret(Some(v));
            });
            g.ret(Some(missing));
        });
        self.define_with(&at, |g, params| {
            let slot = params[0];
            let history = bind.then(|| (params[1], params[2]));
            if g.fixed_archetype_route(component, address, slot, history) {
                return;
            }
            let table = g.slot_table(slot);
            let table = g.table_at(table);
            let key = g.u32(id as u64);
            let index = g.call("recs_key_index", &[table, key]);
            let absent = g.eq(index, g.u32(u32::MAX.into()));
            if !address {
                let v = g.not(absent);
                g.ret(Some(v));
                return;
            }
            g.if_(absent, |g| g.ret(Some(missing)));
            let entry = g.entry_at(table, index);
            let row = g.slot_row(slot);
            if let Some(history) = history {
                g.bind_versions(entry, row, history);
            }
            let base = g.load(g.arrow(entry, "base"));
            let base = g.cast(base, result);
            let v = g.addr(g.index(base, row));
            g.ret(Some(v));
        });
    }

    /// Look up a component that a single table can hold.
    fn single_table_find(&mut self, component: DeclId, entity: V, missing: V) -> bool {
        let commands = &self.module.commands;
        if commands.creates_tables() && !commands.fixed_membership(component) {
            return false;
        }
        let tables = &self.module.world.tables;
        let mut homes = (0..tables.len()).filter(|&id| tables[id].contains(component));
        let (Some(table), None) = (homes.next(), homes.next()) else {
            return false;
        };
        let row = self.row_in_table(entity, table);
        // An unconditional load leaves the loops of the callers.
        let place = self.found_column(table, component, row);
        let absent = self.gt(row, self.u64(NO_ROW));
        self.if_(absent, |g| g.ret(Some(missing)));
        let pointer = self.addr(place);
        self.ret(Some(pointer));
        true
    }

    /// `if (versions) { *versions = entry->versions; *row = slot->row; }`
    fn bind_versions(&mut self, entry: V, row: V, history: (V, V)) {
        let versions = self.load(self.arrow(entry, "versions"));
        self.bind_version_outputs(versions, row, history);
    }

    fn bind_version_outputs(&mut self, versions: V, row: V, (out, rows): (V, V)) {
        let wanted = self.ne(out, self.null(out.t));
        self.if_(wanted, |g| {
            g.store(g.deref(out), versions);
            g.store(g.deref(rows), row);
        });
    }

    /// Resolve the route from compiled tables. Returns whether no generic
    /// fallback is needed.
    fn fixed_archetype_route(
        &mut self,
        component: DeclId,
        address: bool,
        slot: V,
        history: Option<(V, V)>,
    ) -> bool {
        let module = self.module;
        let world = &module.world;
        let fallback =
            module.commands.creates_tables() && !module.commands.fixed_membership(component);
        let count = world.tables.len();
        let matches: Vec<_> = world
            .tables
            .iter()
            .enumerate()
            .filter_map(|(id, table)| table.signature_index(component).ok().map(|c| (id, c)))
            .collect();
        let table = self.slot_table(slot);
        let known = self.lt(table, self.u32(count as u64));
        if !address && count <= 64 {
            let mask = matches.iter().fold(0u64, |mask, &(id, _)| mask | (1 << id));
            self.if_(known, |g| {
                let shift = g.cast(table, U64);
                let bits = g.shr(g.u64(mask), shift);
                let bit = g.band(bits, g.u64(1));
                let v = g.ne(bit, g.u64(0));
                g.ret(Some(v));
            });
            if !fallback {
                let no = self.bool(false);
                self.ret(Some(no));
            }
            return !fallback;
        }
        let ty = self.column_pointer(component);
        let missing = if address {
            self.null(ty)
        } else {
            self.bool(false)
        };
        if matches.len() > 4 || !address {
            // Column offsets stay valid when the backing arrays grow.
            let width = world
                .tables
                .iter()
                .map(|t| t.signature.len())
                .max()
                .unwrap_or(0);
            let (word, bytes) = if width <= 255 {
                (U8, 1)
            } else if width <= 65535 {
                (U16, 2)
            } else {
                (U32, 4)
            };
            let mut columns = vec![0u8; count * bytes];
            for &(table, column) in &matches {
                let value = (column + 1) as u32;
                columns[table * bytes..(table + 1) * bytes]
                    .copy_from_slice(&value.to_le_bytes()[..bytes]);
            }
            let name = format!("recs_route_columns_{}", component.index());
            let columns = self.table_global(&name, word, &columns, true);
            self.if_(known, |g| {
                let offset = g.load(g.elem(columns, table));
                let offset = g.cast(offset, U32);
                let absent = g.eq(offset, g.u32(0));
                if !address {
                    let v = g.not(absent);
                    g.ret(Some(v));
                    return;
                }
                g.if_(absent, |g| g.ret(Some(missing)));
                let storage = g.table_at(table);
                let index = g.sub(offset, g.u32(1));
                let entry = g.entry_at(storage, index);
                let row = g.slot_row(slot);
                if let Some(history) = history {
                    g.bind_versions(entry, row, history);
                }
                let base = g.load(g.arrow(entry, "base"));
                let base = g.cast(base, ty);
                let v = g.addr(g.index(base, row));
                g.ret(Some(v));
            });
            if !fallback {
                self.ret(Some(missing));
            }
            return !fallback;
        }
        let s = self.switch(table);
        for (table, _) in matches {
            self.case(&s, table as i128);
            let row = self.slot_row(slot);
            if let Some(history) = history {
                let key = component.index();
                let versions = if self.has_change_rows(table, key) {
                    self.addr(self.g(&format!("recs_versions_{table}_{key}")))
                } else {
                    let versions = self.named("recs_changed_column");
                    let versions = self.ptr(versions);
                    self.null(versions)
                };
                self.bind_version_outputs(versions, row, history);
            }
            let place = self.found_column(table, component, row);
            let v = self.addr(place);
            self.ret(Some(v));
        }
        self.default(&s);
        if fallback {
            self.if_(known, |g| g.ret(Some(missing)));
        } else {
            self.ret(Some(missing));
        }
        self.end_switch(s);
        !fallback
    }

    pub(in super::super) fn archetype_spawn(
        &mut self,
        id: usize,
        table: usize,
        command: &Command,
        cmd: L,
    ) {
        let storage = self.g(&format!("recs_table_{table}"));
        let storage = self.addr(storage);
        let entity = self.field(cmd, "entity");
        let site = self.field(cmd, "site");
        let row = self.call("recs_append_row", &[storage, entity, site]);
        self.fill_spawned_row(id, table, command, cmd, row);
    }

    /// Write the components of a spawned entity and point its slot at them.
    pub(in super::super) fn fill_spawned_row(
        &mut self,
        id: usize,
        table: usize,
        command: &Command,
        cmd: L,
        row: V,
    ) {
        let Action::Spawn { defaults, .. } = &command.action else {
            unreachable!()
        };
        let entity = self.field(cmd, "entity");
        let site = self.field(cmd, "site");
        for &(component, value) in defaults {
            if self.stores_component(component) {
                let value = self.prepared(value, Type::Record(component));
                let out = self.seed_column(table, component, row);
                self.assign(out, value);
            }
        }
        self.apply_fields(id, command, table, row, cmd);
        self.publish_row(table, row, entity);
        let tracked: Vec<_> = self.change_columns(table).collect();
        for component in tracked {
            self.mark_change(table, component, row, site);
        }
    }

    pub(in super::super) fn archetype_drop(&mut self) {
        if self.module.commands.creates_tables() {
            self.call(
                if self.tracks_components() {
                    "recs_drop_tracked_archetypes"
                } else {
                    "recs_drop_archetypes"
                },
                &[],
            );
        } else {
            for id in 0..self.module.world.tables.len() {
                let table = self.g(&format!("recs_table_{id}"));
                let table = self.addr(table);
                self.call("recs_drop_table", &[table]);
            }
        }
        if self.module.commands.has_spawn() {
            self.free_slots();
        }
    }
}
