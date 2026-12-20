//! Keep typed observations and pending flags for matching source rows.
use super::super::bindings::{column, entity_array};
use crate::ir::{LocalId, Type};
use crate::native::low::{Scan, Storage};
use crate::native::publication::{RowGroup, RowSourceRoot};
use crate::native::world::{Binding, PairTerm};
use crate::source::Span;
use crate::syntax::ast::{DeclId, Filter};
fn row_pairs(scan: &Scan) -> impl Iterator<Item = &PairTerm> {
    scan.pairs
        .iter()
        .filter(|term| term.filter != Filter::Excluded)
}
use super::{Gen, cg::*};
impl Gen<'_> {
    fn row_source_resource(&self, local: LocalId) -> Option<usize> {
        let Type::Record(id) = self.module.local_types[local.index()] else {
            return None;
        };
        self.module
            .host
            .row_observed_resources
            .contains(&id.index())
            .then_some(id.index())
    }

    fn row_write_owner(&mut self, resource: usize, notice: Ty) {
        let key = DeclId::from_index(resource);
        let ty = self.rty(Type::Record(key));
        let stride = self.size(self.size_of(ty));
        let m = self.module;
        let name = format!("recs_row_write_owner_{resource}");
        self.func(&name, notice, &[PVOID], attr::INLINE);
        self.define(&name, &["address"], |g| {
            let address = g.cast(g.get("address"), SIZE);
            let probe = |g: &mut Self, base: V, count: V, entities: Option<L>| {
                let offset = g.sub(address, g.cast(base, SIZE));
                let extent = g.mul(stride, g.cast(count, SIZE));
                g.if_(g.lt(offset, extent), |g| {
                    let i = g.div(offset, stride);
                    let (entity, target) = if let Some(e) = entities {
                        (g.load(g.elem(e, i)), g.u64(0))
                    } else {
                        let graph = g.graph(resource);
                        let row = g.add(i, g.size(1));
                        (
                            g.pair_endpoint(graph, row, 0),
                            g.pair_endpoint(graph, row, 1),
                        )
                    };
                    g.ret(Some(
                        g.record(notice, &[("entity", entity), ("target", target)]),
                    ));
                });
            };
            if m.relations.get(&resource).is_some_and(|r| r.data) {
                let base = g.addr(g.elem(g.g(&format!("r{resource}_values")), g.u32(0)));
                let n = g.load(g.member(g.g(&format!("r{resource}")), "count"));
                probe(g, base, n, None);
            } else if m.commands.migrates() {
                let n = if m.commands.creates_tables() {
                    g.get("recs_table_count")
                } else {
                    g.u32(m.world.tables.len() as u64)
                };
                g.range("i", U32, g.u32(0), n, |g| {
                    let t = g.table_at(g.get("i"));
                    let col = g.call("recs_key_index", &[t, g.u32(resource as u64)]);
                    g.if_(g.eq(col, g.u32(u32::MAX as u64)), |g| g.cont());
                    let entry = g.entry_at(t, col);
                    probe(
                        g,
                        g.load(g.arrow(entry, "base")),
                        g.load(g.arrow(t, "count")),
                        Some(g.arrow(t, "entities")),
                    );
                });
            } else {
                for (id, t) in m.world.tables.iter().enumerate() {
                    if !t
                        .columns
                        .iter()
                        .zip(&m.world_use.columns[id])
                        .any(|(c, u)| {
                            c.component == key && *u != crate::native::world::ColumnUse::Unused
                        })
                    {
                        continue;
                    }
                    let n = if m.world.dynamic {
                        g.get(&format!("w{id}_count"))
                    } else {
                        g.u32(t.entities.len() as u64)
                    };
                    let base = g.addr(g.elem(g.g(&column(id, key)), g.u32(0)));
                    probe(g, base, n, Some(g.g(&entity_array(id))));
                }
            }
            g.ret(Some(g.zero(notice)));
        });
    }

    pub(super) fn record_row_write(
        &mut self,
        group: usize,
        index: usize,
        resource: Option<usize>,
        address: L,
        span: Span,
    ) {
        if let Some(key) = resource {
            let p = self.addr(address);
            let notice = self.call(&format!("recs_row_write_owner_{key}"), &[p]);
            let log = self.addr(self.g(&format!("recs_row_writes_{group}_{index}")));
            let site = self.location(span);
            self.call("recs_add_row_notice", &[log, notice, site]);
        } else {
            self.set(
                &format!("recs_row_written_{group}_{index}"),
                self.bool(true),
            );
        }
        self.set("recs_rows_dirty", self.bool(true));
    }

    pub(super) fn record_structural_row_write(
        &mut self,
        key: usize,
        entity: V,
        target: V,
        site: V,
    ) {
        for group in self.module.host.row_reactions.values().flatten() {
            for (i, s) in group.sources.iter().enumerate() {
                if let RowSourceRoot::Local(l) = s.root
                    && self.row_source_resource(l) == Some(key)
                {
                    let notice = self.record(
                        self.named("recs_row_notice"),
                        &[("entity", entity), ("target", target)],
                    );
                    let log = self.addr(self.g(&format!("recs_row_writes_{}_{i}", group.index)));
                    self.call("recs_add_row_notice", &[log, notice, site]);
                }
            }
        }
    }

    pub(super) fn row_reaction_storage(&mut self) {
        let m = self.module;
        let h = &m.host;
        if !h.row_address_resources.is_empty() {
            let notice = self.struct_ty("recs_row_notice", &[("entity", U64), ("target", U64)]);
            let ptr = self.ptr(notice);
            let notices = self.struct_ty(
                "recs_row_notices",
                &[("items", ptr), ("count", SIZE), ("capacity", SIZE)],
            );
            let plog = self.ptr(notices);
            self.runtime("recs_add_row_notice", VOID, &[plog, notice, PCHAR]);
            self.runtime("recs_sort_notices", VOID, &[plog]);
            self.runtime("recs_has_row_notice", BOOL, &[plog, U64, U64]);
            for &key in &h.row_address_resources {
                self.row_write_owner(key, notice);
            }
        }
        if h.row_reactions.is_empty() {
            return;
        }
        self.global("recs_rows_dirty", BOOL, Some(self.u8(1).v));
        self.global("recs_observation_epoch", U64, None);
        self.func("recs_observe_rows_now", VOID, &[], 0);
        for (&work, groups) in &h.row_reactions {
            let scan = m.functions[work].as_ref().unwrap().scans.start;
            let pairs = row_pairs(&m.scans[scan]).count();
            let indexed = h.indexed_row_reactions.contains(&work);
            let mut fields = vec![("entity".to_string(), U64), ("seen".into(), U64)];
            if pairs > 0 || indexed {
                fields.push(("targets".into(), self.array(U64, pairs.max(1) as u64)));
            }
            if h.feedback.contains(&work) {
                fields.push(("reads".into(), self.named("recs_read_log")));
            }
            for group in groups {
                let id = group.index;
                fields.push((format!("pending_{id}"), BOOL));
                for (i, s) in group.sources.iter().enumerate() {
                    fields.push((format!("value_{id}_{i}"), self.rty(s.ty)));
                    if s.optional {
                        fields.push((format!("has_{id}_{i}"), BOOL));
                    }
                    match s.root {
                        RowSourceRoot::Global(_) => {
                            self.global(&format!("recs_row_written_{id}_{i}"), BOOL, None);
                        }
                        RowSourceRoot::Local(l) if self.row_source_resource(l).is_some() => {
                            self.global(
                                &format!("recs_row_writes_{id}_{i}"),
                                self.named("recs_row_notices"),
                                None,
                            );
                        }
                        _ => {}
                    }
                }
            }
            let fields: Vec<_> = fields.iter().map(|(n, t)| (n.as_str(), *t)).collect();
            let row = self.struct_ty(&format!("recs_observation_{work}"), &fields);
            let p = self.ptr(row);
            let slots = if indexed {
                0
            } else {
                m.world.entities.len().max(1) as u64
            };
            let image = if indexed {
                None
            } else {
                let a = self.array(row, slots);
                Some(
                    self.global(&format!("recs_observations_image_{work}"), a, None)
                        .p,
                )
            };
            let rows = self.global(&format!("recs_observations_{work}"), p, image);
            let capacity = self.global(
                &format!("recs_observations_capacity_{work}"),
                SIZE,
                Some(self.size(slots).v),
            );
            if indexed {
                self.observation_index(work, pairs, rows, capacity);
            }
            self.global(&format!("recs_pending_rows_{work}"), SIZE, None);
            self.func(&format!("recs_clear_observation_{work}"), VOID, &[p], 0);
        }
        for (&work, sparse) in &h.sparse_row_reactions {
            self.global(&format!("recs_sparse_initialized_{work}"), BOOL, None);
            let count = self.global(&format!("recs_sparse_dirty_count_{work}"), SIZE, None);
            let a = self.array(U32, sparse.count as u64);
            let p = self.ptr(U32);
            for name in ["dirty", "ready"] {
                let data = self.global(&format!("recs_sparse_{name}_image_{work}"), a, None);
                let pointer = self.global(&format!("recs_sparse_{name}_{work}"), p, Some(data.p));
                self.constant(pointer);
            }
            let flags = self.array(BOOL, sparse.count as u64);
            let marked = self.global(&format!("recs_sparse_marked_{work}"), flags, None);
            let name = format!("recs_mark_sparse_row_{work}");
            self.func(&name, VOID, &[U64], attr::INLINE);
            self.func(&format!("recs_finish_sparse_rows_{work}"), VOID, &[], 0);
            self.define(&name, &["e"], |g| {
                let e = g.get("e");
                let i = g.sub(g.cast(e, U32), g.u32(sparse.first as u64));
                let skip = g.bor(g.not(e), g.ge(i, g.u32(sparse.count as u64)));
                g.if_(skip, |g| g.ret(None));
                let flag = g.elem(marked, i);
                g.if_(g.load(flag), |g| g.ret(None));
                g.store(flag, g.bool(true));
                g.store(
                    g.elem(g.g(&format!("recs_sparse_dirty_{work}")), g.load(count)),
                    i,
                );
                g.inc(count);
                g.set("recs_rows_dirty", g.bool(true));
            });
        }
    }
    fn row_bucket(&mut self, entity: V, keys: V, width: usize, mask: V) -> V {
        let mix = |g: &mut Self, mut key: V| {
            for (shift, multiplier) in [(30, 0xbf58476d1ce4e5b9), (27, 0x94d049bb133111eb)] {
                let hi = g.shr(key, g.u64(shift));
                let bits = g.arith(Arith::Xor, key, hi);
                key = g.mul(bits, g.u64(multiplier));
            }
            let hi = g.shr(key, g.u64(31));
            g.arith(Arith::Xor, key, hi)
        };
        let mut hash = mix(self, entity);
        let ptr = self.ptr(U64);
        let keys = self.cast(keys, ptr);
        for i in 0..width {
            let item = self.load(self.index(keys, self.size(i as u64)));
            let sum = self.add(hash, item);
            hash = mix(self, sum);
        }
        self.band(hash, mask)
    }

    fn observation_index(&mut self, work: usize, width: usize, rows: L, cap: L) {
        let used = self.global(&format!("recs_observations_used_{work}"), SIZE, None);
        let live = self.global(&format!("recs_observations_live_{work}"), SIZE, None);
        let stride = self.size_of(self.pointee(rows.t));
        let targets = self.ptr(U64);
        let advance = |g: &mut Self, i: L, mask: V| {
            let n = g.add(g.load(i), g.size(1));
            let next = g.band(n, mask);
            g.store(i, next);
        };
        let rehash = format!("recs_rehash_rows_{work}");
        self.func(&rehash, VOID, &[], attr::COLD | attr::NOINLINE);
        self.define(&rehash, &[], |g| {
            let old = g.load(cap);
            let quarter = g.div(old, g.size(4));
            let twice = g.mul(old, g.size(2));
            let n = g.select(g.ge(g.load(live), quarter), twice, old);
            let n = g.select(g.truth(old), n, g.size(16));
            let site = g.cstr("row observations");
            let fail = |g: &mut Self| {
                g.call("recs_storage_error", &[site]);
                g.unreachable();
            };
            g.if_(g.gt(n, g.size(i64::MAX as u64 / stride)), fail);
            let data = g.call("calloc", &[n, g.size(stride)]);
            g.if_(g.not(data), fail);
            let next = g.cast(data, rows.t);
            let mask = g.sub(n, g.size(1));
            g.range("j", SIZE, g.size(0), old, |g| {
                let row = g.elem(rows, g.get("j"));
                let e = g.load(g.member(row, "entity"));
                g.if_(g.not(e), |g| g.cont());
                let keys = g.addr(g.member(row, "targets"));
                let hash = g.row_bucket(e, keys, width, mask);
                let i = g.let_("bucket", hash);
                g.while_(
                    |g| g.truth(g.load(g.member(g.index(next, g.load(i)), "entity"))),
                    |g| advance(g, i, mask),
                );
                g.store(g.index(next, g.load(i)), g.load(row));
            });
            g.call("free", &[g.load(rows)]);
            g.store(rows, next);
            g.store(cap, n);
            g.store(used, g.load(live));
        });
        let name = format!("recs_find_row_observation_{work}");
        self.func(&name, rows.t, &[U64, targets, BOOL], 0);
        self.define(&name, &["entity", "targets", "insert"], |g| {
            let old = g.load(cap);
            let half = g.div(old, g.size(2));
            let insert = g.get("insert");
            let full = g.band(insert, g.ge(g.load(used), half));
            g.if_(full, |g| {
                g.call(&rehash, &[]);
            });
            let n = g.load(cap);
            let missing = |g: &mut Self| g.ret(Some(g.null(rows.t)));
            g.if_(g.not(n), missing);
            let mask = g.sub(n, g.size(1));
            let entity = g.get("entity");
            let keys = g.get("targets");
            let hash = g.row_bucket(entity, keys, width, mask);
            let i = g.let_("i", hash);
            let reuse = g.let_("reuse", g.null(rows.t));
            g.while_(
                |g| g.bool(true),
                |g| {
                    let row = g.elem(rows, g.load(i));
                    let ptr = g.addr(row);
                    let e = g.load(g.member(row, "entity"));
                    let empty = g.band(
                        g.not(e),
                        g.ne(g.load(g.member(row, "seen")), g.u64(u64::MAX)),
                    );
                    g.if_(empty, |g| g.brk());
                    g.if_(g.eq(e, entity), |g| {
                        let p = g.addr(g.member(row, "targets"));
                        let diff = g.call("memcmp", &[p, keys, g.size(width as u64 * 8)]);
                        g.if_(g.not(diff), |g| g.ret(Some(ptr)));
                    });
                    let free = g.band(g.not(e), g.not(g.load(reuse)));
                    g.if_(free, |g| g.store(reuse, ptr));
                    advance(g, i, mask);
                },
            );
            g.if_(g.not(insert), missing);
            g.inc(live);
            let free = g.load(reuse);
            g.if_(g.truth(free), |g| g.ret(Some(free)));
            g.inc(used);
            let p = g.addr(g.elem(rows, g.load(i)));
            g.ret(Some(p));
        });
    }

    fn row_pending(&mut self, row: L, groups: &[RowGroup]) -> V {
        let mut any = self.bool(false);
        for group in groups {
            let flag = self.load(self.member(row, &format!("pending_{}", group.index)));
            any = self.bor(any, flag);
        }
        self.truth(any)
    }

    pub(super) fn acknowledge_row_reaction(&mut self, scan: usize) {
        if let Some(&work) = self.module.host.row_reaction_scans.get(&scan) {
            let row = self.get("recs_observed_row");
            for group in &self.module.host.row_reactions[&work] {
                self.store(
                    self.arrow(row, &format!("pending_{}", group.index)),
                    self.bool(false),
                );
            }
            if !self.module.host.sparse_row_reactions.contains_key(&work) {
                self.dec(self.g(&format!("recs_pending_rows_{work}")));
            }
        }
    }

    pub(super) fn update_row_reaction_ready(&mut self, work: usize) {
        if !self.module.host.ready_slots.contains_key(&work) {
            return;
        }
        let mut active = self.truth(self.get(&format!("recs_pending_rows_{work}")));
        if self.module.host.work_activation.contains_key(&work) {
            active = self.band(active, self.get(&format!("recs_active_{work}")));
        }
        self.if_else(
            active,
            |g| g.set_ready(work, true),
            |g| g.set_ready(work, false),
        );
    }
    pub(super) fn publish_row_observations(&mut self) {
        if !self.module.host.row_reactions.is_empty() {
            self.if_(self.get("recs_rows_dirty"), |g| {
                g.call("recs_observe_rows_now", &[]);
            });
        }
    }

    fn row_logs(&mut self, prepare: bool, drop: bool) {
        for group in self.module.host.row_reactions.values().flatten() {
            for (i, s) in group.sources.iter().enumerate() {
                let id = group.index;
                match s.root {
                    RowSourceRoot::Global(_) if !prepare && !drop => {
                        self.set(&format!("recs_row_written_{id}_{i}"), self.bool(false))
                    }
                    RowSourceRoot::Local(l) if self.row_source_resource(l).is_some() => {
                        let log = self.g(&format!("recs_row_writes_{id}_{i}"));
                        if prepare {
                            let ptr = self.addr(log);
                            self.call("recs_sort_notices", &[ptr]);
                        } else if drop {
                            self.call("free", &[self.load(self.member(log, "items"))]);
                        } else {
                            self.store(self.member(log, "count"), self.size(0));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn drop_row_reactions(&mut self) {
        self.row_logs(false, true);
        let m = self.module;
        for (&work, groups) in &m.host.row_reactions {
            let rows = self.g(&format!("recs_observations_{work}"));
            if m.host.feedback.contains(&work)
                || groups
                    .iter()
                    .flat_map(|group| &group.sources)
                    .any(|s| m.layouts.get(s.ty).owned)
            {
                let cap = self.get(&format!("recs_observations_capacity_{work}"));
                self.range("i", SIZE, self.size(0), cap, |g| {
                    let p = g.addr(g.elem(rows, g.get("i")));
                    g.call(&format!("recs_clear_observation_{work}"), &[p]);
                });
            }
            let ptr = self.load(rows);
            if m.host.indexed_row_reactions.contains(&work) {
                self.call("free", &[ptr]);
            } else if m.commands.has_spawn() {
                let image = self.addr(self.g(&format!("recs_observations_image_{work}")));
                self.if_(self.ne(ptr, image), |g| {
                    g.call("free", &[ptr]);
                });
            }
        }
    }
    pub(super) fn row_reaction_helpers(&mut self) {
        let m = self.module;
        let h = &m.host;
        if h.row_reactions.is_empty() {
            return;
        }
        for (&work, groups) in &h.row_reactions {
            self.define(&format!("recs_clear_observation_{work}"), &["p"], |g| {
                let row = g.deref(g.get("p"));
                for group in groups {
                    for (i, s) in group.sources.iter().enumerate() {
                        g.drop_value(s.ty, g.member(row, &format!("value_{}_{i}", group.index)));
                    }
                }
                if h.feedback.contains(&work) {
                    let log = g.addr(g.member(row, "reads"));
                    g.call("recs_drop_reads", &[log]);
                }
                g.store(row, g.zero(row.t));
            });
            if let Some(sparse) = h.sparse_row_reactions.get(&work) {
                self.define(&format!("recs_finish_sparse_rows_{work}"), &[], |g| {
                    let retained = g.let_("retained", g.size(0));
                    let count = g.g(&format!("recs_pending_rows_{work}"));
                    let ready = g.g(&format!("recs_sparse_ready_{work}"));
                    let rows = g.g(&format!("recs_observations_{work}"));
                    g.range("i", SIZE, g.size(0), g.load(count), |g| {
                        let i = g.load(g.elem(ready, g.get("i")));
                        let index = g.add(g.u32(sparse.first as u64), i);
                        let pending = g.row_pending(g.elem(rows, index), groups);
                        g.if_(pending, |g| {
                            g.store(g.elem(ready, g.load(retained)), i);
                            g.inc(retained);
                        });
                    });
                    g.store(count, g.load(retained));
                });
            }
        }
        let bindings: std::collections::BTreeSet<_> = m
            .engine
            .into_iter()
            .flat_map(|e| e.bindings.iter().map(|b| b.writer.index()))
            .collect();
        if !bindings.is_empty() {
            self.global("recs_bindings_dirty", BOOL, Some(self.u8(1).v));
            self.func("recs_observe_bindings", VOID, &[], 0);
        }
        for ui in [false, true] {
            if ui && bindings.is_empty() {
                break;
            }
            let name = if ui {
                "recs_observe_bindings"
            } else {
                "recs_observe_rows_now"
            };
            self.define(name, &[], |g| {
                if !bindings.is_empty() {
                    g.set("recs_bindings_dirty", g.bool(!ui));
                }
                if !ui {
                    g.set("recs_rows_dirty", g.bool(false));
                }
                let epoch = g.g("recs_observation_epoch");
                let site = g.cstr("row reactions");
                g.fail_at(
                    g.eq(g.load(epoch), g.u64(u64::MAX - 1)),
                    "R017",
                    "change version overflow",
                    site,
                );
                g.inc(epoch);
                if !ui {
                    g.row_logs(true, false);
                }
                for (&work, groups) in &h.row_reactions {
                    if bindings.contains(&work) != ui {
                        continue;
                    }
                    let f = format!("f{work}");
                    if h.sparse_row_reactions.contains_key(&work) {
                        let init = g.g(&format!("recs_sparse_initialized_{work}"));
                        let count = g.g(&format!("recs_sparse_dirty_count_{work}"));
                        let dirty = g.bor(g.not(g.load(init)), g.truth(g.load(count)));
                        g.if_(dirty, |g| {
                            g.call(&f, &[g.bool(true)]);
                            g.store(init, g.bool(true));
                            g.range("i", SIZE, g.size(0), g.load(count), |g| {
                                let index = g.load(
                                    g.elem(g.g(&format!("recs_sparse_dirty_{work}")), g.get("i")),
                                );
                                g.store(
                                    g.elem(g.g(&format!("recs_sparse_marked_{work}")), index),
                                    g.bool(false),
                                );
                            });
                            g.store(count, g.size(0));
                            g.update_row_reaction_ready(work);
                        });
                        continue;
                    }
                    let indexed = h.indexed_row_reactions.contains(&work);
                    let rows = g.g(&format!("recs_observations_{work}"));
                    let cap = g.g(&format!("recs_observations_capacity_{work}"));
                    let slots = if m.world.dynamic {
                        g.cast(g.get("recs_slot_count"), SIZE)
                    } else {
                        g.size(m.world.entities.len() as u64)
                    };
                    if m.commands.has_spawn() && !indexed {
                        let old = g.load(cap);
                        g.if_(g.gt(slots, old), |g| {
                            let stride = g.size_of(g.pointee(rows.t));
                            let limit = g.size((i64::MAX as u64 / stride).min(u32::MAX as u64));
                            let n = g.call("recs_capacity", &[old, slots, limit]);
                            let image = g.addr(g.g(&format!("recs_observations_image_{work}")));
                            g.grow(rows, image, old, n, site);
                            let start = g.addr(g.elem(rows, old));
                            let extra = g.sub(n, old);
                            let bytes = g.mul(extra, g.size(stride));
                            g.memset(start, 0, bytes);
                            g.store(cap, n);
                        });
                    }
                    g.call(&f, &[g.bool(true)]);
                    let count = g.g(&format!("recs_pending_rows_{work}"));
                    g.store(count, g.size(0));
                    let n = if indexed { g.load(cap) } else { slots };
                    g.range("i", SIZE, g.size(0), n, |g| {
                        let row = g.elem(rows, g.get("i"));
                        g.if_(g.not(g.load(g.member(row, "entity"))), |g| g.cont());
                        let seen = g.member(row, "seen");
                        g.if_(g.ne(g.load(seen), g.load(epoch)), |g| {
                            let p = g.addr(row);
                            g.call(&format!("recs_clear_observation_{work}"), &[p]);
                            if indexed {
                                g.store(seen, g.u64(u64::MAX));
                                g.dec(g.g(&format!("recs_observations_live_{work}")));
                            }
                            g.cont();
                        });
                        let pending = g.row_pending(row, groups);
                        let n = g.add(g.load(count), g.cast(pending, SIZE));
                        g.store(count, n);
                    });
                    g.update_row_reaction_ready(work);
                }
                if !ui {
                    g.row_logs(false, false);
                }
            });
        }
    }

    pub(super) fn row_reaction_guard(&mut self, scan: usize, repeat: &str) {
        let m = self.module;
        let h = &m.host;
        let Some(&work) = h.row_reaction_scans.get(&scan) else {
            return;
        };
        let groups = &h.row_reactions[&work];
        let sparse = h.sparse_row_reactions.contains_key(&work);
        let feedback = h.feedback.contains(&work);
        let plan = &m.scans[scan];
        let observe = self.get("recs_observe_rows");
        let entity = if plan.pair_driver {
            let term = plan.pairs[0];
            let graph = self.graph(term.relation.index());
            self.pair_endpoint(graph, self.get(&format!("q{scan}_p{}", term.index)), 0)
        } else {
            self.load(self.elem(
                self.var(&format!("q{scan}_virtual_sources")),
                self.get(&format!("q{scan}_row")),
            ))
        };
        let indexed = h.indexed_row_reactions.contains(&work);
        let mut targets = Vec::new();
        for term in row_pairs(plan) {
            let p = self.get(&format!("q{scan}_p{}", term.index));
            let graph = self.graph(term.relation.index());
            targets.push(self.ternary(
                self.truth(p),
                |g| g.pair_endpoint(graph, p, 1),
                |g| g.u64(0),
            ));
        }
        let ptr = if indexed {
            let a = self.array(U64, targets.len().max(1) as u64);
            let keys = self.temp(a);
            for (i, &v) in targets.iter().enumerate() {
                self.store(self.elem(keys, self.size(i as u64)), v);
            }
            let data = self.addr(keys);
            let p = self.call(
                &format!("recs_find_row_observation_{work}"),
                &[entity, data, observe],
            );
            self.goto_if(self.not(p), repeat);
            p
        } else {
            self.addr(self.elem(
                self.g(&format!("recs_observations_{work}")),
                self.cast(entity, U32),
            ))
        };
        self.let_("recs_observed_row", ptr);
        let row = self.deref(ptr);
        let reads = feedback.then(|| self.addr(self.member(row, "reads")));
        self.if_(observe, |g| {
            let was = sparse.then(|| g.row_pending(row, groups));
            let owner = g.member(row, "entity");
            let mut first = g.ne(g.load(owner), entity);
            if !indexed {
                for (i, &t) in targets.iter().enumerate() {
                    let old = g.load(g.elem(g.member(row, "targets"), g.size(i as u64)));
                    first = g.bor(first, g.ne(t, old));
                }
            }
            g.if_(first, |g| {
                g.call(&format!("recs_clear_observation_{work}"), &[ptr]);
            });
            g.store(owner, entity);
            for (i, &t) in targets.iter().enumerate() {
                g.store(g.elem(g.member(row, "targets"), g.size(i as u64)), t);
            }
            g.store(g.member(row, "seen"), g.get("recs_observation_epoch"));
            if let Some(log) = reads {
                g.call("recs_begin_reads", &[log]);
                g.set("recs_active_reads", log);
            }
            for group in groups {
                let id = group.index;
                let pending = g.member(row, &format!("pending_{id}"));
                let mark = |g: &mut Self, v: V| {
                    let next = g.bor(g.load(pending), v);
                    g.assign(pending, next);
                };
                mark(g, first);
                for (i, s) in group.sources.iter().enumerate() {
                    let stored = g.member(row, &format!("value_{id}_{i}"));
                    let ty = s.ty;
                    let mut capture = false;
                    match s.root {
                        RowSourceRoot::Global(global) => {
                            mark(g, g.get(&format!("recs_row_written_{id}_{i}")));
                            capture = m.globals[global.index()]
                                .as_ref()
                                .is_some_and(|v| v.mutable);
                        }
                        RowSourceRoot::Local(l) => {
                            let mut target = g.u64(0);
                            if let Some((_, binding)) =
                                plan.bindings.iter().find(|(local, _)| *local == l)
                            {
                                match *binding {
                                    Binding::Column(c) if feedback && m.world.dynamic => {
                                        if m.projections.contains_key(&c.index()) {
                                            g.call(&format!("recs_find_{}", c.index()), &[entity]);
                                        } else {
                                            g.capture_membership(entity, c.index(), target);
                                        }
                                    }
                                    Binding::PairData { term, .. } | Binding::PairTarget(term) => {
                                        let pos =
                                            row_pairs(plan).position(|p| p.index == term).unwrap();
                                        target = targets[pos];
                                        if feedback && m.world.dynamic {
                                            let pair = row_pairs(plan).nth(pos).unwrap();
                                            let t = pair.target.map_or(target, |t| {
                                                g.u64(m.world.location(t).handle())
                                            });
                                            g.capture_membership(entity, pair.relation.index(), t);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            if g.row_source_resource(l).is_some() {
                                capture = true;
                                let log = g.addr(g.g(&format!("recs_row_writes_{id}_{i}")));
                                let written = g.call("recs_has_row_notice", &[log, entity, target]);
                                mark(g, written);
                            }
                        }
                        _ => {}
                    }
                    let sample = |g: &mut Self| {
                        let mut input = match s.root {
                            RowSourceRoot::Local(l) => {
                                let k = l.index();
                                g.refresh_projection_local(
                                    k,
                                    s.fields.first().map(|f| f.index() as u32),
                                );
                                let local = g.var(&format!("l{k}"));
                                if m.storage[k] == Storage::Value {
                                    local
                                } else {
                                    g.deref(g.load(local))
                                }
                            }
                            RowSourceRoot::Global(global) => {
                                if let Some(at) = m.world.locations[global.index()] {
                                    g.spill(g.u64(at.handle()))
                                } else {
                                    g.g(&format!("g{}", global.index()))
                                }
                            }
                            RowSourceRoot::Derived(d) => {
                                let v = g.call(&format!("recs_observe_{}", d.index()), &[]);
                                g.spill(v)
                            }
                        };
                        let root = input;
                        for f in &s.fields {
                            input = g.member(input, &format!("m{}", f.index()));
                        }
                        if feedback && capture {
                            let p = g.addr(input);
                            g.call(
                                "recs_record_read",
                                &[reads.unwrap(), p, g.size(g.size_of(input.t))],
                            );
                        }
                        let equal = g.derived_equal(ty, input, stored);
                        g.if_(g.not(equal), |g| {
                            g.store(pending, g.bool(true));
                            g.retain_value(ty, input);
                            g.drop_value(ty, stored);
                            g.store(stored, g.load(input));
                        });
                        if let RowSourceRoot::Derived(d) = s.root {
                            g.drop_value(h.derives[&d.index()].ty, root);
                        }
                    };
                    if s.optional {
                        let RowSourceRoot::Local(l) = s.root else {
                            unreachable!()
                        };
                        let present = g.truth(g.get(&format!("l{}", l.index())));
                        let has = g.member(row, &format!("has_{id}_{i}"));
                        mark(g, g.ne(g.load(has), present));
                        if m.layouts.get(ty).owned {
                            let lost = g.band(g.load(has), g.not(present));
                            g.if_(lost, |g| {
                                g.drop_value(ty, stored);
                                g.store(stored, g.zero(stored.t));
                            });
                        }
                        g.store(has, present);
                        g.if_(present, sample);
                    } else {
                        sample(g);
                    }
                }
            }
            if let Some(log) = reads {
                g.set("recs_active_reads", g.null(log.t));
                g.call("recs_finish_reads", &[log]);
            }
            if let Some(was) = was {
                let pending = g.row_pending(row, groups);
                let newly = g.band(g.not(was), pending);
                g.if_(newly, |g| {
                    let count = g.g(&format!("recs_pending_rows_{work}"));
                    let ready = g.g(&format!("recs_sparse_ready_{work}"));
                    g.store(g.elem(ready, g.load(count)), g.get(&format!("q{scan}_row")));
                    g.inc(count);
                });
            }
            g.goto(repeat);
        });
        let pending = self.row_pending(row, groups);
        self.goto_if(self.not(pending), repeat);
        if let Some(log) = reads {
            self.set("recs_feedback_row", log);
        }
    }
}
