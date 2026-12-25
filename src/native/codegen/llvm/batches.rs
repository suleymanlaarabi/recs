//! Move the rows of a run of equal component mutations column by column.
use super::dynamic_world::NO_ROW;
use super::{Gen, cg::*};
use crate::ir::Engine;
use crate::native::commands::{Command, Mutation, MutationEffect, MutationRoute};
use crate::syntax::ast::DeclId;

/// Shorter runs do not repay the setup.
const RUN: u64 = 8;

impl Gen<'_> {
    /// The routes on which every command of a run has the same effects,
    /// apart from the row that it moves.
    fn batch_routes(&self, id: usize, command: &Command) -> Vec<&MutationRoute> {
        let module = self.module;
        let Some(m) = &module.mutations.0[id] else {
            return Vec::new();
        };
        let key = m.component.index();
        let flags = u32::from(self.engine_command_mask(command));
        let ui = u32::from(Engine::UI_COLLECTION | Engine::UI_DIRTY);
        let observed = module.host.isolates_ui_fields()
            || flags & ui != 0
            || !m.add && m.owned
            || m.discard_payload
            || module.host.projection_membership_components.contains(&key)
            || module
                .dense_queries
                .values()
                .any(|q| q.required.contains(&m.component) || q.excluded.contains(&m.component))
            || m.add && m.stored && self.observes_row_writes(key)
            || module.engine.is_some_and(|engine| {
                engine.bindings.iter().any(|b| b.component == m.component)
                    || !m.add && engine.tweens.iter().any(|t| t.component == m.component)
                    || module.uses_spatial_audio()
                        && [
                            engine.transform,
                            engine.spatial_sound,
                            engine.audio_listener,
                        ]
                        .contains(&Some(m.component))
            });
        if observed {
            return Vec::new();
        }
        m.routes
            .iter()
            .filter(|route| matches!(route.effect, MutationEffect::Migrate { .. }))
            .collect()
    }

    pub(super) fn batches_moves(&self) -> bool {
        let commands = &self.module.commands.commands;
        (0..commands.len()).any(|id| !self.batch_routes(id, &commands[id]).is_empty())
    }

    pub(super) fn batch_helpers(&mut self) {
        let module = self.module;
        let ids: Vec<_> = (0..module.commands.commands.len())
            .filter(|&id| {
                !self
                    .batch_routes(id, &module.commands.commands[id])
                    .is_empty()
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let rows = self.ptr(U32);
        let bytes = self.ptr(U8);
        self.runtime(
            "recs_collect_moves",
            U32,
            &[
                bytes, SIZE, SIZE, U32, U32, bytes, SIZE, U32, U32, U32, U32, rows,
            ],
        );
        self.runtime("recs_rows_adjacent", BOOL, &[rows, U32]);
        self.runtime("recs_plan_removals", U32, &[rows, SIZE, U32, U32]);
        self.global("recs_batch_rows", rows, None);
        self.global("recs_batch_capacity", SIZE, None);
        let command = self.named("recs_command");
        let pcommand = self.ptr(command);
        for id in ids {
            let name = format!("recs_batch_mutation_{id}");
            self.func(&name, U32, &[pcommand, SIZE], attr::NOINLINE);
            self.define(&name, |g, [first, left]| {
                let m = module.mutations.0[id].as_ref().unwrap();
                let entity = g.follow(first, "entity");
                let slot = g.call("recs_live_slot", &[entity]);
                g.if_(g.eq(slot, g.null(slot.t)), |g| g.ret(Some(g.u32(0))));
                let table = g.slot_table(slot);
                let routes = g.batch_routes(id, &module.commands.commands[id]);
                let targets: Vec<_> = routes.iter().map(|route| route.source).collect();
                let s = g.switch(table);
                for source in targets {
                    g.case(&s, source as i128);
                    let route = m.routes.iter().find(|r| r.source == source).unwrap();
                    g.scope(|g| g.batch_route(id, m, route, first, left));
                }
                g.default(&s);
                g.ret(Some(g.u32(0)));
                g.end_switch(s);
                g.unreachable();
            });
        }
    }

    /// Apply the run that starts at `cursor`, or go on when there is none.
    pub(super) fn try_batch(&mut self, id: usize, command: &Command, cursor: L) {
        if self.batch_routes(id, command).is_empty() {
            return;
        }
        let at = self.load(cursor);
        let count = self.get("recs_command_count");
        let left = self.sub(count, at);
        let several = self.module.commands.commands.len() > 1;
        let long = self.ge(left, self.size(RUN));
        let run = self.and(long, |g| {
            if !several {
                return g.bool(true);
            }
            let commands = g.get("recs_commands");
            let end = g.add(at, g.size(RUN - 1));
            let kind = g.load(g.member(g.index(commands, end), "kind"));
            g.eq(kind, g.u32(id as u64))
        });
        self.if_(run, |g| {
            let commands = g.get("recs_commands");
            let first = g.addr(g.index(commands, at));
            let n = g.call(&format!("recs_batch_mutation_{id}"), &[first, left]);
            g.if_(g.ne(n, g.u32(0)), |g| {
                // The enclosing loop steps over the last command.
                let n = g.cast(n, SIZE);
                let next = g.add(at, n);
                let next = g.sub(next, g.size(1));
                g.store(cursor, next);
                g.cont();
            });
        });
    }

    fn column_base(&mut self, table: usize, component: DeclId) -> V {
        let first = self.u32(0);
        let place = self.seed_column(table, component, first);
        self.addr(place)
    }

    fn batch_route(&mut self, id: usize, m: &Mutation, route: &MutationRoute, first: V, left: V) {
        let MutationEffect::Migrate { target, moves, .. } = &route.effect else {
            unreachable!()
        };
        let (source, target) = (route.source, *target);
        let module = self.module;
        let command = self.named("recs_command");
        let several = module.commands.commands.len() > 1;
        let site = if module.commands.needs_application_site() {
            self.follow(first, "site")
        } else {
            self.cstr("component command")
        };
        let src = self.addr(self.g(&format!("recs_table_{source}")));
        let dst = self.addr(self.g(&format!("recs_table_{target}")));
        let count = self.follow(src, "count");
        let to = self.follow(dst, "count");
        let limit = self.cast(count, SIZE);
        let fewer = self.lt(left, limit);
        let limit = self.select(fewer, left, limit);
        let base = self.cast(to, SIZE);
        let needed = self.add(base, limit);
        // One at a time, the commands report the exact place of a failure.
        self.if_(self.gt(needed, self.size(NO_ROW)), |g| {
            g.ret(Some(g.u32(0)))
        });
        let needed = self.cast(needed, U32);
        let short = self.gt(needed, self.follow(dst, "capacity"));
        self.if_(short, |g| {
            g.call("recs_grow_archetype", &[dst, needed, site]);
        });
        let capacity = self.g("recs_batch_capacity");
        let short = self.gt(limit, self.load(capacity));
        self.if_(short, |g| {
            let rows = g.g("recs_batch_rows");
            let entries = g.mul(limit, g.size(4));
            g.grow(rows, g.null(PVOID), g.size(0), entries, site);
            g.store(capacity, limit);
        });
        let stride = self.load(capacity);
        let rows = self.get("recs_batch_rows");
        let slot = self.named("recs_slot");
        let bytes = self.ptr(U8);
        let kind_offset = if several {
            self.offset_of(command, "kind")
        } else {
            0
        };
        assert_eq!(self.offset_of(command, "entity"), 0);
        let slots = self.get("recs_slots");
        let args = [
            self.cast(first, bytes),
            self.size(self.size_of(command)),
            self.size(kind_offset),
            self.u32(id as u64),
            self.cast(limit, U32),
            self.cast(slots, bytes),
            self.size(self.size_of(slot)),
            self.get("recs_slot_count"),
            self.u32(source as u64),
            self.u32(target as u64),
            to,
            rows,
        ];
        let n = self.call("recs_collect_moves", &args);
        self.if_(self.eq(n, self.u32(0)), |g| g.ret(Some(g.u32(0))));
        let total = self.add(to, n);
        self.store(self.arrow(dst, "count"), total);
        let kept = self.sub(count, n);
        self.store(self.arrow(src, "count"), kept);

        let versions: Vec<_> = module.world.tables[source]
            .signature
            .iter()
            .copied()
            .filter(|key| module.host.versioned.contains(&key.index()))
            .collect();
        let row_at = |g: &mut Self, part: u64, i: V| {
            let start = g.mul(stride, g.size(part));
            let at = g.cast(i, SIZE);
            let at = g.add(start, at);
            g.load(g.index(rows, at))
        };
        // Emptying a table leaves no row to move back.
        let fills = if versions.is_empty() {
            self.ternary(
                self.ne(kept, self.u32(0)),
                |g| g.call("recs_plan_removals", &[rows, stride, n, count]),
                |g| g.u32(0),
            )
        } else {
            self.call("recs_plan_removals", &[rows, stride, n, count])
        };
        for key in versions {
            let index = key.index();
            let erased = !m.add && key == m.component;
            let input = self.addr(self.g(&format!("recs_versions_{source}_{index}")));
            self.range(U32, self.u32(0), n, |g, i| {
                let from = row_at(g, 1, i);
                let last = g.sub(count, i);
                let last = g.sub(last, g.u32(1));
                if erased {
                    g.call("recs_erase_change_row", &[input, from, last]);
                } else {
                    let output = g.addr(g.g(&format!("recs_versions_{target}_{index}")));
                    let row = g.add(to, i);
                    g.call(
                        "recs_transfer_change_row",
                        &[output, row, input, from, last, site],
                    );
                }
            });
        }

        let adjacent = self.call("recs_rows_adjacent", &[rows, n]);
        let start = self.load(self.index(rows, self.u32(0)));
        let fill = |g: &mut Self, base: V| {
            g.range(U32, g.u32(0), fills, |g, i| {
                let hole = row_at(g, 2, i);
                let tail = row_at(g, 3, i);
                g.copy(g.index(base, hole), g.index(base, tail));
            });
        };
        let mut columns = Vec::new();
        for entry in moves {
            let input = self.column_base(source, entry.component);
            let output = self.column_base(target, entry.component);
            columns.push((input, output));
        }
        let entities = self.follow(src, "entities");
        columns.push((entities, self.follow(dst, "entities")));
        for (input, output) in columns {
            let size = self.size_of(self.pointee(input.t));
            if size == 0 {
                continue;
            }
            self.if_else(
                adjacent,
                |g| {
                    let bytes = g.cast(n, SIZE);
                    let bytes = g.mul(bytes, g.size(size));
                    let out = g.addr(g.index(output, to));
                    let from = g.addr(g.index(input, start));
                    g.memcpy(out, from, bytes);
                },
                |g| {
                    g.range(U32, g.u32(0), n, |g, i| {
                        let from = row_at(g, 0, i);
                        let row = g.add(to, i);
                        g.copy(g.index(output, row), g.index(input, from));
                    });
                },
            );
            fill(self, input);
        }
        if !m.add && m.stored {
            let hole = self.column_base(source, m.component);
            fill(self, hole);
        }
        self.range(U32, self.u32(0), fills, |g, i| {
            let hole = row_at(g, 2, i);
            let entity = g.load(g.index(entities, hole));
            g.publish_row(source, hole, entity);
        });

        if m.add && (m.stored || m.tracked) {
            let key = m.component.index();
            self.range(U32, self.u32(0), n, |g, i| {
                let row = g.add(to, i);
                if m.stored {
                    let payload = g.payload_pointer(id, g.index(first, i));
                    let value = g.arrow(payload, &format!("c{key}"));
                    let out = g.seed_column(target, m.component, row);
                    g.copy(out, value);
                }
                if m.tracked {
                    let versions = g.addr(g.g(&format!("recs_versions_{target}_{key}")));
                    g.call("recs_mark_change", &[versions, row, site]);
                }
            });
        }
        let mut flags = self.engine_command_mask(&module.commands.commands[id]);
        if module.pose_tables.is_some() {
            let transform = module.engine.unwrap().transform.unwrap();
            if flags & Engine::LOCAL != 0 || module.world.tables[source].contains(transform) {
                flags |= 64;
            }
        }
        if flags != 0 {
            let dirty = self.g("eng_dirty");
            let flags = self.u32(flags.into());
            self.compound(Arith::Or, dirty, flags);
        }
        self.profile_add(super::profile::MIGRATIONS, self.cast(n, U64));
        self.ret(Some(n));
    }
}
