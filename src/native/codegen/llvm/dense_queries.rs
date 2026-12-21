use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::{low::DenseQuery, world::Table};
use crate::syntax::ast::DeclId;

impl DenseQuery {
    fn matches(&self, table: &Table) -> bool {
        self.required.iter().all(|&id| table.contains(id))
            && self.excluded.iter().all(|&id| !table.contains(id))
    }
}

impl Gen<'_> {
    pub(super) fn dense_query_storage(&mut self) {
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
        let row_pointer = self.ptr(U32);
        let pages = self.ptr(row_pointer);
        let query = self.struct_ty(
            "recs_dense_query",
            &[
                ("entities", buffer),
                ("columns", PVOID),
                ("column_count", SIZE),
                ("touched", buffer),
                ("pages", pages),
                ("page_count", U32),
                ("matches", PVOID),
                ("enter", PVOID),
                ("leave", PVOID),
                ("next", PVOID),
            ],
        );
        let pointer = self.ptr(query);
        self.runtime("recs_dense_add", VOID, &[pointer, U64]);
        self.runtime("recs_dense_index", U32, &[pointer, U64]);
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
                let stride = self.size(self.module.layouts.get(element).size);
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
            if self.module.world.dynamic {
                self.dense_query_predicate(id, plan);
                callbacks[0] = self.fn_addr(&format!("recs_dense_match_{id}")).v;
            }
            for (index, event) in plan.events.into_iter().enumerate() {
                if let Some(event) = event {
                    let name = format!("recs_dense_event_{}", event.index());
                    self.func(&name, VOID, &[U64], 0);
                    callbacks[index + 1] = self.fn_addr(&name).v;
                }
            }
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
                ],
            );
            self.global(&name, query, Some(initial));
        }
    }

    pub(super) fn dense_index(&mut self, query: usize, entity: V) -> V {
        let state = self.g(&format!("recs_dense_query_{query}"));
        let missing = self.u32(u32::MAX.into());
        let slot = self.cast(entity, U32);
        let page = self.shr(slot, self.u32(8));
        let page_count = self.load(self.member(state, "page_count"));
        let exists = self.lt(page, page_count);
        self.ternary(
            exists,
            |g| {
                let pages = g.load(g.member(state, "pages"));
                let rows = g.load(g.index(pages, page));
                let exists = g.ne(rows, g.null(rows.t));
                g.ternary(
                    exists,
                    |g| {
                        let key = g.band(slot, g.u32(255));
                        let next = g.load(g.index(rows, key));
                        let row = g.sub(next, g.u32(1));
                        let entities = g.member(state, "entities");
                        let count = g.load(g.member(entities, "count"));
                        let inside = g.lt(row, count);
                        g.ternary(
                            inside,
                            |g| {
                                let stored = g.load(g.elem(g.member(entities, "base"), row));
                                g.select(g.eq(stored, entity), row, missing)
                            },
                            |_| missing,
                        )
                    },
                    |_| missing,
                )
            },
            |_| missing,
        )
    }

    pub(super) fn dense_query_events(&mut self) {
        for plan in self.module.dense_queries.values() {
            for event in plan.events.into_iter().flatten() {
                let raw = event.index();
                self.define(&format!("recs_dense_event_{raw}"), &["entity"], |g| {
                    let ty = g.rty(Type::Record(event));
                    let field = format!("m{}", g.module.records[raw].start);
                    let value = g.record(ty, &[(&field, g.get("entity"))]);
                    let site = g.cstr("query membership publication");
                    g.call(&format!("recs_emit_{raw}"), &[value, site]);
                });
            }
        }
    }

    fn dense_query_predicate(&mut self, id: usize, plan: &DenseQuery) {
        let name = format!("recs_dense_match_{id}");
        self.func(&name, BOOL, &[U64], 0);
        self.define(&name, &["entity"], |g| {
            let slot = g.call("recs_live_slot", &[g.get("entity")]);
            g.if_(g.eq(slot, g.null(slot.t)), |g| g.ret(Some(g.bool(false))));
            let table = g.load(g.arrow(slot, "table"));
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

    pub(super) fn initialize_dense_queries(&mut self) {
        for (&id, plan) in &self.module.dense_queries {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            for (table, storage) in self.module.world.tables.iter().enumerate() {
                if storage.entities.is_empty() || !plan.matches(storage) {
                    continue;
                }
                let length = self.size(storage.entities.len() as u64);
                let image =
                    self.entity_image(table, &format!("recs_dense_seed_{id}_{table}"), true);
                self.range("row", SIZE, self.size(0), length, |g| {
                    let entity = g.load(g.elem(image, g.get("row")));
                    g.call("recs_dense_add", &[state, entity]);
                    if let Some(event) = plan.events[0] {
                        g.call(&format!("recs_dense_event_{}", event.index()), &[entity]);
                    }
                });
            }
        }
    }

    fn touch_dense(&mut self, id: usize, entity: V) {
        let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
        self.call("recs_dense_touch", &[state, entity]);
    }

    pub(super) fn touch_dense_spawn(&mut self, table: usize, entity: V) {
        for (&id, plan) in &self.module.dense_queries {
            if plan.matches(&self.module.world.tables[table]) {
                self.touch_dense(id, entity);
            }
        }
    }

    pub(super) fn touch_dense_mutation(&mut self, component: DeclId, entity: V) {
        for (&id, plan) in &self.module.dense_queries {
            if plan.required.contains(&component) || plan.excluded.contains(&component) {
                self.touch_dense(id, entity);
            }
        }
    }

    pub(super) fn touch_dense_despawn(&mut self, entity: V) {
        for &id in self.module.dense_queries.keys() {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            let row = self.call("recs_dense_index", &[state, entity]);
            self.if_(self.ne(row, self.u32(u32::MAX.into())), |g| {
                g.touch_dense(id, entity)
            });
        }
    }

    pub(super) fn commit_dense_queries(&mut self) {
        if !self.module.dense_queries.is_empty() {
            self.call("recs_dense_publish", &[]);
        }
    }

    pub(super) fn drop_dense_queries(&mut self) {
        for &id in self.module.dense_queries.keys() {
            let state = self.addr(self.g(&format!("recs_dense_query_{id}")));
            self.call("recs_dense_drop", &[state]);
        }
    }
}
