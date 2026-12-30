//! The host lifecycle and the fixed-step deadline loop.
pub(super) mod cadences;
pub(super) mod ready;

use super::cg::*;
use super::{Gen, Target, host::cadences::Tick, profile::Series};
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
                ("screenshot", PCHAR),
                ("input", PCHAR),
            ],
        );
        let poptions = self.ptr(options);
        let sigset = self.array(U64, 16);
        let psigset = self.ptr(sigset);
        let argv = self.ptr(PCHAR);
        self.runtime("recs_parse_options", BOOL, &[I32, argv, poptions]);
        self.runtime("recs_install_signals", VOID, &[psigset]);
        self.runtime("recs_install_print_signals", BOOL, &[]);
        self.runtime("recs_wait", U64, &[U64, psigset]);
        self.runtime("fputs", I32, &[PCHAR, PVOID]);
        self.extern_global("stderr", PVOID);
        let limit = if !self.module.host.has_timers() {
            0
        } else {
            self.max_catch_up
        };
        let cap = self.global("recs_max_catch_up", U32, Some(self.u32(limit.into()).v));
        self.constant(cap);
        self.export(cap);
        let graphics = self.bool(self.module.engine_graphics);
        let graphics = self.global("recs_graphics", BOOL, Some(graphics.v));
        self.constant(graphics);
        self.export(graphics);
    }

    pub(super) fn host(&mut self, construct: bool) {
        self.host_runtime();
        let plan = &self.module.host;
        self.host_tick();
        self.finite_ticks();
        let argv = self.ptr(PCHAR);
        // C compilers give this name to a WebAssembly `main` with arguments.
        let main = match self.o.target {
            Target::Linux => "main",
            Target::Web => "__main_argc_argv",
        };
        self.func(main, I32, &[I32, argv], attr::EXTERN);
        self.define(main, |g, [argc, argv]| {
            let options_ty = g.named("recs_options");
            let options = g.temp(options_ty);
            g.clear(options);
            g.assign(g.member(options, "period"), g.u64(plan.tick_period));
            let pointer = g.addr(options);
            let parsed = g.call("recs_parse_options", &[argc, argv, pointer]);
            g.if_(g.not(parsed), |g| {
                let lag = if !plan.has_timers() {
                    ""
                } else {
                    " [--report-lag]"
                };
                let engine = if g.module.engine_graphics {
                    " [--ticks N --input SCRIPT] [--ticks N --screenshot PNG]"
                } else {
                    ""
                };
                let usage = g.cstr(&format!(
                    "Usage: program [--ticks N] [--tick-period D]{lag}{engine}\n"
                ));
                let stderr = g.load(g.g("stderr"));
                g.call("fputs", &[usage, stderr]);
                g.ret(Some(g.i32(2)));
            });
            if plan.has_timers() {
                let lag = g.load(g.member(options, "report_lag"));
                g.set("recs_report_lag", lag);
            }
            let sigset = g.array(U64, 16);
            let signals = g.temp(sigset);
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
            if construct {
                g.call("recs_world_init", &[]);
            }
            g.persist_start();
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
                if let Some(span) = plan.works[id.index()].cascade {
                    let site = g.location(span);
                    g.set("recs_transition_hook", site);
                }
                g.begin_changes(*id);
                g.profile_work(*id, |g| {
                    g.call(&format!("f{}", id.index()), &[]);
                });
                g.ack_changes(*id);
                if plan.works[id.index()].cascade.is_some() {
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
            g.seed_spatial_audio();
            for slots in g.module.schedule.stage_slots(Stage::Startup) {
                g.run_slots(slots, None);
            }
            g.sync_spatial_audio();
            if g.module.engine_graphics {
                let finite = g.load(g.member(options, "finite"));
                let screenshot = g.load(g.member(options, "screenshot"));
                let input = g.load(g.member(options, "input"));
                g.call("eng_start", &[finite, screenshot, input]);
                let stopped = g.stop_flag();
                g.if_(g.not(stopped), |g| {
                    g.engine_sync();
                    g.engine_snapshots();
                });
            }
            g.profile_end();
            g.persist_tick(false);
            g.test_boundary(0, g.u64(0), g.u64(0));
            let simulation = g.spill(g.u64(0));
            let real = g.spill(g.u64(0));
            g.if_else(
                finite,
                |g| {
                    let ticks = g.load(g.member(options, "ticks"));
                    let period = g.load(g.member(options, "period"));
                    let s = g.call("recs_finite_ticks", &[ticks, period]);
                    g.store(simulation, s);
                    g.store(real, s);
                    if g.module.engine_graphics {
                        g.call("eng_capture", &[]);
                    }
                },
                |g| g.real_ticks(options, signals, now, simulation, real),
            );
            g.profile_call("recs_profile_shutdown");
            g.profile_begin(Series::Shutdown);
            for slots in g.module.schedule.stage_slots(Stage::Shutdown) {
                g.run_slots(slots, None);
            }
            let (s, r) = (g.load(simulation), g.load(real));
            g.persist_tick(true);
            g.test_boundary(2, s, r);
            if g.module.uses_audio() {
                let rejected = g.call("recs_audio_shutdown", &[]);
                g.profile_add(super::profile::AUDIO_REJECTIONS, rejected);
                if g.module.uses_spatial_audio() {
                    g.call("recs_spatial_shutdown", &[]);
                }
            }
            if g.module.engine_graphics {
                g.call("eng_shutdown", &[]);
            }
            g.drop_tweens();
            g.drop_events();

            g.drop_changes();
            g.drop_projections();
            g.drop_row_reactions();
            if plan.has_cascades() {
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
            if !g.module.commands.owns_payloads() && !g.module.commands.commands.is_empty() {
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
        if plan.time_delta {
            params.push(U64);
        }
        let budget = self.budget_periodic_phases();
        let wall = budget || plan.wall_clock;
        if wall {
            params.extend([U64, U64]);
        }
        self.func("recs_tick", VOID, &params, 0);
        self.define_with("recs_tick", |g, params| {
            let (simulation, real) = (params[0], params[1]);
            let tick = Tick {
                simulation,
                budget: budget.then(|| (params[params.len() - 2], params[params.len() - 1])),
            };
            g.profile_call("recs_profile_next_frame");
            g.profile_begin(Series::Frame);
            if g.has_state_cadences() {
                g.set("recs_simulation", simulation);
            }
            if g.hooks().tick_entry {
                g.runtime("recs_test_tick_entry", VOID, &[]);
                g.call("recs_test_tick_entry", &[]);
            }
            if plan.time_elapsed {
                g.set("recs_elapsed", simulation);
            }
            if plan.wall_clock {
                g.set("recs_frame_start", params[params.len() - 2]);
            }
            if plan.time_delta {
                let delta = params[2];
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
            g.tick_phases(tick);
            if g.module.engine_graphics {
                let close = g.get("eng_any_close");
                g.if_(close, |g| g.engine_invoke(Engine::CLOSE));
                let dirty = g.get("eng_dirty");
                let synced = g.band(dirty, g.u32(1));
                g.if_(synced, |g| {
                    g.engine_sync();
                    g.engine_snapshots();
                });
            }
            g.sync_spatial_audio();
            if g.module.engine_graphics {
                g.engine_draw(simulation);
            }
            g.persist_tick(false);
            g.test_boundary(1, simulation, real);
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
            let entity = self.load(self.member(row, "entity"));
            for (field, _) in &self.module.projections[&id].fields {
                let k = field.index();
                let n = if self.module.host.field(k).logged {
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

    /// The length of a frame for the simulation.
    fn scaled_frame(&mut self, delta: V) -> V {
        let Some(scale) = self.module.time_scale else {
            return delta;
        };
        let scale = self.g(&format!("g{}", scale.index()));
        let scale = self.load(scale);
        self.call("recs_scale_frame", &[delta, scale])
    }

    fn finite_ticks(&mut self) {
        self.func("recs_finite_ticks", U64, &[U64, U64], 0);
        self.define("recs_finite_ticks", |g, [ticks, period]| {
            let ticks = g.spill(ticks);
            let simulation = g.spill(g.u64(0));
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
                    let period = g.scaled_frame(period);
                    let s = g.load(simulation);
                    let next = g.call("recs_clock_add", &[s, period]);
                    g.store(simulation, next);
                    let mut args = vec![next, next];
                    if g.module.host.time_delta {
                        args.push(period);
                    }
                    if g.budget_periodic_phases() || g.module.host.wall_clock {
                        args.extend([g.u64(0), g.u64(0)]);
                    }
                    g.call("recs_tick", &args);
                },
            );
            let s = g.load(simulation);
            g.ret(Some(s));
        });
    }

    fn real_ticks(&mut self, options: L, signals: L, initial: V, simulation: L, real: L) {
        let stopped = self.stop_flag();
        let now = self.ternary(stopped, |g| g.u64(0), |g| g.call("recs_now", &[]));
        let previous = self.spill(now);
        self.while_(
            |g| {
                let stopped = g.stop_flag();
                g.not(stopped)
            },
            |g| {
                let period = g.load(g.member(options, "period"));
                let p = g.load(previous);
                let target = g.call("recs_clock_add", &[p, period]);
                let signals = g.addr(signals);
                let start = g.call("recs_wait", &[target, signals]);
                let stopped = g.stop_flag();
                g.if_(stopped, |g| g.brk());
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
                let delta = g.scaled_frame(delta);
                let s = g.load(simulation);
                let s = g.call("recs_clock_add", &[s, delta]);
                g.store(simulation, s);
                let elapsed = g.sub(start, initial);
                g.store(real, elapsed);
                g.store(previous, start);
                let mut args = vec![s, elapsed];
                if g.module.host.time_delta {
                    args.push(delta);
                }
                if g.budget_periodic_phases() || g.module.host.wall_clock {
                    args.extend([start, period]);
                }
                g.call("recs_tick", &args);
            },
        );
    }
}
