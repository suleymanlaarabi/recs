//! Validate and apply typed pair entries in the ordered command stream.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::Known;
use crate::ir::Type;
use crate::native::commands::{Action, Command, Payload, SpawnPair};
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    /// Whether `entity` names a live slot.
    fn live(&mut self, entity: V) -> V {
        let slot = self.call("recs_live_slot", &[entity]);
        self.ne(slot, self.null(slot.t))
    }

    fn ui_parent(&self, relation: usize) -> bool {
        self.module.engine_graphics
            && self.module.engine.is_some_and(|e| {
                e.id(Known::UiNode).is_some() && e.parent.map(DeclId::index) == Some(relation)
            })
    }

    pub(in super::super) fn apply_pair_command(&mut self, id: usize, command: &Command, cmd: L) {
        let Action::Pair {
            relation,
            add,
            check_source,
            check_target,
        } = command.action
        else {
            unreachable!()
        };
        let module = self.module;
        let relation = relation.index();
        let plan = &module.relations[&relation];
        let payload = self.payload_pointer(id, cmd);
        let entity = self.field(cmd, "entity");
        let site = self.field(cmd, "site");
        let target = self.load(self.arrow(payload, "t0"));
        let graph = self.graph(relation);
        if module.uses_spatial_audio()
            && module
                .engine
                .and_then(|engine| engine.parent)
                .map(DeclId::index)
                == Some(relation)
        {
            self.audio_touch(entity, false, false);
        }
        if add {
            if self.ui_parent(relation) {
                let found = self.call("recs_pair_find", &[graph, entity, target, self.bool(true)]);
                let none = self.eq(found, self.u32(0));
                self.if_(none, |g| {
                    g.call("ui_move", &[entity, g.u32(u32::MAX.into())]);
                });
            }
            let declared = self.location(plan.declaration);
            for (check, value, message) in [
                (
                    check_source,
                    entity,
                    "relation addition has a stale source handle",
                ),
                (
                    check_target,
                    target,
                    "relation addition has a stale target handle",
                ),
            ] {
                if check {
                    let live = self.live(value);
                    self.if_(self.not(live), |g| {
                        let code = g.cstr("N106");
                        let message = g.cstr(message);
                        g.call("recs_relation_error", &[code, site, message, declared]);
                        g.unreachable();
                    });
                }
            }

            let mut args = vec![entity, target];
            if plan.data {
                let value = if command
                    .fields
                    .iter()
                    .any(|field| matches!(field.key, Payload::Pair(..)))
                {
                    self.load(self.arrow(payload, "p0"))
                } else {
                    let ty = self.rty(Type::Record(DeclId::from_index(relation)));
                    self.zero(ty)
                };
                args.push(value);
            }
            args.push(site);
            if plan.acyclic {
                args.push(self.bool(true));
            }
            if plan.unique {
                self.call(&format!("recs_release_{relation}"), &[entity, target]);
            }
            self.call(&format!("recs_store_pair_{relation}"), &args);
            if plan.data {
                self.record_structural_row_write(relation, entity, target, site);
            }
            if module
                .host
                .projection_membership_relations
                .contains(&relation)
            {
                self.call("recs_mark_projection_membership", &[entity]);
            }
            if !plan.data {
                for field in command.fields.iter().filter(|field| field.owned) {
                    let place = self.arrow(payload, &field.key.name());
                    self.drop_value(field.key.ty(), place);
                }
            }
        } else {
            let exclusive = self.bool(plan.exclusive);
            let row = self.call("recs_pair_find", &[graph, entity, target, exclusive]);
            let found = self.ne(row, self.u32(0));

            self.if_(found, |g| {
                g.call(&format!("recs_remove_pair_{relation}"), &[row]);
            });
        }
    }

    fn spawn_pair(&mut self, pair: SpawnPair, payload: Option<V>) -> (usize, V) {
        match pair {
            SpawnPair::Prepared(relation, target, _) => (
                relation.index(),
                self.u64(self.module.world.location(target).handle()),
            ),
            SpawnPair::Override(relation, entry, _) => {
                let target = self.follow(payload.unwrap(), &format!("t{entry}"));
                (relation.index(), target)
            }
        }
    }

    /// Returns the payload when a pair reads it.
    pub(in super::super) fn prepare_spawn_pairs(
        &mut self,
        id: usize,
        pairs: &[SpawnPair],
        cmd: L,
    ) -> Option<V> {
        let payload = pairs
            .iter()
            .any(|pair| matches!(pair, SpawnPair::Override(..)))
            .then(|| self.payload_pointer(id, cmd));
        for &pair in pairs {
            if self.module.commands.has_despawn() || matches!(pair, SpawnPair::Override(..)) {
                let (_, target) = self.spawn_pair(pair, payload);
                let live = self.live(target);
                let site = self.field(cmd, "site");
                self.fail_at(
                    self.not(live),
                    "N106",
                    "spawn pair targets a stale entity handle",
                    site,
                );
            }
        }
        let mut exclusive = std::collections::BTreeMap::new();
        for &pair in pairs {
            let (id, target) = self.spawn_pair(pair, payload);
            if self.module.relations[&id].exclusive
                && let Some(previous) = exclusive.insert(id, target)
            {
                let differs = self.ne(target, previous);
                let site = self.field(cmd, "site");
                self.fail_at(
                    differs,
                    "N109",
                    "spawn has multiple targets for an exclusive relation",
                    site,
                );
            }
        }
        payload
    }

    pub(in super::super) fn apply_spawn_pairs(
        &mut self,
        pairs: &[SpawnPair],
        cmd: L,
        payload: Option<V>,
    ) {
        let module = self.module;
        for &pair in pairs {
            let (id, target) = self.spawn_pair(pair, payload);
            let plan = &module.relations[&id];
            let ty = Type::Record(DeclId::from_index(id));
            let entity = self.field(cmd, "entity");
            let site = self.field(cmd, "site");
            let mut args = vec![entity, target];
            if plan.data {
                let value = match pair {
                    SpawnPair::Prepared(_, _, Some(value)) => self.prepared(value, ty),
                    SpawnPair::Override(_, index, true) => {
                        self.follow(payload.unwrap(), &format!("p{index}"))
                    }
                    _ => {
                        let t = self.rty(ty);
                        self.zero(t)
                    }
                };
                args.push(value);
            }
            args.push(site);
            if self.ui_parent(id) {
                self.call("ui_move", &[entity, self.u32(u32::MAX.into())]);
            }
            if plan.unique {
                self.call(&format!("recs_release_{id}"), &[args[0], args[1]]);
            }
            match pair {
                SpawnPair::Prepared(..) => {
                    self.call(&format!("recs_insert_pair_{id}"), &args);
                }
                SpawnPair::Override(..) => {
                    if plan.add && plan.acyclic {
                        args.push(self.bool(false));
                    }
                    self.call(&format!("recs_store_pair_{id}"), &args);
                }
            }
            if let SpawnPair::Override(_, index, true) = pair
                && module.layouts.get(ty).owned
            {
                let place = self.arrow(payload.unwrap(), &format!("p{index}"));
                if !plan.data {
                    self.drop_value(ty, place);
                }
                self.clear(place);
            }
        }
    }
}
