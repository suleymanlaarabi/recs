//! Validate and apply typed pair entries in the ordered command stream.
use super::Gen;
use super::cg::*;
use crate::ir::Type;
use crate::native::commands::{Action, Command, Payload, SpawnPair};
use crate::syntax::ast::DeclId;

impl Gen<'_> {
    /// `(recs_payload_{id} *)(recs_payloads + cmd.payload)`
    fn pair_command_payload(&mut self, id: usize) -> V {
        let payloads = self.get("recs_payloads");
        let cmd = self.var("cmd");
        let offset = self.load(self.member(cmd, "payload"));
        let at = self.index(payloads, offset);
        let at = self.addr(at);
        let ty = self.named(&format!("recs_payload_{id}"));
        let pointer = self.ptr(ty);
        self.cast(at, pointer)
    }

    fn command_entity(&mut self) -> V {
        let cmd = self.var("cmd");
        self.load(self.member(cmd, "entity"))
    }

    fn command_site(&mut self) -> V {
        let cmd = self.var("cmd");
        self.load(self.member(cmd, "site"))
    }

    /// Whether `entity` names a live slot.
    fn live(&mut self, entity: V) -> V {
        let slot = self.call("recs_live_slot", &[entity]);
        self.ne(slot, self.null(slot.t))
    }

    fn ui_parent(&self, relation: usize) -> bool {
        self.module.engine_graphics
            && self.module.engine.is_some_and(|e| {
                e.ui_node.is_some() && e.parent.map(DeclId::index) == Some(relation)
            })
    }

    /// `recs_slots[(uint32_t)entity].table`
    fn slot_table(&mut self, entity: V) -> V {
        let slots = self.get("recs_slots");
        let index = self.convert(entity, U32);
        let slot = self.index(slots, index);
        self.load(self.member(slot, "table"))
    }

    pub(super) fn apply_pair_command(&mut self, id: usize, command: &Command) {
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
        let payload = self.pair_command_payload(id);
        let entity = self.command_entity();
        let site = self.command_site();
        let target = self.load(self.arrow(payload, "t0"));
        let graph = self.graph(relation);
        let resource = self.u32(relation as u64);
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
            if !module.host.feedback.is_empty() {
                let exclusive = self.bool(plan.exclusive);
                let previous = self.call("recs_pair_find", &[graph, entity, target, exclusive]);
                let fresh = self.eq(previous, self.u32(0));
                if plan.acyclic {
                    self.if_(fresh, |g| {
                        g.call(
                            &format!("recs_check_cycle_{relation}"),
                            &[entity, target, site],
                        );
                    });
                }
                self.check_feedback_membership(fresh, resource, target);
                if plan.data {
                    let values = self.get(&format!("r{relation}_values"));
                    let at = self.sub(previous, self.u32(1));
                    let address = self.index(values, at);
                    let replaced = self.ne(previous, self.u32(0));
                    self.check_feedback_replacement(replaced, relation, target, address);
                }
                let removed = if plan.exclusive {
                    let existing = self.call("recs_pair_first", &[graph, self.u32(0), entity]);
                    let some = self.ne(existing, self.u32(0));
                    let old =
                        self.ternary(some, |g| g.pair_endpoint(graph, existing, 1), |g| g.u64(0));
                    let moved = self.band(some, fresh);
                    self.check_feedback_membership(moved, resource, old);
                    old
                } else {
                    self.u64(0)
                };
                if self.has_composition_feedback() {
                    let table = self.slot_table(entity);
                    let change = [
                        ("source", entity),
                        ("table", table),
                        ("component", self.u32(u32::MAX.into())),
                        ("relation", resource),
                        ("removed", removed),
                        ("added", target),
                    ];
                    self.check_feedback_composition(fresh, &change);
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
                args.push(self.bool(module.host.feedback.is_empty()));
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
            self.check_feedback_membership(found, resource, target);
            if self.has_composition_feedback() {
                let table = self.slot_table(entity);
                let change = [
                    ("source", entity),
                    ("table", table),
                    ("component", self.u32(u32::MAX.into())),
                    ("relation", resource),
                    ("removed", target),
                ];
                self.check_feedback_composition(found, &change);
            }
            self.if_(found, |g| {
                g.call(&format!("recs_remove_pair_{relation}"), &[row]);
            });
        }
    }

    fn spawn_pair(&mut self, pair: SpawnPair) -> (usize, V) {
        match pair {
            SpawnPair::Prepared(relation, target, _) => (
                relation.index(),
                self.u64(self.module.world.location(target).handle()),
            ),
            SpawnPair::Override(relation, entry, _) => {
                let payload = self.get("pair_payload");
                let target = self.load(self.arrow(payload, &format!("t{entry}")));
                (relation.index(), target)
            }
        }
    }

    pub(super) fn prepare_spawn_pairs(&mut self, id: usize, pairs: &[SpawnPair]) {
        if pairs
            .iter()
            .any(|pair| matches!(pair, SpawnPair::Override(..)))
        {
            let payload = self.pair_command_payload(id);
            self.let_("pair_payload", payload);
        }
        for &pair in pairs {
            if self.module.commands.has_despawn() || matches!(pair, SpawnPair::Override(..)) {
                let (_, target) = self.spawn_pair(pair);
                let live = self.live(target);
                let site = self.command_site();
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
            let (id, target) = self.spawn_pair(pair);
            if self.module.relations[&id].exclusive
                && let Some(previous) = exclusive.insert(id, target)
            {
                let differs = self.ne(target, previous);
                let site = self.command_site();
                self.fail_at(
                    differs,
                    "N109",
                    "spawn has multiple targets for an exclusive relation",
                    site,
                );
            }
        }
    }

    pub(super) fn check_spawn_query_feedback(&mut self, table: usize, pairs: &[SpawnPair]) {
        if self.feedback_scans.is_empty() {
            return;
        }
        let entity = self.command_entity();
        let mut change = vec![
            ("source", entity),
            ("table", self.u32(table as u64)),
            ("component", self.u32(u32::MAX.into())),
            ("relation", self.u32(u32::MAX.into())),
            ("spawn", self.bool(true)),
        ];
        if !pairs.is_empty() {
            let entry = self.named("recs_membership_pair_entry");
            let array = self.array(entry, pairs.len() as u64);
            let entries = self.temp(array);
            for (index, &pair) in pairs.iter().enumerate() {
                let (relation, target) = self.spawn_pair(pair);
                let slot = self.elem(entries, self.u32(index as u64));
                let relation = self.u32(relation as u64);
                let value = self.record(entry, &[("relation", relation), ("target", target)]);
                self.store(slot, value);
            }
            let first = self.decay(entries);
            change.push(("pairs", first));
            change.push(("pair_count", self.size(pairs.len() as u64)));
        }
        let always = self.bool(true);
        self.check_feedback_composition(always, &change);
    }

    pub(super) fn apply_spawn_pairs(&mut self, pairs: &[SpawnPair]) {
        let module = self.module;
        for &pair in pairs {
            let (id, target) = self.spawn_pair(pair);
            let plan = &module.relations[&id];
            let ty = Type::Record(DeclId::from_index(id));
            let entity = self.command_entity();
            let site = self.command_site();
            let mut args = vec![entity, target];
            if plan.data {
                let value = match pair {
                    SpawnPair::Prepared(_, _, Some(value)) => self.prepared(value, ty),
                    SpawnPair::Override(_, index, true) => {
                        let payload = self.get("pair_payload");
                        self.load(self.arrow(payload, &format!("p{index}")))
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
                let payload = self.get("pair_payload");
                let place = self.arrow(payload, &format!("p{index}"));
                if !plan.data {
                    self.drop_value(ty, place);
                }
                self.clear(place);
            }
        }
    }
}
