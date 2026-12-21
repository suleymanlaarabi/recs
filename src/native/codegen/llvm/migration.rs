//! Prebind known composition edges and resolve previously unseen ones once.
use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::commands::{Mutation, MutationEffect, MutationRoute, VersionMove};

impl Gen<'_> {
    pub(super) fn transitions_runtime(&mut self) {
        let n = self.u32(self.module.world.tables.len() as u64);
        let seed = self.global("recs_seed_tables", U32, Some(n.v));
        self.constant(seed);
        for name in [
            "recs_seed_tables",
            "recs_tables",
            "recs_signatures",
            "recs_table_image",
            "recs_signature_image",
            "recs_table_count",
            "recs_table_capacity",
            "recs_signature_capacity",
        ] {
            self.export(self.g(name));
        }
        for name in ["recs_key_lower_bound", "recs_key_index", "recs_drop_table"] {
            self.export_symbol(self.fn_sym(name).v);
        }
        let tracked = self.migrating_changes();
        if tracked {
            assert_eq!(self.size_of(self.named("recs_changed_column")), 56);
        }
        self.runtime(
            if tracked {
                "recs_drop_tracked_archetypes"
            } else {
                "recs_drop_archetypes"
            },
            VOID,
            &[],
        );
        let table = self.ptr(self.named("recs_table"));
        let key = self.ptr(self.named("recs_key"));
        let edge = self.ptr(self.named("recs_edge"));
        self.runtime(
            self.resolve_edge_name(),
            VOID,
            &[table, U32, key, BOOL, edge, PCHAR],
        );
    }

    fn resolve_edge_name(&self) -> &'static str {
        if self.migrating_changes() {
            "recs_resolve_tracked_edge"
        } else {
            "recs_resolve_edge"
        }
    }

    fn migration_edge(&mut self, id: usize, route: &MutationRoute) -> L {
        let edge = self.named("recs_edge");
        let transfer = self.named("recs_transfer");
        let mut target = self.null(PVOID).v;
        let mut transfers = self.null(PVOID).v;
        let mut items = Vec::new();
        let source = route.source;
        if let MutationEffect::Migrate {
            target: t, moves, ..
        } = &route.effect
        {
            target = self.g(&format!("recs_table_{t}")).p;
            for m in moves {
                let key = m.component.index();
                items.push(self.const_struct(
                    transfer,
                    &mut [
                        self.u32(m.from as u64).v,
                        self.u32(m.to as u64).v,
                        self.fn_addr(&format!("recs_move_{key}")).v,
                        self.fn_addr(&format!("recs_move_fill_{key}")).v,
                    ],
                ));
            }
            if !items.is_empty() {
                let ty = self.array(transfer, items.len() as u64);
                let init = self.const_array(transfer, &mut items);
                let data = self.global(&format!("recs_transfers_{id}_{source}"), ty, Some(init));
                self.constant(data);
                transfers = data.p;
            }
        }
        let col = route.effect.column().map_or(u32::MAX as u64, |c| c as u64);
        let init = self.const_struct(
            edge,
            &mut [
                target,
                self.u32(col).v,
                self.u32(items.len() as u64).v,
                transfers,
            ],
        );
        let data = self.global(&format!("recs_edge_{id}_{source}"), edge, Some(init));
        self.constant(data);
        data
    }

    pub(super) fn migration_helpers(&mut self) {
        let command = self.named("recs_command");
        let slot = self.ptr(self.named("recs_slot"));
        let edge = self.named("recs_edge");
        let pedge = self.ptr(edge);
        for (id, m) in self.module.mutations.0.iter().enumerate() {
            let Some(m) = m else { continue };
            let name = format!("recs_apply_mutation_{id}");
            self.func(&name, VOID, &[command, slot], attr::INLINE);
            self.define(&name, &["cmd", "slot"], |g| {
                if !m.cached
                    && let [route] = m.routes.as_slice()
                {
                    if route.bound {
                        g.bound_mutation(id, m, route);
                        return;
                    }
                    let data = g.migration_edge(id, route);
                    let edge = g.addr(data);
                    let table = g.addr(g.g(&format!("recs_table_{}", route.source)));
                    g.apply_edge(id, m, edge, table);
                    return;
                }
                let tid = g.slot_field("table");
                let source = g.table_at(tid);
                let selected = g.local("selected", pedge);
                let switch = g.switch(tid);
                for route in &m.routes {
                    g.case(&switch, route.source as i128);
                    if route.bound {
                        g.scope(|g| g.bound_mutation(id, m, route));
                        g.ret(None);
                        continue;
                    }
                    let data = g.migration_edge(id, route);
                    let edge = g.addr(data);
                    g.store(selected, edge);
                    g.brk();
                }
                g.default(&switch);
                if m.cached {
                    let last = g.global(
                        &format!("recs_last_source_{id}"),
                        U32,
                        Some(g.u32(u32::MAX as u64).v),
                    );
                    let data = g.global(&format!("recs_last_edge_{id}"), edge, None);
                    let addr = g.addr(data);
                    let key = m.component.index();
                    let info = g.addr(g.g(&format!("recs_key_{key}")));
                    g.if_(g.ne(g.load(last), tid), |g| {
                        g.call(
                            g.resolve_edge_name(),
                            &[
                                source,
                                g.u32(id as u64),
                                info,
                                g.bool(m.add),
                                addr,
                                g.cmd("site"),
                            ],
                        );
                        g.store(last, tid);
                    });
                    g.store(selected, addr);
                } else {
                    g.unreachable();
                }
                g.end_switch(switch);
                if !m.cached && m.routes.iter().all(|route| route.bound) {
                    g.unreachable();
                    return;
                }
                let edge = g.load(selected);
                g.apply_edge(id, m, edge, source);
            });
        }
    }

    fn bound_mutation(&mut self, id: usize, m: &Mutation, route: &MutationRoute) {
        let key = m.component.index();
        let entity = self.cmd("entity");
        let site = self.cmd("site");
        let moving = matches!(route.effect, MutationEffect::Migrate { .. });
        if moving {
            self.check_feedback_membership(self.bool(true), self.u32(key as u64), self.u64(0));
        }
        if m.add && m.stored || m.discard_payload {
            self.payload_pointer(id);
        }
        let (table, row) = match &route.effect {
            MutationEffect::Migrate { target, .. } => {
                let name = format!("recs_typed_migrate_{id}_{}", route.source);
                let slot = self.get("slot");
                self.func(&name, U32, &[slot.t, U64, PCHAR], attr::INLINE);
                self.define(&name, &["slot", "entity", "site"], |g| {
                    g.typed_migration(m, route)
                });
                (*target, self.call(&name, &[slot, entity, site]))
            }
            MutationEffect::Replace { .. } => (route.source, self.slot_field("row")),
            MutationEffect::Unchanged { .. } if m.add && m.tracked && m.has_payload => {
                (route.source, self.slot_field("row"))
            }
            MutationEffect::Unchanged { .. } => {
                if m.discard_payload {
                    self.drop_value(
                        Type::Record(m.component),
                        self.arrow(self.get("payload"), &format!("c{key}")),
                    );
                }
                return;
            }
        };
        if m.add && m.stored {
            self.record_structural_row_write(key, entity, self.u64(0), site);
            let out = self.seed_column(table, m.component, row);
            if !moving {
                self.check_feedback_replacement(self.bool(true), key, self.u64(0), out);
                self.drop_value(Type::Record(m.component), out);
            }
            self.copy(out, self.arrow(self.get("payload"), &format!("c{key}")));
        }
        if m.add && m.tracked && (moving || m.has_payload) {
            let versions = self.addr(self.g(&format!("recs_versions_{table}_{key}")));
            self.call("recs_mark_change", &[versions, row, site]);
        }
        if m.discard_payload {
            self.drop_value(
                Type::Record(m.component),
                self.arrow(self.get("payload"), &format!("c{key}")),
            );
        }
    }

    fn typed_migration(&mut self, m: &Mutation, route: &MutationRoute) {
        let MutationEffect::Migrate {
            target,
            moves,
            versions,
            ..
        } = &route.effect
        else {
            unreachable!()
        };
        let source = route.source;
        let src = self.addr(self.g(&format!("recs_table_{source}")));
        let dst = self.addr(self.g(&format!("recs_table_{target}")));
        let site = self.get("site");
        let to = self.call("recs_append_row", &[dst, self.get("entity"), site]);
        let slot = self.get("slot");
        let from = self.load(self.arrow(slot, "row"));
        if !m.add && m.owned {
            let old = self.seed_column(source, m.component, from);
            self.drop_value(Type::Record(m.component), old);
        }
        let last = self.dec(self.arrow(src, "count"));
        for action in versions {
            let key = match action {
                VersionMove::Erase(c) | VersionMove::Transfer(c) => c.index(),
            };
            let input = self.addr(self.g(&format!("recs_versions_{source}_{key}")));
            match action {
                VersionMove::Erase(_) => {
                    self.call("recs_erase_heap_row", &[input, from, last]);
                }
                VersionMove::Transfer(_) => {
                    let output = self.addr(self.g(&format!("recs_versions_{target}_{key}")));
                    self.call(
                        "recs_transfer_heap_row",
                        &[output, to, input, from, last, site],
                    );
                }
            }
        }
        let transfer = |g: &mut Self, fill: bool| {
            for entry in moves {
                let old = g.seed_column(source, entry.component, from);
                let out = g.seed_column(*target, entry.component, to);
                g.copy(out, old);
                if fill {
                    let tail = g.seed_column(source, entry.component, last);
                    g.copy(old, tail);
                }
            }
        };
        self.if_else(
            self.eq(from, last),
            |g| transfer(g, false),
            |g| {
                transfer(g, true);
                if !m.add && m.stored {
                    let hole = g.seed_column(source, m.component, from);
                    let tail = g.seed_column(source, m.component, last);
                    g.copy(hole, tail);
                }
                g.call("recs_repair_row", &[src, from, last]);
            },
        );
        self.store(self.arrow(slot, "row"), to);
        self.store(self.arrow(slot, "table"), self.u32(*target as u64));
        self.profile_add(super::profile::MIGRATIONS, self.u64(1));
        self.ret(Some(to));
    }

    fn apply_edge(&mut self, id: usize, m: &Mutation, edge: V, source: V) {
        let target = self.load(self.arrow(edge, "target"));
        let changes = self.ne(target, self.null(target.t));
        let key = m.component.index();
        let ty = Type::Record(m.component);
        let col = self.load(self.arrow(edge, "column"));
        let entity = self.cmd("entity");
        let site = self.cmd("site");
        let slot = self.get("slot");
        self.check_feedback_membership(changes, self.u32(key as u64), self.u64(0));
        if m.add && m.stored || m.discard_payload {
            self.payload_pointer(id);
        }
        if m.add && m.stored {
            self.record_structural_row_write(key, entity, self.u64(0), site);
        }
        let drop = if !m.add && m.owned {
            self.fn_addr(&format!("recs_drop_{key}"))
        } else {
            self.null(PVOID)
        };
        let fill = if !m.add && m.stored {
            self.fn_addr(&format!("recs_move_{key}"))
        } else {
            self.null(PVOID)
        };
        let write = |g: &mut Self, table: V, row: V, replace: bool| {
            if !m.add || !(m.stored || m.tracked && (!replace || m.has_payload)) {
                return;
            }
            let entry = g.entry_at(table, col);
            if m.stored {
                let ptr = g.column_pointer(m.component);
                let base = g.cast(g.load(g.arrow(entry, "base")), ptr);
                let out = g.index(base, row);
                if replace {
                    g.check_feedback_replacement(g.bool(true), key, g.u64(0), out);
                    g.drop_value(ty, out);
                }
                g.store(out, g.load(g.arrow(g.get("payload"), &format!("c{key}"))));
            }
            if m.tracked {
                let versions = g.load(g.arrow(entry, "versions"));
                g.call("recs_mark_change", &[versions, row, site]);
            }
        };
        self.if_else(
            changes,
            |g| {
                let row = g.call(
                    "recs_migrate",
                    &[edge, source, slot, entity, g.bool(m.add), drop, fill, site],
                );
                g.profile_add(super::profile::MIGRATIONS, g.u64(1));
                write(g, target, row, false);
            },
            |g| write(g, source, g.slot_field("row"), true),
        );
        if m.discard_payload {
            let payload = self.arrow(self.get("payload"), &format!("c{key}"));
            self.drop_value(ty, payload);
        }
    }
}
