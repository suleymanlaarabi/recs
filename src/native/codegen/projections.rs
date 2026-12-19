//! Emit typed, lazy field caches for virtual component rows.
use super::c::{C, c_type, t};
use crate::ir::Type;
use crate::native::low::{Address, Expression, PlaceId, Storage};
use crate::native::world::{Binding, PairTerm, STATIC_HANDLE_BASE};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::BTreeSet;

impl C<'_, '_> {
    // A one-field projection can keep the public record at offset zero and
    // store its cache state separately. The value slice keeps the record ABI.
    pub(super) fn scalar_projection_column(&self, id: usize) -> bool {
        let [(field, _)] = self.module.projections[&id].fields.as_slice() else {
            return false;
        };
        let host = &self.module.host;
        let field = field.index();
        !self.module.world.dynamic
            && self.module.world.entities.len() >= 32
            && !host.versioned_projections.contains(&id)
            && !host.logged_projection_fields.contains(&field)
            && !host.projection_cycles.contains(&field)
            && !matches!(
                self.module.field_types[field],
                Type::Record(_) | Type::String
            )
    }

    pub(super) fn projection_storage(&mut self) {
        if self.module.projections.is_empty() {
            return;
        }
        if self.module.host.reconciles_projections() {
            self.out
                .push_str(include_str!("../runtime/projection_membership.c"));
        }
        self.line(format_args!("static uint64_t recs_projection_epoch = 1;"));
        self.line(format_args!(
            "static uint64_t recs_projection_structure = 1;"
        ));
        if !self.module.host.ui_isolated_fields.is_empty() {
            self.line(format_args!("static uint64_t recs_ui_model_structure = 1;"));
        }
        let versions: BTreeSet<_> = self
            .module
            .host
            .projection_field_routes
            .values()
            .chain(self.module.host.projection_fixed_routes.values())
            .copied()
            .collect();
        if !self.module.host.projection_point_versions.is_empty() {
            self.line(format_args!("typedef struct {{ uint64_t before; const void *address; size_t size; }} recs_projection_write;"));
        }
        for version in versions {
            if self
                .module
                .host
                .projection_point_versions
                .contains(&version)
            {
                self.line(format_args!(
                    "static recs_projection_write recs_projection_write_{version};"
                ));
            }
            self.line(format_args!(
                "static uint64_t recs_projection_version_{version};"
            ));
        }
        self.line(format_args!(
            "static inline void recs_invalidate_projections(void);"
        ));
        for (&id, projection) in &self.module.projections {
            let record = Type::Record(DeclId::from_index(id));
            let ty = c_type(record);
            let column = self.scalar_projection_column(id);
            self.use_type(record);
            self.line(format_args!("typedef struct {{"));
            self.indent += 1;
            self.line(format_args!("{ty} value;"));
            if self.module.world.dynamic {
                self.line(format_args!("uint64_t entity;"));
            }
            if self.module.host.versioned_projections.contains(&id) {
                self.line(format_args!("{ty} published;"));
                self.line(format_args!("uint64_t published_version;"));
            }
            for (field, _) in &projection.fields {
                if column {
                    break;
                }
                let field = field.index();
                self.line(format_args!("uint64_t version_{field};"));
                if self.module.host.logged_projection_fields.contains(&field) {
                    self.line(format_args!("recs_read_log reads_{field};"));
                }
                if self.module.host.projection_cycles.contains(&field) {
                    self.line(format_args!("bool evaluating_{field};"));
                }
                if self.module.host.projection_row_fields.contains(&field) {
                    self.line(format_args!("uint64_t input_version_{field};"));
                }
            }
            self.indent -= 1;
            self.line(format_args!("}} recs_projection_{id};"));
            let slots = self.module.world.entities.len().max(1);
            if column {
                let field = projection.fields[0].0.index();
                self.line(format_args!(
                    "static uint64_t recs_projection_cache_{field}[{slots}];"
                ));
                if self.module.host.projection_row_fields.contains(&field) {
                    self.line(format_args!(
                        "static uint64_t recs_projection_input_{field}[{slots}];"
                    ));
                }
            }
            self.line(format_args!(
                "static recs_projection_{id} recs_projection_image_{id}[{slots}];"
            ));
            if self.module.commands.has_spawn() {
                self.line(format_args!("static recs_projection_{id} *recs_projection_rows_{id} = recs_projection_image_{id};"));
            } else {
                self.line(format_args!(
                    "#define recs_projection_rows_{id} recs_projection_image_{id}"
                ));
            }
            self.line(format_args!(
                "static const {ty} *recs_find_{id}_impl(uint64_t entity, bool track);"
            ));
            self.line(format_args!(
                "static inline const {ty} *recs_find_{id}(uint64_t entity) {{ return recs_find_{id}_impl(entity, true); }}"
            ));
            for (field, _) in &projection.fields {
                let field = field.index();
                self.line(format_args!(
                    "static void recs_refresh_projection_{field}(recs_projection_{id} *row);"
                ));
            }
            if !self.module.host.projection_parameters.is_empty() {
                self.line(format_args!(
                    "static void recs_refresh_projected_{id}(void *, uint32_t);"
                ));
            }
        }
        if self.module.commands.has_spawn() {
            let slots = self.module.world.entities.len().max(1);
            self.line(format_args!(
                "static uint32_t recs_projection_capacity = {slots};"
            ));
            self.line(format_args!(
                "static void recs_grow_projections(uint32_t count, const char *site) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "if (count <= recs_projection_capacity) return;"
            ));
            self.line(format_args!("size_t limit = UINT32_MAX;"));
            for &id in self.module.projections.keys() {
                self.line(format_args!("if (limit > PTRDIFF_MAX / sizeof(recs_projection_{id})) limit = PTRDIFF_MAX / sizeof(recs_projection_{id});"));
            }
            self.line(format_args!("if (count > limit) recs_storage_error(site);"));
            self.line(format_args!(
                "const size_t capacity = recs_capacity(recs_projection_capacity, count, limit);"
            ));
            for &id in self.module.projections.keys() {
                self.line(format_args!("recs_projection_rows_{id} = RECS_GROW(recs_projection_rows_{id}, recs_projection_image_{id}, recs_projection_capacity, capacity, site);"));
                self.line(format_args!("memset(recs_projection_rows_{id} + recs_projection_capacity, 0, (capacity - recs_projection_capacity) * sizeof(recs_projection_{id}));"));
            }
            self.line(format_args!(
                "recs_projection_capacity = (uint32_t)capacity;"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if !self.module.host.projection_parameters.is_empty() {
            self.line(format_args!("typedef struct {{ void *row; void (*refresh)(void *, uint32_t); uint32_t field; }} recs_projection_reference;"));
            self.line(format_args!("static inline recs_projection_reference recs_projection_reborrow(recs_projection_reference ref, uint32_t field) {{"));
            self.indent += 1;
            self.line(format_args!(
                "if (ref.field == UINT32_MAX) ref.field = field;"
            ));
            self.line(format_args!("return ref;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn projection_helpers(&mut self) {
        if self.module.projections.is_empty() {
            return;
        }
        self.line(format_args!(
            "static inline uint64_t recs_next_projection_epoch(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!("if (recs_projection_epoch == UINT64_MAX) recs_fail(\"R017\", \"projection cache\", \"change version overflow\");"));
        self.line(format_args!("++recs_projection_epoch;"));
        for &derive in &self.module.host.projection_derives {
            self.invalidate_derivation(derive);
        }
        if !self.module.host.row_reactions.is_empty() {
            self.line(format_args!("recs_rows_dirty = true;"));
        }
        self.line(format_args!("return recs_projection_epoch;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!(
            "static inline void recs_invalidate_projections(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            "recs_projection_structure = recs_next_projection_epoch();"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
        for (&id, projection) in &self.module.projections {
            let record = Type::Record(DeclId::from_index(id));
            let ty = c_type(record);
            self.line(format_args!(
                "static const {ty} *recs_find_{id}_impl(uint64_t entity, bool track) {{"
            ));
            self.indent += 1;
            if self.module.host.uses_subscriptions() && self.module.world.dynamic {
                self.line(format_args!("if (track) {{"));
                self.indent += 1;
                // Record filters before an early exit so a later command can be checked
                // against failed point lookups as well as successful ones.
                for &(key, filter) in &projection.components {
                    if filter != Filter::Optional
                        && !self.module.projections.contains_key(&key.index())
                    {
                        self.capture_membership("entity", key.index(), "0");
                    }
                }
                for term in projection
                    .pairs
                    .iter()
                    .filter(|term| term.filter != Filter::Optional)
                {
                    let target = term.target.map_or_else(
                        || "0".into(),
                        |id| self.module.world.location(id).handle().to_string(),
                    );
                    self.capture_membership(
                        "entity",
                        term.relation.index(),
                        &format!("UINT64_C({target})"),
                    );
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            if self.module.world.dynamic {
                self.line(format_args!(
                    "const recs_slot *slot = recs_live_slot(entity);"
                ));
                self.line(format_args!("if (!slot) return NULL;"));
                self.line(format_args!("const uint32_t table = slot->table;"));
            } else if self.module.world.entities.is_empty() {
                self.line(format_args!("(void)entity;"));
                self.line(format_args!("return NULL;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                for (field, expression) in &projection.fields {
                    self.projection_field(id, field.index(), expression);
                }
                continue;
            } else {
                let count = self.module.world.entities.len();
                self.line(format_args!(
                    "const uint64_t index = entity - UINT64_C({STATIC_HANDLE_BASE});"
                ));
                self.line(format_args!("if (index >= {count}) return NULL;"));
                let field = if self.module.world_use.location_rows {
                    ".table"
                } else {
                    ""
                };
                self.line(format_args!(
                    "const uint32_t table = recs_locations[index]{field};"
                ));
            }
            let components: Vec<_> = projection
                .components
                .iter()
                .copied()
                .filter(|(key, filter)| {
                    *filter != Filter::Optional
                        && !self.module.projections.contains_key(&key.index())
                })
                .collect();
            let matches =
                self.module
                    .world
                    .tables
                    .iter()
                    .map(|table| {
                        if components.iter().all(|&(key, filter)| {
                            table.contains(key) != (filter == Filter::Excluded)
                        }) {
                            "true"
                        } else {
                            "false"
                        }
                    })
                    .collect::<Vec<_>>();
            if matches.contains(&"false") {
                let values = matches.join(", ");
                self.line(format_args!("static const bool tables[] = {{ {values} }};"));
                if self.module.commands.creates_tables() {
                    self.line(format_args!(
                        "if (table < sizeof(tables)) {{ if (!tables[table]) return NULL; }}"
                    ));
                } else {
                    self.line(format_args!("if (!tables[table]) return NULL;"));
                }
            }
            if self.module.commands.creates_tables() && !components.is_empty() {
                let tables = matches.len();
                self.line(format_args!("if (table >= {tables}) {{"));
                self.indent += 1;
                for (key, filter) in components {
                    let key = key.index();
                    let comparison = if filter == Filter::Excluded {
                        "!="
                    } else {
                        "=="
                    };
                    self.line(format_args!("if (recs_key_index(recs_tables[table], {key}) {comparison} UINT32_MAX) return NULL;"));
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.line(format_args!("(void)table;"));
            for &(key, filter) in &projection.components {
                let key = key.index();
                if filter != Filter::Optional && self.module.projections.contains_key(&key) {
                    let not = if filter == Filter::Excluded { "" } else { "!" };
                    self.line(format_args!(
                        "if ({not}recs_find_{key}_impl(entity, track)) return NULL;"
                    ));
                }
            }
            for term in projection
                .pairs
                .iter()
                .filter(|term| term.filter != Filter::Optional)
            {
                let find = self.projection_pair(*term, "entity");
                let not = if term.filter == Filter::Excluded {
                    ""
                } else {
                    "!"
                };
                self.line(format_args!("if ({not}{find}) return NULL;"));
            }
            self.line(format_args!(
                "recs_projection_{id} *row = &recs_projection_rows_{id}[(uint32_t)entity];"
            ));
            if self.module.world.dynamic {
                self.line(format_args!("row->entity = entity;"));
            }
            self.line(format_args!("return &row->value;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            for (field, expression) in &projection.fields {
                self.projection_field(id, field.index(), expression);
            }
        }
        if !self.module.host.projection_parameters.is_empty() {
            for (&id, projection) in &self.module.projections {
                self.line(format_args!(
                    "static void recs_refresh_projected_{id}(void *value, uint32_t field) {{"
                ));
                self.indent += 1;
                self.line(format_args!("recs_projection_{id} *row = value;"));
                for (field, _) in &projection.fields {
                    let index = field.index();
                    self.line(format_args!("if (field == UINT32_MAX || field == {index}) recs_refresh_projection_{index}(row);"));
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        self.projection_membership_helpers();
        self.projection_change_helpers();
    }

    fn projection_membership_helpers(&mut self) {
        let plan = &self.module.host;
        if !plan.reconciles_projections() {
            return;
        }
        self.line(format_args!(
            "static void recs_reconcile_projections(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            "for (size_t i = 0; i < recs_projection_dirty_count; ++i) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            "const uint64_t entity = recs_projection_dirty[i];"
        ));
        self.line(format_args!("const uint32_t index = (uint32_t)entity;"));
        self.line(format_args!("recs_slots[index].projection_dirty = false;"));
        self.line(format_args!("if (!recs_live_slot(entity)) continue;"));
        for &id in &plan.owned_projections {
            let record = Type::Record(DeclId::from_index(id));
            let ty = c_type(record);
            self.line(format_args!(
                "recs_projection_{id} *row_{id} = &recs_projection_rows_{id}[index];"
            ));
            self.line(format_args!(
                "if (row_{id}->entity && !recs_find_{id}(entity)) {{"
            ));
            self.indent += 1;
            self.drop_value(record, &format!("row_{id}->value"));
            self.line(format_args!("row_{id}->value = ({ty}){{0}};"));
            self.line(format_args!("row_{id}->entity = 0;"));
            for (field, _) in &self.module.projections[&id].fields {
                let field = field.index();
                if self.module.host.logged_projection_fields.contains(&field) {
                    self.line(format_args!("recs_drop_reads(&row_{id}->reads_{field});"));
                    self.line(format_args!(
                        "row_{id}->reads_{field} = (recs_read_log){{0}};"
                    ));
                }
                self.line(format_args!("row_{id}->version_{field} = 0;"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("recs_projection_dirty_count = 0;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn projection_change_helpers(&mut self) {
        let tracked = &self.module.host.versioned_projections;
        if tracked.is_empty() {
            return;
        }
        self.line(format_args!(
            "static uint64_t recs_projection_published_epoch;"
        ));
        self.line(format_args!(
            "static void recs_publish_projection_changes(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            "if (recs_projection_epoch == recs_projection_published_epoch) return;"
        ));
        if !self.module.host.static_projection_changes.is_empty() {
            self.line(format_args!(
                "const bool initial = !recs_projection_published_epoch;"
            ));
        }
        self.line(format_args!(
            "recs_projection_published_epoch = recs_projection_epoch;"
        ));
        self.line(format_args!("bool changed = false;"));
        let count = if self.module.world.dynamic {
            "recs_slot_count".into()
        } else {
            self.module.world.entities.len().to_string()
        };
        for &id in tracked {
            let projection = &self.module.projections[&id];
            let ty = Type::Record(DeclId::from_index(id));
            if let Some(slots) = self.module.host.static_projection_changes.get(&id) {
                let bound = slots.len();
                if bound == 0 {
                    self.line(format_args!(
                        "for (uint32_t index = 0; initial && index < {count}; ++index) {{"
                    ));
                    self.indent += 1;
                } else {
                    let slots = slots
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.line(format_args!(
                        "static const uint32_t recs_projection_writers_{id}[] = {{ {slots} }};"
                    ));
                    self.line(format_args!(
                        "const uint32_t count_{id} = initial ? {count} : {bound};"
                    ));
                    self.line(format_args!(
                        "for (uint32_t slot = 0; slot < count_{id}; ++slot) {{"
                    ));
                    self.indent += 1;
                    self.line(format_args!("const uint32_t index = initial ? slot : recs_projection_writers_{id}[slot];"));
                }
            } else {
                self.line(format_args!(
                    "for (uint32_t index = 0; index < {count}; ++index) {{"
                ));
                self.indent += 1;
            }
            let handle = if self.module.world.dynamic {
                "((uint64_t)recs_slots[index].generation << 32) | index".into()
            } else {
                format!("UINT64_C({STATIC_HANDLE_BASE}) + index")
            };
            self.line(format_args!(
                "recs_projection_{id} *row = &recs_projection_rows_{id}[index];"
            ));
            self.line(format_args!("if (!recs_find_{id}({handle})) {{"));
            self.indent += 1;
            self.line(format_args!("if (row->published_version) {{"));
            self.indent += 1;
            self.drop_value(ty, "row->published");
            let record = c_type(ty);
            self.line(format_args!("row->published = ({record}){{0}};"));
            self.line(format_args!("row->published_version = 0;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("continue;"));
            self.line(format_args!("}}"));
            for (field, _) in &projection.fields {
                self.line(format_args!(
                    "recs_refresh_projection_{}(row);",
                    field.index()
                ));
            }
            let equal = self.derived_equal(ty, "row->value", "row->published");
            self.line(format_args!(
                "if (!row->published_version || !({equal})) {{"
            ));
            self.indent += 1;
            self.line(format_args!("if (!changed) {{"));
            self.indent += 1;
            self.line(format_args!("if (recs_change_version == UINT64_MAX) recs_fail(\"R017\", \"projection changes\", \"change version overflow\");"));
            self.line(format_args!("++recs_change_version;"));
            self.line(format_args!("changed = true;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.drop_value(ty, "row->published");
            self.retain_value(ty, "row->value");
            self.line(format_args!("row->published = row->value;"));
            self.line(format_args!(
                "row->published_version = recs_change_version;"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn publish_projection_changes(&mut self) {
        if !self.module.host.versioned_projections.is_empty() {
            self.line(format_args!("recs_publish_projection_changes();"));
        }
    }

    fn projection_pair(&self, term: PairTerm, source: &str) -> String {
        let relation = term.relation.index();
        match term.target {
            Some(target) => {
                let handle = self.module.world.location(target).handle();
                let exclusive = self.module.relations[&relation].exclusive;
                format!("recs_pair_find(&r{relation}, {source}, UINT64_C({handle}), {exclusive})")
            }
            None => format!("recs_pair_first(&r{relation}, 0, {source})"),
        }
    }

    fn projection_field(&mut self, id: usize, field: usize, expression: &Expression) {
        let projection = &self.module.projections[&id];
        let ty = self.module.field_types[field];
        self.line(format_args!(
            "static void recs_refresh_projection_{field}(recs_projection_{id} *row) {{"
        ));
        self.indent += 1;
        let plan = &self.module.host;
        let column = self.scalar_projection_column(id);
        let slot = format!("(size_t)(row - recs_projection_rows_{id})");
        let cached = if column {
            self.line(format_args!("const size_t slot = {slot};"));
            format!("recs_projection_cache_{field}[slot]")
        } else {
            format!("row->version_{field}")
        };
        let structure = if plan.ui_isolated_fields.contains(&field) {
            "recs_ui_model_structure"
        } else {
            "recs_projection_structure"
        };
        let mut versions = vec![structure.to_owned()];
        if let Some(version) = plan.projection_fixed_routes.get(&field) {
            versions.push(format!("recs_projection_version_{version}"));
        }
        if plan.projection_row_fields.contains(&field) {
            versions.push(if column {
                format!("recs_projection_input_{field}[slot]")
            } else {
                format!("row->input_version_{field}")
            });
        }
        for (index, input) in versions.iter().enumerate() {
            if index == 0 {
                self.line(format_args!("uint64_t fixed_version = {input};"));
            } else {
                self.line(format_args!(
                    "if (fixed_version < {input}) fixed_version = {input};"
                ));
            }
        }
        if let Some(route) = plan.projection_field_routes.get(&field) {
            self.line(format_args!("const uint64_t version = recs_projection_version_{route} > fixed_version ? recs_projection_version_{route} : fixed_version;"));
        } else {
            self.line(format_args!("const uint64_t version = fixed_version;"));
        }
        let track = plan.logged_projection_fields.contains(&field);
        let feedback = plan.feedback_projection_fields.contains(&field);
        if feedback {
            self.line(format_args!(
                "if ({cached} == version) {{ recs_include_reads(&row->reads_{field}); return; }}"
            ));
        } else {
            self.line(format_args!("if ({cached} == version) return;"));
        }
        // A selectable source can advance a disjoint cache past one write.
        // Fixed source changes and storage relocation always take precedence.
        if plan.projection_point_fields.contains(&field) {
            let route = plan.projection_field_routes[&field];
            self.line(format_args!("if ({cached} >= fixed_version && {cached} >= recs_projection_write_{route}.before && !recs_reads_overlap(&row->reads_{field}, recs_projection_write_{route}.address, recs_projection_write_{route}.size)) {{"));
            self.indent += 1;
            self.line(format_args!("{cached} = version;"));
            if feedback {
                self.line(format_args!("recs_include_reads(&row->reads_{field});"));
            }
            self.line(format_args!("return;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        let cyclic = self.module.host.projection_cycles.contains(&field);
        if cyclic {
            self.fail_if(
                &format!("row->evaluating_{field}"),
                "R015",
                "cyclic projection dependency",
                self.module.steps[expression.code.start].span,
            );
        }
        if track {
            self.line(format_args!(
                "recs_read_log *previous_reads = recs_active_reads;"
            ));
            self.line(format_args!("recs_begin_reads(&row->reads_{field});"));
            self.line(format_args!("recs_active_reads = &row->reads_{field};"));
            if !plan.scoped_projection_captures.is_empty() {
                let scope = if plan.scoped_projection_captures.contains(&field) {
                    field + 1
                } else {
                    0
                };
                self.line(format_args!(
                    "const uint32_t previous_capture = recs_projection_capture;"
                ));
                self.line(format_args!("recs_projection_capture = {scope};"));
            }
        }
        let locals = self.projection_locals(expression);
        let entity = if self.module.world.dynamic {
            "row->entity"
        } else {
            if projection
                .bindings
                .iter()
                .any(|(local, _)| locals.contains(&local.index()))
            {
                let slot = if column { "slot" } else { &slot };
                self.line(format_args!(
                    "const uint64_t entity = UINT64_C({STATIC_HANDLE_BASE}) + (uint64_t){slot};"
                ));
            }
            "entity"
        };
        let mut pairs = BTreeSet::new();
        for &(local, binding) in &projection.bindings {
            if !locals.contains(&local.index()) {
                continue;
            }
            let name = local.index();
            match binding {
                Binding::Source => self.line(format_args!("const uint64_t l{name} = {entity};")),
                Binding::Column(component) => {
                    let key = component.index();
                    if feedback
                        && !self.module.projections.contains_key(&key)
                        && self.module.world.dynamic
                    {
                        self.capture_membership("row->entity", key, "0");
                    }
                    let ty = c_type(Type::Record(component));
                    let outputs = if self.module.host.point_version_components.contains(&key) {
                        ", NULL, NULL"
                    } else {
                        ""
                    };
                    let qualifier = if self.module.storage[name] == Storage::Shared {
                        "const "
                    } else {
                        self.column_qualifier(component)
                    };
                    self.line(format_args!(
                        "{qualifier}{ty} *l{name} = recs_find_{key}({entity}{outputs});"
                    ));
                }
                Binding::PairData { term, .. } | Binding::PairTarget(term) => {
                    let descriptor = *projection
                        .pairs
                        .iter()
                        .find(|pair| pair.index == term)
                        .unwrap();
                    let relation = descriptor.relation.index();
                    if pairs.insert(term) {
                        let find = self.projection_pair(descriptor, entity);
                        self.line(format_args!("const uint32_t p{term} = {find};"));
                        if feedback && self.module.world.dynamic {
                            let target = descriptor.target.map_or_else(
                                || "0".into(),
                                |id| self.module.world.location(id).handle().to_string(),
                            );
                            self.capture_membership(
                                "row->entity",
                                relation,
                                &format!("UINT64_C({target})"),
                            );
                        }
                    }
                    match binding {
                        Binding::PairData { .. } => {
                            let ty = c_type(self.module.local_types[name]);
                            self.line(format_args!("{ty} *l{name} = p{term} ? r{relation}_values + p{term} - 1 : NULL;"));
                        }
                        _ => self.line(format_args!("const uint64_t l{name} = p{term} ? r{relation}.rows[p{term} - 1].endpoint[1] : 0;")),
                    }
                }
            }
        }
        if cyclic {
            self.line(format_args!("row->evaluating_{field} = true;"));
        }
        self.temps(expression.temps.clone());
        self.steps(expression.code.clone());
        if track {
            self.line(format_args!("recs_active_reads = previous_reads;"));
            if !plan.scoped_projection_captures.is_empty() {
                self.line(format_args!("recs_projection_capture = previous_capture;"));
            }
            self.line(format_args!("recs_finish_reads(&row->reads_{field});"));
            if feedback {
                self.line(format_args!("recs_include_reads(&row->reads_{field});"));
            }
        }
        self.drop_value(ty, &format!("row->value.m{field}"));
        self.line(format_args!(
            "row->value.m{field} = {};",
            t(expression.result)
        ));
        self.line(format_args!("{cached} = version;"));
        if cyclic {
            self.line(format_args!("row->evaluating_{field} = false;"));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn projection_locals(&self, expression: &Expression) -> BTreeSet<usize> {
        use crate::native::low::Op;
        let mut locals = BTreeSet::new();
        let mut ranges = vec![expression.code.clone()];
        while let Some(range) = ranges.pop() {
            for index in range {
                match &self.module.steps[index].op {
                    Op::Borrow(_, place, _) | Op::Read { place, .. } => {
                        if let (Some(local), _) = self.projection_place(*place) {
                            locals.insert(local);
                        }
                    }
                    Op::ShortCircuit {
                        right, otherwise, ..
                    } => {
                        ranges.push(right.clone());
                        ranges.extend(otherwise.iter().map(|(range, _)| range.clone()));
                    }
                    _ => {}
                }
            }
        }
        locals
    }

    pub(super) fn refresh_projection_read(
        &mut self,
        place: PlaceId,
        refreshed: &mut Vec<(usize, Option<u32>)>,
    ) {
        if self.module.projections.is_empty() {
            return;
        }
        if let (Some(local), field) = self.projection_place(place) {
            let projects = self
                .module
                .host
                .projection_parameters
                .contains(&(local as u32))
                || (self.module.storage[local] != Storage::Value
                    && !self.module.parameter_locals[local]
                    && matches!(self.module.local_types[local], Type::Record(owner)
                        if self.module.projections.contains_key(&owner.index())));
            if !projects {
                return;
            }
            if self.module.host.feedback.is_empty() {
                if refreshed
                    .iter()
                    .any(|&(read, head)| read == local && (head.is_none() || head == field))
                {
                    return;
                }
                refreshed.push((local, field));
            }
            self.refresh_projection_local(local, field);
        }
    }

    fn projection_place(&self, mut place: PlaceId) -> (Option<usize>, Option<u32>) {
        let mut head = None;
        loop {
            match self.module.places[place.0].address {
                Address::Local(local) => {
                    return (Some(local.index()), head);
                }
                Address::Field(base, field) => {
                    head = Some(field.index() as u32);
                    place = base;
                }
                Address::Index(base, _) => place = base,
                Address::Global(_) => return (None, head),
            }
        }
    }

    pub(super) fn refresh_projection_local(&mut self, index: usize, head: Option<u32>) {
        if self
            .module
            .host
            .projection_parameters
            .contains(&(index as u32))
        {
            let field = head.map_or_else(|| "UINT32_MAX".to_owned(), |id| id.to_string());
            self.line(format_args!("if (p{index}.refresh) p{index}.refresh(p{index}.row, p{index}.field == UINT32_MAX ? {field} : p{index}.field);"));
            return;
        }
        if self.module.storage[index] != Storage::Value
            && !self.module.parameter_locals[index]
            && let Type::Record(owner) = self.module.local_types[index]
            && self.module.projections.contains_key(&owner.index())
        {
            let projection = owner.index();
            let fields = head.map_or_else(
                || self.module.records[projection].clone(),
                |field| field..field + 1,
            );
            for field in fields {
                self.line(format_args!(
                    "recs_refresh_projection_{field}((recs_projection_{projection} *)l{index});"
                ));
            }
        }
    }

    pub(super) fn projection_argument(&self, arg: usize) -> String {
        let Some(&place) = self.module.host.projection_arguments.get(&arg) else {
            return "(recs_projection_reference){0}".into();
        };
        let (local, field) = self.projection_place(place);
        let local = local.unwrap();
        let which = field.map_or_else(|| "UINT32_MAX".into(), |id| id.to_string());
        if self
            .module
            .host
            .projection_parameters
            .contains(&(local as u32))
        {
            return format!("recs_projection_reborrow(p{local}, {which})");
        }
        let Type::Record(id) = self.module.local_types[local] else {
            unreachable!("projection argument type");
        };
        format!(
            "(recs_projection_reference){{(void *)l{local}, recs_refresh_projected_{}, {which}}}",
            id.index()
        )
    }

    pub(super) fn bind_scan_projections(&mut self, id: usize, repeat: &str) {
        let scan = &self.module.scans[id];
        if scan.projections.is_empty() {
            return;
        }
        let mut bound = BTreeSet::new();
        for &(key, filter) in &scan.projections {
            let key = key.index();
            if bound.insert(key) {
                let ty = c_type(Type::Record(DeclId::from_index(key)));
                let track = filter == Filter::Optional || scan.membership_filters.is_none();
                self.line(format_args!("const {ty} *q{id}_pview_{key} = recs_find_{key}_impl(q{id}_virtual_sources[q{id}_row], {track});"));
            }
            if filter != Filter::Optional {
                let not = if filter == Filter::Excluded { "" } else { "!" };
                self.line(format_args!("if ({not}q{id}_pview_{key}) goto {repeat};"));
            }
            if filter == Filter::Changed {
                self.line(format_args!("if (q{id}_seen && ((const recs_projection_{key} *)q{id}_pview_{key})->published_version <= q{id}_last) goto {repeat};"));
            }
        }
        for &(local, binding) in &scan.bindings {
            if let Binding::Column(key) = binding
                && bound.contains(&key.index())
                && self.module.world_use.locals[local.index()]
            {
                self.line(format_args!(
                    "l{} = q{id}_pview_{};",
                    local.index(),
                    key.index()
                ));
            }
        }
    }

    pub(super) fn clear_projection_rows(&mut self, index: &str) {
        for &id in self.module.projections.keys() {
            let record = Type::Record(DeclId::from_index(id));
            self.drop_value(record, &format!("recs_projection_rows_{id}[{index}].value"));
            if self.module.host.versioned_projections.contains(&id) {
                self.drop_value(
                    record,
                    &format!("recs_projection_rows_{id}[{index}].published"),
                );
            }
            self.drop_projection_reads(id, index);
            self.line(format_args!(
                "recs_projection_rows_{id}[{index}] = (recs_projection_{id}){{0}};"
            ));
        }
    }

    pub(super) fn drop_projections(&mut self) {
        if self.module.host.reconciles_projections() {
            self.line(format_args!("free(recs_projection_dirty);"));
        }
        for &id in self.module.projections.keys() {
            let record = Type::Record(DeclId::from_index(id));
            if self.module.layouts.get(record).owned
                || self.module.projections[&id]
                    .fields
                    .iter()
                    .any(|(field, _)| {
                        self.module
                            .host
                            .logged_projection_fields
                            .contains(&field.index())
                    })
            {
                let count = if self.module.commands.has_spawn() {
                    "recs_projection_capacity".to_owned()
                } else {
                    self.module.world.entities.len().to_string()
                };
                self.line(format_args!("for (uint32_t i = 0; i < {count}; ++i) {{"));
                self.indent += 1;
                self.drop_projection_reads(id, "i");
                self.drop_value(record, &format!("recs_projection_rows_{id}[i].value"));
                if self.module.host.versioned_projections.contains(&id) {
                    self.drop_value(record, &format!("recs_projection_rows_{id}[i].published"));
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            if self.module.commands.has_spawn() {
                self.line(format_args!("if (recs_projection_rows_{id} != recs_projection_image_{id}) free(recs_projection_rows_{id});"));
            }
        }
    }

    fn drop_projection_reads(&mut self, id: usize, index: &str) {
        for (field, _) in &self.module.projections[&id].fields {
            let field = field.index();
            if self.module.host.logged_projection_fields.contains(&field) {
                self.line(format_args!(
                    "recs_drop_reads(&recs_projection_rows_{id}[{index}].reads_{field});"
                ));
            }
        }
    }
}
