//! Emit typed relation columns over the shared topology and indexes.
use super::c::{C, c_type, location};
use crate::ir::{StaticKey, Type};
use crate::native::relations::Relation;
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn relation_storage(&mut self) {
        let plans = &self.module.relations;
        let world = &self.module.world;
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
            self.images.table(
                &mut self.out,
                "const ",
                "uint32_t",
                &format!("r{id}_targets"),
                world.entities.len(),
                data,
            );
        }
        if plans.values().all(|plan| !plan.graph()) {
            return;
        }
        self.out.push_str(include_str!("../runtime/relations.c"));
        if plans.values().any(|plan| plan.add) {
            self.out
                .push_str(include_str!("../runtime/relation_error.c"));
        }
        if plans
            .values()
            .any(|plan| plan.add && plan.acyclic && !plan.exclusive)
        {
            self.out.push_str(include_str!("../runtime/reachability.c"));
        }
        for (&id, plan) in plans {
            if !plan.graph() {
                continue;
            }
            self.line(format_args!("static recs_relation r{id};"));
            if self.module.host.versioned_pairs.contains(&id) {
                self.line(format_args!("static recs_changed_column r{id}_versions;"));
            }
        }
        if self.module.commands.has_despawn() {
            let graphs = plans
                .keys()
                .map(|id| format!("&r{id}"))
                .collect::<Vec<_>>()
                .join(", ");
            self.line(format_args!(
                "static recs_relation *const recs_pair_graphs[] = {{{graphs}}};"
            ));
            self.line(format_args!("static inline recs_relation *recs_pair_graph(uint32_t id) {{ return recs_pair_graphs[id]; }}"));
        }
        for (&id, plan) in plans {
            if !plan.graph() {
                continue;
            }
            let ty = Type::Record(DeclId::from_index(id));
            if plan.data {
                self.use_type(ty);
                self.line(format_args!("static {} *r{id}_values;", c_type(ty)));
            }
            if !plan.initial.is_empty() {
                self.relation_image(id, plan, ty);
            }
            if plan.add || plan.spawn {
                self.relation_insert(id, plan, ty);
            }
            if plan.remove || self.module.commands.has_despawn() {
                self.relation_erase(id, plan, ty);
            }
            if plan.add && plan.acyclic {
                self.relation_cycle_check(id, plan);
            }
            if plan.add || plan.overrides {
                self.relation_store(id, plan, ty);
            }
        }
        if self.module.commands.has_despawn() {
            self.line(format_args!(
                "static void recs_unlink_entity(uint64_t entity) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "uint64_t *heads = recs_slots[(uint32_t)entity].pairs;"
            ));
            self.line(format_args!("for (unsigned axis = 0; axis < 2; ++axis) {{"));
            self.indent += 1;
            self.line(format_args!("while (heads[axis]) {{"));
            self.indent += 1;
            self.line(format_args!("const uint64_t ref = heads[axis];"));
            if plans.len() == 1 {
                let id = plans.keys().next().unwrap();
                self.line(format_args!("recs_remove_pair_{id}((uint32_t)ref);"));
            } else {
                self.line(format_args!("switch (ref >> 32) {{"));
                self.indent += 1;
                for (route, id) in plans.keys().enumerate() {
                    self.line(format_args!(
                        "case {route}: recs_remove_pair_{id}((uint32_t)ref); break;"
                    ));
                }
                self.line(format_args!("default: __builtin_unreachable();"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            for _ in 0..2 {
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    /// Emit one constant target column per source table. A row holds the
    /// target slot plus one, or zero without a pair. Source tables are frozen,
    /// so the image covers every row they can ever hold.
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
        let entries = (0..world.tables.len())
            .map(|table| {
                if columns.contains_key(&table) {
                    format!("r{id}_t{table}")
                } else {
                    "NULL".into()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        for (table, data) in columns {
            self.images.table(
                &mut self.out,
                "const ",
                "uint32_t",
                &format!("r{id}_t{table}"),
                data.len() / 4,
                data,
            );
        }
        self.line(format_args!(
            "static const uint32_t *const r{id}_columns[{}] = {{{entries}}};",
            world.tables.len()
        ));
    }

    fn relation_insert(&mut self, id: usize, plan: &Relation, ty: Type) {
        let input = value_parameter(plan, ty);
        let route = plan.route;
        let indexes = plan.indexes;
        self.line(format_args!("static inline void recs_insert_pair_{id}(uint64_t source, uint64_t target{input}, const char *site) {{"));
        self.indent += 1;
        self.line(format_args!("if (r{id}.count == r{id}.capacity) {{"));
        self.indent += 1;
        self.line(format_args!(
            "if (r{id}.capacity == UINT32_C(0x80000000)) recs_storage_error(site);"
        ));
        self.line(format_args!(
            "recs_grow_relation(&r{id}, {indexes}, r{id}.capacity ? 2 * r{id}.capacity : 16, site);"
        ));
        if plan.data {
            self.line(format_args!(
                "r{id}_values = RECS_GROW(r{id}_values, NULL, 0, r{id}.capacity, site);"
            ));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        if plan.data {
            self.line(format_args!("r{id}_values[r{id}.count] = value;"));
        }
        if self.module.host.versioned_pairs.contains(&id) {
            self.line(format_args!(
                "recs_mark_change(&r{id}_versions, r{id}.count, site);"
            ));
        }
        self.line(format_args!(
            "recs_pair_insert(&r{id}, {route}, {indexes}, source, target);"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn relation_erase(&mut self, id: usize, plan: &Relation, ty: Type) {
        self.line(format_args!(
            "static inline void recs_remove_pair_{id}(uint32_t row) {{"
        ));
        self.indent += 1;
        if self
            .module
            .host
            .projection_membership_relations
            .contains(&id)
        {
            self.line(format_args!(
                "recs_mark_projection_membership(r{id}.rows[row - 1].endpoint[0]);"
            ));
        }
        if self
            .module
            .engine
            .filter(|_| self.module.engine_graphics)
            .and_then(|engine| engine.resources.get(&DeclId::from_index(id)))
            .is_some_and(|mask| mask & crate::ir::Engine::UI_COLLECTION != 0)
        {
            self.line(format_args!(
                "ui_rows_touch(r{id}.rows[row - 1].endpoint[0]);"
            ));
        }
        if plan.data {
            self.drop_value(ty, &format!("r{id}_values[row - 1]"));
            self.line(format_args!(
                "if (row != r{id}.count) r{id}_values[row - 1] = r{id}_values[r{id}.count - 1];"
            ));
        }
        if self.module.host.versioned_pairs.contains(&id) {
            let erase = if self.migrating_changes() {
                "recs_erase_heap_row"
            } else {
                "recs_erase_change_row"
            };
            self.line(format_args!(
                "{erase}(&r{id}_versions, row - 1, r{id}.count - 1);"
            ));
        }
        self.line(format_args!(
            "recs_pair_erase(&r{id}, {}, {}, row);",
            plan.route, plan.indexes
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn relation_store(&mut self, id: usize, plan: &Relation, ty: Type) {
        let input = value_parameter(plan, ty);
        let value = if plan.data { ", value" } else { "" };
        let check = if plan.add && plan.acyclic {
            ", bool check"
        } else {
            ""
        };
        self.line(format_args!("static inline void recs_store_pair_{id}(uint64_t source, uint64_t target{input}, const char *site{check}) {{"));
        self.indent += 1;
        let find = if plan.exclusive {
            format!("recs_pair_first(&r{id}, 0, source)")
        } else {
            format!("recs_pair_find(&r{id}, source, target, false)")
        };
        self.line(format_args!("const uint32_t row = {find};"));
        if plan.add && plan.acyclic {
            let retarget = if plan.exclusive {
                format!(" || r{id}.rows[row - 1].endpoint[1] != target")
            } else {
                String::new()
            };
            self.line(format_args!(
                "if (check && (!row{retarget})) recs_check_cycle_{id}(source, target, site);"
            ));
        }
        self.line(format_args!("if (row) {{"));
        self.indent += 1;
        if self.module.host.versioned_pairs.contains(&id) {
            if plan.data {
                self.line(format_args!(
                    "recs_mark_change(&r{id}_versions, row - 1, site);"
                ));
            } else if plan.exclusive {
                self.line(format_args!("if (r{id}.rows[row - 1].endpoint[1] != target) recs_mark_change(&r{id}_versions, row - 1, site);"));
            }
        }
        if plan.exclusive {
            // Changing the target leaves the source index and payload row in place.
            self.line(format_args!(
                "recs_pair_retarget(&r{id}, {}, {}, row, target);",
                plan.route, plan.indexes
            ));
        }
        if plan.data {
            self.drop_value(ty, &format!("r{id}_values[row - 1]"));
            self.line(format_args!("r{id}_values[row - 1] = value;"));
        }
        self.line(format_args!("return;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!(
            "recs_insert_pair_{id}(source, target{value}, site);"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn relation_cycle_check(&mut self, id: usize, plan: &Relation) {
        let exclusive = plan.exclusive;
        if !exclusive {
            self.line(format_args!("static recs_reachability r{id}_scratch;"));
        }
        self.line(format_args!("static inline void recs_check_cycle_{id}(uint64_t source, uint64_t target, const char *site) {{"));
        self.indent += 1;
        // Reaching source settles the check before following its old edge.
        if exclusive {
            self.line(format_args!("for (;;) {{"));
            self.indent += 1;
            self.line(format_args!("if (source == target) break;"));
            self.line(format_args!(
                "const uint32_t row = recs_pair_first(&r{id}, 0, target);"
            ));
            self.line(format_args!("if (!row) return;"));
            self.line(format_args!("target = r{id}.rows[row - 1].endpoint[1];"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        } else {
            self.line(format_args!(
                "if (!recs_pair_reaches(&r{id}, &r{id}_scratch, target, source, site)) return;"
            ));
        }
        let declared = location(self.source, &self.lines, plan.declaration);
        self.line(format_args!(
            "recs_relation_error(\"N108\", site, \"relation addition would create a cycle\", {declared});"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn relation_image(&mut self, id: usize, plan: &Relation, ty: Type) {
        let world = &self.module.world;
        let pairs = plan.initial.iter().map(|&(source, entry)| {
            let StaticKey::Pair(_, target) = entry.key else {
                unreachable!()
            };
            [source, target].map(|id| world.location(id).handle())
        });
        let name = format!("r{id}_endpoints");
        if !self.images.array(
            &mut self.out,
            "const ",
            "recs_endpoints",
            &name,
            plan.initial.len(),
            |bytes| {
                for handle in pairs.clone().flatten() {
                    super::data::word(bytes, handle);
                }
                Some(())
            },
        ) {
            self.line(format_args!("static const recs_endpoints {name}[] = {{"));
            self.indent += 1;
            for [source, target] in pairs {
                self.line(format_args!(
                    "{{ UINT64_C({source}), UINT64_C({target}) }},"
                ));
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
        if plan.data {
            self.line(format_args!(
                "static const {} r{id}_initial_values[] = {{",
                c_type(ty)
            ));
            self.indent += 1;
            for &(_, entry) in &plan.initial {
                let value = entry
                    .value
                    .map_or_else(|| "{0}".into(), |value| self.prepared(value, ty, true));
                self.line(format_args!("{value},"));
            }
            self.indent -= 1;
            self.line(format_args!("}};"));
        }
    }

    pub(super) fn initialize_pairs(&mut self) {
        for (&id, plan) in &self.module.relations {
            if !plan.graph() {
                continue;
            }
            let Some((_, first)) = plan.initial.first() else {
                continue;
            };
            let count = plan.initial.len();
            let capacity = count.next_power_of_two().max(16);
            let site = location(self.source, &self.lines, first.span);
            let (route, indexes) = (plan.route, plan.indexes);
            self.line(format_args!(
                "recs_grow_relation(&r{id}, {indexes}, {capacity}, {site});"
            ));
            if plan.data {
                self.line(format_args!("r{id}_values = RECS_GROW(r{id}_values, r{id}_initial_values, 0, {capacity}, {site});"));
                self.line(format_args!(
                    "memcpy(r{id}_values, r{id}_initial_values, sizeof(r{id}_initial_values));"
                ));
            }
            self.line(format_args!("for (size_t row = 0; row < {count}; ++row) recs_pair_insert(&r{id}, {route}, {indexes}, r{id}_endpoints[row][0], r{id}_endpoints[row][1]);"));
        }
    }

    pub(super) fn drop_pairs(&mut self) {
        for (&id, plan) in &self.module.relations {
            if !plan.graph() {
                continue;
            }
            let ty = Type::Record(DeclId::from_index(id));
            if plan.data {
                if self.module.layouts.get(ty).owned {
                    self.line(format_args!(
                        "for (uint32_t row = 0; row < r{id}.count; ++row) {{"
                    ));
                    self.indent += 1;
                    self.drop_value(ty, &format!("r{id}_values[row]"));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
                self.line(format_args!("free(r{id}_values);"));
            }
            if self.module.host.versioned_pairs.contains(&id) {
                if self.migrating_changes() {
                    self.line(format_args!("recs_drop_change_heap(&r{id}_versions);"));
                } else {
                    self.line(format_args!("free(r{id}_versions.rows);"));
                }
            }
            self.line(format_args!("recs_drop_relation(&r{id});"));
            if plan.add && plan.acyclic && !plan.exclusive {
                self.line(format_args!("free(r{id}_scratch.marks);"));
                self.line(format_args!("free(r{id}_scratch.pending);"));
            }
        }
    }
}

fn value_parameter(plan: &Relation, ty: Type) -> String {
    if plan.data {
        format!(", {} value", c_type(ty))
    } else {
        String::new()
    }
}
