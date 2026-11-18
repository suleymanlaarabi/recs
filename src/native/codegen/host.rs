//! Emit the host lifecycle and the fixed-step deadline loop.
use super::c::C;

impl C<'_, '_> {
    pub(super) fn host(&mut self, construct: bool) {
        let plan = &self.module.host;
        self.services.failure = true;
        self.host_tick();
        self.finite_ticks();
        self.line(format_args!("int main(int argc, char **argv) {{"));
        self.indent += 1;
        self.line(format_args!(
            "recs_options options = {{ .period = UINT64_C({}) }};",
            plan.tick_period
        ));
        self.line(format_args!(
            "if (!recs_parse_options(argc, argv, &options)) {{"
        ));
        self.indent += 1;
        self.line(format_args!(
            r#"fputs("Usage: program [--ticks N] [--tick-period D]\n", stderr);"#
        ));
        self.line(format_args!("return 2;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("sigset_t signals;"));
        self.line(format_args!("recs_install_signals(&signals);"));
        self.line(format_args!(
            "const uint64_t initial = options.finite ? 0 : recs_now();"
        ));
        if construct {
            self.line(format_args!("recs_world_init();"));
        }
        if self.module.commands.owns_payloads() {
            self.line(format_args!("if (atexit(recs_discard_commands)) recs_host_error(\"cannot install command cleanup\");"));
        }
        self.initialize_derivation();
        for id in &self.module.schedule.facts.initial_hooks {
            self.line(format_args!("f{}();", id.index()));
            self.publish_commands(*id);
        }
        if let Some(cadence) = &plan.cadence {
            if cadence.guarded && cadence.state_dependent {
                let condition = self.cadence_guard(cadence.work);
                self.line(format_args!(
                    "if ({condition}) recs_deadline = recs_next_deadline(0);"
                ));
            } else {
                self.line(format_args!(
                    "recs_deadline = UINT64_C({});",
                    cadence.period
                ));
            }
        }
        self.notify(&plan.initial);
        for id in self
            .module
            .schedule
            .in_stage(crate::native::ecs::Stage::Startup)
        {
            self.invocation(id, true, "0");
        }
        self.line(format_args!("RECS_TEST_BOUNDARY(0, 0, 0);"));
        self.line(format_args!("uint64_t simulation = 0, real = 0;"));
        self.line(format_args!("if (options.finite) {{"));
        self.indent += 1;
        self.line(format_args!(
            "simulation = recs_finite_ticks(options.ticks, options.period);"
        ));
        self.line(format_args!("real = simulation;"));
        self.indent -= 1;
        self.line(format_args!("}} else {{"));
        self.indent += 1;
        self.real_ticks();
        self.indent -= 1;
        self.line(format_args!("}}"));
        for id in self
            .module
            .schedule
            .in_stage(crate::native::ecs::Stage::Shutdown)
        {
            self.invocation(id, true, "simulation");
        }
        self.line(format_args!("RECS_TEST_BOUNDARY(2, simulation, real);"));
        self.world_drop();
        if self.module.world.dynamic && !self.module.commands.owns_payloads() {
            self.release_command_buffers();
        }
        for (index, global) in self.module.globals.iter().enumerate() {
            if let Some(global) = global.as_ref().filter(|g| g.mutable) {
                self.drop_value(global.ty, &format!("g{index}"));
            }
        }
        self.drop_derivation();
        self.line(format_args!("return 0;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn host_tick(&mut self) {
        let plan = &self.module.host;
        self.line(format_args!(
            "static void recs_tick(uint64_t simulation, uint64_t real) {{"
        ));
        self.indent += 1;
        self.line(format_args!("RECS_TEST_TICK_ENTRY();"));
        for id in self
            .module
            .schedule
            .in_stage(crate::native::ecs::Stage::Tick)
        {
            if let Some(cadence) = &plan.cadence
                && cadence.work == id
            {
                self.cadence();
            } else {
                self.invocation(id, true, "simulation");
            }
        }
        self.line(format_args!("RECS_TEST_BOUNDARY(1, simulation, real);"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn finite_ticks(&mut self) {
        self.line(format_args!(
            "static uint64_t recs_finite_ticks(uint64_t ticks, uint64_t period) {{"
        ));
        self.indent += 1;
        self.line(format_args!("uint64_t simulation = 0;"));
        self.line(format_args!("while (!recs_stop && ticks) {{"));
        self.indent += 1;
        self.line(format_args!("--ticks;"));
        self.line(format_args!(
            "simulation = recs_clock_add(simulation, period);"
        ));
        self.line(format_args!("recs_tick(simulation, simulation);"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        self.line(format_args!("return simulation;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn real_ticks(&mut self) {
        self.line(format_args!(
            "uint64_t previous = recs_stop ? 0 : recs_now();"
        ));
        self.line(format_args!("while (!recs_stop) {{"));
        self.indent += 1;
        self.line(format_args!(
            "const uint64_t start = recs_wait(recs_clock_add(previous, options.period), &signals);"
        ));
        self.line(format_args!("if (recs_stop) break;"));
        self.line(format_args!("if (start < previous || start < initial) recs_host_error(\"monotonic clock moved backwards\");"));
        self.line(format_args!(
            "simulation = recs_clock_add(simulation, start - previous);"
        ));
        self.line(format_args!("real = start - initial;"));
        self.line(format_args!("previous = start;"));
        self.line(format_args!("recs_tick(simulation, real);"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    fn cadence(&mut self) {
        let cadence = self.module.host.cadence.as_ref().unwrap();
        let active = if cadence.state_dependent {
            "recs_deadline && "
        } else {
            ""
        };
        self.line(format_args!("for (uint32_t steps = 0; steps < RECS_MAX_CATCH_UP && {active}recs_deadline <= simulation; ++steps) {{"));
        self.indent += 1;
        if cadence.elapsed {
            self.line(format_args!("recs_elapsed = recs_deadline;"));
        }
        self.invocation(cadence.work, !cadence.state_dependent, "simulation");
        let active = if cadence.state_dependent {
            "if (recs_deadline) "
        } else {
            ""
        };
        self.line(format_args!(
            "{active}recs_deadline = recs_next_deadline(recs_deadline);"
        ));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }
}
