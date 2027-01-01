//! Queries whose rows keep a dense index.
use super::super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::low::DenseQuery;
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    pub(in super::super) fn dense_query_storage(&mut self) {
        if self.module.dense_queries.is_empty() {
            return;
        }
        let base = self.ptr(U64);
        let buffer = self.struct_ty(
            "recs_dense_buffer",
            &[("base", base), ("count", U32), ("capacity", U32)],
        );
        let descriptor = self.struct_ty(
            "recs_dense_column",
            &[("storage", PVOID), ("initial", PVOID), ("stride", SIZE)],
        );
        let row_pointer = self.ptr(U64);

        let query = self.struct_ty(
            "recs_dense_query",
            &[
                ("entities", buffer),
                ("columns", PVOID),
                ("column_count", SIZE),
                ("touched", buffer),
                ("rows", row_pointer),
                ("slots", U32),
                ("matches", PVOID),
                ("enter", PVOID),
                ("leave", PVOID),
                ("next", PVOID),
                ("old", PVOID),
                ("old_capacity", U32),
                ("old_stride", SIZE),
                ("stable", U32),
                ("members", U32),
                ("free", buffer),
            ],
        );
        let pointer = self.ptr(query);
        self.runtime("recs_dense_seed", VOID, &[pointer, base, U32, U32]);
        self.runtime("recs_dense_index", U32, &[pointer, U64]);
        self.runtime("recs_dense_keep", VOID, &[pointer, U64, PVOID]);
        self.runtime("recs_dense_release", VOID, &[pointer, U32]);
        self.runtime("recs_dense_touch", VOID, &[pointer, U64]);
        self.runtime("recs_dense_publish", VOID, &[]);
        self.runtime("recs_dense_drop", VOID, &[pointer]);
        for (&id, plan) in &self.module.dense_queries {
            let name = format!("recs_dense_query_{id}");
            let mut columns = Vec::new();
            for &(column, value) in &plan.columns {
                let global = self.module.globals[column.index()].as_ref().unwrap();
                let Type::Buffer(shape) = global.ty else {
                    unreachable!("query column storage");
                };
                let element = self.module.layouts.arrays[shape.index()].element;
                let storage = self.rty(element);
                let value = self.prepared(value, element);
                let init = self.const_init(element, value);
                let init = self.global(
                    &format!("{name}_initial_{}", column.index()),
                    storage,
                    Some(init),
                );
                self.constant(init);
                let stride = self.size(if self.module.buffers.packed.contains(&column) {
                    0
                } else {
                    self.module.layouts.get(element).size.max(1)
                });
                let storage = self.g(&format!("g{}", column.index()));
                columns.push(self.const_struct(descriptor, &mut [storage.p, init.p, stride.v]));
            }
            let count = self.size(columns.len() as u64);
            let default = self.zero(PVOID);
            let columns = if columns.is_empty() {
                default.v
            } else {
                let array = self.array(descriptor, columns.len() as u64);
                let init = self.const_array(descriptor, &mut columns);
                let data = self.global(&format!("{name}_columns"), array, Some(init));
                self.constant(data);
                data.p
            };
            let empty = self.zero(buffer);
            let mut callbacks = [default.v; 3];
            if !plan.fixed {
                self.dense_query_predicate(id, plan);
                callbacks[0] = self.fn_addr(&format!("recs_dense_match_{id}")).v;
            }
            for (index, event) in plan.events.into_iter().enumerate() {
                if let Some(event) = event {
                    let name = format!("recs_dense_event_{}", event.index());
                    let params: &[Ty] = if index == 0 { &[U64] } else { &[U64, PVOID] };
                    self.func(&name, VOID, params, 0);
                    callbacks[index + 1] = self.fn_addr(&name).v;
                }
            }
            let stride = plan.old.map_or(0, |old| {
                self.module.layouts.get(Type::Record(old)).size.max(1)
            });
            let stride = self.size(stride);
            let initial = self.const_struct(
                query,
                &mut [
                    empty.v,
                    columns,
                    count.v,
                    empty.v,
                    default.v,
                    self.u32(0).v,
                    callbacks[0],
                    callbacks[1],
                    callbacks[2],
                    default.v,
                    default.v,
                    self.u32(0).v,
                    stride.v,
                    self.u32(plan.stable().into()).v,
                    self.u32(0).v,
                    empty.v,
                ],
            );
            self.global(&name, query, Some(initial));
            if plan.count == 0 {
                continue;
            }
            let world = &self.module.world;
            let mut image = Vec::with_capacity(plan.count as usize * 8);
            let mut rows = if plan.fixed && plan.first.is_none() {
                vec![0xff; plan.slots as usize * 4]
            } else {
                Vec::new()
            };
            for table in world.tables.iter().filter(|t| plan.matches(t)) {
                for &entity in &table.entities {
                    let location = world.location(entity);
                    if !rows.is_empty() {
                        let offset = location.index as usize * 4;
                        rows[offset..offset + 4]
                            .copy_from_slice(&((image.len() / 8) as u32).to_le_bytes());
                    }
                    image.extend_from_slice(&location.handle().to_le_bytes());
                }
            }
            if !rows.is_empty() {
                self.table_image(&format!("recs_dense_rows_{id}"), U32, rows.into(), true);
            }
            self.table_image(&format!("recs_dense_seed_{id}"), U64, image.into(), true);
        }
    }

    pub(in super::super) fn dense_index(&mut self, query: usize, entity: V, member: bool) -> V {
        let plan = &self.module.dense_queries[&query];
        let missing = self.u32(u32::MAX.into());
        if let Some(first) = plan.first {
            let delta = self.sub(entity, self.u64(first));
            let row = self.cast(delta, U32);
            return if member {
                row
            } else {
                self.select(self.lt(delta, self.u64(plan.count.into())), row, missing)
            };
        }
        let slot = self.cast(entity, U32);
        if plan.fixed {
            if plan.count == 0 {
                return missing;
            }
            let rows = self.g(&format!("recs_dense_rows_{query}"));
            if member {
                return self.load(self.elem(rows, slot));
            }
            let delta = self.sub(entity, self.u64(crate::native::world::STATIC_HANDLE_BASE));
            let valid = self.lt(delta, self.u64(plan.slots.into()));
            return self.ternary(valid, |g| g.load(g.elem(rows, slot)), |_| missing);
        }
        let state = self.g(&format!("recs_dense_query_{query}"));
        if member {
            let rows = self.load(self.member(state, "rows"));
            self.cast(self.load(self.index(rows, slot)), U32)
        } else {
            let ptr = self.addr(state);
            self.call("recs_dense_index", &[ptr, entity])
        }
    }

    pub(in super::super) fn dense_buffer(
        &self,
        base: crate::native::low::PlaceId,
    ) -> Option<usize> {
        let crate::native::low::Address::Global(id) = self.module.places[base.0].address else {
            return None;
        };
        self.module.buffers.columns.get(&id).copied()
    }

    /// The entities of the query, or its rows, free ones included.
    pub(in super::super) fn dense_count(&self, query: usize, rows: bool) -> V {
        let plan = &self.module.dense_queries[&query];
        if plan.fixed {
            self.u32(plan.count.into())
        } else {
            let state = self.g(&format!("recs_dense_query_{query}"));
            if plan.stable() && !rows {
                self.load(self.member(state, "members"))
            } else {
                self.load(self.member(self.dense_entities(query), "count"))
            }
        }
    }

    pub(in super::super) fn dense_entities(&self, query: usize) -> L {
        self.member(self.g(&format!("recs_dense_query_{query}")), "entities")
    }

    // Global writes are serialized by the system schedule. Address-taken
    // columns keep byte storage so references retain distinct addresses.
    pub(in super::super) fn dense_bit(
        &mut self,
        place: crate::native::low::PlaceId,
    ) -> Option<(L, V)> {
        use crate::native::low::Address;
        let Address::Index(base, index) = self.module.places[place.0].address else {
            return None;
        };
        let Address::Global(id) = self.module.places[base.0].address else {
            return None;
        };
        if !self.module.buffers.packed.contains(&id) {
            return None;
        }
        let storage = self.g(&format!("g{}", id.index()));
        let bytes = self.ptr(U8);
        let ptr = self.cast(self.load(self.member(storage, "base")), bytes);
        let i = self.tv(index);
        let byte = self.shr(i, self.u32(3));
        let shift = self.band(i, self.u32(7));
        let mask = self.shl(self.u32(1), shift);
        Some((self.index(ptr, byte), mask))
    }

    pub(in super::super) fn dense_query_events(&mut self) {
        for plan in self.module.dense_queries.values() {
            for (index, event) in plan.events.into_iter().enumerate() {
                let Some(event) = event else { continue };
                let raw = event.index();
                self.define_with(&format!("recs_dense_event_{raw}"), |g, params| {
                    let ty = g.rty(Type::Record(event));
                    let start = g.module.records[raw].start;
                    let entity = format!("m{start}");
                    let mut fields = vec![(entity.as_str(), params[0])];
                    let old = format!("m{}", start + 1);
                    if index == 1 && plan.stable() {
                        let pointer = g.ptr(U32);
                        let row = g.cast(params[1], pointer);
                        fields.push((&old, g.load(g.index(row, g.u32(0)))));
                    } else if index == 1
                        && let Some(component) = plan.old
                    {
                        let pointer = g.column_pointer(component);
                        let base = g.cast(params[1], pointer);
                        let value = g.load(g.index(base, g.u32(0)));
                        fields.push((&old, value));
                    }
                    let value = g.record(ty, &fields);
                    let site = g.cstr("query membership publication");
                    g.call(&format!("recs_emit_{raw}"), &[value, site]);
                });
            }
        }
    }

    fn dense_query_predicate(&mut self, id: usize, plan: &DenseQuery) {
        let name = format!("recs_dense_match_{id}");
        self.func(&name, BOOL, &[U64], 0);
        self.define(&name, |g, [entity]| {
            let slot = g.call("recs_live_slot", &[entity]);
            g.if_(g.eq(slot, g.null(slot.t)), |g| g.ret(Some(g.bool(false))));
            let table = g.slot_table(slot);
            let known = g.switch(table);
            for (index, table) in g.module.world.tables.iter().enumerate() {
                g.case(&known, index as i128);
                g.ret(Some(g.bool(plan.matches(table))));
            }
            g.default(&known);
            if g.module.commands.creates_tables() {
                let storage = g.table_at(table);
                for (components, required) in [(&plan.required, true), (&plan.excluded, false)] {
                    for &component in components {
                        let found = g.call(
                            "recs_key_index",
                            &[storage, g.u32(component.index() as u64)],
                        );
                        let present = g.ne(found, g.u32(u32::MAX.into()));
                        let mismatch = if required { g.not(present) } else { present };
                        g.if_(mismatch, |g| g.ret(Some(g.bool(false))));
                    }
                }
                g.ret(Some(g.bool(true)));
            } else {
                g.ret(Some(g.bool(false)));
            }
            g.end_switch(known);
            g.unreachable();
        });
    }

    pub(in super::super) fn initialize_dense_queries(&mut self) {
        for (&id, plan) in &self.module.dense_queries {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            if plan.count == 0 {
                continue;
            }
            let seed = self.g(&format!("recs_dense_seed_{id}"));
            let ptr = self.decay(seed);
            self.call(
                "recs_dense_seed",
                &[
                    state,
                    ptr,
                    self.u32(plan.count.into()),
                    self.u32(plan.slots.into()),
                ],
            );
        }
    }

    /// Before a command, keep what the exit handlers read: the component of an
    /// entity that may leave, where `find` points to it.
    pub(in super::super) fn keep_dense(
        &mut self,
        entity: V,
        mut find: impl FnMut(&mut Self, DeclId) -> Option<V>,
    ) {
        for (&id, plan) in &self.module.dense_queries {
            let Some(found) = plan.old.and_then(|old| find(self, old)) else {
                continue;
            };
            let found = self.cast(found, PVOID);
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            self.call("recs_dense_keep", &[state, entity, found]);
        }
    }

    /// A component of a live entity, null when it has none.
    pub(in super::super) fn find_old(&mut self, entity: V, component: DeclId) -> V {
        let id = component.index();
        let mut args = vec![entity];
        if self.module.host.point_version_components.contains(&id) {
            args.extend([self.null(PVOID); 2]);
        }
        self.call(&format!("recs_find_{id}"), &args)
    }

    /// The exit handlers are done with the rows of a batch.
    pub(in super::super) fn release_dense(&mut self, event: usize, row: V) {
        let found = self.module.dense_queries.iter().find(|(_, plan)| {
            plan.stable() && plan.events[1].is_some_and(|exit| exit.index() == event)
        });
        if let Some((&id, _)) = found {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            self.call("recs_dense_release", &[state, row]);
        }
    }

    fn touch_dense(&mut self, id: usize, entity: V) {
        let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
        self.call("recs_dense_touch", &[state, entity]);
    }

    pub(in super::super) fn touch_dense_spawn(&mut self, table: usize, entity: V) {
        for (&id, plan) in &self.module.dense_queries {
            if plan.matches(&self.module.world.tables[table]) {
                self.touch_dense(id, entity);
            }
        }
    }

    pub(in super::super) fn touch_dense_mutation(&mut self, component: DeclId, entity: V) {
        for (&id, plan) in &self.module.dense_queries {
            if plan.required.contains(&component) || plan.excluded.contains(&component) {
                self.touch_dense(id, entity);
            }
        }
    }

    pub(in super::super) fn touch_dense_despawn(&mut self, entity: V) {
        for &id in self.module.dense_queries.keys() {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            let row = self.call("recs_dense_index", &[state, entity]);
            self.if_(self.ne(row, self.u32(u32::MAX.into())), |g| {
                g.touch_dense(id, entity)
            });
        }
    }

    pub(in super::super) fn commit_dense_queries(&mut self) {
        if !self.module.dense_queries.is_empty() {
            self.call("recs_dense_publish", &[]);
        }
    }

    pub(in super::super) fn drop_dense_queries(&mut self) {
        for &id in self.module.dense_queries.keys() {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            self.call("recs_dense_drop", &[state]);
        }
    }
}
