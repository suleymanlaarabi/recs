//! Published versions of component columns and consumer cursors.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::Type;
use crate::ir::Work;
use crate::native::codegen::bindings::column;
use crate::native::low::ChangeMode;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

/// Columns with more readers move their marks in a loop.
const UNROLLED_READERS: u64 = 4;

/// Which of the tables reached by a write keep marks.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(in super::super) enum Marked {
    None,
    /// The table met at run time tells: its marks are null when it has none.
    Some,
    All,
}

/// The versioned components and relations filtered by each query, and the
/// windows that read each of them.
#[derive(Default)]
pub(in super::super) struct ChangeWindows {
    resources: BTreeMap<usize, BTreeSet<usize>>,
    readers: BTreeMap<usize, Vec<(usize, usize)>>,
}

impl Gen<'_> {
    pub(in super::super) fn has_changes(&self) -> bool {
        self.module
            .host
            .scans
            .iter()
            .any(|scan| scan.filters_changes())
    }

    pub(in super::super) fn tracks_components(&self) -> bool {
        !self.module.host.versioned.is_empty()
    }

    pub(in super::super) fn change_addresses(&self) -> bool {
        !self.module.host.addressed_versions.is_empty()
    }

    pub(in super::super) fn change_address_for(&self, resource: usize) -> bool {
        self.module.host.addressed_versions.contains(&resource)
    }

    /// Emission asks for these windows at every write, so they are found once.
    fn change_windows(&self) -> &ChangeWindows {
        self.change_windows.get_or_init(|| {
            let module = self.module;
            let mut windows = ChangeWindows::default();
            for (scan, plan) in module.scans.iter().zip(&module.host.scans) {
                let resources = windows.resources.entry(scan.query.index()).or_default();
                resources.extend(&plan.changed);
                resources.extend(
                    scan.pairs
                        .iter()
                        .filter(|term| term.filter == crate::syntax::ast::Filter::Changed)
                        .map(|term| term.relation.index()),
                );
            }
            for (work, plan) in module.host.works.iter().enumerate() {
                for &query in &plan.change_queries {
                    for &resource in windows.resources.get(&query).into_iter().flatten() {
                        let readers = windows.readers.entry(resource).or_default();
                        readers.push((work, query));
                    }
                }
            }
            windows
        })
    }

    /// The windows that read a versioned component or relation, each with its
    /// own bit per row: the work, then the query.
    pub(in super::super) fn change_readers(&self, resource: usize) -> &[(usize, usize)] {
        let readers = self.change_windows().readers.get(&resource);
        readers.map_or(&[], Vec::as_slice)
    }

    /// The versioned components and relations filtered by a query.
    fn changed_resources(&self, query: usize) -> BTreeSet<usize> {
        let resources = self.change_windows().resources.get(&query);
        resources.cloned().unwrap_or_default()
    }

    /// The first entry of a resource in `recs_change_heads`.
    pub(in super::super) fn first_reader(&self, resource: usize) -> usize {
        let host = &self.module.host;
        host.versioned
            .union(&host.versioned_pairs)
            .take_while(|&&other| other < resource)
            .map(|&other| self.change_readers(other).len())
            .sum()
    }

    /// The bit lane a scan of `query` reads. Several works can share a query
    /// through a function. Their cursor then selects the lane.
    pub(in super::super) fn change_reader(&mut self, query: usize, resource: usize) -> V {
        let lanes: Vec<_> = self
            .change_readers(resource)
            .iter()
            .enumerate()
            .filter(|(_, reader)| reader.1 == query)
            .map(|(lane, _)| lane as u32)
            .collect();
        if let [] | [_] = lanes[..] {
            return self.u32(lanes.first().copied().unwrap_or(0).into());
        }
        let name = format!("recs_change_readers_{query}_{resource}");
        let table = if self.has_global(&name) {
            self.g(&name)
        } else {
            let bytes: Vec<_> = lanes.iter().flat_map(|lane| lane.to_le_bytes()).collect();
            self.table_global(&name, U32, &bytes, true)
        };
        let cursor = self.get(&format!("recs_cursor_{query}"));
        let window = self.load(self.arrow(cursor, "window"));
        self.load(self.elem(table, window))
    }

    /// The change runtime, configured for this program.
    pub(in super::super) fn change_runtime(&mut self) {
        if !self.has_changes() {
            return;
        }
        let column = self.opaque_struct("recs_changed_column");
        let pcolumn = self.ptr(column);
        let ppcolumn = self.ptr(pcolumn);
        let (pu8, pu64) = (self.ptr(U8), self.ptr(U64));
        self.set_body(
            column,
            &[
                ("pending", pu8),
                ("bits", pu64),
                ("summary", pu64),
                ("next", ppcolumn),
                ("capacity", U32),
                ("readers", U32),
                ("first", U32),
            ],
        );
        let term = self.struct_ty("recs_change_term", &[("column", pcolumn), ("reader", U32)]);
        let pterm = self.ptr(term);
        self.struct_ty(
            "recs_change_cursor",
            &[
                ("last", U64),
                ("seen", BOOL),
                ("traversed", BOOL),
                ("window", U32),
            ],
        );
        self.global("recs_change_version", U64, None);
        self.global("recs_change_pending", pcolumn, None);
        self.global("recs_untracked_write", BOOL, None);
        let host = &self.module.host;
        let readers: usize = host
            .versioned
            .union(&host.versioned_pairs)
            .map(|&resource| self.change_readers(resource).len())
            .sum();
        let heads = self.array(pcolumn, readers.max(1) as u64);
        self.global("recs_change_heads", heads, None);
        for name in [
            "recs_change_version",
            "recs_change_pending",
            "recs_untracked_write",
            "recs_change_heads",
        ] {
            self.export(self.g(name));
        }

        self.runtime("recs_grow_change_column", VOID, &[pcolumn, U32, PCHAR]);
        self.runtime("recs_touch_change", VOID, &[pcolumn, U32]);
        self.runtime("recs_open_changes", VOID, &[pcolumn, U32, PCHAR]);
        self.runtime("recs_publish_change_rows", U64, &[]);
        self.runtime("recs_clear_changes", VOID, &[U32, U32]);
        self.runtime("recs_has_changes", BOOL, &[pcolumn, U32]);
        self.runtime("recs_row_changed", BOOL, &[pcolumn, U32, U32]);
        self.runtime("recs_count_changes", U32, &[pcolumn, U32]);
        self.runtime("recs_next_changes", U64, &[pterm, U32, U32, U32, pu64]);
        self.runtime("recs_erase_change_row", VOID, &[pcolumn, U32, U32]);
        self.runtime(
            "recs_transfer_change_row",
            VOID,
            &[pcolumn, U32, pcolumn, U32, U32, PCHAR],
        );
        self.runtime("recs_drop_change_column", VOID, &[pcolumn]);

        self.func(
            "recs_mark_change",
            VOID,
            &[pcolumn, U32, PCHAR],
            attr::INLINE,
        );
        self.define("recs_mark_change", |g, [column, row, site]| {
            let capacity = g.load(g.arrow(column, "capacity"));
            let outside = g.ge(row, capacity);
            g.if_(outside, |g| {
                g.call("recs_grow_change_column", &[column, row, site]);
            });
            let pending = g.load(g.arrow(column, "pending"));
            let cell = g.index(pending, row).tagged(Tag::Marks);
            let marked = g.ne(g.load(cell), g.u8(0));
            g.if_(marked, |g| g.ret(None));
            g.store(cell, g.u8(1));
            let readers = g.load(g.arrow(column, "readers"));
            let lanes = g.add(readers, g.u32(1));
            let set = g.u64(1);
            g.note_change(column, lanes, 0, row, set);
            // The first mark after a publication links the column.
            let next = g.load(g.arrow(column, "next"));
            let link = g.load(g.deref(next));
            let absent = g.eq(link, g.null(link.t));
            g.if_(absent, |g| {
                g.call("recs_touch_change", &[column, row]);
            });
        });
        self.func("recs_publish_changes", VOID, &[], 0);
        self.define("recs_publish_changes", |g, []| {
            let pending = g.get("recs_change_pending");
            let some = g.ne(pending, g.null(pending.t));
            let untracked = g.get("recs_untracked_write");
            let any = g.bor(some, untracked);
            g.if_(any, |g| {
                let rows = g.call("recs_publish_change_rows", &[]);
                g.profile_add(super::super::profile::CHANGES, rows);
            });
        });
        if self.change_addresses() {
            self.change_address_runtime();
        }
        for table in 0..self.module.world.tables.len() {
            let tracked: Vec<_> = self.change_columns(table).collect();
            for resource in tracked {
                self.change_column_storage(&format!("recs_versions_{table}_{resource}"), resource);
            }
        }
    }

    /// Note in the summary of a lane that a row may be set, when `set` is 1.
    fn note_change(&mut self, column: V, lanes: V, lane: u64, row: V, set: V) {
        let span = self.shr(row, self.u32(12));
        let at = self.mul(span, lanes);
        let at = self.add(at, self.u32(lane));
        let summary = self.load(self.arrow(column, "summary"));
        let word = self.index(summary, at).tagged(Tag::Marks);
        let block = self.shr(row, self.u32(6));
        let block = self.band(block, self.u32(63));
        let bit = self.shl(set, self.cast(block, U64));
        self.compound(Arith::Or, word, bit);
    }

    /// The word of a reader that holds a row, and the shift of the row.
    fn change_bit(&mut self, bits: V, readers: u64, reader: u64, row: V) -> (L, V) {
        let block = self.shr(row, self.u32(6));
        let at = self.mul(block, self.u32(readers));
        let at = self.add(at, self.u32(reader));
        let shift = self.band(row, self.u32(63));
        (
            self.index(bits, at).tagged(Tag::Marks),
            self.cast(shift, U64),
        )
    }

    /// Erase the marks of a row of a compiled table. The marks of the last row
    /// take its place.
    pub(in super::super) fn erase_changes(&mut self, resource: usize, args: &[V; 3]) {
        let readers = self.change_readers(resource).len() as u64;
        if readers > UNROLLED_READERS {
            self.call("recs_erase_change_row", args);
            return;
        }
        let name = format!("recs_erase_changes_{readers}");
        if !self.has_function(&name) {
            self.func(&name, VOID, &args.map(|v| v.t), attr::INLINE);
            self.define(&name, |g, [column, row, last]| {
                g.erase_unrolled(readers, column, row, last)
            });
        }
        self.call(&name, args);
    }

    /// Every lane moves its mark without a branch. A set mark means that its
    /// lane is already linked.
    fn erase_unrolled(&mut self, readers: u64, column: V, row: V, last: V) {
        let capacity = self.load(self.arrow(column, "capacity"));
        self.if_(self.ge(last, capacity), |g| {
            g.if_(g.lt(row, capacity), |g| {
                g.call("recs_erase_change_row", &[column, row, last]);
            });
            g.ret(None);
        });
        let lanes = self.u32(readers + 1);
        let pending = self.load(self.arrow(column, "pending"));
        let bits = self.load(self.arrow(column, "bits"));
        let tail = self.index(pending, last).tagged(Tag::Marks);
        let moved = self.load(tail);
        self.store(self.index(pending, row).tagged(Tag::Marks), moved);
        self.store(tail, self.u8(0));
        let moved = self.cast(moved, U64);
        self.note_change(column, lanes, 0, row, moved);
        for reader in 0..readers {
            let (tail, from) = self.change_bit(bits, readers, reader, last);
            let (hole, to) = self.change_bit(bits, readers, reader, row);
            let word = self.load(tail);
            let moved = self.shr(word, from);
            let moved = self.band(moved, self.u64(1));
            let mask = self.shl(self.u64(1), to);
            let word = self.load(hole);
            let kept = self.band(word, self.compl(mask));
            let set = self.shl(moved, to);
            let word = self.bor(kept, set);
            self.store(hole, word);
            let mask = self.shl(self.u64(1), from);
            let word = self.load(tail);
            let kept = self.band(word, self.compl(mask));
            self.store(tail, kept);
            self.note_change(column, lanes, reader + 1, row, moved);
        }
    }

    /// Move the marks of a row to another compiled table. The arguments are
    /// those of `recs_transfer_change_row`.
    pub(in super::super) fn transfer_changes(&mut self, resource: usize, args: &[V; 6]) {
        let readers = self.change_readers(resource).len() as u64;
        if readers > UNROLLED_READERS {
            self.call("recs_transfer_change_row", args);
            return;
        }
        let name = format!("recs_transfer_changes_{readers}");
        if !self.has_function(&name) {
            self.func(&name, VOID, &args.map(|v| v.t), attr::INLINE);
            self.define(&name, |g, args: [V; 6]| {
                let [_, _, source, from, last, _] = args;
                let capacity = g.load(g.arrow(source, "capacity"));
                g.if_(g.ge(from, capacity), |g| g.ret(None));
                let pending = g.load(g.arrow(source, "pending"));
                let bits = g.load(g.arrow(source, "bits"));
                let mark = g.load(g.index(pending, from).tagged(Tag::Marks));
                let mut marks = g.cast(mark, U64);
                for reader in 0..readers {
                    let (word, shift) = g.change_bit(bits, readers, reader, from);
                    let word = g.load(word);
                    let bit = g.shr(word, shift);
                    marks = g.bor(marks, bit);
                }
                let marks = g.band(marks, g.u64(1));
                let any = g.ne(marks, g.u64(0));
                g.if_(any, |g| {
                    g.call("recs_transfer_change_row", &args);
                    g.ret(None);
                });
                g.erase_unrolled(readers, source, from, last);
            });
        }
        self.call(&name, args);
    }

    /// Borrowed places carry plain pointers. Resolve their column only when
    /// the compiler does not have the row binding at the write site.
    fn change_address_runtime(&mut self) {
        let pcolumn = {
            let column = self.named("recs_changed_column");
            self.ptr(column)
        };
        let range = self.struct_ty(
            "recs_change_range",
            &[
                ("base", U64),
                ("bytes", SIZE),
                ("versions", pcolumn),
                ("resource", U32),
            ],
        );
        let prange = self.ptr(range);
        self.global("recs_change_ranges", prange, None);
        self.global("recs_change_range_count", SIZE, None);
        self.global("recs_change_range_capacity", SIZE, None);
        self.func("recs_change_address_after", SIZE, &[U64], attr::INLINE);
        self.func("recs_remove_change_address", VOID, &[U64], 0);
        self.func(
            "recs_add_change_address",
            VOID,
            &[PVOID, SIZE, pcolumn, U32, PCHAR],
            0,
        );
        self.func(
            "recs_mark_change_address",
            VOID,
            &[PVOID, SIZE, U32, PCHAR],
            attr::INLINE,
        );
        self.define("recs_change_address_after", |g, [address]| {
            let low = g.spill(g.size(0));
            let count = g.get("recs_change_range_count");
            let high = g.spill(count);
            let ranges = g.get("recs_change_ranges");
            g.while_(
                |g| {
                    let l = g.load(low);
                    let h = g.load(high);
                    g.lt(l, h)
                },
                |g| {
                    let l = g.load(low);
                    let h = g.load(high);
                    let span = g.sub(h, l);
                    let half = g.div(span, g.size(2));
                    let mid = g.add(l, half);
                    let base = g.load(g.member(g.index(ranges, mid), "base"));
                    let below = g.le(base, address);
                    g.if_else(
                        below,
                        |g| {
                            let next = g.add(mid, g.size(1));
                            g.store(low, next);
                        },
                        |g| g.store(high, mid),
                    );
                },
            );
            let l = g.load(low);
            g.ret(Some(l));
        });
        self.define("recs_remove_change_address", |g, [base]| {
            let after = g.call("recs_change_address_after", &[base]);
            let count = g.dec(g.g("recs_change_range_count"));
            let start = g.sub(after, g.size(1));
            let tail = g.sub(count, start);
            let ranges = g.get("recs_change_ranges");
            let to = g.index(ranges, start);
            let to = g.addr(to);
            let from = g.index(ranges, after);
            let from = g.addr(from);
            let bytes = g.mul(tail, g.size(g.size_of(range)));
            g.memmove(to, from, bytes);
        });
        self.define(
            "recs_add_change_address",
            |g, [base, size, versions, resource, site]| {
                let key = g.cast(base, U64);
                let at = g.call("recs_change_address_after", &[key]);
                let count = g.get("recs_change_range_count");
                let capacity = g.get("recs_change_range_capacity");
                let full = g.eq(count, capacity);
                g.if_(full, |g| {
                    let limit = g.size(i64::MAX as u64 / g.size_of(range));
                    let over = g.eq(count, limit);
                    g.if_(over, |g| g.storage_error(site));
                    let needed = g.add(count, g.size(1));
                    let next = g.call("recs_capacity", &[capacity, needed, limit]);
                    let ranges = g.g("recs_change_ranges");
                    g.grow(ranges, g.null(PVOID), count, next, site);
                    g.set("recs_change_range_capacity", next);
                });
                let ranges = g.get("recs_change_ranges");
                let to = g.add(at, g.size(1));
                let to = g.index(ranges, to);
                let to = g.addr(to);
                let from = g.index(ranges, at);
                let from_pointer = g.addr(from);
                let moved = g.sub(count, at);
                let bytes = g.mul(moved, g.size(g.size_of(range)));
                g.memmove(to, from_pointer, bytes);
                g.store(g.member(from, "base"), key);
                g.store(g.member(from, "bytes"), size);
                g.store(g.member(from, "versions"), versions);
                g.store(g.member(from, "resource"), resource);
                let next = g.add(count, g.size(1));
                g.set("recs_change_range_count", next);
            },
        );
        self.define(
            "recs_mark_change_address",
            |g, [address, stride, resource, site]| {
                let key = g.cast(address, U64);
                let after = g.call("recs_change_address_after", &[key]);
                let some = g.ne(after, g.size(0));
                g.if_(some, |g| {
                    let ranges = g.get("recs_change_ranges");
                    let at = g.sub(after, g.size(1));
                    let range = g.index(ranges, at);
                    let base = g.load(g.member(range, "base"));
                    let offset = g.sub(key, base);
                    let bytes = g.load(g.member(range, "bytes"));
                    let inside = g.lt(offset, bytes);
                    let owner = g.load(g.member(range, "resource"));
                    let same = g.eq(owner, resource);
                    let hit = g.band(inside, same);
                    g.if_(hit, |g| {
                        let versions = g.load(g.member(range, "versions"));
                        let row = g.div(offset, stride);
                        let row = g.convert(row, U32);
                        g.call("recs_mark_change", &[versions, row, site]);
                    });
                });
            },
        );
    }

    pub(in super::super) fn initialize_change_addresses(&mut self) {
        if !self.change_addresses() {
            return;
        }
        let module = self.module;
        for (table, storage) in module.world.tables.iter().enumerate() {
            if storage.entities.is_empty() {
                continue;
            }
            for (index, &component) in storage.signature.iter().enumerate() {
                let resource = component.index();
                if !self.change_address_for(resource) || !self.has_change_rows(table, resource) {
                    continue;
                }
                let base = self.var(&column(table, component));
                let bytes = self.size(self.size_of(base.t));
                let base = self.decay(base);
                let base = self.cast(base, PVOID);
                let entries = self.var(&format!("recs_entries_{table}"));
                let entry = self.elem(entries, self.u64(index as u64));
                let versions = self.load(self.member(entry, "versions"));
                let site = self.cstr("world initialization");
                let resource = self.u32(resource as u64);
                self.call(
                    "recs_add_change_address",
                    &[base, bytes, versions, resource, site],
                );
            }
        }
    }

    pub(in super::super) fn changes_storage(&mut self) {
        let module = self.module;
        let plan = &module.host;
        if !self.has_changes() {
            return;
        }
        let cursor = self.named("recs_change_cursor");
        let pcursor = self.ptr(cursor);
        let mut windows = BTreeMap::new();
        // A baked tree already holds the initial poses.
        let baked = self
            .fixed_parent
            .and(module.engine)
            .and_then(|engine| engine.work(Work::Transforms))
            .map(DeclId::index);
        for (work, plan) in plan.works.iter().enumerate() {
            for &query in &plan.change_queries {
                let window = windows.entry(query).or_insert(0u64);
                let seen = self.bool(baked == Some(work));
                let init =
                    self.const_fields(cursor, &[("seen", seen), ("window", self.u32(*window))]);
                *window += 1;
                self.global(&format!("recs_window_{work}_{query}"), cursor, Some(init));
            }
        }
        for query in windows.into_keys() {
            self.global(&format!("recs_cursor_{query}"), pcursor, None);
        }
        for &resource in &plan.versioned {
            let component = DeclId::from_index(resource);
            let mut ranges = Vec::new();
            for (table, storage) in module.world.tables.iter().enumerate() {
                if !storage.contains(component) {
                    continue;
                }
                if module.changes[&(table, resource)] == ChangeMode::Initial {
                    continue;
                }

                let index = storage
                    .columns
                    .iter()
                    .position(|col| col.component == component);
                if index.is_some_and(|index| {
                    module.world_use.columns[table][index]
                        != crate::native::world::ColumnUse::Unused
                }) {
                    ranges.push(table);
                }
            }
            let address_needed = self.change_address_for(resource);
            if !address_needed {
                continue;
            }
            let record = self.rty(Type::Record(component));
            let stride = self.size_of(record).max(1);
            let name = format!("recs_touch_{resource}");
            self.func(&name, VOID, &[PVOID, PCHAR], attr::INLINE);
            self.define(&name, |g, [address, site]| {
                let stride = g.size(stride);
                let resource = g.u32(resource as u64);
                g.call(
                    "recs_mark_change_address",
                    &[address, stride, resource, site],
                );
            });
        }
        for &resource in &plan.versioned_pairs {
            if !module
                .relations
                .get(&resource)
                .is_some_and(|plan| plan.data)
            {
                continue;
            }
            let record = self.rty(Type::Record(DeclId::from_index(resource)));
            let stride = self.size_of(record).max(1);
            let name = format!("recs_touch_{resource}");
            self.func(&name, VOID, &[PVOID, PCHAR], attr::INLINE);
            self.define(&name, |g, [address, site]| {
                let key = g.cast(address, U64);
                let values = g.get(&format!("r{resource}_values"));
                let base = g.cast(values, U64);
                let offset = g.sub(key, base);
                let relation = g.g(&format!("r{resource}"));
                let count = g.load(g.member(relation, "count"));
                let count = g.convert(count, SIZE);
                let bytes = g.mul(count, g.size(stride));
                let inside = g.lt(offset, bytes);
                g.if_(inside, |g| {
                    let versions = g.g(&format!("r{resource}_versions"));
                    let versions = g.addr(versions);
                    let row = g.div(offset, g.size(stride));
                    let row = g.convert(row, U32);
                    g.call("recs_mark_change", &[versions, row, site]);
                });
            });
        }
    }

    pub(in super::super) fn change_column_storage(&mut self, name: &str, resource: usize) {
        let column = self.named("recs_changed_column");
        let readers = self.u32(self.change_readers(resource).len() as u64);
        let first = self.u32(self.first_reader(resource) as u64);
        let init = self.const_fields(column, &[("readers", readers), ("first", first)]);
        self.global(name, column, Some(init));
    }

    pub(in super::super) fn has_change_rows(&self, table: usize, resource: usize) -> bool {
        self.module.changes.get(&(table, resource)) == Some(&ChangeMode::Rows)
    }

    fn marked(&self, tables: impl Iterator<Item = usize>, resource: usize) -> Marked {
        let component = DeclId::from_index(resource);
        // A table that appears at run time keeps marks.
        let (mut some, mut all) = (self.module.commands.creates_tables(), true);
        for table in tables.filter(|&table| self.module.world.tables[table].contains(component)) {
            let rows = self.has_change_rows(table, resource);
            some |= rows;
            all &= rows;
        }
        match (some, all) {
            (false, _) => Marked::None,
            (true, false) => Marked::Some,
            (true, true) => Marked::All,
        }
    }

    /// Whether a compiled table has a tracked component without marks.
    pub(in super::super) fn skips_marks(&self) -> bool {
        let modes = self.module.changes.values();
        modes.into_iter().any(|&mode| mode == ChangeMode::Initial)
    }

    /// The marks kept by the tables of a scan.
    pub(in super::super) fn scan_marked(&self, scan: usize, resource: usize) -> Marked {
        self.marked(self.module.scans[scan].tables.iter().copied(), resource)
    }

    /// Run `mark` when the table of the current row keeps marks. `marks` is a
    /// pointer that is null in the others.
    fn if_marked(&mut self, marked: Marked, marks: &str, mark: impl FnOnce(&mut Self)) {
        match marked {
            Marked::None => {}
            Marked::Some => {
                let marks = self.get(marks);
                self.if_(self.ne(marks, self.null(marks.t)), mark);
            }
            Marked::All => mark(self),
        }
    }

    pub(in super::super) fn change_columns(
        &self,
        table: usize,
    ) -> impl Iterator<Item = usize> + use<'_> {
        self.module.world.tables[table]
            .signature
            .iter()
            .map(|component| component.index())
            .filter(move |component| self.has_change_rows(table, *component))
    }

    pub(in super::super) fn drop_changes(&mut self) {
        if !self.has_changes() {
            return;
        }
        if self.change_addresses() {
            let ranges = self.get("recs_change_ranges");
            let ranges = self.cast(ranges, PVOID);
            self.call("free", &[ranges]);
        }
    }

    pub(in super::super) fn touch_change(
        &mut self,
        place: usize,
        resource: usize,
        address: L,
        span: Span,
    ) {
        use crate::native::publication::VersionWrite;
        let site = self.location(span);
        match self
            .module
            .host
            .bound_version_writes
            .get(&(place, resource))
        {
            Some(VersionWrite::Scan(scan)) => {
                let marked = self.scan_marked(*scan, resource);
                let marks = format!("q{scan}_write_version_{resource}");
                self.if_marked(marked, &marks, |g| {
                    let cell = g.scan_change_cell(*scan, resource);
                    g.store(cell, g.u8(1));
                });
            }
            Some(VersionWrite::Point(local)) => {
                let local = local.index();
                let marked = self.marked(0..self.module.world.tables.len(), resource);
                let marks = format!("l{local}_versions");
                self.if_marked(marked, &marks, |g| {
                    let versions = g.get(&marks);
                    let row = g.get(&format!("l{local}_row"));
                    g.call("recs_mark_change", &[versions, row, site]);
                });
            }
            None => {
                let pointer = self.addr(address);
                let pointer = self.cast(pointer, PVOID);
                self.call(&format!("recs_touch_{resource}"), &[pointer, site]);
            }
        }
    }

    /// The pending byte of the current row in a column opened by its scan.
    fn scan_change_cell(&mut self, scan: usize, resource: usize) -> L {
        let pending = self.get(&format!("q{scan}_write_version_{resource}"));
        let row = self.get(&format!("q{scan}_row"));
        self.index(pending, row).tagged(Tag::Marks)
    }

    /// Record a store through a scanned row without a branch on the row, when
    /// nothing else observes it. The loop can then be vectorized.
    pub(in super::super) fn mark_scan_store(&mut self, place: usize, changed: V) -> bool {
        let Some(cells) = self.module.host.scan_marks(place) else {
            return false;
        };
        for (scan, resource) in cells {
            let marked = self.scan_marked(scan, resource);
            let marks = format!("q{scan}_write_version_{resource}");
            self.if_marked(marked, &marks, |g| {
                let cell = g.scan_change_cell(scan, resource);
                let marked = g.load(cell);
                let changed = g.cast(changed, U8);
                let marked = g.bor(marked, changed);
                g.assign(cell, marked);
            });
        }
        true
    }

    pub(in super::super) fn begin_changes(&mut self, work: DeclId) {
        let module = self.module;

        let work = work.index();
        for query in &module.host.works[work].change_queries {
            let window = self.g(&format!("recs_window_{work}_{query}"));
            let window = self.addr(window);
            self.set(&format!("recs_cursor_{query}"), window);
        }
    }

    pub(in super::super) fn ack_changes(&mut self, work: DeclId) {
        let module = self.module;
        let work = work.index();
        for query in &module.host.works[work].change_queries {
            let cursor = self.g(&format!("recs_window_{work}_{query}"));
            let traversed = self.load(self.member(cursor, "traversed"));
            self.if_(traversed, |g| {
                let version = g.get("recs_change_version");
                g.store(g.member(cursor, "last"), version);
                g.store(g.member(cursor, "seen"), g.bool(true));
                g.store(g.member(cursor, "traversed"), g.bool(false));
                for resource in g.changed_resources(*query) {
                    let lane = g
                        .change_readers(resource)
                        .iter()
                        .position(|&reader| reader == (work, *query))
                        .unwrap() as u64;
                    let head = g.u32(g.first_reader(resource) as u64 + lane);
                    let first = g.load(g.elem(g.g("recs_change_heads"), head));
                    let dirty = g.ne(first, g.null(first.t));
                    g.if_(dirty, |g| {
                        g.call("recs_clear_changes", &[head, g.u32(lane + 1)]);
                    });
                }
            });
        }
    }

    pub(in super::super) fn change_scan_locals(&mut self, id: usize) {
        let module = self.module;
        let plan = &module.host.scans[id];
        let types = plan.tracked().then_some(&plan.changed);
        let pair_driver = module.scans[id].pair_driver;
        if types.is_none()
            && !module.host.scans[id].changed_pairs
            && !module.host.scans[id].changed_projections
        {
            return;
        }
        self.local(&format!("q{id}_last"), U64);
        self.local(&format!("q{id}_seen"), BOOL);

        // Rows up to the end of a run need no further test.
        let terms = types.map_or(usize::from(pair_driver), Vec::len);
        if terms != 0 {
            self.local(&format!("q{id}_run"), U32);
            self.local(&format!("q{id}_rest"), U64);
            let term = self.named("recs_change_term");
            let terms = self.array(term, terms as u64);
            self.local(&format!("q{id}_changes"), terms);
        }
        if pair_driver {
            self.local(&format!("q{id}_sparse"), BOOL);
        }
    }

    pub(in super::super) fn begin_change_scan(&mut self, id: usize, empty: bool) {
        let module = self.module;
        let components = module.host.scans[id].tracked();
        if !components
            && !module.host.scans[id].changed_pairs
            && !module.host.scans[id].changed_projections
        {
            return;
        }
        let query = module.scans[id].query.index();
        let observer = module.host.scans[id].reaction.is_some();
        let unobserved = |g: &mut Self| {
            let cursor = g.get(&format!("recs_cursor_{query}"));
            g.store(g.arrow(cursor, "traversed"), g.bool(true));
            if empty {
                return;
            }
            let last = g.load(g.arrow(cursor, "last"));
            g.set(&format!("q{id}_last"), last);
            let seen = g.load(g.arrow(cursor, "seen"));
            g.set(&format!("q{id}_seen"), seen);
            let version = g.get("recs_change_version");
            let current = g.eq(last, version);
            let done = g.band(seen, current);
            g.goto_if(done, &format!("q{id}_done"));
            if !module.scans[id].pair_driver {
                let changed: BTreeSet<_> = module.scans[id]
                    .pairs
                    .iter()
                    .filter(|term| term.filter == crate::syntax::ast::Filter::Changed)
                    .map(|term| term.relation.index())
                    .collect();
                for relation in changed {
                    let versions = g.g(&format!("r{relation}_versions"));
                    let versions = g.addr(versions);
                    let reader = g.change_reader(query, relation);
                    let some = g.call("recs_has_changes", &[versions, reader]);
                    let done = g.band(seen, g.not(some));
                    g.goto_if(done, &format!("q{id}_done"));
                }
            }
        };
        if !observer {
            unobserved(self);
            return;
        }
        let observe = self.get("recs_observe_rows");
        if empty {
            self.if_(self.not(observe), unobserved);
            return;
        }
        self.if_else(self.not(observe), unobserved, |g| {
            g.set(&format!("q{id}_last"), g.u64(0));
            g.set(&format!("q{id}_seen"), g.bool(false));
        });
    }

    /// Bind a filtered column to its reader in `q{id}_changes`.
    pub(in super::super) fn bind_change_term(
        &mut self,
        id: usize,
        at: usize,
        resource: usize,
        column: V,
    ) {
        let query = self.module.scans[id].query.index();
        let reader = self.change_reader(query, resource);
        let terms = self.var(&format!("q{id}_changes"));
        let term = self.elem(terms, self.u64(at as u64));
        self.store(self.member(term, "column"), column);
        self.store(self.member(term, "reader"), reader);
    }

    /// Find the next run of changed rows from `from` on. Return its first row,
    /// which is `count` when none is left, and store its end.
    pub(in super::super) fn next_change_run(
        &mut self,
        id: usize,
        terms: usize,
        from: V,
        count: V,
    ) -> V {
        let place = self.var(&format!("q{id}_changes"));
        let changes = self.decay(place);
        let terms = self.u32(terms as u64);
        let place = self.var(&format!("q{id}_rest"));
        let rest = self.addr(place);
        let found = self.call("recs_next_changes", &[changes, terms, from, count, rest]);
        let end = self.shr(found, self.u64(32));
        self.set(&format!("q{id}_run"), self.cast(end, U32));
        self.cast(found, U32)
    }

    /// The run after the one that ended at `next`. The other runs of its block
    /// are in `q{id}_rest`, so most need no search.
    pub(in super::super) fn following_change_run(
        &mut self,
        id: usize,
        terms: usize,
        next: V,
        count: V,
    ) -> V {
        let place = self.var(&format!("q{id}_rest"));
        let rest = self.load(place);
        let some = self.ne(rest, self.u64(0));
        self.ternary(
            some,
            |g| {
                let base = g.band(next, g.u32(!63 & u64::from(u32::MAX)));
                let start = g.ctz(rest);
                let lowest = g.band(rest, g.neg(rest));
                let past = g.add(rest, lowest);
                let left = g.band(rest, past);
                g.store(place, left);
                // The end of the last block does not fit in the word.
                let shifted = g.shr(rest, start);
                let length = g.ctz(g.compl(shifted));
                let end = g.add(start, length);
                let end = g.add(base, g.cast(end, U32));
                g.set(&format!("q{id}_run"), end);
                g.add(base, g.cast(start, U32))
            },
            |g| g.next_change_run(id, terms, next, count),
        )
    }

    pub(in super::super) fn bind_changed_rows(&mut self, id: usize, count: V, columns: &[V]) {
        let module = self.module;
        let types = &module.host.scans[id].changed;
        self.set(&format!("q{id}_run"), count);
        let seen = self.get(&format!("q{id}_seen"));
        self.if_(seen, |g| {
            let advance = format!("q{id}_advance");
            for (at, (&ty, &column)) in types.iter().zip(columns).enumerate() {
                if module.scans[id]
                    .tables
                    .iter()
                    .any(|&table| !g.has_change_rows(table, ty))
                {
                    let none = g.eq(column, g.null(column.t));
                    g.goto_if(none, &advance);
                }
                g.bind_change_term(id, at, ty, column);
            }
            let first = g.next_change_run(id, types.len(), g.u32(0), count);
            g.set(&format!("q{id}_row"), first);
            let none = g.eq(first, count);
            g.goto_if(none, &advance);
        });
    }

    pub(in super::super) fn advance_change_row(&mut self, id: usize, count: V) {
        let terms = self.module.host.scans[id].changed.len();
        let advance = format!("q{id}_advance");
        let row = self.var(&format!("q{id}_row"));
        let next = self.next_row(row);
        let end = self.get(&format!("q{id}_run"));
        let finished = self.eq(next, end);
        self.if_(finished, |g| {
            let last = g.eq(next, count);
            g.goto_if(last, &advance);
            let first = g.following_change_run(id, terms, next, count);
            g.store(row, first);
            let none = g.eq(first, count);
            g.goto_if(none, &advance);
            g.goto(&format!("q{id}_body"));
        });
    }
}
