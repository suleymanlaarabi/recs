//! The host lifecycle and the fixed-step deadline loop.
use super::cg::*;
use super::{Gen, profile::Series};
use crate::ir::Engine;
use crate::native::ecs::Stage;

impl Gen<'_> {
    fn host_runtime(&mut self) {
        let options = self.struct_ty(
            "recs_options",
            &[
                ("ticks", U64),
                ("period", U64),
                ("finite", BOOL),
                ("report_lag", BOOL),
            ],
        );
        let poptions = self.ptr(options);
        let sigset = self.array(U64, 16);
        let psigset = self.ptr(sigset);
        let argv = self.ptr(PCHAR);
        self.runtime("recs_parse_options", BOOL, &[I32, argv, poptions]);
        self.runtime("recs_install_signals", VOID, &[psigset]);
        self.runtime("recs_install_print_signals", BOOL, &[]);
        self.runtime("recs_now", U64, &[]);
        self.runtime("recs_wait", U64, &[U64, psigset]);
        self.runtime("recs_clock_add", U64, &[U64, U64]);
        self.runtime("fputs", I32, &[PCHAR, PVOID]);
        self.extern_global("stderr", PVOID);
        let limit = if self.module.host.timers.is_empty() {
            0
        } else {
            self.max_catch_up
        };
        let cap = self.global("recs_max_catch_up", U32, Some(self.u32(limit.into()).v));
        self.constant(cap);
        self.export(cap);
    }

    pub(super) fn host(&mut self, construct: bool) {
        self.host_runtime();
        let plan = &self.module.host;
        self.host_tick();
        self.finite_ticks();
        let argv = self.ptr(PCHAR);
        self.func("main", I32, &[I32, argv], attr::EXTERN);
        self.define("main", &["argc", "argv"], |g| {
            let options_ty = g.named("recs_options");
            let options = g.local("options", options_ty);
            g.clear(options);
            g.assign(g.member(options, "period"), g.u64(plan.tick_period));
            let argc = g.get("argc");
            let argv = g.get("argv");
            let pointer = g.addr(options);
            let parsed = g.call("recs_parse_options", &[argc, argv, pointer]);
            g.if_(g.not(parsed), |g| {
                let lag = if plan.timers.is_empty() {
                    ""
                } else {
                    " [--report-lag]"
                };
                let usage = g.cstr(&format!(
                    "Usage: program [--ticks N] [--tick-period D]{lag}\n"
                ));
                let stderr = g.get("stderr");
                g.call("fputs", &[usage, stderr]);
                g.ret(Some(g.i32(2)));
            });
            if !plan.timers.is_empty() {
                let lag = g.load(g.member(options, "report_lag"));
                g.set("recs_report_lag", lag);
            }
            let sigset = g.array(U64, 16);
            let signals = g.local("signals", sigset);
            let pointer = g.addr(signals);
            g.call("recs_install_signals", &[pointer]);
            if g.services.print {
                let ignored = g.call("recs_install_print_signals", &[]);
                g.if_(g.not(ignored), |g| {
                    let message = g.cstr("cannot ignore SIGPIPE");
                    g.call("recs_host_error", &[message]);
                    g.unreachable();
                });
            }
            g.profile_call("recs_profile_init");
            g.profile_begin(Series::Startup);
            let finite = g.load(g.member(options, "finite"));
            let now = g.ternary(finite, |g| g.u64(0), |g| g.call("recs_now", &[]));
            g.let_("initial", now);
            if construct {
                g.call("recs_world_init", &[]);
            }
            if g.module.commands.owns_payloads() {
                let cleanup = g.fn_addr("recs_discard_commands");
                let failed = g.call("atexit", &[cleanup]);
                g.if_(failed, |g| {
                    let message = g.cstr("cannot install command cleanup");
                    g.call("recs_host_error", &[message]);
                    g.unreachable();
                });
            }
            g.initialize_dense_queries();
            g.initialize_change_addresses();
            g.initialize_derivation();
            g.publish_row_observations();
            for id in &g.module.schedule.facts.initial_hooks {
                if let Some(span) = plan.cascading_hooks.get(&id.index()) {
                    let site = g.location(*span);
                    g.set("recs_transition_hook", site);
                }
                g.begin_changes(*id);
                g.profile_work(*id, |g| {
                    g.call(&format!("f{}", id.index()), &[]);
                });
                g.ack_changes(*id);
                if plan.cascading_hooks.contains_key(&id.index()) {
                    g.set("recs_transition_hook", g.null(PCHAR));
                }
                g.publish_commands(*id);
            }
            let mut initial = plan.initial.clone();
            if initial.transitions && !plan.machines.is_empty() {
                g.call("recs_state_waves", &[g.bool(true)]);
                initial.merge_observers(plan.transition.clone());
            }
            g.initialize_cadences();
            g.initialize_ready();
            g.publish_observers(&initial);
            for slots in g.module.schedule.stage_slots(Stage::Startup) {
                g.run_slots(slots);
            }
            if g.module.engine_graphics {
                let finite = g.load(g.member(options, "finite"));
                g.call("eng_start", &[finite]);
                let stopped = g.stop_flag();
                g.if_(g.not(stopped), |g| {
                    g.engine_sync();
                    g.engine_snapshots();
                });
            }
            g.profile_end();
            g.test_boundary(0, g.u64(0), g.u64(0));
            let simulation = g.let_("simulation", g.u64(0));
            let real = g.let_("real", g.u64(0));
            g.if_else(
                finite,
                |g| {
                    let ticks = g.load(g.member(options, "ticks"));
                    let period = g.load(g.member(options, "period"));
                    let s = g.call("recs_finite_ticks", &[ticks, period]);
                    g.store(simulation, s);
                    g.store(real, s);
                },
                |g| g.real_ticks(),
            );
            g.profile_call("recs_profile_shutdown");
            g.profile_begin(Series::Shutdown);
            for slots in g.module.schedule.stage_slots(Stage::Shutdown) {
                g.run_slots(slots);
            }
            let (s, r) = (g.load(simulation), g.load(real));
            g.test_boundary(2, s, r);
            if g.module.engine_graphics {
                g.call("eng_shutdown", &[]);
            }
            g.drop_tweens();
            g.drop_events();
            if g.module.world.dynamic && !g.module.host.feedback.is_empty() {
                let bindings = g.var("recs_write_bindings");
                let pointer = g.addr(bindings);
                g.call("recs_drop_reads", &[pointer]);
            }
            g.drop_changes();
            g.drop_projections();
            g.drop_row_reactions();
            if !plan.cascading_hooks.is_empty() {
                let notes = g.get("recs_transition_notes");
                g.call("free", &[notes]);
            }
            g.drop_dense_queries();
            if !g.module.parallel_loops.is_empty() {
                let mut dropped = std::collections::BTreeSet::new();
                for ploop in &g.module.parallel_loops {
                    for &id in ploop.claims.iter() {
                        if dropped.insert(id.index()) {
                            let claims = g.addr(g.g(&format!("recs_claims_{}", id.index())));
                            g.call("recs_claims_drop", &[claims]);
                        }
                    }
                }
            }
            g.world_drop();
            if g.module.world.dynamic && !g.module.commands.owns_payloads() {
                g.release_command_buffers();
            }
            for (index, global) in g.module.globals.iter().enumerate() {
                if let Some(global) = global.as_ref().filter(|global| global.mutable) {
                    let place = g.g(&format!("g{index}"));
                    if matches!(global.ty, crate::ir::Type::Buffer(_)) {
                        let data = g.load(g.member(place, "base"));
                        g.call("free", &[data]);
                    } else {
                        g.drop_value(global.ty, place);
                    }
                }
            }
            g.drop_derivation();
            g.profile_end();
            let status = if g.profile.is_some() {
                g.call("recs_profile_write", &[])
            } else {
                g.i32(0)
            };
            g.ret(Some(status));
        });
    }

    pub(super) fn budget_periodic_phases(&self) -> bool {
        self.module.engine_graphics && !self.module.host.phase_groups.is_empty()
    }

    fn host_tick(&mut self) {
        let plan = &self.module.host;
        let mut params = vec![U64, U64];
        let mut names = vec!["simulation", "real"];
        if plan.time_delta {
            params.push(U64);
            names.push("delta");
        }
        if self.budget_periodic_phases() {
            params.extend([U64, U64]);
            names.extend(["frame_start", "frame_period"]);
        }
        self.func("recs_tick", VOID, &params, 0);
        self.define("recs_tick", &names, |g| {
            g.profile_call("recs_profile_next_frame");
            g.profile_begin(Series::Frame);
            if g.has_state_cadences() {
                let simulation = g.get("simulation");
                g.set("recs_simulation", simulation);
            }
            if g.hooks().tick_entry {
                g.runtime("recs_test_tick_entry", VOID, &[]);
                g.call("recs_test_tick_entry", &[]);
            }
            if plan.time_elapsed {
                let simulation = g.get("simulation");
                g.set("recs_elapsed", simulation);
            }
            if plan.time_delta {
                let delta = g.get("delta");
                if plan.frame_delta.derives.is_empty() && plan.projection_delta.is_empty() {
                    g.set("recs_delta", delta);
                } else {
                    let old = g.get("recs_delta");
                    let changed = g.ne(old, delta);
                    g.if_(changed, |g| {
                        g.set("recs_delta", delta);
                        for field in &plan.projection_delta {
                            let epoch = g.call("recs_next_projection_epoch", &[]);
                            g.set(&format!("recs_projection_version_{field}"), epoch);
                        }
                        if !plan.projection_delta.is_empty() {
                            g.publish_projection_changes();
                        }
                        for &id in &plan.frame_delta.derives {
                            g.invalidate_derivation(id);
                        }
                        g.notify(&plan.frame_delta);
                        g.publish_row_observations();
                    });
                }
            }
            if g.module.engine_graphics {
                g.call("eng_poll", &[]);
                g.engine_snapshots();
                if g.module.engine.unwrap().host_work[Engine::UI_DISPATCH].is_some() {
                    g.while_(
                        |g| g.call("ui_next", &[]),
                        |g| g.engine_invoke(Engine::UI_DISPATCH),
                    );
                }
                let close = g.get("eng_any_close");
                g.if_(close, |g| g.engine_invoke(Engine::EVENTS));
            }
            // Resolve the outer viewport before the first collection pass and
            // after a resize. No input, accessibility or paint is committed here.
            if g.module.engine_graphics
                && g.module.engine.is_some_and(|engine| {
                    engine.functions.iter().any(|(id, name)| {
                        *name == "__engine_rows_begin" && g.module.functions[id.index()].is_some()
                    })
                })
            {
                let dirty = g.get("eng_dirty");
                let resized = g.band(dirty, g.u32(1024));
                g.if_(resized, |g| {
                    g.call("ui_begin", &[]);
                    g.engine_invoke(Engine::UI);
                    g.call("ui_finish", &[g.bool(true)]);
                });
            }
            g.tick_phases();
            if g.module.engine_graphics {
                let close = g.get("eng_any_close");
                g.if_(close, |g| g.engine_invoke(Engine::CLOSE));
                let dirty = g.get("eng_dirty");
                let synced = g.band(dirty, g.u32(1));
                g.if_(synced, |g| {
                    g.engine_sync();
                    g.engine_snapshots();
                });
                g.engine_draw();
            }
            let (s, r) = (g.get("simulation"), g.get("real"));
            g.test_boundary(1, s, r);
            g.profile_end();
        });
    }

    fn test_boundary(&mut self, kind: u64, simulation: V, real: V) {
        if kind == 0
            && let Some((id, i)) = self.hooks().projection
        {
            let row = self.elem(
                self.g(&format!("recs_projection_rows_{id}")),
                self.size(i as u64),
            );
            let entity = if self.module.world.dynamic {
                self.load(self.member(row, "entity"))
            } else {
                self.u64(0)
            };
            for (field, _) in &self.module.projections[&id].fields {
                let k = field.index();
                let n = if self.module.host.logged_projection_fields.contains(&k) {
                    self.load(self.member(self.member(row, &format!("reads_{k}")), "count"))
                } else {
                    self.size(0)
                };
                self.runtime("fixture_projection", VOID, &[U32, U64, SIZE]);
                self.call("fixture_projection", &[self.u32(k as u64), entity, n]);
            }
        }
        if self.hooks().boundary {
            self.runtime("fixture_boundary", VOID, &[I32]);
            self.call("fixture_boundary", &[self.i32(kind as i64)]);
        }
        let Some(trace) = self.hooks().trace else {
            return;
        };
        self.runtime("recs_test_boundary", VOID, &[I32, U64, U64, PVOID]);
        let text = self.g(&format!("g{trace}"));
        let text = self.addr(text);
        let text = self.cast(text, PVOID);
        let kind = self.i32(kind as i64);
        self.call("recs_test_boundary", &[kind, simulation, real, text]);
    }

    fn finite_ticks(&mut self) {
        self.func("recs_finite_ticks", U64, &[U64, U64], 0);
        self.define("recs_finite_ticks", &["ticks", "period"], |g| {
            let simulation = g.let_("simulation", g.u64(0));
            let ticks = g.var("ticks");
            g.while_(
                |g| {
                    let stopped = g.stop_flag();
                    let left = g.load(ticks);
                    let more = g.ne(left, g.u64(0));
                    let running = g.not(stopped);
                    g.band(running, more)
                },
                |g| {
                    g.dec(ticks);
                    let s = g.load(simulation);
                    let period = g.get("period");
                    let next = g.call("recs_clock_add", &[s, period]);
                    g.store(simulation, next);
                    let mut args = vec![next, next];
                    if g.module.host.time_delta {
                        args.push(period);
                    }
                    if g.budget_periodic_phases() {
                        args.extend([g.u64(0), g.u64(0)]);
                    }
                    g.call("recs_tick", &args);
                },
            );
            let s = g.load(simulation);
            g.ret(Some(s));
        });
    }

    fn real_ticks(&mut self) {
        let stopped = self.stop_flag();
        let now = self.ternary(stopped, |g| g.u64(0), |g| g.call("recs_now", &[]));
        let previous = self.let_("previous", now);
        self.while_(
            |g| {
                let stopped = g.stop_flag();
                g.not(stopped)
            },
            |g| {
                let options = g.var("options");
                let period = g.load(g.member(options, "period"));
                let p = g.load(previous);
                let target = g.call("recs_clock_add", &[p, period]);
                let signals = g.var("signals");
                let signals = g.addr(signals);
                let start = g.call("recs_wait", &[target, signals]);
                let stopped = g.stop_flag();
                g.if_(stopped, |g| g.brk());
                let initial = g.get("initial");
                let p = g.load(previous);
                let early = g.lt(start, p);
                let before = g.lt(start, initial);
                let backwards = g.bor(early, before);
                g.if_(backwards, |g| {
                    let message = g.cstr("monotonic clock moved backwards");
                    g.call("recs_host_error", &[message]);
                    g.unreachable();
                });
                let delta = g.sub(start, p);
                let simulation = g.var("simulation");
                let s = g.load(simulation);
                let s = g.call("recs_clock_add", &[s, delta]);
                g.store(simulation, s);
                let real = g.sub(start, initial);
                g.assign(g.var("real"), real);
                g.store(previous, start);
                let real = g.get("real");
                let mut args = vec![s, real];
                if g.module.host.time_delta {
                    args.push(delta);
                }
                if g.budget_periodic_phases() {
                    args.extend([start, period]);
                }
                g.call("recs_tick", &args);
            },
        );
    }
}
