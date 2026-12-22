//! Published versions of component columns and consumer cursors.
use super::Gen;
use super::cg::*;
use crate::ir::Type;
use crate::native::codegen::bindings::column;
use crate::native::low::ChangeMode;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::BTreeSet;

impl Gen<'_> {
    pub(super) fn has_changes(&self) -> bool {
        self.module
            .host
            .scans
            .iter()
            .any(|scan| scan.filters_changes())
    }

    pub(super) fn tracks_components(&self) -> bool {
        !self.module.host.versioned.is_empty()
    }

    pub(super) fn change_addresses(&self) -> bool {
        !self.module.host.addressed_versions.is_empty()
    }

    pub(super) fn change_address_for(&self, resource: usize) -> bool {
        self.module.host.addressed_versions.contains(&resource)
    }

    fn change_column_ty(&self) -> Ty {
        self.named("recs_changed_column")
    }

    /// The change runtime, configured for this program.
    pub(super) fn change_runtime(&mut self) {
        if !self.has_changes() {
            return;
        }
        let mut row = vec![("version", U64)];
        row.push(("position", U32));
        row.push(("pending", SIZE));
        let row = self.struct_ty("recs_changed_row", &row);
        let prow = self.ptr(row);
        let mut fields = vec![("rows", prow)];
        fields.push(("image", prow));
        fields.push(("capacity", U32));
        fields.push(("heap", self.ptr(U32)));
        fields.push(("recent_version", U64));
        fields.push(("count", U32));
        fields.push(("heap_capacity", U32));
        fields.push(("recent", U32));
        let column = self.struct_ty("recs_changed_column", &fields);
        let pcolumn = self.ptr(column);
        let pending = self.struct_ty("recs_pending_change", &[("column", pcolumn), ("row", U32)]);
        let ppending = self.ptr(pending);
        self.struct_ty(
            "recs_change_cursor",
            &[("last", U64), ("seen", BOOL), ("traversed", BOOL)],
        );
        self.global("recs_change_version", U64, None);
        self.global("recs_changes", ppending, None);
        self.global("recs_changes_count", SIZE, None);
        self.global("recs_changes_capacity", SIZE, None);
        self.global("recs_untracked_write", BOOL, None);

        let flags = attr::COLD | attr::NOINLINE;
        self.func("recs_grow_changes", VOID, &[PCHAR], flags);
        self.func(
            "recs_mark_change",
            VOID,
            &[pcolumn, U32, PCHAR],
            attr::INLINE,
        );
        self.func("recs_changed_since", BOOL, &[pcolumn, U64], attr::INLINE);
        self.func("recs_sparse_window", BOOL, &[pcolumn, U32], attr::INLINE);
        self.func("recs_publish_changes", VOID, &[], 0);
        self.func(
            "recs_grow_change_column",
            VOID,
            &[pcolumn, U32, PCHAR],
            flags,
        );
        self.func("recs_row_version", U64, &[pcolumn, U32], attr::INLINE);

        self.define("recs_grow_changes", &["site"], |g| {
            let site = g.get("site");
            let limit = g.size(i64::MAX as u64 / g.size_of(pending));
            let count = g.get("recs_changes_count");
            let full = g.eq(count, limit);
            g.if_(full, |g| g.storage_error(site));
            let capacity = g.get("recs_changes_capacity");
            let needed = g.add(count, g.size(1));
            let next = g.call("recs_capacity", &[capacity, needed, limit]);
            let changes = g.g("recs_changes");
            g.grow(changes, g.null(PVOID), count, next, site);
            g.set("recs_changes_capacity", next);
        });

        // Append a pending change unless the row already has one.
        let push = |g: &mut Self, site: V| {
            let count = g.get("recs_changes_count");
            let capacity = g.get("recs_changes_capacity");
            let full = g.eq(count, capacity);
            g.if_(full, |g| {
                g.call("recs_grow_changes", &[site]);
            });
            count
        };
        let append = |g: &mut Self, column: V, row: V, count: V| {
            let changes = g.get("recs_changes");
            let slot = g.index(changes, count);
            g.store(g.member(slot, "column"), column);
            g.store(g.member(slot, "row"), row);
            let next = g.add(count, g.size(1));
            g.set("recs_changes_count", next);
        };

        self.define("recs_grow_change_column", &["column", "row", "site"], |g| {
            let column = g.get("column");
            let row = g.get("row");
            let site = g.get("site");
            let capacity = g.load(g.arrow(column, "capacity"));
            let used = g.convert(capacity, SIZE);
            let row = g.convert(row, SIZE);
            let needed = g.add(row, g.size(1));
            let next = g.call("recs_capacity", &[used, needed, g.size(u32::MAX.into())]);
            let next = g.convert(next, U32);
            let rows = g.arrow(column, "rows");
            let image = g.load(g.arrow(column, "image"));
            g.grow(rows, image, capacity, next, site);
            let base = g.load(rows);
            let tail = g.index(base, capacity);
            let tail = g.addr(tail);
            let added = g.sub(next, capacity);
            let added = g.convert(added, SIZE);
            let bytes = g.mul(added, g.size(g.size_of(row_ty(g))));
            g.memset(tail, 0, bytes);
            g.store(g.arrow(column, "capacity"), next);
        });
        self.define("recs_mark_change", &["column", "row", "site"], |g| {
            let column = g.get("column");
            let row = g.get("row");
            let site = g.get("site");
            let capacity = g.load(g.arrow(column, "capacity"));
            let outside = g.ge(row, capacity);
            g.if_(outside, |g| {
                g.call("recs_grow_change_column", &[column, row, site]);
            });
            let rows = g.load(g.arrow(column, "rows"));
            let cell = g.index(rows, row);
            let pending = g.load(g.member(cell, "pending"));
            let marked = g.ne(pending, g.size(0));
            g.if_(marked, |g| g.ret(None));
            let count = push(g, site);
            let next = g.add(count, g.size(1));
            g.store(g.member(cell, "pending"), next);
            append(g, column, row, count);
        });

        self.define("recs_row_version", &["column", "row"], |g| {
            let column = g.get("column");
            let row = g.get("row");
            let capacity = g.load(g.arrow(column, "capacity"));
            let inside = g.lt(row, capacity);
            let version = g.ternary(
                inside,
                |g| {
                    let rows = g.load(g.arrow(column, "rows"));
                    g.load(g.member(g.index(rows, row), "version"))
                },
                |g| g.u64(0),
            );
            g.ret(Some(version));
        });
        self.define("recs_changed_since", &["column", "last"], |g| {
            let column = g.get("column");
            let last = g.get("last");
            let changed = {
                let count = g.load(g.arrow(column, "count"));
                let some = g.ne(count, g.u32(0));
                g.and(some, |g| {
                    let heap = g.load(g.arrow(column, "heap"));
                    let top = g.load(g.index(heap, g.u32(0)));
                    let rows = g.load(g.arrow(column, "rows"));
                    let version = g.load(g.member(g.index(rows, top), "version"));
                    g.gt(version, last)
                })
            };
            g.ret(Some(changed));
        });
        self.define("recs_sparse_window", &["column", "rows"], |g| {
            let column = g.get("column");
            let rows = g.get("rows");
            let recent = g.load(g.arrow(column, "recent_version"));
            let version = g.get("recs_change_version");
            let stale = g.ne(recent, version);
            g.if_(stale, |g| g.ret(Some(g.bool(true))));
            let recent = g.load(g.arrow(column, "recent"));
            let half = g.div(rows, g.u32(2));
            let odd = g.band(rows, g.u32(1));
            let bound = g.add(half, odd);
            let sparse = g.lt(recent, bound);
            g.ret(Some(sparse));
        });
        self.change_heap();
        self.publish_changes_function();
        if self.change_addresses() {
            self.change_address_runtime();
        }
        for table in 0..self.module.world.tables.len() {
            let tracked: Vec<_> = self.change_columns(table).collect();
            for resource in tracked {
                self.change_column_storage(table, resource);
            }
        }
    }

    /// A binary max heap keeps one published version per row.
    fn change_heap(&mut self) {
        let pcolumn = {
            let column = self.change_column_ty();
            self.ptr(column)
        };
        self.func("recs_heap_write", VOID, &[pcolumn, U32, U32], attr::INLINE);
        self.func("recs_heap_up", VOID, &[pcolumn, U32, U32], 0);
        self.func("recs_heap_down", VOID, &[pcolumn, U32, U32], 0);
        self.func(
            "recs_grow_change_heap",
            VOID,
            &[pcolumn, PCHAR],
            attr::COLD | attr::NOINLINE,
        );
        self.func(
            "recs_heap_version",
            VOID,
            &[pcolumn, U32, U64, PCHAR],
            attr::INLINE,
        );
        self.func(
            "recs_erase_heap_row",
            VOID,
            &[pcolumn, U32, U32],
            attr::INLINE,
        );
        self.func(
            "recs_transfer_heap_row",
            VOID,
            &[pcolumn, U32, pcolumn, U32, U32, PCHAR],
            attr::INLINE,
        );
        self.func(
            "recs_next_heap_change",
            U32,
            &[pcolumn, U32, U64],
            attr::INLINE,
        );
        self.func("recs_drop_change_heap", VOID, &[pcolumn], attr::INLINE);
        let heap_at = |g: &Self, column: V, at: V| {
            let heap = g.load(g.arrow(column, "heap"));
            g.index(heap, at)
        };
        let version_of = |g: &Self, column: V, row: V| {
            let rows = g.load(g.arrow(column, "rows"));
            g.load(g.member(g.index(rows, row), "version"))
        };
        self.define("recs_heap_write", &["column", "at", "row"], |g| {
            let column = g.get("column");
            let at = g.get("at");
            let row = g.get("row");
            let slot = heap_at(g, column, at);
            g.store(slot, row);
            let rows = g.load(g.arrow(column, "rows"));
            let position = g.add(at, g.u32(1));
            g.store(g.member(g.index(rows, row), "position"), position);
        });
        self.define("recs_heap_up", &["column", "at", "row"], |g| {
            let column = g.get("column");
            let row = g.get("row");
            let at = g.var("at");
            let version = version_of(g, column, row);
            g.while_(
                |g| {
                    let a = g.load(at);
                    g.ne(a, g.u32(0))
                },
                |g| {
                    let a = g.load(at);
                    let parent = g.sub(a, g.u32(1));
                    let parent = g.div(parent, g.u32(2));
                    let other = g.load(heap_at(g, column, parent));
                    let theirs = version_of(g, column, other);
                    let done = g.ge(theirs, version);
                    g.if_(done, |g| g.brk());
                    g.call("recs_heap_write", &[column, a, other]);
                    g.store(at, parent);
                },
            );
            let a = g.load(at);
            g.call("recs_heap_write", &[column, a, row]);
        });
        self.define("recs_heap_down", &["column", "at", "row"], |g| {
            let column = g.get("column");
            let row = g.get("row");
            let at = g.var("at");
            let version = version_of(g, column, row);
            g.while_(
                |g| {
                    let a = g.load(at);
                    let count = g.load(g.arrow(column, "count"));
                    let half = g.div(count, g.u32(2));
                    g.lt(a, half)
                },
                |g| {
                    let a = g.load(at);
                    let twice = g.mul(a, g.u32(2));
                    let first = g.add(twice, g.u32(1));
                    let child = g.let_("child", first);
                    let right = g.add(first, g.u32(1));
                    let count = g.load(g.arrow(column, "count"));
                    let exists = g.lt(right, count);
                    let larger = g.and(exists, |g| {
                        let left = g.load(heap_at(g, column, first));
                        let left = version_of(g, column, left);
                        let other = g.load(heap_at(g, column, right));
                        let other = version_of(g, column, other);
                        g.lt(left, other)
                    });
                    g.if_(larger, |g| {
                        g.inc(child);
                    });
                    let c = g.load(child);
                    let other = g.load(heap_at(g, column, c));
                    let theirs = version_of(g, column, other);
                    let done = g.le(theirs, version);
                    g.if_(done, |g| g.brk());
                    g.call("recs_heap_write", &[column, a, other]);
                    g.store(at, c);
                },
            );
            let a = g.load(at);
            g.call("recs_heap_write", &[column, a, row]);
        });
        self.define("recs_grow_change_heap", &["column", "site"], |g| {
            let column = g.get("column");
            let site = g.get("site");
            let count = g.load(g.arrow(column, "count"));
            let full = g.eq(count, g.u32(u32::MAX.into()));
            g.if_(full, |g| g.storage_error(site));
            let capacity = g.load(g.arrow(column, "heap_capacity"));
            let capacity = g.convert(capacity, SIZE);
            let wide = g.convert(count, SIZE);
            let needed = g.add(wide, g.size(1));
            let next = g.call(
                "recs_capacity",
                &[capacity, needed, g.size(u32::MAX.into())],
            );
            let heap = g.arrow(column, "heap");
            g.grow(heap, g.null(PVOID), count, next, site);
            g.store(g.arrow(column, "heap_capacity"), g.convert(next, U32));
        });
        self.define(
            "recs_heap_version",
            &["column", "row", "version", "site"],
            |g| {
                let column = g.get("column");
                let row = g.get("row");
                let version = g.get("version");
                let site = g.get("site");
                let rows = g.load(g.arrow(column, "rows"));
                let cell = g.index(rows, row);
                let recent_version = g.arrow(column, "recent_version");
                let current = g.load(recent_version);
                let fresh = g.ge(version, current);
                let had = g.load(g.member(cell, "version"));
                let differs = g.ne(had, version);
                let counted = g.band(fresh, differs);
                g.if_(counted, |g| {
                    let current = g.load(recent_version);
                    let other = g.ne(current, version);
                    g.if_(other, |g| {
                        g.store(recent_version, version);
                        g.store(g.arrow(column, "recent"), g.u32(0));
                    });
                    g.inc(g.arrow(column, "recent"));
                });
                g.store(g.member(cell, "version"), version);
                let position = g.load(g.member(cell, "position"));
                let at = g.let_("at", position);
                let absent = g.eq(position, g.u32(0));
                g.if_(absent, |g| {
                    let count = g.load(g.arrow(column, "count"));
                    let capacity = g.load(g.arrow(column, "heap_capacity"));
                    let full = g.eq(count, capacity);
                    g.if_(full, |g| {
                        g.call("recs_grow_change_heap", &[column, site]);
                    });
                    let next = g.inc(g.arrow(column, "count"));
                    g.store(at, next);
                });
                let a = g.load(at);
                let a = g.sub(a, g.u32(1));
                g.call("recs_heap_up", &[column, a, row]);
            },
        );
        self.define("recs_erase_heap_row", &["column", "row", "last"], |g| {
            let column = g.get("column");
            let row = g.get("row");
            let last = g.get("last");
            let capacity = g.load(g.arrow(column, "capacity"));
            let outside = g.ge(row, capacity);
            g.if_(outside, |g| g.ret(None));
            let rows = g.load(g.arrow(column, "rows"));
            let cell = g.index(rows, row);
            let position = g.load(g.member(cell, "position"));
            let placed = g.ne(position, g.u32(0));
            g.if_(placed, |g| {
                let version = g.load(g.member(cell, "version"));
                let recent = g.load(g.arrow(column, "recent_version"));
                let counted = g.eq(version, recent);
                g.if_(counted, |g| {
                    g.dec(g.arrow(column, "recent"));
                });
                let at = g.sub(position, g.u32(1));
                let count = g.dec(g.arrow(column, "count"));
                let tail = g.load(heap_at(g, column, count));
                let inside = g.lt(at, count);
                g.if_(inside, |g| {
                    let theirs = version_of(g, column, tail);
                    let mine = g.load(g.member(cell, "version"));
                    let up = g.gt(theirs, mine);
                    g.if_else(
                        up,
                        |g| {
                            g.call("recs_heap_up", &[column, at, tail]);
                        },
                        |g| {
                            g.call("recs_heap_down", &[column, at, tail]);
                        },
                    );
                });
            });
            let pending = g.load(g.member(cell, "pending"));
            let some = g.ne(pending, g.size(0));
            g.if_(some, |g| {
                let changes = g.get("recs_changes");
                let i = g.sub(pending, g.size(1));
                let slot = g.member(g.index(changes, i), "column");
                g.store(slot, g.null(slot.t));
            });
            g.clear(cell);
            let moved = g.ne(row, last);
            let present = g.lt(last, capacity);
            let moved = g.band(moved, present);
            g.if_(moved, |g| {
                let source = g.index(rows, last);
                g.copy(cell, source);
                let position = g.load(g.member(cell, "position"));
                let placed = g.ne(position, g.u32(0));
                g.if_(placed, |g| {
                    let at = g.sub(position, g.u32(1));
                    let slot = heap_at(g, column, at);
                    g.store(slot, row);
                });
                let pending = g.load(g.member(cell, "pending"));
                let some = g.ne(pending, g.size(0));
                g.if_(some, |g| {
                    let changes = g.get("recs_changes");
                    let i = g.sub(pending, g.size(1));
                    let slot = g.member(g.index(changes, i), "row");
                    g.store(slot, row);
                });
                g.clear(source);
            });
        });
        self.define(
            "recs_transfer_heap_row",
            &["target", "to", "source", "from", "last", "site"],
            |g| {
                let target = g.get("target");
                let to = g.get("to");
                let source = g.get("source");
                let from = g.get("from");
                let last = g.get("last");
                let site = g.get("site");
                let capacity = g.load(g.arrow(source, "capacity"));
                let inside = g.lt(from, capacity);
                g.if_(inside, |g| {
                    let rows = g.load(g.arrow(source, "rows"));
                    let cell = g.index(rows, from);
                    let version = g.load(g.member(cell, "version"));
                    let pending = g.load(g.member(cell, "pending"));
                    let has_pending = g.ne(pending, g.size(0));
                    let has_version = g.ne(version, g.u64(0));
                    let any = g.bor(has_pending, has_version);
                    g.if_(any, |g| {
                        let capacity = g.load(g.arrow(target, "capacity"));
                        let outside = g.ge(to, capacity);
                        g.if_(outside, |g| {
                            g.call("recs_grow_change_column", &[target, to, site]);
                        });
                        g.if_(has_version, |g| {
                            g.call("recs_heap_version", &[target, to, version, site]);
                        });
                        g.call("recs_erase_heap_row", &[source, from, last]);
                        g.if_(has_pending, |g| {
                            let rows = g.load(g.arrow(target, "rows"));
                            g.store(g.member(g.index(rows, to), "pending"), pending);
                            let changes = g.get("recs_changes");
                            let i = g.sub(pending, g.size(1));
                            let slot = g.index(changes, i);
                            g.store(g.member(slot, "column"), target);
                            g.store(g.member(slot, "row"), to);
                        });
                        g.ret(None);
                    });
                });
                g.call("recs_erase_heap_row", &[source, from, last]);
            },
        );
        self.define("recs_next_heap_change", &["column", "at", "last"], |g| {
            let column = g.get("column");
            let at = g.var("at");
            let last = g.get("last");
            let count = g.load(g.arrow(column, "count"));
            let a = g.load(at);
            let half = g.div(count, g.u32(2));
            let inner = g.lt(a, half);
            g.if_(inner, |g| {
                let twice = g.mul(a, g.u32(2));
                let left = g.add(twice, g.u32(1));
                let row = g.load(heap_at(g, column, left));
                let version = version_of(g, column, row);
                let newer = g.gt(version, last);
                g.if_(newer, |g| g.ret(Some(left)));
                let right = g.add(left, g.u32(1));
                let exists = g.lt(right, count);
                let found = g.and(exists, |g| {
                    let row = g.load(heap_at(g, column, right));
                    let version = version_of(g, column, row);
                    g.gt(version, last)
                });
                g.if_(found, |g| g.ret(Some(right)));
            });
            g.while_(
                |g| {
                    let a = g.load(at);
                    g.ne(a, g.u32(0))
                },
                |g| {
                    let a = g.load(at);
                    let odd = g.band(a, g.u32(1));
                    let odd = g.ne(odd, g.u32(0));
                    let next = g.add(a, g.u32(1));
                    let found = g.and(odd, |g| {
                        let exists = g.lt(next, count);
                        g.and(exists, |g| {
                            let row = g.load(heap_at(g, column, next));
                            let version = version_of(g, column, row);
                            g.gt(version, last)
                        })
                    });
                    g.if_(found, |g| g.ret(Some(next)));
                    let parent = g.sub(a, g.u32(1));
                    let parent = g.div(parent, g.u32(2));
                    g.store(at, parent);
                },
            );
            g.ret(Some(g.u32(u32::MAX.into())));
        });
        self.define("recs_drop_change_heap", &["column"], |g| {
            let column = g.get("column");
            let rows = g.load(g.arrow(column, "rows"));
            let image = g.load(g.arrow(column, "image"));
            let owned = g.ne(rows, image);
            g.if_(owned, |g| {
                let raw = g.cast(rows, PVOID);
                g.call("free", &[raw]);
            });
            let heap = g.load(g.arrow(column, "heap"));
            let heap = g.cast(heap, PVOID);
            g.call("free", &[heap]);
        });
    }

    fn publish_changes_function(&mut self) {
        self.define("recs_publish_changes", &[], |g| {
            let count = g.get("recs_changes_count");
            let first = g.let_("first", g.size(0));
            let changes = g.get("recs_changes");
            g.while_(
                |g| {
                    let f = g.load(first);
                    let inside = g.lt(f, count);
                    g.and(inside, |g| {
                        let column = g.load(g.member(g.index(changes, f), "column"));
                        g.eq(column, g.null(column.t))
                    })
                },
                |g| {
                    g.inc(first);
                },
            );
            let f = g.load(first);
            let none = g.eq(f, count);
            let untracked = g.get("recs_untracked_write");
            let idle = g.band(none, g.not(untracked));
            g.if_(idle, |g| {
                g.set("recs_changes_count", g.size(0));
                g.ret(None);
            });
            g.set("recs_untracked_write", g.bool(false));
            let current = g.get("recs_change_version");
            let overflow = g.eq(current, g.u64(u64::MAX));
            let place = g.cstr("change tracking");
            g.fail_at(overflow, "R017", "change version overflow", place);
            let version = g.inc(g.g("recs_change_version"));
            let published = (g.profile.is_some()).then(|| g.let_("profile_changes", g.size(0)));
            g.range("i", SIZE, f, count, |g| {
                let i = g.get("i");
                let change = g.index(changes, i);
                let column = g.load(g.member(change, "column"));
                let none = g.eq(column, g.null(column.t));
                g.if_(none, |g| g.cont());
                if let Some(published) = published {
                    g.inc(published);
                }
                let index = g.load(g.member(change, "row"));
                let rows = g.load(g.arrow(column, "rows"));
                let row = g.index(rows, index);
                let site = g.cstr("change publication");
                g.call("recs_heap_version", &[column, index, version, site]);
                g.store(g.member(row, "pending"), g.size(0));
            });
            if g.profile.is_some() {
                let published = published.map_or(count, |published| g.load(published));
                g.profile_add(super::profile::CHANGES, published);
            }
            g.set("recs_changes_count", g.size(0));
        });
    }

    /// Borrowed places carry plain pointers. Resolve their column only when
    /// the compiler does not have the row binding at the write site.
    fn change_address_runtime(&mut self) {
        let pcolumn = {
            let column = self.change_column_ty();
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
        self.define("recs_change_address_after", &["address"], |g| {
            let address = g.get("address");
            let low = g.let_("low", g.size(0));
            let count = g.get("recs_change_range_count");
            let high = g.let_("high", count);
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
        self.define("recs_remove_change_address", &["base"], |g| {
            let base = g.get("base");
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
            &["base", "bytes", "versions", "resource", "site"],
            |g| {
                let base = g.get("base");
                let key = g.cast(base, U64);
                let site = g.get("site");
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
                let size = g.get("bytes");
                g.store(g.member(from, "bytes"), size);
                let versions = g.get("versions");
                g.store(g.member(from, "versions"), versions);
                let resource = g.get("resource");
                g.store(g.member(from, "resource"), resource);
                let next = g.add(count, g.size(1));
                g.set("recs_change_range_count", next);
            },
        );
        self.define(
            "recs_mark_change_address",
            &["address", "stride", "resource", "site"],
            |g| {
                let address = g.get("address");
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
                    let resource = g.get("resource");
                    let same = g.eq(owner, resource);
                    let hit = g.band(inside, same);
                    g.if_(hit, |g| {
                        let versions = g.load(g.member(range, "versions"));
                        let stride = g.get("stride");
                        let row = g.div(offset, stride);
                        let row = g.convert(row, U32);
                        let site = g.get("site");
                        g.call("recs_mark_change", &[versions, row, site]);
                    });
                });
            },
        );
    }

    pub(super) fn initialize_change_addresses(&mut self) {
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

    pub(super) fn changes_storage(&mut self) {
        let module = self.module;
        let plan = &module.host;
        if !self.has_changes() {
            return;
        }
        let cursor = self.named("recs_change_cursor");
        let pcursor = self.ptr(cursor);
        let mut queries = BTreeSet::new();
        for (&work, required) in &plan.change_queries {
            for &query in required {
                queries.insert(query);
                self.global(&format!("recs_window_{work}_{query}"), cursor, None);
            }
        }
        for query in queries {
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
            self.define(&name, &["address", "site"], |g| {
                let address = g.get("address");
                let site = g.get("site");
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
            self.define(&name, &["address", "site"], |g| {
                let address = g.get("address");
                let site = g.get("site");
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

    fn change_column_storage(&mut self, table: usize, resource: usize) {
        let count = self.module.world.tables[table].entities.len();
        let row = self.named("recs_changed_row");
        let prow = self.ptr(row);
        let column = self.change_column_ty();
        let image = if count == 0 {
            self.null(prow)
        } else {
            let ty = self.array(row, count as u64);
            let place = self.global(&format!("recs_version_rows_{table}_{resource}"), ty, None);
            V {
                v: place.p,
                t: prow,
            }
        };
        let name = format!("recs_versions_{table}_{resource}");
        let capacity = self.u32(count as u64);
        let init = self.const_fields(
            column,
            &[("rows", image), ("image", image), ("capacity", capacity)],
        );
        self.global(&name, column, Some(init));
    }

    pub(super) fn has_change_rows(&self, table: usize, resource: usize) -> bool {
        self.module.changes.get(&(table, resource)) == Some(&ChangeMode::Rows)
    }

    pub(super) fn change_columns(&self, table: usize) -> impl Iterator<Item = usize> + use<'_> {
        self.module.world.tables[table]
            .signature
            .iter()
            .map(|component| component.index())
            .filter(move |component| self.has_change_rows(table, *component))
    }

    pub(super) fn drop_changes(&mut self) {
        if !self.has_changes() {
            return;
        }
        let changes = self.get("recs_changes");
        let changes = self.cast(changes, PVOID);
        self.call("free", &[changes]);
        if self.change_addresses() {
            let ranges = self.get("recs_change_ranges");
            let ranges = self.cast(ranges, PVOID);
            self.call("free", &[ranges]);
        }
    }

    pub(super) fn touch_change(&mut self, place: usize, resource: usize, address: L, span: Span) {
        use crate::native::publication::VersionWrite;
        let site = self.location(span);
        match self
            .module
            .host
            .bound_version_writes
            .get(&(place, resource))
        {
            Some(VersionWrite::Scan(scan)) => {
                let versions = self.get(&format!("q{scan}_write_version_{resource}"));
                let row = self.get(&format!("q{scan}_row"));
                self.call("recs_mark_change", &[versions, row, site]);
            }
            Some(VersionWrite::Point(local)) => {
                let local = local.index();
                let versions = self.get(&format!("l{local}_versions"));
                let row = self.get(&format!("l{local}_row"));
                self.call("recs_mark_change", &[versions, row, site]);
            }
            None => {
                let pointer = self.addr(address);
                let pointer = self.cast(pointer, PVOID);
                self.call(&format!("recs_touch_{resource}"), &[pointer, site]);
            }
        }
    }

    pub(super) fn begin_changes(&mut self, work: DeclId) {
        let module = self.module;
        if !module.host.feedback.is_empty() {
            let reacting = self.get("recs_reacting");
            let reacting = self.ne(reacting, self.u32(0));
            self.if_(reacting, |g| {
                let bindings = g.g("recs_write_bindings");
                g.store(g.member(bindings, "membership_count"), g.size(0));
            });
        }
        let work = work.index();
        if let Some(queries) = module.host.change_queries.get(&work) {
            for query in queries {
                let window = self.g(&format!("recs_window_{work}_{query}"));
                let window = self.addr(window);
                self.set(&format!("recs_cursor_{query}"), window);
            }
        }
    }

    pub(super) fn ack_changes(&mut self, work: DeclId) {
        let module = self.module;
        let work = work.index();
        if let Some(queries) = module.host.change_queries.get(&work) {
            for query in queries {
                let cursor = self.g(&format!("recs_window_{work}_{query}"));
                let traversed = self.load(self.member(cursor, "traversed"));
                self.if_(traversed, |g| {
                    let version = g.get("recs_change_version");
                    g.store(g.member(cursor, "last"), version);
                    g.store(g.member(cursor, "seen"), g.bool(true));
                    g.store(g.member(cursor, "traversed"), g.bool(false));
                });
            }
        }
    }

    pub(super) fn change_scan_locals(&mut self, id: usize) {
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

        if types.is_some() || pair_driver {
            self.local(&format!("q{id}_sparse"), BOOL);
            self.local(&format!("q{id}_heap"), U32);
        }
        let column = self.change_column_ty();
        let pcolumn = self.ptr(column);
        if types.is_some_and(|types| types.len() > 1) {
            self.local(&format!("q{id}_driver"), pcolumn);
        }
        for ty in types.into_iter().flatten() {
            self.local(&format!("q{id}_version_{ty}"), pcolumn);
        }
    }

    pub(super) fn begin_change_scan(&mut self, id: usize, empty: bool) {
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
                    let since = g.call("recs_changed_since", &[versions, last]);
                    let done = g.band(seen, g.not(since));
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

    fn change_driver(&self, id: usize) -> L {
        let types = &self.module.host.scans[id].changed;
        if let [component] = types.as_slice() {
            self.var(&format!("q{id}_version_{component}"))
        } else {
            self.var(&format!("q{id}_driver"))
        }
    }

    pub(super) fn bind_change_driver(&mut self, id: usize, count: V) {
        let module = self.module;
        let types = &module.host.scans[id].changed;
        let driver = self.change_driver(id);
        if types.len() > 1 {
            let first = self.get(&format!("q{id}_version_{}", types[0]));
            self.store(driver, first);
        }
        let sparse = self.var(&format!("q{id}_sparse"));
        self.store(sparse, self.bool(false));
        let seen = self.get(&format!("q{id}_seen"));
        self.if_(seen, |g| {
            let last = g.get(&format!("q{id}_last"));
            let advance = format!("q{id}_advance");
            for (index, ty) in types.iter().enumerate() {
                let column = g.get(&format!("q{id}_version_{ty}"));
                if module.scans[id]
                    .tables
                    .iter()
                    .any(|&table| !g.has_change_rows(table, *ty))
                {
                    let none = g.eq(column, g.null(column.t));
                    g.goto_if(none, &advance);
                }
                let since = g.call("recs_changed_since", &[column, last]);
                g.goto_if(g.not(since), &advance);
                if index > 0 {
                    let mine = g.load(g.arrow(column, "recent"));
                    let current = g.load(driver);
                    let theirs = g.load(g.arrow(current, "recent"));
                    let fewer = g.lt(mine, theirs);
                    g.if_(fewer, |g| g.store(driver, column));
                }
            }
            let current = g.load(driver);
            let window = g.call("recs_sparse_window", &[current, count]);
            g.store(sparse, window);
            let row = g.var(&format!("q{id}_row"));
            g.if_(window, |g| {
                g.set(&format!("q{id}_heap"), g.u32(0));
                let heap = g.load(g.arrow(current, "heap"));
                let first = g.load(g.index(heap, g.u32(0)));
                g.store(row, first);
            });
        });
    }

    pub(super) fn advance_change_row(&mut self, id: usize, count: V) {
        let advance = format!("q{id}_advance");
        let row = self.var(&format!("q{id}_row"));

        let driver = self.change_driver(id);
        let sparse = self.get(&format!("q{id}_sparse"));
        self.if_else(
            sparse,
            |g| {
                let driver = g.load(driver);
                let last = g.get(&format!("q{id}_last"));
                let heap = g.var(&format!("q{id}_heap"));
                let at = g.load(heap);
                let next = g.call("recs_next_heap_change", &[driver, at, last]);
                g.store(heap, next);
                let done = g.eq(next, g.u32(u32::MAX.into()));
                g.goto_if(done, &advance);
                let rows = g.load(g.arrow(driver, "heap"));
                let next = g.load(g.index(rows, next));
                g.store(row, next);
            },
            |g| {
                let next = g.inc(row);
                let done = g.eq(next, count);
                g.goto_if(done, &advance);
            },
        );
    }

    pub(super) fn filter_change_row(&mut self, id: usize) {
        let module = self.module;
        let types = &module.host.scans[id].changed;
        if types.is_empty() {
            return;
        }

        let next = format!("q{id}_changed_next");
        for (index, ty) in types.iter().enumerate() {
            let seen = self.get(&format!("q{id}_seen"));
            let mut test = seen;
            if types.len() == 1 && index == 0 {
                let sparse = self.get(&format!("q{id}_sparse"));
                test = self.band(test, self.not(sparse));
            }
            let skip = self.and(test, |g| {
                let column = g.get(&format!("q{id}_version_{ty}"));
                let row = g.get(&format!("q{id}_row"));
                let version = g.call("recs_row_version", &[column, row]);
                let last = g.get(&format!("q{id}_last"));
                g.le(version, last)
            });
            self.goto_if(skip, &next);
        }
    }
}

fn row_ty(g: &Gen<'_>) -> Ty {
    g.named("recs_changed_row")
}
