//! Prebind known composition edges and resolve previously unseen ones once.
use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::commands::{Mutation, MutationEffect, MutationRoute};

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
                    let data = g.migration_edge(id, route);
                    g.case(&switch, route.source as i128);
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
                    if !g.module.host.feedback.is_empty() {
                        let index = g.call("recs_key_index", &[source, g.u32(key as u64)]);
                        let absent = g.eq(index, g.u32(u32::MAX as u64));
                        g.check_feedback_membership(
                            g.eq(absent, g.bool(m.add)),
                            g.u32(key as u64),
                            g.u64(0),
                        );
                    }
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
                let edge = g.load(selected);
                g.apply_edge(id, m, edge, source);
            });
        }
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
