//! Validate and apply typed pair entries in the ordered command stream.
use super::c::{C, c_type, location};
use crate::ir::Type;
use crate::native::commands::{Action, Command, Payload, SpawnPair};
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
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
        let relation = relation.index();
        let plan = &self.module.relations[&relation];
        self.payload_pointer(id);
        if add {
            if self.module.engine_graphics
                && self.module.engine.is_some_and(|e| {
                    e.ui_node.is_some() && e.parent.map(DeclId::index) == Some(relation)
                })
            {
                self.line(format_args!("if (!recs_pair_find(&r{relation}, cmd.entity, payload->t0, true)) ui_move(cmd.entity, UINT32_MAX);"));
            }
            let declared = location(self.source, &self.lines, plan.declaration);
            if check_source {
                self.line(format_args!("if (!recs_live_slot(cmd.entity)) recs_relation_error(\"N106\", cmd.site, \"relation addition has a stale source handle\", {declared});"));
            }
            if check_target {
                self.line(format_args!("if (!recs_live_slot(payload->t0)) recs_relation_error(\"N106\", cmd.site, \"relation addition has a stale target handle\", {declared});"));
            }
            if !self.module.host.feedback.is_empty() {
                self.line(format_args!("const uint32_t previous = recs_pair_find(&r{relation}, cmd.entity, payload->t0, {});", plan.exclusive));
                if plan.acyclic {
                    self.line(format_args!("if (!previous) recs_check_cycle_{relation}(cmd.entity, payload->t0, cmd.site);"));
                }
                self.check_feedback_membership("!previous", &relation.to_string(), "payload->t0");
                if plan.data {
                    self.check_feedback_replacement(
                        "previous",
                        relation,
                        "payload->t0",
                        &format!("r{relation}_values[previous - 1]"),
                    );
                }
                if plan.exclusive {
                    self.line(format_args!(
                        "const uint32_t existing = recs_pair_first(&r{relation}, 0, cmd.entity);"
                    ));
                    self.check_feedback_membership(
                        "existing && !previous",
                        &relation.to_string(),
                        &format!("r{relation}.rows[existing - 1].endpoint[1]"),
                    );
                }
                let removed = if plan.exclusive {
                    &format!("existing ? r{relation}.rows[existing - 1].endpoint[1] : 0")
                } else {
                    "0"
                };
                self.check_feedback_composition(
                    "!previous",
                    &format!(".source = cmd.entity, .table = recs_slots[(uint32_t)cmd.entity].table, .component = UINT32_MAX, .relation = {relation}, .removed = {removed}, .added = payload->t0"),
                );
            }
            let check = if !plan.acyclic {
                ""
            } else if self.module.host.feedback.is_empty() {
                ", true"
            } else {
                ", false"
            };
            let value = if !plan.data {
                String::new()
            } else if command
                .fields
                .iter()
                .any(|field| matches!(field.key, Payload::Pair(..)))
            {
                ", payload->p0".into()
            } else {
                let ty = c_type(Type::Record(DeclId::from_index(relation)));
                format!(", ({ty}){{0}}")
            };
            self.line(format_args!(
                "recs_store_pair_{relation}(cmd.entity, payload->t0{value}, cmd.site{check});"
            ));
            if plan.data {
                self.record_structural_row_write(relation, "cmd.entity", "payload->t0", "cmd.site");
            }
            if self
                .module
                .host
                .projection_membership_relations
                .contains(&relation)
            {
                self.line(format_args!("recs_mark_projection_membership(cmd.entity);"));
            }
            if !plan.data {
                for field in command.fields.iter().filter(|field| field.owned) {
                    self.drop_value(field.key.ty(), &format!("payload->{}", field.key.name()));
                }
            }
        } else {
            self.line(format_args!(
                "const uint32_t row = recs_pair_find(&r{relation}, cmd.entity, payload->t0, {});",
                plan.exclusive
            ));
            self.check_feedback_membership("row", &relation.to_string(), "payload->t0");
            self.check_feedback_composition(
                "row",
                &format!(".source = cmd.entity, .table = recs_slots[(uint32_t)cmd.entity].table, .component = UINT32_MAX, .relation = {relation}, .removed = payload->t0"),
            );
            self.line(format_args!("if (row) recs_remove_pair_{relation}(row);"));
        }
    }

    fn spawn_pair(&self, pair: SpawnPair) -> (usize, String) {
        match pair {
            SpawnPair::Prepared(relation, target, _) => (
                relation.index(),
                format!("UINT64_C({})", self.module.world.location(target).handle()),
            ),
            SpawnPair::Override(relation, entry, _) => {
                (relation.index(), format!("pair_payload->t{entry}"))
            }
        }
    }

    pub(super) fn prepare_spawn_pairs(&mut self, id: usize, pairs: &[SpawnPair]) {
        if pairs
            .iter()
            .any(|pair| matches!(pair, SpawnPair::Override(..)))
        {
            self.line(format_args!(
                "recs_payload_{id} *pair_payload = (void *)(recs_payloads + cmd.payload);"
            ));
        }
        for &pair in pairs {
            if self.module.commands.has_despawn() || matches!(pair, SpawnPair::Override(..)) {
                let (_, target) = self.spawn_pair(pair);
                self.line(format_args!("if (!recs_live_slot({target})) recs_fail(\"N106\", cmd.site, \"spawn pair targets a stale entity handle\");"));
            }
        }
        let mut exclusive = std::collections::BTreeMap::new();
        for &pair in pairs {
            let (id, target) = self.spawn_pair(pair);
            if self.module.relations[&id].exclusive
                && let Some(previous) = exclusive.insert(id, target.clone())
            {
                self.line(format_args!("if ({target} != {previous}) recs_fail(\"N109\", cmd.site, \"spawn has multiple targets for an exclusive relation\");"));
            }
        }
    }

    pub(super) fn check_spawn_query_feedback(&mut self, table: usize, pairs: &[SpawnPair]) {
        if self.feedback_scans.is_empty() {
            return;
        }
        let fields = if pairs.is_empty() {
            String::new()
        } else {
            let pairs = pairs
                .iter()
                .map(|&pair| {
                    let (relation, target) = self.spawn_pair(pair);
                    format!("{{{relation}, {target}}}")
                })
                .collect::<Vec<_>>();
            format!(
                ", .pairs = (const recs_membership_pair_entry[]){{{}}}, .pair_count = {}",
                pairs.join(", "),
                pairs.len()
            )
        };
        self.check_feedback_composition(
            "true",
            &format!(".source = cmd.entity, .table = {table}, .component = UINT32_MAX, .relation = UINT32_MAX, .spawn = true{fields}"),
        );
    }

    pub(super) fn apply_spawn_pairs(&mut self, pairs: &[SpawnPair]) {
        for &pair in pairs {
            let (id, target) = self.spawn_pair(pair);
            let plan = &self.module.relations[&id];
            let ty = Type::Record(DeclId::from_index(id));
            let value = if plan.data {
                let value = match pair {
                    SpawnPair::Prepared(_, _, Some(value)) => self.prepared(value, ty, false),
                    SpawnPair::Override(_, index, true) => format!("pair_payload->p{index}"),
                    _ => format!("({}){{0}}", c_type(ty)),
                };
                format!(", {value}")
            } else {
                String::new()
            };
            if self.module.engine_graphics
                && self
                    .module
                    .engine
                    .is_some_and(|e| e.ui_node.is_some() && e.parent.map(DeclId::index) == Some(id))
            {
                self.line(format_args!("ui_move(cmd.entity, UINT32_MAX);"));
            }
            match pair {
                SpawnPair::Prepared(..) => self.line(format_args!(
                    "recs_insert_pair_{id}(cmd.entity, {target}{value}, cmd.site);"
                )),
                SpawnPair::Override(..) => {
                    let check = if plan.add && plan.acyclic {
                        ", false"
                    } else {
                        ""
                    };
                    self.line(format_args!(
                        "recs_store_pair_{id}(cmd.entity, {target}{value}, cmd.site{check});"
                    ));
                }
            }
            if let SpawnPair::Override(_, index, true) = pair
                && self.module.layouts.get(ty).owned
            {
                if !plan.data {
                    self.drop_value(ty, &format!("pair_payload->p{index}"));
                }
                self.line(format_args!(
                    "pair_payload->p{index} = ({}){{0}};",
                    c_type(ty)
                ));
            }
        }
    }
}
