//! Typed relation columns over the shared topology and indexes.
use super::Gen;
use super::cg::*;
use crate::ir::{StaticKey, Type};
use crate::native::relations::Relation;
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    /// `&r{id}`
    pub(super) fn graph(&mut self, id: usize) -> V {
        let place = self.g(&format!("r{id}"));
        self.addr(place)
    }

    /// `graph->rows[row - 1]`
    pub(super) fn pair_row(&mut self, graph: V, row: V) -> L {
        let rows = self.load(self.arrow(graph, "rows"));
        let at = self.sub(row, self.u32(1));
        self.index(rows, at)
    }

    /// `graph->rows[row - 1].endpoint[axis]`
    pub(super) fn pair_endpoint(&mut self, graph: V, row: V, axis: u64) -> V {
        let pair = self.pair_row(graph, row);
        self.load(self.elem(self.member(pair, "endpoint"), self.u32(axis)))
    }

    /// `graph->rows[row - 1].link[axis].next`
    pub(super) fn pair_link_next(&mut self, graph: V, row: V, axis: V) -> V {
        let pair = self.pair_row(graph, row);
        let link = self.elem(self.member(pair, "link"), axis);
        self.load(self.member(link, "next"))
    }

    /// Whether despawns unlink pairs through per-entity incidence lists.
    fn pair_incidence(&self) -> bool {
        self.module.commands.has_despawn() && !self.module.relations.is_empty()
    }

    pub(super) fn relation_storage(&mut self) {
        let module = self.module;
        let plans = &module.relations;
        let world = &module.world;
        for (&id, plan) in plans {
            if plan.column {
                self.relation_columns(id, plan);
                continue;
            }
            if !plan.direct || self.fixed_parent == Some(id) {
                continue;
            }
            let mut data = vec![0u8; world.entities.len() * 4];
            for &(source, entry) in &plan.initial {
                let StaticKey::Pair(_, target) = entry.key else {
                    unreachable!()
                };
                let offset = world.location(source).index as usize * 4;
                data[offset..offset + 4]
                    .copy_from_slice(&(world.location(target).index + 1).to_le_bytes());
            }
            self.table_global(&format!("r{id}_targets"), U32, &data, true);
        }
        if plans.values().all(|plan| !plan.graph()) {
            return;
        }
        self.relation_runtime();
        if plans
            .values()
            .any(|plan| plan.add && plan.acyclic && !plan.exclusive)
        {
            self.reachability_runtime();
        }
        let relation = self.named("recs_relation");
        for (&id, plan) in plans {
            if !plan.graph() {
                continue;
            }
            self.global(&format!("r{id}"), relation, None);
            if module.host.versioned_pairs.contains(&id) {
                let column = self.named("recs_changed_column");
                self.global(&format!("r{id}_versions"), column, None);
            }
        }
        if module.commands.has_despawn() {
            let prelation = self.ptr(relation);
            let mut graphs: Vec<_> = plans
                .keys()
                .map(|&id| self.g(&format!("r{id}")).p)
                .collect();
            let init = self.const_array(prelation, &mut graphs);
            let ty = self.array(prelation, graphs.len() as u64);
            let table = self.global("recs_pair_graphs", ty, Some(init));
            self.constant(table);
            self.func("recs_pair_graph", prelation, &[U32], attr::INLINE);
            self.define("recs_pair_graph", &["id"], |g| {
                let id = g.get("id");
                let graph = g.load(g.elem(g.g("recs_pair_graphs"), id));
                g.ret(Some(graph));
            });
        }
        if self.pair_incidence() {
            self.incidence_runtime();
        }
        self.pair_runtime();
        for (&id, plan) in plans {
            if !plan.graph() {
                continue;
            }
            let ty = Type::Record(DeclId::from_index(id));
            if plan.data {
                let value = self.rty(ty);
                let pointer = self.ptr(value);
                self.global(&format!("r{id}_values"), pointer, None);
            }
            if !plan.initial.is_empty() {
                self.relation_image(id, plan, ty);
            }
            if plan.add || plan.spawn {
                self.relation_insert(id, plan, ty);
            }
            if plan.remove || module.commands.has_despawn() {
                self.relation_erase(id, plan, ty);
            }
            if plan.add && plan.acyclic {
                self.relation_cycle_check(id, plan);
            }
            if plan.add || plan.overrides {
                self.relation_store(id, plan, ty);
            }
        }
        if module.commands.has_despawn() {
            self.func("recs_unlink_entity", VOID, &[U64], 0);
            self.define("recs_unlink_entity", &["entity"], |g| {
                let entity = g.get("entity");
                let slots = g.get("recs_slots");
                let index = g.convert(entity, U32);
                let slot = g.index(slots, index);
                let heads = g.member(slot, "pairs");
                g.range("axis", U32, g.u32(0), g.u32(2), |g| {
                    let axis = g.get("axis");
                    let head = g.elem(heads, axis);
                    g.while_(
                        |g| {
                            let v = g.load(head);
                            g.ne(v, g.u64(0))
                        },
                        |g| {
                            let reference = g.load(head);
                            let row = g.convert(reference, U32);
                            if plans.len() == 1 {
                                let id = plans.keys().next().unwrap();
                                g.call(&format!("recs_remove_pair_{id}"), &[row]);
                            } else {
                                let route = g.shr(reference, g.u64(32));
                                let s = g.switch(route);
                                for (route, id) in plans.keys().enumerate() {
                                    g.case(&s, route as i128);
                                    g.call(&format!("recs_remove_pair_{id}"), &[row]);
                                    g.brk();
                                }
                                g.default(&s);
                                g.unreachable();
                                g.end_switch(s);
                            }
                        },
                    );
                });
            });
        }
    }

    /// One constant target column per source table. A row holds the target
    /// slot plus one, or zero without a pair. Source tables are frozen, so
    /// the image covers every row they can ever hold.
    fn relation_columns(&mut self, id: usize, plan: &Relation) {
        let world = &self.module.world;
        let mut columns: std::collections::BTreeMap<usize, Vec<u8>> = Default::default();
        for &(source, entry) in &plan.initial {
            let StaticKey::Pair(_, target) = entry.key else {
                unreachable!()
            };
            let at = world.location(source);
            let data = columns
                .entry(at.table)
                .or_insert_with(|| vec![0; world.tables[at.table].entities.len() * 4]);
            let offset = at.row as usize * 4;
            data[offset..offset + 4]
                .copy_from_slice(&(world.location(target).index + 1).to_le_bytes());
        }
        let pointer = self.ptr(U32);
        let mut entries = Vec::with_capacity(world.tables.len());
        let mut images = std::collections::BTreeMap::new();
        for (&table, data) in &columns {
            let place = self.table_global(&format!("r{id}_t{table}"), U32, data, true);
            images.insert(table, place.p);
        }
        for table in 0..world.tables.len() {
            entries.push(
                images
                    .get(&table)
                    .copied()
                    .unwrap_or_else(|| self.null(pointer).v),
            );
        }
        let init = self.const_array(pointer, &mut entries);
        let ty = self.array(pointer, world.tables.len() as u64);
        let place = self.global(&format!("r{id}_columns"), ty, Some(init));
        self.constant(place);
    }

    /// The value parameter type of a relation with data.
    fn value_parameter(&mut self, plan: &Relation, ty: Type) -> Option<Ty> {
        plan.data.then(|| self.rty(ty))
    }

    fn relation_insert(&mut self, id: usize, plan: &Relation, ty: Type) {
        let module = self.module;
        let value = self.value_parameter(plan, ty);
        let mut params = vec![U64, U64];
        let mut names = vec!["source", "target"];
        if let Some(value) = value {
            params.push(value);
            names.push("value");
        }
        params.push(PCHAR);
        names.push("site");
        let name = format!("recs_insert_pair_{id}");
        self.func(&name, VOID, &params, attr::INLINE);
        let (route, indexes) = (plan.route as u64, u64::from(plan.indexes));
        self.define(&name, &names, |g| {
            let graph = g.graph(id);
            let site = g.get("site");
            let count = g.load(g.arrow(graph, "count"));
            let capacity = g.load(g.arrow(graph, "capacity"));
            let full = g.eq(count, capacity);
            g.if_(full, |g| {
                let capacity = g.load(g.arrow(graph, "capacity"));
                let limit = g.eq(capacity, g.u32(0x8000_0000));
                g.if_(limit, |g| {
                    g.call("recs_storage_error", &[site]);
                    g.unreachable();
                });
                let some = g.ne(capacity, g.u32(0));
                let double = g.mul(capacity, g.u32(2));
                let next = g.select(some, double, g.u32(16));
                g.call("recs_grow_relation", &[graph, g.u32(indexes), next, site]);
                if plan.data {
                    let values = g.g(&format!("r{id}_values"));
                    let none = g.null(PVOID);
                    let capacity = g.load(g.arrow(graph, "capacity"));
                    g.grow(values, none, g.u32(0), capacity, site);
                }
            });
            let count = g.load(g.arrow(graph, "count"));
            if plan.data {
                let values = g.get(&format!("r{id}_values"));
                let value = g.get("value");
                g.store(g.index(values, count), value);
            }
            if module.host.versioned_pairs.contains(&id) {
                let versions = g.g(&format!("r{id}_versions"));
                let versions = g.addr(versions);
                g.call("recs_mark_change", &[versions, count, site]);
            }
            let source = g.get("source");
            let target = g.get("target");
            g.call(
                "recs_pair_insert",
                &[graph, g.u32(route), g.u32(indexes), source, target],
            );
        });
    }

    fn relation_erase(&mut self, id: usize, plan: &Relation, ty: Type) {
        let module = self.module;
        let name = format!("recs_remove_pair_{id}");
        self.func(&name, VOID, &[U32], attr::INLINE);
        self.define(&name, &["row"], |g| {
            let graph = g.graph(id);
            let row = g.get("row");
            if module.host.projection_membership_relations.contains(&id) {
                let source = g.pair_endpoint(graph, row, 0);
                g.call("recs_mark_projection_membership", &[source]);
            }
            if module
                .engine
                .filter(|_| module.engine_graphics)
                .and_then(|engine| engine.resources.get(&DeclId::from_index(id)))
                .is_some_and(|mask| mask & crate::ir::Engine::UI_COLLECTION != 0)
            {
                let source = g.pair_endpoint(graph, row, 0);
                g.call("ui_rows_touch", &[source]);
            }
            if plan.data {
                let values = g.get(&format!("r{id}_values"));
                let at = g.sub(row, g.u32(1));
                let slot = g.index(values, at);
                g.drop_value(ty, slot);
                let count = g.load(g.arrow(graph, "count"));
                let moved = g.ne(row, count);
                g.if_(moved, |g| {
                    let last = g.sub(count, g.u32(1));
                    let last = g.index(values, last);
                    g.copy(slot, last);
                });
            }
            if module.host.versioned_pairs.contains(&id) {
                let erase = if g.migrating_changes() {
                    "recs_erase_heap_row"
                } else {
                    "recs_erase_change_row"
                };
                let versions = g.g(&format!("r{id}_versions"));
                let versions = g.addr(versions);
                let at = g.sub(row, g.u32(1));
                let count = g.load(g.arrow(graph, "count"));
                let last = g.sub(count, g.u32(1));
                g.call(erase, &[versions, at, last]);
            }
            g.call(
                "recs_pair_erase",
                &[
                    graph,
                    g.u32(plan.route as u64),
                    g.u32(u64::from(plan.indexes)),
                    row,
                ],
            );
        });
    }

    fn relation_store(&mut self, id: usize, plan: &Relation, ty: Type) {
        let module = self.module;
        let value = self.value_parameter(plan, ty);
        let check = plan.add && plan.acyclic;
        let mut params = vec![U64, U64];
        let mut names = vec!["source", "target"];
        if let Some(value) = value {
            params.push(value);
            names.push("value");
        }
        params.push(PCHAR);
        names.push("site");
        if check {
            params.push(BOOL);
            names.push("check");
        }
        let name = format!("recs_store_pair_{id}");
        self.func(&name, VOID, &params, attr::INLINE);
        self.define(&name, &names, |g| {
            let graph = g.graph(id);
            let source = g.get("source");
            let target = g.get("target");
            let site = g.get("site");
            let found = if plan.exclusive {
                g.call("recs_pair_first", &[graph, g.u32(0), source])
            } else {
                g.call("recs_pair_find", &[graph, source, target, g.bool(false)])
            };
            let row = g.let_("row", found);
            let row = g.load(row);
            let present = g.ne(row, g.u32(0));
            if check {
                let check = g.get("check");
                let test = g.and(check, |g| {
                    if plan.exclusive {
                        g.or(g.not(present), |g| {
                            let old = g.pair_endpoint(graph, row, 1);
                            g.ne(old, target)
                        })
                    } else {
                        g.not(present)
                    }
                });
                g.if_(test, |g| {
                    g.call(&format!("recs_check_cycle_{id}"), &[source, target, site]);
                });
            }
            g.if_(present, |g| {
                if module.host.versioned_pairs.contains(&id) {
                    let versions = g.g(&format!("r{id}_versions"));
                    let versions = g.addr(versions);
                    let at = g.sub(row, g.u32(1));
                    if plan.data {
                        g.call("recs_mark_change", &[versions, at, site]);
                    } else if plan.exclusive {
                        let old = g.pair_endpoint(graph, row, 1);
                        let moved = g.ne(old, target);
                        g.if_(moved, |g| {
                            g.call("recs_mark_change", &[versions, at, site]);
                        });
                    }
                }
                if plan.exclusive {
                    // Changing the target leaves the source index and payload row in place.
                    g.call(
                        "recs_pair_retarget",
                        &[
                            graph,
                            g.u32(plan.route as u64),
                            g.u32(u64::from(plan.indexes)),
                            row,
                            target,
                        ],
                    );
                }
                if plan.data {
                    let values = g.get(&format!("r{id}_values"));
                    let at = g.sub(row, g.u32(1));
                    let slot = g.index(values, at);
                    g.drop_value(ty, slot);
                    let value = g.get("value");
                    g.store(slot, value);
                }
                g.ret(None);
            });
            let mut args = vec![source, target];
            if plan.data {
                args.push(g.get("value"));
            }
            args.push(site);
            g.call(&format!("recs_insert_pair_{id}"), &args);
        });
    }

    fn relation_cycle_check(&mut self, id: usize, plan: &Relation) {
        let exclusive = plan.exclusive;
        if !exclusive {
            let scratch = self.named("recs_reachability");
            self.global(&format!("r{id}_scratch"), scratch, None);
        }
        let name = format!("recs_check_cycle_{id}");
        self.func(&name, VOID, &[U64, U64, PCHAR], attr::INLINE);
        let declared = self.location(plan.declaration);
        self.define(&name, &["source", "target", "site"], |g| {
            let graph = g.graph(id);
            let source = g.get("source");
            let site = g.get("site");
            // Reaching source settles the check before following its old edge.
            if exclusive {
                let target = g.var("target");
                g.while_(
                    |g| g.bool(true),
                    |g| {
                        let t = g.load(target);
                        let same = g.eq(source, t);
                        g.if_(same, |g| g.brk());
                        let row = g.call("recs_pair_first", &[graph, g.u32(0), t]);
                        let none = g.eq(row, g.u32(0));
                        g.if_(none, |g| g.ret(None));
                        let next = g.pair_endpoint(graph, row, 1);
                        g.store(target, next);
                    },
                );
            } else {
                let scratch = g.g(&format!("r{id}_scratch"));
                let scratch = g.addr(scratch);
                let target = g.get("target");
                let reaches = g.call("recs_pair_reaches", &[graph, scratch, target, source, site]);
                g.if_(g.not(reaches), |g| g.ret(None));
            }
            let code = g.cstr("N108");
            let message = g.cstr("relation addition would create a cycle");
            g.call("recs_relation_error", &[code, site, message, declared]);
            g.unreachable();
        });
    }

    fn relation_image(&mut self, id: usize, plan: &Relation, ty: Type) {
        let world = &self.module.world;
        let mut bytes = Vec::with_capacity(plan.initial.len() * 16);
        for &(source, entry) in &plan.initial {
            let StaticKey::Pair(_, target) = entry.key else {
                unreachable!()
            };
            for id in [source, target] {
                bytes.extend(world.location(id).handle().to_le_bytes());
            }
        }
        let endpoints = self.array(U64, 2);
        self.table_global(&format!("r{id}_endpoints"), endpoints, &bytes, true);
        if plan.data {
            let element = self.rty(ty);
            let mut items = Vec::with_capacity(plan.initial.len());
            for &(_, entry) in &plan.initial {
                let value = match entry.value {
                    Some(value) => {
                        let v = self.prepared(value, ty);
                        self.const_init(ty, v)
                    }
                    None => self.zero(element).v,
                };
                items.push(value);
            }
            let init = self.const_array(element, &mut items);
            let array = self.array(element, items.len() as u64);
            let place = self.global(&format!("r{id}_initial_values"), array, Some(init));
            self.constant(place);
        }
    }

    pub(super) fn initialize_pairs(&mut self) {
        let module = self.module;
        for (&id, plan) in &module.relations {
            if !plan.graph() {
                continue;
            }
            let Some((_, first)) = plan.initial.first() else {
                continue;
            };
            let count = plan.initial.len() as u64;
            let capacity = count.next_power_of_two().max(16);
            let site = self.location(first.span);
            let (route, indexes) = (plan.route as u64, u64::from(plan.indexes));
            let graph = self.graph(id);
            self.call(
                "recs_grow_relation",
                &[graph, self.u32(indexes), self.u32(capacity), site],
            );
            if plan.data {
                let values = self.g(&format!("r{id}_values"));
                let initial = self.g(&format!("r{id}_initial_values"));
                let image = self.decay(initial);
                self.grow(values, image, self.u32(0), self.u32(capacity), site);
                let target = self.load(values);
                let target = self.cast(target, PVOID);
                let source = self.cast(image, PVOID);
                let bytes = self.size(self.size_of(initial.t));
                self.memcpy(target, source, bytes);
            }
            let endpoints = self.g(&format!("r{id}_endpoints"));
            self.range("row", SIZE, self.size(0), self.size(count), |g| {
                let row = g.get("row");
                let pair = g.elem(endpoints, row);
                let source = g.load(g.elem(pair, g.u32(0)));
                let target = g.load(g.elem(pair, g.u32(1)));
                g.call(
                    "recs_pair_insert",
                    &[graph, g.u32(route), g.u32(indexes), source, target],
                );
            });
        }
    }

    pub(super) fn drop_pairs(&mut self) {
        let module = self.module;
        for (&id, plan) in &module.relations {
            if !plan.graph() {
                continue;
            }
            let graph = self.graph(id);
            let ty = Type::Record(DeclId::from_index(id));
            if plan.data {
                let values = self.get(&format!("r{id}_values"));
                if module.layouts.get(ty).owned {
                    let count = self.load(self.arrow(graph, "count"));
                    self.range("row", U32, self.u32(0), count, |g| {
                        let row = g.get("row");
                        let slot = g.index(values, row);
                        g.drop_value(ty, slot);
                    });
                }
                let values = self.cast(values, PVOID);
                self.call("free", &[values]);
            }
            if module.host.versioned_pairs.contains(&id) {
                let versions = self.g(&format!("r{id}_versions"));
                if self.migrating_changes() {
                    let versions = self.addr(versions);
                    self.call("recs_drop_change_heap", &[versions]);
                } else {
                    let rows = self.load(self.member(versions, "rows"));
                    let rows = self.cast(rows, PVOID);
                    self.call("free", &[rows]);
                }
            }
            self.call("recs_drop_relation", &[graph]);
            if plan.add && plan.acyclic && !plan.exclusive {
                let scratch = self.g(&format!("r{id}_scratch"));
                for field in ["marks", "pending"] {
                    let buffer = self.load(self.member(scratch, field));
                    let buffer = self.cast(buffer, PVOID);
                    self.call("free", &[buffer]);
                }
            }
        }
    }

    // The relation runtime, from relations.c. A dense edge index is stable
    // until publication. The two hash indexes use row numbers so growth needs
    // no pointer fixups. Zero denotes an empty link. The compiled mask enables
    // source (bit 0), target (bit 1) and pair (bit 2).

    /// Declare the relation types and the functions of the relation runtime.
    fn relation_runtime(&mut self) {
        let link = self.struct_ty("recs_link", &[("next", U32), ("previous", U32)]);
        let endpoints = self.array(U64, 2);
        let links = self.array(link, 3);
        let mut fields = vec![("endpoint", endpoints), ("link", links)];
        if self.pair_incidence() {
            fields.push(("next", endpoints));
            fields.push(("previous", endpoints));
        }
        let pair = self.struct_ty("recs_pair", &fields);
        let ppair = self.ptr(pair);
        let pu32 = self.ptr(U32);
        let buckets = self.array(pu32, 3);
        let relation = self.struct_ty(
            "recs_relation",
            &[
                ("rows", ppair),
                ("buckets", buckets),
                ("count", U32),
                ("capacity", U32),
            ],
        );
        let graph = self.ptr(relation);
        let inline = attr::INLINE;
        self.func("recs_pair_bucket", U32, &[U64, U32], inline);
        self.func("recs_edge_bucket", U32, &[ppair, U32, U32], inline);
        self.func("recs_pair_next", U32, &[graph, U32, U64, U32], inline);
        self.func("recs_pair_first", U32, &[graph, U32, U64], inline);
        self.func("recs_pair_find", U32, &[graph, U64, U64, BOOL], inline);
        self.func("recs_pair_link", VOID, &[graph, U32, U32], inline);
        self.func(
            "recs_grow_relation",
            VOID,
            &[graph, U32, U32, PCHAR],
            attr::COLD | attr::NOINLINE,
        );
        self.func(
            "recs_pair_insert",
            VOID,
            &[graph, U32, U32, U64, U64],
            inline,
        );
        self.func(
            "recs_pair_redirect",
            VOID,
            &[graph, ppair, U32, U32],
            inline,
        );
        self.func("recs_pair_unlink", VOID, &[graph, ppair, U32], inline);
        self.func(
            "recs_pair_retarget",
            VOID,
            &[graph, U32, U32, U32, U64],
            inline,
        );
        self.func("recs_pair_erase", VOID, &[graph, U32, U32, U32], inline);
        self.func("recs_drop_relation", VOID, &[graph], inline);
    }

    /// Define the relation runtime, after the incidence helpers it uses.
    fn pair_runtime(&mut self) {
        let incidence = self.pair_incidence();
        self.define("recs_pair_bucket", &["entity", "capacity"], |g| {
            let e = g.var("entity");
            let shift = |g: &mut Self| {
                let v = g.load(e);
                let high = g.shr(v, g.u64(33));
                let mixed = g.arith(Arith::Xor, v, high);
                g.store(e, mixed);
            };
            shift(g);
            let v = g.load(e);
            let v = g.mul(v, g.u64(0xff51_afd7_ed55_8ccd));
            g.store(e, v);
            shift(g);
            let v = g.load(e);
            let low = g.convert(v, U32);
            let capacity = g.get("capacity");
            let mask = g.sub(capacity, g.u32(1));
            let bucket = g.band(low, mask);
            g.ret(Some(bucket));
        });
        self.define("recs_edge_bucket", &["pair", "axis", "capacity"], |g| {
            let pair = g.get("pair");
            let axis = g.get("axis");
            let endpoint = g.arrow(pair, "endpoint");
            let single = g.lt(axis, g.u32(2));
            let key = g.ternary(
                single,
                |g| g.load(g.elem(endpoint, axis)),
                |g| {
                    let source = g.load(g.elem(endpoint, g.u32(0)));
                    let target = g.load(g.elem(endpoint, g.u32(1)));
                    let mixed = g.mul(target, g.u64(0x9e37_79b9_7f4a_7c15));
                    g.arith(Arith::Xor, source, mixed)
                },
            );
            let capacity = g.get("capacity");
            let bucket = g.call("recs_pair_bucket", &[key, capacity]);
            g.ret(Some(bucket));
        });
        self.define("recs_pair_next", &["graph", "axis", "entity", "row"], |g| {
            let graph = g.get("graph");
            let axis = g.get("axis");
            let entity = g.get("entity");
            let row = g.var("row");
            g.while_(
                |g| {
                    let r = g.load(row);
                    g.ne(r, g.u32(0))
                },
                |g| {
                    let r = g.load(row);
                    let pair = g.pair_row(graph, r);
                    let endpoint = g.load(g.elem(g.member(pair, "endpoint"), axis));
                    let found = g.eq(endpoint, entity);
                    g.if_(found, |g| g.brk());
                    let next = g.pair_link_next(graph, r, axis);
                    g.store(row, next);
                },
            );
            let r = g.load(row);
            g.ret(Some(r));
        });
        self.define("recs_pair_first", &["graph", "axis", "entity"], |g| {
            let graph = g.get("graph");
            let axis = g.get("axis");
            let entity = g.get("entity");
            let capacity = g.load(g.arrow(graph, "capacity"));
            let empty = g.eq(capacity, g.u32(0));
            g.if_(empty, |g| {
                let none = g.u32(0);
                g.ret(Some(none));
            });
            let bucket = g.call("recs_pair_bucket", &[entity, capacity]);
            let buckets = g.load(g.elem(g.arrow(graph, "buckets"), axis));
            let head = g.load(g.index(buckets, bucket));
            let row = g.call("recs_pair_next", &[graph, axis, entity, head]);
            g.ret(Some(row));
        });
        self.define(
            "recs_pair_find",
            &["graph", "source", "target", "exclusive"],
            |g| {
                let graph = g.get("graph");
                let source = g.get("source");
                let target = g.get("target");
                let exclusive = g.get("exclusive");
                g.if_(exclusive, |g| {
                    let row = g.call("recs_pair_first", &[graph, g.u32(0), source]);
                    let found = g.and(row, |g| {
                        let old = g.pair_endpoint(graph, row, 1);
                        g.eq(old, target)
                    });
                    let result = g.select(found, row, g.u32(0));
                    g.ret(Some(result));
                });
                let capacity = g.load(g.arrow(graph, "capacity"));
                let empty = g.eq(capacity, g.u32(0));
                g.if_(empty, |g| {
                    let none = g.u32(0);
                    g.ret(Some(none));
                });
                let pair = g.named("recs_pair");
                let key = g.temp(pair);
                g.clear(key);
                let endpoint = g.member(key, "endpoint");
                g.store(g.elem(endpoint, g.u32(0)), source);
                g.store(g.elem(endpoint, g.u32(1)), target);
                let key = g.addr(key);
                let bucket = g.call("recs_edge_bucket", &[key, g.u32(2), capacity]);
                let buckets = g.load(g.elem(g.arrow(graph, "buckets"), g.u32(2)));
                let head = g.load(g.index(buckets, bucket));
                let row = g.let_("row", head);
                g.while_(
                    |g| {
                        let r = g.load(row);
                        g.ne(r, g.u32(0))
                    },
                    |g| {
                        let r = g.load(row);
                        let pair = g.pair_row(graph, r);
                        let endpoint = g.member(pair, "endpoint");
                        let s = g.load(g.elem(endpoint, g.u32(0)));
                        let t = g.load(g.elem(endpoint, g.u32(1)));
                        let same = g.eq(s, source);
                        let both = g.and(same, |g| g.eq(t, target));
                        g.if_(both, |g| g.ret(Some(r)));
                        let next = g.pair_link_next(graph, r, g.u32(2));
                        g.store(row, next);
                    },
                );
                let none = g.u32(0);
                g.ret(Some(none));
            },
        );
        self.define("recs_pair_link", &["graph", "axis", "row"], |g| {
            let graph = g.get("graph");
            let axis = g.get("axis");
            let row = g.get("row");
            let pair = g.pair_row(graph, row);
            let pointer = g.addr(pair);
            let capacity = g.load(g.arrow(graph, "capacity"));
            let bucket = g.call("recs_edge_bucket", &[pointer, axis, capacity]);
            let buckets = g.load(g.elem(g.arrow(graph, "buckets"), axis));
            let head = g.index(buckets, bucket);
            let first = g.load(head);
            let link = g.elem(g.member(pair, "link"), axis);
            g.store(g.member(link, "next"), first);
            g.store(g.member(link, "previous"), g.u32(0));
            let some = g.ne(first, g.u32(0));
            g.if_(some, |g| {
                let other = g.pair_row(graph, first);
                let link = g.elem(g.member(other, "link"), axis);
                g.store(g.member(link, "previous"), row);
            });
            g.store(head, row);
        });
        self.define(
            "recs_grow_relation",
            &["graph", "indexes", "capacity", "site"],
            |g| {
                let graph = g.get("graph");
                let indexes = g.get("indexes");
                let capacity = g.get("capacity");
                let site = g.get("site");
                let rows = g.arrow(graph, "rows");
                let none = g.null(PVOID);
                g.grow(rows, none, g.u32(0), capacity, site);
                let enabled = |g: &mut Self, axis: V| {
                    let bit = g.shl(g.u32(1), axis);
                    let set = g.band(indexes, bit);
                    g.ne(set, g.u32(0))
                };
                g.range("axis", U32, g.u32(0), g.u32(3), |g| {
                    let axis = g.get("axis");
                    let on = enabled(g, axis);
                    g.if_(on, |g| {
                        let buckets = g.elem(g.arrow(graph, "buckets"), axis);
                        g.grow(buckets, none, g.u32(0), capacity, site);
                    });
                });
                // Preserve the old mask and chains until every allocation has succeeded.
                g.store(g.arrow(graph, "capacity"), capacity);
                g.range("axis", U32, g.u32(0), g.u32(3), |g| {
                    let axis = g.get("axis");
                    let on = enabled(g, axis);
                    g.if_(g.not(on), |g| g.cont());
                    let buckets = g.load(g.elem(g.arrow(graph, "buckets"), axis));
                    let buckets = g.cast(buckets, PVOID);
                    let wide = g.convert(capacity, SIZE);
                    let bytes = g.mul(wide, g.size(4));
                    g.memset(buckets, 0, bytes);
                    let count = g.load(g.arrow(graph, "count"));
                    g.range("index", U32, g.u32(0), count, |g| {
                        let index = g.get("index");
                        let row = g.add(index, g.u32(1));
                        g.call("recs_pair_link", &[graph, axis, row]);
                    });
                });
            },
        );
        self.define(
            "recs_pair_insert",
            &["graph", "relation", "indexes", "source", "target"],
            |g| {
                let graph = g.get("graph");
                let relation = g.get("relation");
                let indexes = g.get("indexes");
                let count = g.arrow(graph, "count");
                let row = g.inc(count);
                let pair = g.pair_row(graph, row);
                let endpoint = g.member(pair, "endpoint");
                let source = g.get("source");
                let target = g.get("target");
                g.store(g.elem(endpoint, g.u32(0)), source);
                g.store(g.elem(endpoint, g.u32(1)), target);
                for axis in 0..3 {
                    let set = g.band(indexes, g.u32(1 << axis));
                    let set = g.ne(set, g.u32(0));
                    g.if_(set, |g| {
                        g.call("recs_pair_link", &[graph, g.u32(axis), row]);
                    });
                }
                if incidence {
                    let pointer = g.addr(pair);
                    let reference = g.pair_reference(relation, row);
                    for axis in 0..2 {
                        g.call("recs_incidence_link", &[pointer, g.u32(axis), reference]);
                    }
                }
            },
        );
        self.define(
            "recs_pair_redirect",
            &["graph", "pair", "axis", "row"],
            |g| {
                let graph = g.get("graph");
                let pair = g.get("pair");
                let axis = g.get("axis");
                let row = g.get("row");
                let link = g.elem(g.arrow(pair, "link"), axis);
                let previous = g.load(g.member(link, "previous"));
                let some = g.ne(previous, g.u32(0));
                g.if_else(
                    some,
                    |g| {
                        let other = g.pair_row(graph, previous);
                        let link = g.elem(g.member(other, "link"), axis);
                        g.store(g.member(link, "next"), row);
                    },
                    |g| {
                        let capacity = g.load(g.arrow(graph, "capacity"));
                        let bucket = g.call("recs_edge_bucket", &[pair, axis, capacity]);
                        let buckets = g.load(g.elem(g.arrow(graph, "buckets"), axis));
                        g.store(g.index(buckets, bucket), row);
                    },
                );
            },
        );
        self.define("recs_pair_unlink", &["graph", "pair", "axis"], |g| {
            let graph = g.get("graph");
            let pair = g.get("pair");
            let axis = g.get("axis");
            let link = g.elem(g.arrow(pair, "link"), axis);
            let next = g.load(g.member(link, "next"));
            let previous = g.load(g.member(link, "previous"));
            g.call("recs_pair_redirect", &[graph, pair, axis, next]);
            let some = g.ne(next, g.u32(0));
            g.if_(some, |g| {
                let other = g.pair_row(graph, next);
                let link = g.elem(g.member(other, "link"), axis);
                g.store(g.member(link, "previous"), previous);
            });
        });
        // An exclusive relation never has the third (full pair) index.
        self.define(
            "recs_pair_retarget",
            &["graph", "relation", "indexes", "row", "target"],
            |g| {
                let graph = g.get("graph");
                let relation = g.get("relation");
                let indexes = g.get("indexes");
                let row = g.get("row");
                let target = g.get("target");
                let pair = g.pair_row(graph, row);
                let pointer = g.addr(pair);
                let endpoint = g.elem(g.member(pair, "endpoint"), g.u32(1));
                let old = g.load(endpoint);
                let same = g.eq(old, target);
                g.if_(same, |g| g.ret(None));
                let indexed = g.band(indexes, g.u32(2));
                let indexed = g.ne(indexed, g.u32(0));
                g.if_(indexed, |g| {
                    g.call("recs_pair_unlink", &[graph, pointer, g.u32(1)]);
                });
                if incidence {
                    g.call("recs_incidence_unlink", &[pointer, g.u32(1)]);
                }
                g.store(endpoint, target);
                g.if_(indexed, |g| {
                    g.call("recs_pair_link", &[graph, g.u32(1), row]);
                });
                if incidence {
                    let reference = g.pair_reference(relation, row);
                    g.call("recs_incidence_link", &[pointer, g.u32(1), reference]);
                }
            },
        );
        self.define(
            "recs_pair_erase",
            &["graph", "relation", "indexes", "row"],
            |g| {
                let graph = g.get("graph");
                let relation = g.get("relation");
                let indexes = g.get("indexes");
                let row = g.get("row");
                let count = g.arrow(graph, "count");
                let last = g.post_dec(count);
                let removed = g.pair_row(graph, row);
                let removed = g.addr(removed);
                let enabled = |g: &mut Self, axis: u64| {
                    let set = g.band(indexes, g.u32(1 << axis));
                    g.ne(set, g.u32(0))
                };
                for axis in 0..3 {
                    let on = enabled(g, axis);
                    g.if_(on, |g| {
                        g.call("recs_pair_unlink", &[graph, removed, g.u32(axis)]);
                    });
                }
                if incidence {
                    for axis in 0..2 {
                        g.call("recs_incidence_unlink", &[removed, g.u32(axis)]);
                    }
                }
                let moved = g.ne(row, last);
                g.if_(moved, |g| {
                    let ty = g.named("recs_pair");
                    let pair = g.temp(ty);
                    let source = g.pair_row(graph, last);
                    g.copy(pair, source);
                    let target = g.pair_row(graph, row);
                    g.copy(target, pair);
                    let pointer = g.addr(pair);
                    for axis in 0..3 {
                        let on = enabled(g, axis);
                        g.if_(on, |g| {
                            g.call("recs_pair_redirect", &[graph, pointer, g.u32(axis), row]);
                            let link = g.elem(g.member(pair, "link"), g.u32(axis));
                            let next = g.load(g.member(link, "next"));
                            let some = g.ne(next, g.u32(0));
                            g.if_(some, |g| {
                                let other = g.pair_row(graph, next);
                                let link = g.elem(g.member(other, "link"), g.u32(axis));
                                g.store(g.member(link, "previous"), row);
                            });
                        });
                    }
                    if incidence {
                        let reference = g.pair_reference(relation, row);
                        for axis in 0..2 {
                            g.call("recs_incidence_set", &[pointer, g.u32(axis), reference]);
                            let next = g.load(g.elem(g.member(pair, "next"), g.u32(axis)));
                            let some = g.ne(next, g.u64(0));
                            g.if_(some, |g| {
                                let edge = g.call("recs_edge_at", &[next]);
                                let previous = g.elem(g.arrow(edge, "previous"), g.u32(axis));
                                g.store(previous, reference);
                            });
                        }
                    }
                });
            },
        );
        self.define("recs_drop_relation", &["graph"], |g| {
            let graph = g.get("graph");
            let rows = g.load(g.arrow(graph, "rows"));
            let rows = g.cast(rows, PVOID);
            g.call("free", &[rows]);
            for axis in 0..3 {
                let buckets = g.load(g.elem(g.arrow(graph, "buckets"), g.u32(axis)));
                let buckets = g.cast(buckets, PVOID);
                g.call("free", &[buckets]);
            }
        });
    }

    /// `(uint64_t)relation << 32 | row`
    fn pair_reference(&mut self, relation: V, row: V) -> V {
        let relation = self.convert(relation, U64);
        let high = self.shl(relation, self.u64(32));
        let row = self.convert(row, U64);
        self.bor(high, row)
    }

    /// Each live entity owns two incidence lists. References name a compiled
    /// relation and a dense row, and survive buffer growth.
    fn incidence_runtime(&mut self) {
        let pair = self.named("recs_pair");
        let ppair = self.ptr(pair);
        let inline = attr::INLINE;
        self.func("recs_edge_at", ppair, &[U64], inline);
        self.func("recs_incidence_set", VOID, &[ppair, U32, U64], inline);
        self.func("recs_incidence_link", VOID, &[ppair, U32, U64], inline);
        self.func("recs_incidence_unlink", VOID, &[ppair, U32], inline);
        self.define("recs_edge_at", &["ref"], |g| {
            let reference = g.get("ref");
            let id = g.shr(reference, g.u64(32));
            let id = g.convert(id, U32);
            let graph = g.call("recs_pair_graph", &[id]);
            let row = g.convert(reference, U32);
            let pair = g.pair_row(graph, row);
            let pointer = g.addr(pair);
            g.ret(Some(pointer));
        });
        let head = |g: &mut Self, pair: V, axis: V| {
            let endpoint = g.load(g.elem(g.arrow(pair, "endpoint"), axis));
            let index = g.convert(endpoint, U32);
            let slots = g.get("recs_slots");
            let slot = g.index(slots, index);
            g.elem(g.member(slot, "pairs"), axis)
        };
        self.define("recs_incidence_set", &["pair", "axis", "ref"], |g| {
            let pair = g.get("pair");
            let axis = g.get("axis");
            let reference = g.get("ref");
            let previous = g.load(g.elem(g.arrow(pair, "previous"), axis));
            let some = g.ne(previous, g.u64(0));
            g.if_else(
                some,
                |g| {
                    let edge = g.call("recs_edge_at", &[previous]);
                    g.store(g.elem(g.arrow(edge, "next"), axis), reference);
                },
                |g| {
                    let head = head(g, pair, axis);
                    g.store(head, reference);
                },
            );
        });
        self.define("recs_incidence_link", &["pair", "axis", "ref"], |g| {
            let pair = g.get("pair");
            let axis = g.get("axis");
            let reference = g.get("ref");
            let head = head(g, pair, axis);
            let first = g.load(head);
            g.store(g.elem(g.arrow(pair, "next"), axis), first);
            g.store(g.elem(g.arrow(pair, "previous"), axis), g.u64(0));
            let some = g.ne(first, g.u64(0));
            g.if_(some, |g| {
                let edge = g.call("recs_edge_at", &[first]);
                g.store(g.elem(g.arrow(edge, "previous"), axis), reference);
            });
            g.store(head, reference);
        });
        self.define("recs_incidence_unlink", &["pair", "axis"], |g| {
            let pair = g.get("pair");
            let axis = g.get("axis");
            let next = g.load(g.elem(g.arrow(pair, "next"), axis));
            g.call("recs_incidence_set", &[pair, axis, next]);
            let some = g.ne(next, g.u64(0));
            g.if_(some, |g| {
                let previous = g.load(g.elem(g.arrow(pair, "previous"), axis));
                let edge = g.call("recs_edge_at", &[next]);
                g.store(g.elem(g.arrow(edge, "previous"), axis), previous);
            });
        });
    }

    /// `recs_pair_reaches`, from reachability.c.
    fn reachability_runtime(&mut self) {
        let pu32 = self.ptr(U32);
        let scratch = self.struct_ty(
            "recs_reachability",
            &[
                ("marks", pu32),
                ("pending", pu32),
                ("stamp", U32),
                ("capacity", U32),
            ],
        );
        let pscratch = self.ptr(scratch);
        let relation = self.named("recs_relation");
        let graph = self.ptr(relation);
        self.func(
            "recs_pair_reaches",
            BOOL,
            &[graph, pscratch, U64, U64, PCHAR],
            0,
        );
        self.define(
            "recs_pair_reaches",
            &["graph", "scratch", "start", "goal", "site"],
            |g| {
                let graph = g.get("graph");
                let scratch = g.get("scratch");
                let start = g.get("start");
                let goal = g.get("goal");
                let site = g.get("site");
                let same = g.eq(start, goal);
                g.if_(same, |g| {
                    let yes = g.bool(true);
                    g.ret(Some(yes));
                });
                let found = g.call("recs_pair_first", &[graph, g.u32(0), start]);
                let first = g.let_("first", found);
                let none = g.eq(found, g.u32(0));
                g.if_(none, |g| {
                    let no = g.bool(false);
                    g.ret(Some(no));
                });
                let capacity = g.load(g.arrow(graph, "capacity"));
                let held = g.load(g.arrow(scratch, "capacity"));
                let small = g.lt(held, capacity);
                g.if_(small, |g| {
                    let none = g.null(PVOID);
                    let marks = g.arrow(scratch, "marks");
                    let pending = g.arrow(scratch, "pending");
                    g.grow(marks, none, g.u32(0), capacity, site);
                    g.grow(pending, none, g.u32(0), capacity, site);
                    let base = g.load(marks);
                    let from = g.index(base, held);
                    let from = g.addr(from);
                    let from = g.cast(from, PVOID);
                    let added = g.sub(capacity, held);
                    let added = g.convert(added, SIZE);
                    let bytes = g.mul(added, g.size(4));
                    g.memset(from, 0, bytes);
                    g.store(g.arrow(scratch, "capacity"), capacity);
                });
                let stamp = g.arrow(scratch, "stamp");
                let next = g.inc(stamp);
                let wrapped = g.eq(next, g.u32(0));
                g.if_(wrapped, |g| {
                    let marks = g.load(g.arrow(scratch, "marks"));
                    let marks = g.cast(marks, PVOID);
                    let held = g.load(g.arrow(scratch, "capacity"));
                    let held = g.convert(held, SIZE);
                    let bytes = g.mul(held, g.size(4));
                    g.memset(marks, 0, bytes);
                    g.inc(stamp);
                });
                let used = g.let_("used", g.size(0));
                let mark = |g: &mut Self, row: V| {
                    let marks = g.load(g.arrow(scratch, "marks"));
                    let at = g.sub(row, g.u32(1));
                    g.index(marks, at)
                };
                // Mark the first outgoing edge as the representative of this source.
                let f = g.load(first);
                let slot = mark(g, f);
                let s = g.load(stamp);
                g.store(slot, s);
                g.do_while(
                    |g| {
                        let f = g.load(first);
                        let source = g.pair_endpoint(graph, f, 0);
                        let row = g.let_("row", f);
                        g.while_(
                            |g| {
                                let r = g.load(row);
                                g.ne(r, g.u32(0))
                            },
                            |g| {
                                let r = g.load(row);
                                let target = g.pair_endpoint(graph, r, 1);
                                let reached = g.eq(target, goal);
                                g.if_(reached, |g| {
                                    let yes = g.bool(true);
                                    g.ret(Some(yes));
                                });
                                let child = g.call("recs_pair_first", &[graph, g.u32(0), target]);
                                let fresh = g.and(child, |g| {
                                    let slot = mark(g, child);
                                    let m = g.load(slot);
                                    let s = g.load(stamp);
                                    g.ne(m, s)
                                });
                                g.if_(fresh, |g| {
                                    let slot = mark(g, child);
                                    let s = g.load(stamp);
                                    g.store(slot, s);
                                    let pending = g.load(g.arrow(scratch, "pending"));
                                    let at = g.post_inc(used);
                                    g.store(g.index(pending, at), child);
                                });
                                let next = g.pair_link_next(graph, r, g.u32(0));
                                let next =
                                    g.call("recs_pair_next", &[graph, g.u32(0), source, next]);
                                g.store(row, next);
                            },
                        );
                    },
                    |g| {
                        let u = g.load(used);
                        g.and(u, |g| {
                            let pending = g.load(g.arrow(scratch, "pending"));
                            let at = g.dec(used);
                            let next = g.load(g.index(pending, at));
                            g.store(first, next);
                            g.ne(next, g.u32(0))
                        })
                    },
                );
                let no = g.bool(false);
                g.ret(Some(no));
            },
        );
    }
}
