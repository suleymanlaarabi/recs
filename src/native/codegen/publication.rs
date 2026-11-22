//! Emit state, derivations and effect-bound publication stages.
use super::c::{C, c_type, t};
use crate::ir::Type;
use crate::native::{
    low::Temp,
    publication::{Derivation, Path, Signal, Stages, Write},
};
use crate::source::Span;
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn host_storage(&mut self) {
        let plan = &self.module.host;
        self.cadence_storage();
        self.state_storage();
        self.ready_storage();
        if !plan.dynamic_derives.is_empty() {
            self.out
                .push_str(include_str!("../runtime/derived_reads.c"));
            for id in &plan.dynamic_derives {
                self.line(format_args!("static recs_read_log recs_reads_{id};"));
            }
        }
        if !plan.feedback.is_empty() {
            self.line(format_args!("static uint32_t recs_reacting;"));
        }
        for derive in plan
            .derives
            .values()
            .filter(|derive| derive.reads || !derive.groups.is_empty())
        {
            let id = derive.id.index();
            let ty = c_type(derive.ty);
            self.use_type(derive.ty);
            self.line(format_args!("static {ty} recs_derived_{id};"));
            self.line(format_args!("static uint8_t recs_derive_status_{id} = 1;"));
            if derive.reads {
                self.line(format_args!("static {ty} recs_observe_{id}(void);"));
            }
            if !derive.readers.is_empty() {
                self.line(format_args!("static inline void recs_refresh_{id}(void);"));
            }
            if derive.parent.is_some() {
                self.line(format_args!("static bool recs_source_changed_{id} = true;"));
            }
            if derive.invalidated && !derive.groups.is_empty() {
                self.line(format_args!("static {ty} recs_published_{id};"));
            }
        }
        for group in plan.changed.values() {
            self.line(format_args!("static bool recs_eligible_{group} = true;"));
        }
        for group in &plan.global_groups {
            self.line(format_args!("static bool recs_written_{group};"));
        }
    }

    pub(super) fn host_helpers(&mut self) {
        let plan = &self.module.host;
        for derive in plan
            .derives
            .values()
            .filter(|derive| derive.reads || !derive.groups.is_empty())
        {
            self.derivation_helpers(derive);
        }
        self.cadence_helpers();
        self.ready_helpers();
        self.state_routes();
    }

    fn derivation_helpers(&mut self, derive: &Derivation) {
        let id = derive.id.index();
        let ty = derive.ty;
        let subscribed = derive.invalidated && !derive.groups.is_empty();
        let cache = format!("recs_derived_{id}");
        let published = format!("recs_published_{id}");
        self.line(format_args!(
            "static inline void recs_refresh_{id}(void) {{"
        ));
        self.indent += 1;
        if self.module.host.cycle_checks.contains(&id) {
            self.fail_if(
                &format!("(recs_derive_status_{id} & 4)"),
                "R015",
                "cyclic derivation dependency",
                derive.span,
            );
        }
        self.line(format_args!("if (!(recs_derive_status_{id} & 1)) return;"));
        if self.module.host.cycle_checks.contains(&id) {
            self.line(format_args!("recs_derive_status_{id} |= 4;"));
        }
        if let Some(parent) = derive.parent {
            self.line(format_args!("recs_refresh_{parent}();"));
            self.line(format_args!(
                "if (!recs_source_changed_{id}) {{ recs_derive_status_{id} &= 2; return; }}"
            ));
            self.line(format_args!("recs_source_changed_{id} = false;"));
        }
        let track = self.module.host.dynamic_derives.contains(&id);
        if track {
            self.line(format_args!(
                "recs_read_log *previous_reads = recs_active_reads;"
            ));
            self.line(format_args!("recs_begin_reads(&recs_reads_{id});"));
            self.line(format_args!("recs_active_reads = &recs_reads_{id};"));
        }
        self.line(format_args!("{} next = f{id}();", c_type(ty)));
        if track {
            self.line(format_args!("recs_active_reads = previous_reads;"));
            self.line(format_args!("recs_finish_reads(&recs_reads_{id});"));
        }
        if derive
            .readers
            .iter()
            .any(|reader| reader.fields.iter().any(Vec::is_empty))
        {
            let equal = self.derived_equal(ty, "next", &cache);
            self.line(format_args!("if ({equal}) {{"));
            self.indent += 1;
            self.drop_value(ty, "next");
            self.line(format_args!("recs_derive_status_{id} &= 2;"));
            self.line(format_args!("return;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        for reader in &derive.readers {
            let reader_id = reader.id;
            if reader.fields.iter().any(Vec::is_empty) {
                self.line(format_args!("recs_source_changed_{reader_id} = true;"));
            } else {
                let comparisons = reader
                    .fields
                    .iter()
                    .map(|path| {
                        let field_ty = self.module.field_types[path.last().unwrap().index()];
                        let field = field_suffix(path);
                        let equal = self.derived_equal(
                            field_ty,
                            &format!("next{field}"),
                            &format!("{cache}{field}"),
                        );
                        format!("!({equal})")
                    })
                    .collect::<Vec<_>>()
                    .join(" || ");
                self.line(format_args!(
                    "if ({comparisons}) recs_source_changed_{reader_id} = true;"
                ));
            }
        }
        self.drop_value(ty, &cache);
        self.line(format_args!("{cache} = next;"));
        let fresh = if subscribed { 2 } else { 0 };
        self.line(format_args!("recs_derive_status_{id} = {fresh};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        if derive.reads {
            self.line(format_args!(
                "static {} recs_observe_{id}(void) {{",
                c_type(ty)
            ));
            self.indent += 1;
            self.line(format_args!("recs_refresh_{id}();"));
            self.retain_value(ty, &cache);
            self.line(format_args!("return {cache};"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if !subscribed {
            return;
        }
        self.line(format_args!(
            "static inline void recs_compare_derived_{id}(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!("if (!recs_derive_status_{id}) return;"));
        self.line(format_args!("recs_refresh_{id}();"));
        self.line(format_args!("if (!(recs_derive_status_{id} & 2)) return;"));
        let equal = self.derived_equal(ty, &cache, &published);
        self.line(format_args!("if (!({equal})) {{"));
        self.indent += 1;
        for (group, fields) in &derive.groups {
            if fields.is_empty() {
                self.wake_reaction(*group);
            } else {
                let ty = self.module.field_types[fields.last().unwrap().index()];
                let fields = field_suffix(fields);
                let equal = self.derived_equal(
                    ty,
                    &format!("{cache}{fields}"),
                    &format!("{published}{fields}"),
                );
                self.line(format_args!("if (!({equal})) {{"));
                self.indent += 1;
                self.wake_reaction(*group);
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        self.drop_value(derive.ty, &published);
        self.retain_value(derive.ty, &cache);
        self.line(format_args!("{published} = {cache};"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("recs_derive_status_{id} = 0;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn initialize_derivation(&mut self) {
        for (&id, derive) in self
            .module
            .host
            .derives
            .iter()
            .filter(|(_, derive)| !derive.groups.is_empty())
        {
            self.line(format_args!("recs_refresh_{id}();"));
            if derive.invalidated {
                self.retain_value(derive.ty, &format!("recs_derived_{id}"));
                self.line(format_args!("recs_published_{id} = recs_derived_{id};"));
                self.line(format_args!("recs_derive_status_{id} = 0;"));
            }
        }
    }

    pub(super) fn drop_derivation(&mut self) {
        for (&id, derive) in &self.module.host.derives {
            if self.module.host.dynamic_derives.contains(&id) {
                self.line(format_args!("free(recs_reads_{id}.sources);"));
                self.line(format_args!("free(recs_reads_{id}.buckets);"));
            }
            if derive.reads || !derive.groups.is_empty() {
                self.drop_value(derive.ty, &format!("recs_derived_{id}"));
            }
            if derive.invalidated && !derive.groups.is_empty() {
                self.drop_value(derive.ty, &format!("recs_published_{id}"));
            }
        }
    }

    pub(super) fn store_value(&mut self, place: usize, address: &str, input: Temp, span: Span) {
        let host = &self.module.host;
        let writes = host.writes.get(&place).map_or(&[][..], Vec::as_slice);
        let routes: Vec<_> = writes
            .iter()
            .map(|write| (self.write_test(write, address), self.feedback_owners(write)))
            .collect();
        let checks_feedback = routes.iter().any(|(_, owners)| !owners.is_empty());
        if checks_feedback {
            self.line(format_args!("{{"));
            self.indent += 1;
            for (route, (test, owners)) in routes.iter().enumerate() {
                if owners.is_empty() {
                    continue;
                }
                let matches = owners
                    .iter()
                    .map(|owner| format!("recs_reacting == UINT32_C({})", owner + 1))
                    .collect::<Vec<_>>()
                    .join(" || ");
                let reject = if let Some(test) = test {
                    self.line(format_args!(
                        "const bool recs_store_matches_{route} = {test};"
                    ));
                    format!("recs_store_matches_{route} && ({matches})")
                } else {
                    matches
                };
                self.fail_if(
                    &reject,
                    "R013",
                    "reaction wrote one of its own sources",
                    span,
                );
            }
        }
        self.drop_value(self.module.ty(input), address);
        self.line(format_args!("{address} = {};", t(input)));
        for (route, (write, (test, owners))) in writes.iter().zip(routes).enumerate() {
            let conditional = test.is_some();
            if let Some(test) = test {
                let test = if owners.is_empty() {
                    test
                } else {
                    format!("recs_store_matches_{route}")
                };
                self.line(format_args!("if ({test}) {{"));
                self.indent += 1;
            }
            match write.signal {
                Signal::Version(resource) => self.touch_change(place, resource, address, span),
                Signal::Projection(field) => self.line(format_args!(
                    "recs_projection_version_{field} = recs_next_projection_epoch();"
                )),
                Signal::RowSource {
                    group,
                    source,
                    resource,
                } => {
                    self.record_row_write(group, source, resource, address, span);
                }
                Signal::SparseRow { work, resource } => {
                    self.line(format_args!("recs_mark_sparse_row_{work}(recs_row_write_owner_{resource}(&{address}).entity);"));
                }
                Signal::Derivation(id) | Signal::DynamicDerivation(id) => {
                    self.invalidate_derivation(id)
                }
                Signal::Reaction(group) => self.line(format_args!("recs_written_{group} = true;")),
            }
            if conditional {
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        if checks_feedback {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn write_test(&self, write: &Write, address: &str) -> Option<String> {
        let addresses = write
            .compare
            .iter()
            .map(|path| {
                let target = self.global_path(path);
                format!("(const void *)&{address} == (const void *)&{target}")
            })
            .collect::<Vec<_>>()
            .join(" || ");
        let targets = (!addresses.is_empty()).then_some(addresses);
        if let Signal::DynamicDerivation(id) = write.signal {
            let reads =
                format!("recs_reads_overlap(&recs_reads_{id}, &{address}, sizeof({address}))");
            return Some(match targets {
                Some(targets) => format!("({targets}) && {reads}"),
                None => reads,
            });
        }
        targets
    }

    fn feedback_owners(&self, write: &Write) -> Vec<usize> {
        let host = &self.module.host;
        if host.feedback.is_empty() {
            return Vec::new();
        }
        let mut owners = Vec::new();
        let mut add_owner = |group| {
            let owner = host.group_owners[group];
            if host.feedback.contains(&owner) && !owners.contains(&owner) {
                owners.push(owner);
            }
        };
        match write.signal {
            Signal::Derivation(id) | Signal::DynamicDerivation(id)
                if !write.data || matches!(write.signal, Signal::DynamicDerivation(_)) =>
            {
                for &(group, _) in &host.derives[&id].groups {
                    add_owner(group);
                }
            }
            Signal::Reaction(group) if !write.data => add_owner(group),
            _ => {}
        }
        owners
    }

    fn global_path(&self, path: &Path) -> String {
        let mut name = format!("g{}", path.global.index());
        use std::fmt::Write;
        for field in &path.fields {
            write!(name, ".m{}", field.index()).unwrap();
        }
        name
    }

    pub(super) fn derived_equal(&mut self, ty: Type, left: &str, right: &str) -> String {
        let mut pending = vec![(ty, left.to_owned(), right.to_owned())];
        let mut tests = Vec::new();
        while let Some((ty, left, right)) = pending.pop() {
            let test = match ty {
                Type::Record(owner) => {
                    for field in self.module.records[owner.index()].clone().rev() {
                        pending.push((
                            self.module.field_types[field as usize],
                            format!("{left}.m{field}"),
                            format!("{right}.m{field}"),
                        ));
                    }
                    continue;
                }
                Type::Float { .. } => format!("memcmp(&{left}, &{right}, sizeof {left}) == 0"),
                Type::String => {
                    self.use_equal(ty);
                    format!("recs_equal_string({left}, {right})")
                }
                _ => format!("{left} == {right}"),
            };
            tests.push(test);
        }
        if tests.is_empty() {
            "true".into()
        } else {
            tests.join(" && ")
        }
    }

    pub(super) fn load_derived(&mut self, out: Temp, id: DeclId) {
        self.line(format_args!("{} = recs_observe_{}();", t(out), id.index()));
    }

    pub(super) fn invalidate_derivation(&mut self, id: usize) {
        let derive = &self.module.host.derives[&id];
        if !self.module.host.row_reactions.is_empty() {
            self.line(format_args!("recs_rows_dirty = true;"));
        }
        if !derive.groups.is_empty() && (derive.parent.is_some() || !derive.readers.is_empty()) {
            self.line(format_args!("recs_derive_status_{id} |= 1;"));
        } else {
            self.line(format_args!("recs_derive_status_{id} = 1;"));
        }
    }

    pub(super) fn notify(&mut self, stages: &Stages) {
        for id in &stages.derives {
            let derive = &self.module.host.derives[id];
            if derive.invalidated && !derive.groups.is_empty() {
                self.line(format_args!("recs_compare_derived_{id}();"));
            }
        }
        for id in &self.module.host.projection_derives {
            if stages.derives.binary_search(id).is_err() {
                let derive = &self.module.host.derives[id];
                if !derive.groups.is_empty() {
                    self.line(format_args!("recs_compare_derived_{id}();"));
                }
            }
        }
        for &group in &stages.groups {
            self.line(format_args!("if (recs_written_{group}) {{"));
            self.indent += 1;
            self.wake_reaction(group);
            self.line(format_args!("recs_written_{group} = false;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn invocation(&mut self, id: DeclId) {
        let plan = &self.module.host;
        let index = id.index();
        if let Some(&(event, _, _)) = plan.handlers.get(&index) {
            self.invoke_handler(id, event);
            return;
        }
        let reaction = plan.reactions.get(&index);
        let function = self.module.functions[index].as_ref().unwrap();
        let guarded = function.expression.is_some()
            && !plan.activation_handles_condition(index)
            && plan.row_guards.get(&function.scans.start) != Some(&index);
        let state_only = reaction.is_none() && plan.work_activation.contains_key(&index);
        if state_only {
            self.line(format_args!("if (recs_active_{index}) {{"));
            self.indent += 1;
        }
        if reaction.is_some() {
            let pending = self.pending_reaction(index);
            let active = if plan.work_activation.contains_key(&index) {
                format!("recs_active_{index} && ")
            } else {
                String::new()
            };
            self.line(format_args!("if ({active}({pending})) {{"));
            self.indent += 1;
            if plan.feedback.contains(&index) {
                self.line(format_args!("recs_reacting = UINT32_C({});", index + 1));
            }
        }
        self.begin_changes(id);
        if guarded {
            self.line(format_args!("if (recs_guard_{index}()) {{"));
            self.indent += 1;
        }
        if plan.row_reactions.contains_key(&index) {
            self.line(format_args!("f{index}(false);"));
            if plan.sparse_row_reactions.contains_key(&index) {
                self.line(format_args!("recs_finish_sparse_rows_{index}();"));
            }
        } else {
            self.line(format_args!("f{index}();"));
        }
        self.ack_changes(id);
        if let Some(groups) = reaction {
            if plan.row_reactions.contains_key(&index) {
                self.update_row_reaction_ready(index);
            } else {
                self.set_ready(index, false);
            }
            for group in groups {
                self.line(format_args!("recs_eligible_{group} = false;"));
            }
        }
        let publish_after_guard = guarded && plan.guard_publishes[index];
        if !publish_after_guard {
            self.publish(id);
        }
        if guarded {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if state_only {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if guarded {
            self.ack_changes(id);
        }
        if publish_after_guard {
            self.publish(id);
        }
        if reaction.is_some() {
            if plan.feedback.contains(&index) {
                self.line(format_args!("recs_reacting = 0;"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn publish(&mut self, id: DeclId) {
        let plan = &self.module.host;
        let stages = plan.for_work(&self.module.schedule, id);
        self.publish_stages(stages, true);
    }

    pub(super) fn publish_stages(&mut self, stages: &Stages, events: bool) {
        let plan = &self.module.host;
        self.publish_stage_commands(stages);
        if plan.machines.is_empty() || !stages.transitions {
            self.publish_stage_observers(stages, events);
            return;
        }
        self.line(format_args!("if (recs_state_count) {{"));
        self.indent += 1;
        self.state_waves(true);
        let mut changed = plan.transition.clone();
        changed.merge_observers(stages.clone());
        let distinct = changed.derives != stages.derives
            || changed.groups != stages.groups
            || (events && changed.events != stages.events)
            || changed.changes != stages.changes;
        if distinct {
            self.publish_stage_observers(&changed, events);
            self.indent -= 1;
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.publish_stage_observers(stages, events);
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        if !distinct {
            self.publish_stage_observers(stages, events);
        }
    }

    pub(super) fn publish_observers(&mut self, stages: &Stages) {
        self.publish_stage_observers(stages, true);
    }

    fn publish_stage_observers(&mut self, stages: &Stages, events: bool) {
        if stages.changes {
            self.line(format_args!("recs_publish_changes();"));
        }
        self.publish_projection_changes();
        self.notify(stages);
        self.publish_row_observations();
        if events {
            self.publish_events(&stages.events);
        }
    }
}

fn field_suffix(fields: &[crate::ir::FieldId]) -> String {
    use std::fmt::Write;
    let mut suffix = String::new();
    for field in fields {
        write!(suffix, ".m{}", field.index()).unwrap();
    }
    suffix
}
