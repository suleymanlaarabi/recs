//! Emit state, derivations and effect-bound publication stages.
use super::c::{C, c_type, location, t};
use crate::ir::Type;
use crate::native::{
    low::Temp,
    publication::{Derivation, Path, Signal, Stages},
};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

impl C<'_, '_> {
    pub(super) fn host_storage(&mut self) {
        let plan = &self.module.host;
        if plan.requests {
            self.line(format_args!("static uint32_t recs_state;"));
        }
        if plan.feedback {
            self.line(format_args!("static bool recs_reacting;"));
        }
        if plan.requests {
            self.line(format_args!("static bool recs_transition_pending;"));
        }
        if plan.requests && plan.conflicts {
            self.line(format_args!("static uint32_t recs_destination;"));
            self.line(format_args!("static const char *recs_transition_conflict;"));
        }
        if let Some(cadence) = &plan.cadence {
            self.line(format_args!("static uint64_t recs_deadline;"));
            if cadence.elapsed {
                self.line(format_args!("static uint64_t recs_elapsed;"));
            }
        }
        if let Some(derive) = &plan.derive {
            let ty = c_type(derive.ty);
            self.use_type(derive.ty);
            if derive.reads {
                self.line(format_args!("static {ty} recs_derived;"));
                self.line(format_args!("static {ty} recs_observe(void);"));
            }
            if derive.invalidated {
                self.line(format_args!("static uint8_t recs_derive_status;"));
                if !derive.groups.is_empty() {
                    self.line(format_args!("static {ty} recs_published;"));
                }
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
        if let Some(derive) = &plan.derive {
            self.derivation_helpers(derive);
        }
        if let Some(cadence) = &plan.cadence {
            let period = cadence.period;
            self.line(format_args!(
                "static inline uint64_t recs_next_deadline(uint64_t origin) {{"
            ));
            self.indent += 1;
            self.line(format_args!("uint64_t next;"));
            self.fail_if(
                &format!("__builtin_add_overflow(origin, UINT64_C({period}), &next)"),
                "R011",
                "simulation deadline overflow",
                cadence.span,
            );
            self.line(format_args!("return next;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if plan.requests {
            self.line(format_args!(
                "static inline void recs_commit(uint32_t destination, uint64_t simulation) {{"
            ));
            self.indent += 1;
            if plan.conflicts {
                self.line(format_args!("if (recs_transition_conflict) recs_fail(\"R012\", recs_transition_conflict, \"conflicting state transition requests\");"));
            }
            self.line(format_args!("recs_transition_pending = false;"));
            self.hooks(false);
            self.line(format_args!("recs_state = destination;"));
            self.hooks(true);
            if let Some(cadence) = &plan.cadence
                && cadence.guarded
                && cadence.state_dependent
            {
                let condition = self.cadence_guard(cadence.work);
                self.line(format_args!("if ({condition}) {{"));
                self.indent += 1;
                self.line(format_args!(
                    "if (!recs_deadline) recs_deadline = recs_next_deadline(simulation);"
                ));
                self.indent -= 1;
                self.line(format_args!("}} else {{"));
                self.indent += 1;
                self.line(format_args!("recs_deadline = 0;"));
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    pub(super) fn cadence_guard(&mut self, work: DeclId) -> String {
        let call = format!("recs_guard_{}()", work.index());
        if !self.module.host.guard_commands[work.index()] {
            return call;
        }
        self.line(format_args!("const bool cadence_active = {call};"));
        self.publish_commands(work);
        "cadence_active".into()
    }

    fn derivation_helpers(&mut self, derive: &Derivation) {
        let id = derive.id.index();
        let ty = derive.ty;
        let subscribed = derive.invalidated && !derive.groups.is_empty();
        if derive.reads && derive.invalidated {
            self.line(format_args!("static inline void recs_refresh(void) {{"));
            self.indent += 1;
            self.line(format_args!("if (recs_derive_status == 1) {{"));
            self.indent += 1;
            self.line(format_args!("{} next = f{id}();", c_type(ty)));
            self.drop_value(ty, "recs_derived");
            self.line(format_args!("recs_derived = next;"));
            // Zero is published, one requires a refresh, two was read since the last publication.
            let fresh = if subscribed { 2 } else { 0 };
            self.line(format_args!("recs_derive_status = {fresh};"));
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if derive.reads {
            self.line(format_args!("static {} recs_observe(void) {{", c_type(ty)));
            self.indent += 1;
            if derive.invalidated {
                self.line(format_args!("recs_refresh();"));
            }
            self.retain_value(ty, "recs_derived");
            self.line(format_args!("return recs_derived;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if !subscribed {
            return;
        }
        self.line(format_args!(
            "static inline void recs_compare_derived(void) {{"
        ));
        self.indent += 1;
        self.line(format_args!("if (!recs_derive_status) return;"));
        let next = if derive.reads {
            self.line(format_args!("recs_refresh();"));
            "recs_derived"
        } else {
            self.line(format_args!("{} next = f{id}();", c_type(ty)));
            "next"
        };
        let equal = self.derived_equal(ty, next);
        self.line(format_args!("if (!({equal})) {{"));
        self.indent += 1;
        for group in &derive.groups {
            self.line(format_args!("recs_eligible_{group} = true;"));
        }
        self.drop_value(ty, "recs_published");
        if derive.reads {
            self.retain_value(ty, next);
        }
        self.line(format_args!("recs_published = {next};"));
        self.indent -= 1;
        if !derive.reads && self.module.layouts.get(ty).owned {
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.drop_value(ty, next);
            self.indent -= 1;
        }
        self.line(format_args!("}}"));
        self.line(format_args!("recs_derive_status = 0;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn initialize_derivation(&mut self) {
        let Some(derive) = &self.module.host.derive else {
            return;
        };
        let id = derive.id.index();
        match (
            derive.reads,
            derive.invalidated && !derive.groups.is_empty(),
        ) {
            (true, subscribed) => {
                self.line(format_args!("recs_derived = f{id}();"));
                if subscribed {
                    self.retain_value(derive.ty, "recs_derived");
                    self.line(format_args!("recs_published = recs_derived;"));
                }
            }
            (false, true) => self.line(format_args!("recs_published = f{id}();")),
            (false, false) if self.module.layouts.get(derive.ty).owned => {
                self.drop_value(derive.ty, &format!("f{id}()"));
            }
            (false, false) => self.line(format_args!("(void)f{id}();")),
        }
    }

    pub(super) fn drop_derivation(&mut self) {
        if let Some(derive) = &self.module.host.derive {
            if derive.reads {
                self.drop_value(derive.ty, "recs_derived");
            }
            if derive.invalidated && !derive.groups.is_empty() {
                self.drop_value(derive.ty, "recs_published");
            }
        }
    }

    fn hooks(&mut self, entering: bool) {
        let mut variants = BTreeMap::<_, Vec<_>>::new();
        for route in self
            .module
            .schedule
            .facts
            .hook_routes
            .iter()
            .filter(|route| route.entering == entering)
        {
            variants.entry(route.variant).or_default().push(route.hook);
        }
        if variants.is_empty() {
            return;
        }
        self.line(format_args!("switch (recs_state) {{"));
        self.indent += 1;
        for (variant, hooks) in variants {
            self.line(format_args!("case UINT32_C({variant}):"));
            self.indent += 1;
            for hook in hooks {
                self.line(format_args!("f{}();", hook.index()));
                self.publish_commands(hook);
            }
            self.line(format_args!("break;"));
            self.indent -= 1;
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn request_transition(&mut self, variant: u32, span: Span) {
        self.line(format_args!("if (recs_state != UINT32_C({variant})) {{"));
        self.indent += 1;
        if self.module.host.conflicts {
            let at = location(self.source, &self.lines, span);
            self.line(format_args!(
                "if (recs_transition_pending && recs_destination != UINT32_C({variant})) {{"
            ));
            self.indent += 1;
            self.line(format_args!(
                "if (!recs_transition_conflict) recs_transition_conflict = {at};"
            ));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if self.module.host.conflicts {
            self.line(format_args!("recs_destination = UINT32_C({variant});"));
        }
        self.line(format_args!("recs_transition_pending = true;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn store_notifications(&mut self, place: usize, address: &str, span: Span) {
        let Some(writes) = self.module.host.writes.get(&place) else {
            return;
        };
        for write in writes {
            let conditional = !write.compare.is_empty();
            if conditional {
                let tests = write
                    .compare
                    .iter()
                    .map(|path| {
                        let target = self.global_path(path);
                        format!("(const void *)&{address} == (const void *)&{target}")
                    })
                    .collect::<Vec<_>>()
                    .join(" || ");
                self.line(format_args!("if ({tests}) {{"));
                self.indent += 1;
            }
            let subscribed = match write.signal {
                Signal::Derivation => !self.module.host.derive.as_ref().unwrap().groups.is_empty(),
                Signal::Reaction(_) => true,
            };
            if self.module.host.feedback && subscribed {
                self.fail_if(
                    "recs_reacting",
                    "R013",
                    "reaction wrote one of its own sources",
                    span,
                );
            }
            match write.signal {
                Signal::Derivation => self.line(format_args!("recs_derive_status = 1;")),
                Signal::Reaction(group) => self.line(format_args!("recs_written_{group} = true;")),
            }
            if conditional {
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
    }

    fn global_path(&self, path: &Path) -> String {
        let mut name = format!("g{}", path.global.index());
        use std::fmt::Write;
        for field in &path.fields {
            write!(name, ".m{}", field.index()).unwrap();
        }
        name
    }

    fn derived_equal(&mut self, ty: Type, next: &str) -> String {
        match ty {
            Type::Float { .. } => format!("memcmp(&{next}, &recs_published, sizeof {next}) == 0"),
            Type::String => {
                self.use_equal(ty);
                format!("recs_equal_string({next}, recs_published)")
            }
            _ => format!("{next} == recs_published"),
        }
    }

    pub(super) fn load_derived(&mut self, out: Temp) {
        self.line(format_args!("{} = recs_observe();", t(out)));
    }

    pub(super) fn notify(&mut self, stages: &Stages) {
        if stages.derive
            && self
                .module
                .host
                .derive
                .as_ref()
                .is_some_and(|derive| derive.invalidated && !derive.groups.is_empty())
        {
            self.line(format_args!("recs_compare_derived();"));
        }
        for group in &stages.groups {
            self.line(format_args!(
                "recs_eligible_{group} |= recs_written_{group};"
            ));
            self.line(format_args!("recs_written_{group} = false;"));
        }
    }

    pub(super) fn invocation(&mut self, id: DeclId, guard: bool, clock: &str) {
        let plan = &self.module.host;
        let index = id.index();
        let reaction = plan.reaction == Some(id);
        let guarded = guard
            && self.module.functions[index]
                .as_ref()
                .unwrap()
                .expression
                .is_some();
        if reaction {
            let pending = plan
                .changed
                .values()
                .map(|group| format!("recs_eligible_{group}"))
                .collect::<Vec<_>>()
                .join(" || ");
            self.line(format_args!("if ({pending}) {{"));
            self.indent += 1;
            if plan.feedback {
                self.line(format_args!("recs_reacting = true;"));
            }
        }
        if guarded {
            self.line(format_args!("if (recs_guard_{index}()) {{"));
            self.indent += 1;
        }
        self.line(format_args!("f{index}();"));
        if reaction {
            for group in plan.changed.values() {
                self.line(format_args!("recs_eligible_{group} = false;"));
            }
        }
        let publish_after_guard = guarded && plan.guard_publishes[index];
        if !publish_after_guard {
            self.publish(id, clock);
        }
        if guarded {
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if publish_after_guard {
            self.publish(id, clock);
        }
        if reaction {
            if plan.feedback {
                self.line(format_args!("recs_reacting = false;"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn publish(&mut self, id: DeclId, clock: &str) {
        let plan = &self.module.host;
        let stages = plan.for_work(&self.module.schedule, id);
        self.publish_commands(id);
        if !plan.requests || stages.destinations.is_empty() {
            self.notify(stages);
            return;
        }
        let destination = match stages.destinations.as_slice() {
            [only] => format!("UINT32_C({only})"),
            _ => "recs_destination".into(),
        };
        self.line(format_args!("if (recs_transition_pending) {{"));
        self.indent += 1;
        self.line(format_args!("recs_commit({destination}, {clock});"));
        let mut changed = plan.transition.clone();
        changed.merge_observers(stages.clone());
        let distinct = changed.derive != stages.derive || changed.groups != stages.groups;
        if distinct {
            self.notify(&changed);
            self.indent -= 1;
            self.line(format_args!("}} else {{"));
            self.indent += 1;
            self.notify(stages);
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        if !distinct {
            self.notify(stages);
        }
    }
}
