//! Compile state predicates, request sites and ordered hook routes.
use super::c::{C, location};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

impl C<'_, '_> {
    pub(super) fn state_storage(&mut self) {
        let machines = &self.module.host.machines;
        if machines.is_empty() {
            return;
        }
        if machines
            .iter()
            .any(|&machine| self.machine_hooks(machine).next().is_some())
        {
            if self.has_row_feedback() {
                self.line(format_args!("#define RECS_ROW_HOOK_FEEDBACK"));
            }
            if machines.len() == 1 {
                self.line(format_args!("#define RECS_SINGLE_STATE_HOOKS"));
                self.line(format_args!(
                    "static void recs_single_state_hooks(uint32_t, bool);"
                ));
            } else {
                self.line(format_args!("#define RECS_MERGE_STATE_HOOKS"));
            }
        }
        let activation_routes = machines
            .iter()
            .filter(|&&machine| self.has_machine_activation(machine))
            .count();
        if activation_routes != 0 {
            self.line(format_args!(
                "#define RECS_STATE_ACTIVATION_ROUTES {activation_routes}"
            ));
        }
        self.activation_queue();
        if !self.module.host.state_derives.is_empty()
            || !self.module.host.state_projections.is_empty()
        {
            self.line(format_args!("#define RECS_STATE_DERIVATION_ROUTES"));
        }
        if !self.module.host.cascading_hooks.is_empty() {
            self.line(format_args!("#define RECS_STATE_CASCADE_TRACE"));
        }
        self.out.push_str(include_str!("../runtime/state.c"));
        self.line(format_args!(
            "#define RECS_STATE_MACHINES {}",
            machines.len()
        ));
        for &machine in machines {
            let mut initializer = Vec::new();
            if machines.len() > 1 && self.machine_hooks(machine).next().is_some() {
                self.line(format_args!(
                    "static recs_hook_route recs_route_{machine}(uint32_t, bool);"
                ));
                initializer.push(format!(".route = recs_route_{machine}"));
            }
            if self.has_machine_activation(machine) {
                self.line(format_args!("static void recs_changed_{machine}(void);"));
                initializer.push(format!(".changed = recs_changed_{machine}"));
            }
            if self.module.host.state_derives.contains_key(&machine)
                || self.module.host.state_projections.contains_key(&machine)
            {
                self.line(format_args!("static void recs_committed_{machine}(void);"));
                initializer.push(format!(".committed = recs_committed_{machine}"));
            }
            if initializer.is_empty() {
                self.line(format_args!("static recs_machine recs_state_{machine};"));
            } else {
                let fields = initializer.join(", ");
                self.line(format_args!(
                    "static recs_machine recs_state_{machine} = {{ {fields} }};"
                ));
            }
        }
        self.line(format_args!(
            "static recs_state_request recs_state_pending[RECS_STATE_MACHINES];"
        ));
        if !self.module.host.feedback.is_empty() {
            self.line(format_args!("#define RECS_STATE_FEEDBACK"));
        }
        self.out.push_str(include_str!("../runtime/state_waves.c"));
    }

    fn machine_hooks(
        &self,
        machine: usize,
    ) -> impl Iterator<Item = crate::ir::HookRoute> + use<'_> {
        let routes = &self.module.schedule.facts.hook_routes;
        let first = routes.partition_point(|route| route.state.index() < machine);
        routes[first..]
            .iter()
            .take_while(move |route| route.state.index() == machine)
            .copied()
    }

    fn machine_timers(&self, machine: usize) -> impl Iterator<Item = usize> + use<'_> {
        self.module
            .host
            .state_timers
            .get(&machine)
            .into_iter()
            .flatten()
            .copied()
    }

    fn has_machine_activation(&self, machine: usize) -> bool {
        self.module.host.state_timers.contains_key(&machine)
            || self
                .module
                .host
                .state_work
                .get(&machine)
                .is_some_and(|works| {
                    works
                        .iter()
                        .any(|&work| !self.state_dispatch.contains(work))
                })
    }

    fn deferred_state_work(&self) -> impl Iterator<Item = usize> + use<'_> {
        let plan = &self.module.host;
        plan.work_activation
            .iter()
            .filter_map(|(&work, activation)| {
                (activation
                    .states
                    .intersection(&plan.machines)
                    .nth(1)
                    .is_some())
                .then_some(work)
            })
    }

    fn activation_queue(&mut self) {
        let plan = &self.module.host;
        let timers = plan.timers.iter().filter_map(|(&id, timer)| {
            timer
                .activation
                .states
                .intersection(&plan.machines)
                .next()
                .map(|_| (format!("timer_{id}"), format!("recs_update_timer_{id}")))
        });
        let work = self
            .deferred_state_work()
            .map(|id| (format!("work_{id}"), format!("recs_activate_{id}")));
        let updates: Vec<_> = timers.chain(work).collect();
        if updates.is_empty() {
            return;
        }
        self.line(format_args!("#define RECS_DEFER_ACTIVATIONS"));
        self.line(format_args!(
            "typedef struct {{ bool queued; void (*run)(void); }} recs_activation;"
        ));
        self.line(format_args!(
            "static recs_activation *recs_activations[{}];",
            updates.len()
        ));
        self.line(format_args!("static size_t recs_activation_count;"));
        for (name, run) in updates {
            self.line(format_args!("static void {run}(void);"));
            self.line(format_args!(
                "static recs_activation recs_activation_{name} = {{ .run = {run} }};"
            ));
        }
        self.out
            .push_str(include_str!("../runtime/state_activations.c"));
    }

    pub(super) fn state_routes(&mut self) {
        let deferred: std::collections::BTreeSet<_> = self.deferred_state_work().collect();
        for &machine in &self.module.host.machines {
            let timers: Vec<_> = self.machine_timers(machine).collect();
            if self.has_machine_activation(machine) {
                self.line(format_args!("static void recs_changed_{machine}(void) {{"));
                self.indent += 1;
                for id in timers {
                    self.line(format_args!(
                        "recs_mark_activation(&recs_activation_timer_{id});"
                    ));
                }
                if let Some(works) = self.module.host.state_work.get(&machine) {
                    for work in works {
                        if self.state_dispatch.contains(*work) {
                            continue;
                        }
                        if deferred.contains(work) {
                            self.line(format_args!(
                                "recs_mark_activation(&recs_activation_work_{work});"
                            ));
                        } else {
                            self.line(format_args!("recs_activate_{work}();"));
                        }
                    }
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            let derives = self.module.host.state_derives.get(&machine);
            let projections = self.module.host.state_projections.get(&machine);
            if derives.is_some() || projections.is_some() {
                self.line(format_args!(
                    "static void recs_committed_{machine}(void) {{"
                ));
                self.indent += 1;
                for id in derives.into_iter().flatten() {
                    self.invalidate_derivation(*id);
                }
                for field in projections.into_iter().flatten() {
                    self.line(format_args!(
                        "recs_projection_version_{field} = recs_next_projection_epoch();"
                    ));
                }
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            let mut routes = BTreeMap::<_, Vec<_>>::new();
            for route in self.machine_hooks(machine) {
                routes
                    .entry((route.entering, route.variant))
                    .or_default()
                    .push(route);
            }
            if routes.is_empty() {
                continue;
            }
            let single = self.module.host.machines.len() == 1;
            for ((entering, variant), hooks) in &routes {
                let entering = u8::from(*entering);
                for route in hooks {
                    let hook = route.hook.index();
                    if self.wrap_state_hook(route.hook) {
                        self.line(format_args!("static void recs_hook_{hook}(void) {{"));
                        self.indent += 1;
                        self.begin_changes(route.hook);
                        self.line(format_args!("f{hook}();"));
                        self.ack_changes(route.hook);
                        self.publish_commands(route.hook);
                        self.indent -= 1;
                        self.line(format_args!("}}"));
                    }
                }
                if single {
                    continue;
                }
                self.line(format_args!(
                    "static const recs_state_hook recs_hooks_{machine}_{entering}_{variant}[] = {{"
                ));
                self.indent += 1;
                for route in hooks {
                    let hook = route.hook.index();
                    let function = if self.wrap_state_hook(route.hook) {
                        format!("recs_hook_{hook}")
                    } else {
                        format!("f{hook}")
                    };
                    let trace = if self.module.host.cascading_hooks.is_empty() {
                        String::new()
                    } else {
                        let site = self
                            .module
                            .host
                            .cascading_hooks
                            .get(&hook)
                            .map_or("NULL".into(), |&span| {
                                location(self.source, &self.lines, span)
                            });
                        format!(", {site}")
                    };
                    self.line(format_args!(
                        "{{ UINT32_C({}), {function}{trace} }},",
                        route.rank
                    ));
                }
                self.indent -= 1;
                self.line(format_args!("}};"));
            }
            if single {
                self.single_state_hooks(routes);
                continue;
            }
            self.line(format_args!(
                "static recs_hook_route recs_route_{machine}(uint32_t variant, bool entering) {{"
            ));
            self.indent += 1;
            self.line(format_args!("switch ((uint64_t)variant * 2 + entering) {{"));
            self.indent += 1;
            for ((entering, variant), hooks) in routes {
                let entering = u8::from(entering);
                let key = u64::from(variant) * 2 + u64::from(entering);
                let array = format!("recs_hooks_{machine}_{entering}_{variant}");
                let length = hooks.len();
                self.line(format_args!("case UINT64_C({key}): return (recs_hook_route){{ {array}, {array} + {length} }};"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("return (recs_hook_route){{ 0 }};"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
    }

    fn wrap_state_hook(&self, hook: DeclId) -> bool {
        let host = &self.module.host;
        host.for_work(&self.module.schedule, hook).structure
            || host.change_queries.contains_key(&hook.index())
    }

    fn single_state_hooks(&mut self, routes: BTreeMap<(bool, u32), Vec<crate::ir::HookRoute>>) {
        self.line(format_args!(
            "static void recs_single_state_hooks(uint32_t variant, bool entering) {{"
        ));
        self.indent += 1;
        self.line(format_args!("switch ((uint64_t)variant * 2 + entering) {{"));
        self.indent += 1;
        for ((entering, variant), hooks) in routes {
            let key = u64::from(variant) * 2 + u64::from(entering);
            self.line(format_args!("case UINT64_C({key}):"));
            self.indent += 1;
            for route in hooks {
                let hook = route.hook.index();
                let cascading = &self.module.host.cascading_hooks;
                if !cascading.is_empty() {
                    let site = cascading.get(&hook).map_or("NULL".into(), |&span| {
                        location(self.source, &self.lines, span)
                    });
                    self.line(format_args!("recs_transition_hook = {site};"));
                }
                let prefix = if self.wrap_state_hook(route.hook) {
                    "recs_hook_"
                } else {
                    "f"
                };
                self.line(format_args!("{prefix}{hook}();"));
            }
            self.line(format_args!("break;"));
            self.indent -= 1;
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn request_transition(&mut self, machine: DeclId, variant: u32, span: Span) {
        let machine = machine.index();
        let site = location(self.source, &self.lines, span);
        if !self.module.host.feedback.is_empty() {
            let row = if self.has_row_feedback() {
                "recs_feedback_row"
            } else {
                "NULL"
            };
            let previous = format!("recs_state_{machine}.effective");
            self.line(format_args!("if (recs_reacting && !recs_state_feedback && {previous} != UINT32_C({variant}) && (recs_feedback_membership({row}, 0, {machine}, (uint64_t){previous} + 1) || recs_feedback_membership({row}, 0, {machine}, UINT64_C({})))) recs_state_feedback = {site};", u64::from(variant) + 1));
        }
        self.line(format_args!(
            "recs_request_state(&recs_state_{machine}, UINT32_C({variant}), {site});"
        ));
    }
}
