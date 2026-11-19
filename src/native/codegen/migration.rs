//! Emit constant edges and component-specific publication paths.
use super::c::{C, c_type};
use crate::ir::Type;
use crate::native::commands::{Action, Command};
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
        }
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
        if add && stored {
            self.payload_pointer(id);
            let cty = c_type(ty);
            self.line(format_args!("if (edge->target) {{"));
            self.indent += 1;
            self.line(format_args!(
                "const uint32_t row = recs_migrate(edge, source, slot, cmd.entity, true, NULL, NULL, cmd.site);"
            ));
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
                self.line(format_args!("const uint32_t row = recs_migrate(edge, source, slot, cmd.entity, true, NULL, NULL, cmd.site);"));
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
                self.line(format_args!(
                    "if (edge->target) recs_migrate(edge, source, slot, cmd.entity, {add}, {drop}, {fill}, cmd.site);"
                ));
            }
            if command.fields.iter().any(|field| field.owned) {
                self.payload_pointer(id);
                self.drop_value(ty, &format!("payload->c{key}"));
            }
        }
    }
}
