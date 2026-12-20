//! Emit the host lifecycle and the fixed-step deadline loop.
use super::c::C;
use crate::ir::Engine;
use crate::native::ecs::Stage;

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
        let lag = if plan.timers.is_empty() {
            ""
        } else {
            " [--report-lag]"
        };
        self.line(format_args!(
            r#"fputs("Usage: program [--ticks N] [--tick-period D]{lag}\n", stderr);"#
        ));
        self.line(format_args!("return 2;"));
        self.indent -= 1;
        self.line(format_args!("}}"));
        if !plan.timers.is_empty() {
            self.line(format_args!("recs_report_lag = options.report_lag;"));
        }
        self.line(format_args!("sigset_t signals;"));
        self.line(format_args!("recs_install_signals(&signals);"));
        if self.services.print {
            self.line(format_args!(
                "if (!recs_install_print_signals()) recs_host_error(\"cannot ignore SIGPIPE\");"
            ));
        }
        self.line(format_args!(
            "const uint64_t initial = options.finite ? 0 : recs_now();"
        ));
        if construct {
            self.line(format_args!("recs_world_init();"));
        }
        if self.module.commands.owns_payloads() {
            self.line(format_args!("if (atexit(recs_discard_commands)) recs_host_error(\"cannot install command cleanup\");"));
        }
        self.initialize_change_addresses();
        self.initialize_derivation();
        self.publish_row_observations();
        for id in &self.module.schedule.facts.initial_hooks {
            if let Some(span) = plan.cascading_hooks.get(&id.index()) {
                let site = super::c::location(self.source, &self.lines, *span);
                self.line(format_args!("recs_transition_hook = {site};"));
            }
            self.begin_changes(*id);
            self.line(format_args!("f{}();", id.index()));
            self.ack_changes(*id);
            if plan.cascading_hooks.contains_key(&id.index()) {
                self.line(format_args!("recs_transition_hook = NULL;"));
            }
            self.publish_commands(*id);
        }
        let mut initial = plan.initial.clone();
        if initial.transitions && !plan.machines.is_empty() {
            self.line(format_args!("recs_state_waves(true);"));
            initial.merge_observers(plan.transition.clone());
        }
        self.initialize_cadences();
        self.initialize_ready();
        self.publish_observers(&initial);
        for slots in self.module.schedule.stage_slots(Stage::Startup) {
            self.run_slots(slots);
        }
        if self.module.engine_graphics {
            self.line(format_args!("eng_start(options.finite);"));
            self.line(format_args!("if (!recs_stop) {{"));
            self.indent += 1;
            self.engine_sync();
            self.engine_snapshots();
            self.indent -= 1;
            self.line(format_args!("}}"));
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
        for slots in self.module.schedule.stage_slots(Stage::Shutdown) {
            self.run_slots(slots);
        }
        self.line(format_args!("RECS_TEST_BOUNDARY(2, simulation, real);"));
        if self.module.engine_graphics {
            self.line(format_args!("eng_shutdown();"));
        }
        self.drop_tweens();
        self.drop_events();
        if self.module.world.dynamic && !self.module.host.feedback.is_empty() {
            self.line(format_args!("recs_drop_reads(&recs_write_bindings);"));
        }
        self.drop_changes();
        self.drop_projections();
        self.drop_row_reactions();
        if !plan.cascading_hooks.is_empty() {
            self.line(format_args!("free(recs_transition_notes);"));
        }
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
        let parameter = if plan.time_delta {
            ", uint64_t delta"
        } else {
            ""
        };
        self.line(format_args!(
            "static void recs_tick(uint64_t simulation, uint64_t real{parameter}) {{"
        ));
        self.indent += 1;
        if self.has_state_cadences() {
            self.line(format_args!("recs_simulation = simulation;"));
        }
        self.line(format_args!("RECS_TEST_TICK_ENTRY();"));
        if plan.time_elapsed {
            self.line(format_args!("recs_elapsed = simulation;"));
        }
        if plan.time_delta {
            if plan.frame_delta.derives.is_empty() && plan.projection_delta.is_empty() {
                self.line(format_args!("recs_delta = delta;"));
            } else {
                self.line(format_args!("if (recs_delta != delta) {{"));
                self.indent += 1;
                self.line(format_args!("recs_delta = delta;"));
                for field in &plan.projection_delta {
                    self.line(format_args!(
                        "recs_projection_version_{field} = recs_next_projection_epoch();"
                    ));
                }
                if !plan.projection_delta.is_empty() {
                    self.publish_projection_changes();
                }
                for &id in &plan.frame_delta.derives {
                    self.invalidate_derivation(id);
                }
                self.notify(&plan.frame_delta);
                self.publish_row_observations();
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
        }
        if self.module.engine_graphics {
            self.line(format_args!("eng_poll();"));
            self.engine_snapshots();
            if self.module.engine.unwrap().host_work[Engine::UI_DISPATCH].is_some() {
                self.line(format_args!("while (ui_next()) {{"));
                self.indent += 1;
                self.engine_invoke(Engine::UI_DISPATCH);
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            self.line(format_args!("if (eng_any_close) {{"));
            self.indent += 1;
            self.engine_invoke(Engine::EVENTS);
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        // Resolve the outer viewport before the first collection pass and
        // after a resize. No input, accessibility or paint is committed here.
        if self.module.engine_graphics
            && self.module.engine.is_some_and(|engine| {
                engine.functions.iter().any(|(id, name)| {
                    *name == "__engine_rows_begin" && self.module.functions[id.index()].is_some()
                })
            })
        {
            self.line(format_args!("if (eng_dirty & 1024u) {{"));
            self.indent += 1;
            self.line(format_args!("ui_begin();"));
            self.engine_invoke(Engine::UI);
            self.line(format_args!("ui_finish(true);"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.tick_phases();
        if self.module.engine_graphics {
            self.line(format_args!("if (eng_any_close) {{"));
            self.indent += 1;
            self.engine_invoke(Engine::CLOSE);
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("if (eng_dirty & 1u) {{"));
            self.indent += 1;
            self.engine_sync();
            self.engine_snapshots();
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.engine_draw();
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
        let delta = if self.module.host.time_delta {
            ", period"
        } else {
            ""
        };
        self.line(format_args!("recs_tick(simulation, simulation{delta});"));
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
        self.line(format_args!("const uint64_t delta = start - previous;"));
        self.line(format_args!(
            "simulation = recs_clock_add(simulation, delta);"
        ));
        self.line(format_args!("real = start - initial;"));
        self.line(format_args!("previous = start;"));
        let delta = if self.module.host.time_delta {
            ", delta"
        } else {
            ""
        };
        self.line(format_args!("recs_tick(simulation, real{delta});"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }
}
