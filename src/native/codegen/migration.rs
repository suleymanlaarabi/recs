//! Emit constant edges and component-specific publication paths.
use super::c::{C, c_type};
use crate::ir::Type;
use crate::native::commands::{Action, Command, Transition};
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn migration_helpers(&mut self) {
        for (id, (command, transitions)) in self
            .module
            .commands
            .commands
            .iter()
            .zip(&self.module.commands.transitions)
            .enumerate()
        {
            let Action::Mutate { component, add } = command.action else {
                continue;
            };
            for edge in transitions {
                let source = edge.source;
                let retained: Vec<_> = edge
                    .retained
                    .iter()
                    .filter_map(|&(from, to)| {
                        let key = self.module.world.tables[source].signature[from];
                        self.stores_component(key)
                            .then_some((from, to, key.index()))
                    })
                    .collect();
                let transfers = if retained.is_empty() {
                    "NULL".into()
                } else {
                    let name = format!("recs_transfers_{id}_{source}");
                    self.line(format_args!("static const recs_transfer {name}[] = {{"));
                    self.indent += 1;
                    for &(from, to, key) in &retained {
                        self.line(format_args!(
                            "{{ {from}, {to}, recs_move_{key}, recs_move_fill_{key} }},"
                        ));
                    }
                    self.indent -= 1;
                    self.line(format_args!("}};"));
                    name
                };
                let target = edge
                    .destination
                    .map_or_else(|| "NULL".into(), |table| format!("&recs_table_{table}"));
                let column = edge
                    .column
                    .map_or_else(|| "UINT32_MAX".into(), |index| index.to_string());
                let count = retained.len();
                self.line(format_args!("static const recs_edge recs_edge_{id}_{source} = {{ {target}, {column}, {count}, {transfers} }};"));
            }
            let key = component.index();
            let creates_tables = self.module.commands.creates_tables();
            if creates_tables {
                self.line(format_args!(
                    "static uint32_t recs_last_source_{id} = UINT32_MAX;"
                ));
                self.line(format_args!("static recs_edge recs_last_edge_{id};"));
            }
            self.line(format_args!("static inline const recs_edge *recs_edge_for_{id}(recs_table *source, const char *site) {{"));
            self.indent += 1;
            if !transitions.is_empty() {
                self.line(format_args!("switch (source->id) {{"));
                self.indent += 1;
                for edge in transitions {
                    let source = edge.source;
                    self.line(format_args!(
                        "case {source}: return &recs_edge_{id}_{source};"
                    ));
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            if creates_tables {
                self.line(format_args!("if (recs_last_source_{id} != source->id) {{"));
                self.indent += 1;
                self.line(format_args!("recs_resolve_edge(source, {id}, &recs_key_{key}, {add}, &recs_last_edge_{id}, site);"));
                self.line(format_args!("recs_last_source_{id} = source->id;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                self.line(format_args!("return &recs_last_edge_{id};"));
            } else {
                self.line(format_args!("(void)site;"));
                self.line(format_args!("__builtin_unreachable();"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.typed_migration_routes(id, component, add, transitions);
        }
    }

    fn typed_migration_edges<'a>(&self, transitions: &'a [Transition]) -> Vec<&'a Transition> {
        let edges: Vec<_> = transitions
            .iter()
            .filter(|edge| edge.destination.is_some())
            .collect();
        if edges.len() > 2
            || edges.iter().any(|edge| {
                edge.retained
                    .iter()
                    .filter(|&&(from, _)| {
                        self.stores_component(self.module.world.tables[edge.source].signature[from])
                    })
                    .count()
                    > 2
            })
        {
            Vec::new()
        } else {
            edges
        }
    }

    fn typed_migration_routes(
        &mut self,
        command: usize,
        component: DeclId,
        add: bool,
        transitions: &[Transition],
    ) {
        let edges = self.typed_migration_edges(transitions);
        if edges.is_empty() {
            return;
        }
        let drop = self.stores_component(component)
            && !add
            && self.module.layouts.get(Type::Record(component)).owned;
        let fill = self.stores_component(component) && !add;
        for edge in &edges {
            let source = edge.source;
            let target = edge.destination.unwrap();
            self.line(format_args!("static inline uint32_t recs_typed_migrate_{command}_{source}(recs_slot *slot, uint64_t entity, const char *site) {{"));
            self.indent += 1;
            self.line(format_args!(
                "const uint32_t to = recs_append_row(&recs_table_{target}, entity, site);"
            ));
            self.line(format_args!("const uint32_t from = slot->row;"));
            if drop {
                let removed = edge.column.unwrap();
                self.line(format_args!(
                    "recs_drop_{}(recs_entries_{source}[{removed}].base, from);",
                    component.index()
                ));
            }
            self.line(format_args!(
                "const uint32_t last = --recs_table_{source}.count;"
            ));
            if self.migrating_changes() {
                let signature = &self.module.world.tables[source].signature;
                for key in signature
                    .iter()
                    .map(|id| id.index())
                    .filter(|id| self.module.host.versioned.contains(id))
                {
                    if !add && key == component.index() {
                        self.line(format_args!(
                            "recs_erase_heap_row(&recs_versions_{source}_{key}, from, last);"
                        ));
                    } else {
                        self.line(format_args!("recs_transfer_heap_row(&recs_versions_{target}_{key}, to, &recs_versions_{source}_{key}, from, last, site);"));
                    }
                }
            }
            let transfers: Vec<_> = edge
                .retained
                .iter()
                .filter_map(|&(from, to)| {
                    let key = self.module.world.tables[source].signature[from];
                    self.stores_component(key)
                        .then_some((from, to, key.index()))
                })
                .collect();
            self.line(format_args!("if (from != last) {{"));
            self.indent += 1;
            for &(input, output, key) in &transfers {
                self.line(format_args!("recs_move_fill_{key}(recs_entries_{target}[{output}].base, to, recs_entries_{source}[{input}].base, from, last);"));
            }
            if fill {
                let removed = edge.column.unwrap();
                self.line(format_args!(
                    "void *base = recs_entries_{source}[{removed}].base;"
                ));
                self.line(format_args!(
                    "recs_move_{}(base, from, base, last);",
                    component.index()
                ));
            }
            self.line(format_args!(
                "recs_repair_row(&recs_table_{source}, from, last);"
            ));
            self.indent -= 1;
            if !transfers.is_empty() {
                self.line(format_args!("}} else {{"));
                self.indent += 1;
                for (input, output, key) in transfers {
                    self.line(format_args!("recs_move_{key}(recs_entries_{target}[{output}].base, to, recs_entries_{source}[{input}].base, from);"));
                }
                self.indent -= 1;
            }
            self.line(format_args!("}}"));
            self.line(format_args!("slot->row = to;"));
            self.line(format_args!("slot->table = {target};"));
            self.line(format_args!("return to;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        let direct = if drop {
            format!("recs_drop_{}", component.index())
        } else {
            "NULL".into()
        };
        let move_ = if fill {
            format!("recs_move_{}", component.index())
        } else {
            "NULL".into()
        };
        self.line(format_args!("static inline uint32_t recs_migrate_bound_{command}(const recs_edge *edge, recs_table *source, recs_slot *slot, uint64_t entity, const char *site) {{"));
        self.indent += 1;
        self.line(format_args!("#ifndef RECS_TEST_GENERIC_MIGRATION"));
        for edge in &edges {
            let source = edge.source;
            if edges.len() == 1 && !self.module.commands.creates_tables() {
                self.line(format_args!(
                    "return recs_typed_migrate_{command}_{source}(slot, entity, site);"
                ));
            } else {
                self.line(format_args!("if (edge == &recs_edge_{command}_{source}) return recs_typed_migrate_{command}_{source}(slot, entity, site);"));
            }
        }
        self.line(format_args!("#endif"));
        self.line(format_args!(
            "return recs_migrate(edge, source, slot, entity, {add}, {direct}, {move_}, site);"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn mutate_component(
        &mut self,
        id: usize,
        command: &Command,
        component: DeclId,
        add: bool,
    ) {
        let key = component.index();
        let ty = Type::Record(component);
        let stored = self.stores_component(component);
        let owned = stored && self.module.layouts.get(ty).owned;
        self.line(format_args!(
            "recs_table *source = recs_tables[slot->table];"
        ));
        self.line(format_args!(
            "const recs_edge *edge = recs_edge_for_{id}(source, cmd.site);"
        ));
        let tracked = self.module.host.versioned.contains(&key);
        let typed = !self
            .typed_migration_edges(&self.module.commands.transitions[id])
            .is_empty();
        let migrate = |drop: &str, fill: &str| {
            if !typed {
                format!(
                    "recs_migrate(edge, source, slot, cmd.entity, {add}, {drop}, {fill}, cmd.site)"
                )
            } else {
                format!("recs_migrate_bound_{id}(edge, source, slot, cmd.entity, cmd.site)")
            }
        };
        let insert = migrate("NULL", "NULL");
        if add && stored {
            self.payload_pointer(id);
            self.record_structural_row_write(key, "cmd.entity", "0", "cmd.site");
            let cty = c_type(ty);
            self.line(format_args!("if (edge->target) {{"));
            self.indent += 1;
            self.line(format_args!("const uint32_t row = {insert};"));
            self.line(format_args!(
                "(({cty} *)edge->target->entries[edge->column].base)[row] = payload->c{key};"
            ));
            if tracked {
                self.line(format_args!(
                    "recs_mark_change(edge->target->entries[edge->column].versions, row, cmd.site);"
                ));
            }
            self.indent -= 1;
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.line(format_args!(
                "{cty} *out = ({cty} *)source->entries[edge->column].base + slot->row;"
            ));
            self.check_feedback_replacement("true", key, "0", "*out");
            self.drop_value(ty, "*out");
            self.line(format_args!("*out = payload->c{key};"));
            if tracked {
                self.line(format_args!(
                    "recs_mark_change(source->entries[edge->column].versions, slot->row, cmd.site);"
                ));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        } else {
            let drop = if !add && stored && owned {
                format!("recs_drop_{key}")
            } else {
                "NULL".into()
            };
            let fill = if !add && stored {
                format!("recs_move_{key}")
            } else {
                "NULL".into()
            };
            if add && tracked {
                self.line(format_args!("if (edge->target) {{"));
                self.indent += 1;
                self.line(format_args!("const uint32_t row = {insert};"));
                self.line(format_args!(
                    "recs_mark_change(edge->target->entries[edge->column].versions, row, cmd.site);"
                ));
                self.indent -= 1;
                if !command.fields.is_empty() {
                    self.line(format_args!("}} else {{"));
                    self.indent += 1;
                    self.line(format_args!("recs_mark_change(source->entries[edge->column].versions, slot->row, cmd.site);"));
                    self.indent -= 1;
                }
                self.line(format_args!("}}"));
            } else {
                let migrate = migrate(&drop, &fill);
                self.line(format_args!("if (edge->target) {migrate};"));
            }
            if command.fields.iter().any(|field| field.owned) {
                self.payload_pointer(id);
                self.drop_value(ty, &format!("payload->c{key}"));
            }
        }
    }
}
