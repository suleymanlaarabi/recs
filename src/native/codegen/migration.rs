//! Emit mutation routes with columns and lifecycle operations bound by lowering.
use super::c::{C, c_type};
use crate::ir::Type;
use crate::native::commands::{Mutation, MutationEffect, MutationRoute, VersionMove};

impl C<'_, '_> {
    pub(super) fn migration_helpers(&mut self) {
        for (id, mutation) in self.module.mutations.0.iter().enumerate() {
            let Some(mutation) = mutation else { continue };
            for route in &mutation.routes {
                if route.bound {
                    if matches!(route.effect, MutationEffect::Migrate { .. }) {
                        self.typed_migration(id, mutation, route);
                        self.line(format_args!("#ifdef RECS_TEST_GENERIC_MIGRATION"));
                        self.migration_edge(id, route);
                        self.line(format_args!("#endif"));
                    }
                } else {
                    self.migration_edge(id, route);
                }
            }
            if mutation.cached {
                self.line(format_args!(
                    "static uint32_t recs_last_source_{id} = UINT32_MAX;"
                ));
                self.line(format_args!("static recs_edge recs_last_edge_{id};"));
            }
            self.line(format_args!(
                "static inline void recs_apply_mutation_{id}(recs_command cmd, recs_slot *slot) {{"
            ));
            self.indent += 1;
            self.dispatch_mutation(id, mutation);
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn migration_edge(&mut self, id: usize, route: &MutationRoute) {
        let source = route.source;
        let (target, count, transfers) = match &route.effect {
            MutationEffect::Migrate { target, moves, .. } => {
                let transfers = if moves.is_empty() {
                    "NULL".into()
                } else {
                    let name = format!("recs_transfers_{id}_{source}");
                    self.line(format_args!("static const recs_transfer {name}[] = {{"));
                    self.indent += 1;
                    for movement in moves {
                        let key = movement.component.index();
                        let (from, to) = (movement.from, movement.to);
                        self.line(format_args!(
                            "{{ {from}, {to}, recs_move_{key}, recs_move_fill_{key} }},"
                        ));
                    }
                    self.indent -= 1;
                    self.line(format_args!("}};"));
                    name
                };
                (format!("&recs_table_{target}"), moves.len(), transfers)
            }
            _ => ("NULL".into(), 0, "NULL".into()),
        };
        let column = route
            .effect
            .column()
            .map_or_else(|| "UINT32_MAX".into(), |column| column.to_string());
        self.line(format_args!("static const recs_edge recs_edge_{id}_{source} = {{ {target}, {column}, {count}, {transfers} }};"));
    }

    fn typed_migration(&mut self, id: usize, mutation: &Mutation, route: &MutationRoute) {
        let MutationEffect::Migrate {
            target,
            column: removed,
            moves,
            versions,
        } = &route.effect
        else {
            unreachable!("bound migration")
        };
        let source = route.source;
        let key = mutation.component.index();
        self.line(format_args!("static inline uint32_t recs_typed_migrate_{id}_{source}(recs_slot *slot, uint64_t entity, const char *site) {{"));
        self.indent += 1;
        self.line(format_args!(
            "const uint32_t to = recs_append_row(&recs_table_{target}, entity, site);"
        ));
        self.line(format_args!("const uint32_t from = slot->row;"));
        if !mutation.add && mutation.owned {
            self.line(format_args!(
                "recs_drop_{key}(recs_entries_{source}[{removed}].base, from);"
            ));
        }
        self.line(format_args!(
            "const uint32_t last = --recs_table_{source}.count;"
        ));
        for version in versions {
            match *version {
                VersionMove::Erase(key) => {
                    let key = key.index();
                    self.line(format_args!(
                        "recs_erase_heap_row(&recs_versions_{source}_{key}, from, last);"
                    ));
                }
                VersionMove::Transfer(key) => {
                    let key = key.index();
                    self.line(format_args!("recs_transfer_heap_row(&recs_versions_{target}_{key}, to, &recs_versions_{source}_{key}, from, last, site);"));
                }
            }
        }
        self.line(format_args!("if (from != last) {{"));
        self.indent += 1;
        for movement in moves {
            let key = movement.component.index();
            let (input, output) = (movement.from, movement.to);
            self.line(format_args!("recs_move_fill_{key}(recs_entries_{target}[{output}].base, to, recs_entries_{source}[{input}].base, from, last);"));
        }
        if !mutation.add && mutation.stored {
            self.line(format_args!(
                "void *base = recs_entries_{source}[{removed}].base;"
            ));
            self.line(format_args!("recs_move_{key}(base, from, base, last);"));
        }
        self.line(format_args!(
            "recs_repair_row(&recs_table_{source}, from, last);"
        ));
        self.indent -= 1;
        if !moves.is_empty() {
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            for movement in moves {
                let key = movement.component.index();
                let (input, output) = (movement.from, movement.to);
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

    fn dispatch_mutation(&mut self, id: usize, mutation: &Mutation) {
        let key = mutation.component.index();
        if !mutation.cached
            && let [route] = mutation.routes.as_slice()
        {
            if route.bound {
                self.bound_mutation(id, mutation, route);
            } else {
                let source = route.source;
                self.line(format_args!("recs_table *source = &recs_table_{source};"));
                self.line(format_args!(
                    "const recs_edge *edge = &recs_edge_{id}_{source};"
                ));
                self.check_feedback_membership("edge->target", &key.to_string(), "0");
                self.shared_mutation(id, mutation);
            }
            return;
        }

        let shared = mutation.cached || mutation.routes.iter().any(|route| !route.bound);
        if shared {
            self.line(format_args!("const recs_edge *edge;"));
        }
        if !mutation.routes.is_empty() {
            self.line(format_args!("switch (slot->table) {{"));
            self.indent += 1;
            for route in &mutation.routes {
                let source = route.source;
                if route.bound {
                    self.line(format_args!("case {source}: {{"));
                    self.indent += 1;
                    self.bound_mutation(id, mutation, route);
                    self.line(format_args!("return;"));
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                } else {
                    self.line(format_args!(
                        "case {source}: edge = &recs_edge_{id}_{source}; break;"
                    ));
                }
            }
            if mutation.cached {
                self.line(format_args!("default: edge = NULL; break;"));
            } else {
                self.line(format_args!("default: __builtin_unreachable();"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        } else if mutation.cached {
            self.line(format_args!("edge = NULL;"));
        }
        if shared {
            self.line(format_args!(
                "recs_table *source = recs_tables[slot->table];"
            ));
            if mutation.cached {
                self.line(format_args!("if (!edge) {{"));
                self.indent += 1;
                if !self.module.host.feedback.is_empty() {
                    let comparison = if mutation.add { "==" } else { "!=" };
                    let changes = format!("recs_key_index(source, {key}) {comparison} UINT32_MAX");
                    self.check_feedback_membership(&changes, &key.to_string(), "0");
                }
                self.line(format_args!("if (recs_last_source_{id} != slot->table) {{"));
                self.indent += 1;
                let add = mutation.add;
                self.line(format_args!("recs_resolve_edge(source, {id}, &recs_key_{key}, {add}, &recs_last_edge_{id}, cmd.site);"));
                self.line(format_args!("recs_last_source_{id} = slot->table;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
                self.line(format_args!("edge = &recs_last_edge_{id};"));
                self.indent -= 1;
                if !self.module.host.feedback.is_empty() {
                    self.line(format_args!("}} else {{"));
                    self.indent += 1;
                    self.check_feedback_membership("edge->target", &key.to_string(), "0");
                    self.indent -= 1;
                }
                self.line(format_args!("}}"));
            } else {
                self.check_feedback_membership("edge->target", &key.to_string(), "0");
            }
            self.shared_mutation(id, mutation);
        }
    }

    fn prepare_mutation(&mut self, id: usize, mutation: &Mutation) {
        if mutation.add && mutation.stored {
            self.payload_pointer(id);
            self.record_structural_row_write(
                mutation.component.index(),
                "cmd.entity",
                "0",
                "cmd.site",
            );
        } else if mutation.discard_payload {
            self.payload_pointer(id);
        }
    }

    fn bound_mutation(&mut self, id: usize, mutation: &Mutation, route: &MutationRoute) {
        let key = mutation.component.index();
        let source = route.source;
        if matches!(route.effect, MutationEffect::Migrate { .. }) {
            self.check_feedback_membership("true", &key.to_string(), "0");
        }
        self.prepare_mutation(id, mutation);
        match route.effect {
            MutationEffect::Migrate { target, column, .. } => {
                let generic = self.generic_migration(
                    mutation,
                    &format!("&recs_edge_{id}_{source}"),
                    &format!("&recs_table_{source}"),
                );
                let typed = format!("recs_typed_migrate_{id}_{source}(slot, cmd.entity, cmd.site)");
                let result = if mutation.add && (mutation.stored || mutation.tracked) {
                    "const uint32_t row = "
                } else {
                    ""
                };
                self.line(format_args!("#ifdef RECS_TEST_GENERIC_MIGRATION"));
                self.line(format_args!("{result}{generic};"));
                self.line(format_args!("#else"));
                self.line(format_args!("{result}{typed};"));
                self.line(format_args!("#endif"));
                self.write_inserted(mutation, &format!("recs_entries_{target}[{column}]"));
            }
            MutationEffect::Replace { column } => {
                self.replace_component(mutation, &format!("recs_entries_{source}[{column}]"));
            }
            MutationEffect::Unchanged {
                column: Some(column),
            } if mutation.add && mutation.tracked && mutation.has_payload => {
                self.mark_mutation_change(&format!("recs_entries_{source}[{column}]"), "slot->row");
            }
            MutationEffect::Unchanged { .. } => {}
        }
        self.discard_mutation_payload(mutation);
    }

    fn shared_mutation(&mut self, id: usize, mutation: &Mutation) {
        self.prepare_mutation(id, mutation);
        let migrate = self.generic_migration(mutation, "edge", "source");
        if mutation.add && (mutation.stored || mutation.tracked) {
            self.line(format_args!("if (edge->target) {{"));
            self.indent += 1;
            self.line(format_args!("const uint32_t row = {migrate};"));
            self.write_inserted(mutation, "edge->target->entries[edge->column]");
            self.indent -= 1;
            if mutation.stored || mutation.has_payload {
                self.line(format_args!("}} else {{"));
                self.indent += 1;
                if mutation.stored {
                    self.replace_component(mutation, "source->entries[edge->column]");
                } else {
                    self.mark_mutation_change("source->entries[edge->column]", "slot->row");
                }
                self.indent -= 1;
            }
            self.line(format_args!("}}"));
        } else {
            self.line(format_args!("if (edge->target) {migrate};"));
        }
        self.discard_mutation_payload(mutation);
    }

    fn generic_migration(&self, mutation: &Mutation, edge: &str, source: &str) -> String {
        let key = mutation.component.index();
        let drop = if !mutation.add && mutation.owned {
            format!("recs_drop_{key}")
        } else {
            "NULL".into()
        };
        let fill = if !mutation.add && mutation.stored {
            format!("recs_move_{key}")
        } else {
            "NULL".into()
        };
        let add = mutation.add;
        format!("recs_migrate({edge}, {source}, slot, cmd.entity, {add}, {drop}, {fill}, cmd.site)")
    }

    fn write_inserted(&mut self, mutation: &Mutation, entry: &str) {
        if mutation.add && mutation.stored {
            let key = mutation.component.index();
            let ty = c_type(Type::Record(mutation.component));
            self.line(format_args!(
                "(({ty} *){entry}.base)[row] = payload->c{key};"
            ));
        }
        if mutation.add && mutation.tracked {
            self.mark_mutation_change(entry, "row");
        }
    }

    fn replace_component(&mut self, mutation: &Mutation, entry: &str) {
        let key = mutation.component.index();
        let ty = Type::Record(mutation.component);
        let cty = c_type(ty);
        self.line(format_args!(
            "{cty} *out = ({cty} *){entry}.base + slot->row;"
        ));
        self.check_feedback_replacement("true", key, "0", "*out");
        self.drop_value(ty, "*out");
        self.line(format_args!("*out = payload->c{key};"));
        if mutation.tracked {
            self.mark_mutation_change(entry, "slot->row");
        }
    }

    fn mark_mutation_change(&mut self, entry: &str, row: &str) {
        self.line(format_args!(
            "recs_mark_change({entry}.versions, {row}, cmd.site);"
        ));
    }

    fn discard_mutation_payload(&mut self, mutation: &Mutation) {
        if mutation.discard_payload {
            let key = mutation.component.index();
            self.drop_value(
                Type::Record(mutation.component),
                &format!("payload->c{key}"),
            );
        }
    }
}
