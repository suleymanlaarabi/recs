//! Functions, blocks, steps, values and ownership of the planned module.
use super::cg::*;
use super::{Gen, Object, Result, Value};
use crate::ir::{Constant, ConstantId, Known, Site, Type};
use crate::native::low::*;
use crate::source::{Source, Span};
use std::collections::BTreeSet;

pub(super) const RANGE_GRAIN: u64 = 16;

#[derive(Default)]
pub(super) struct Services {
    pub engine: Option<super::engine::EngineLink>,
    pub print: bool,
    pub loan: bool,
    pub theme_checked: bool,
    /// Emitted `recs_bound_store_*` checks.
    pub bound_checks: BTreeSet<String>,
    helpers: BTreeSet<String>,
}

pub(super) fn emit(
    o: &Object,
    source: &Source<'_>,
    module: &Module<'_>,
    spawn_batches: super::rows::spawns::Batches,
    catch_up: u32,
    profile: Option<super::profile::Plan<'_>>,
) -> Result<Option<super::engine::EngineLink>> {
    let lines = std::iter::once(0)
        .chain(
            source
                .text()
                .match_indices('\n')
                .map(|(offset, _)| offset + 1),
        )
        .collect();
    let mut g = Gen {
        o,
        ir: Ir::new(),
        module,
        spawn_batches,
        moves: Default::default(),
        moving: None,
        state_dispatch: &module.execution.state_dispatch,
        source,
        lines,
        features: super::super::features::Features::plan(module),
        mesh_runs: Default::default(),
        fixed_parent: None,
        change_windows: Default::default(),
        max_catch_up: catch_up,
        services: Services::default(),
        profile,
        profile_function: false,
        deferred_render_changes: false,
        shared_render_changes: false,
        system_tasks: Default::default(),
        graphs: 0,
        deferred_overflows: None,
        row_fields: Vec::new(),
        gathering: Vec::new(),
        gathers: Default::default(),
        parallel_function: 0,
        parallel_done: None,
        parallel_blocks: Default::default(),
    };
    g.runtime_types();
    g.program();
    Ok(g.services.engine)
}

/// A parallel loop while its workers are emitted.
struct ParallelSite<'a> {
    id: usize,
    captures: &'a [crate::ir::LocalId],
    claims: &'a [crate::syntax::ast::DeclId],
    index: crate::ir::LocalId,
    blocks: Vec<BlockId>,
    /// Loans of the function that the body checks against.
    loans: Vec<String>,
    /// The type of the context.
    context: Ty,
}

impl Gen<'_> {
    /// Types and functions of the fixed runtime archive.
    fn runtime_types(&mut self) {
        let size = SIZE;
        let refs = self.ptr(size);
        let string_raw = self.o.scalar(Type::String).unwrap();
        self.raw_struct(
            "recs_string",
            &[("data", PCHAR), ("length", size), ("refs", refs)],
            string_raw,
        );
        self.struct_ty("recs_piece", &[("data", PCHAR), ("length", size)]);
        let frame = self.opaque_struct("recs_loan_frame");
        let pframe = self.ptr(frame);
        self.set_body(
            frame,
            &[("caller", pframe), ("location", PCHAR), ("loan", PVOID)],
        );
        let piece = self.named("recs_piece");
        let ppiece = self.ptr(piece);
        let string = self.named("recs_string");
        let pchar = self.ptr(I8);
        let flags = attr::EXTERN | attr::COLD | attr::NORETURN | attr::NOINLINE;
        self.func("recs_fail", VOID, &[PCHAR, PCHAR, PCHAR], flags);
        self.func("recs_fail_loan", VOID, &[PCHAR, PCHAR, pframe], flags);
        self.func("recs_host_error", VOID, &[PCHAR], flags);
        self.func(
            "recs_relation_error",
            VOID,
            &[PCHAR, PCHAR, PCHAR, PCHAR],
            flags,
        );
        self.func("recs_storage_error", VOID, &[PCHAR], flags);
        self.runtime("recs_grow", PVOID, &[PVOID, PVOID, size, size, PCHAR]);
        self.runtime(
            "recs_grow_aligned",
            PVOID,
            &[PVOID, PVOID, size, size, size, PCHAR],
        );
        if self
            .module
            .globals
            .iter()
            .flatten()
            .map(|global| global.ty)
            .chain(self.module.field_types.iter().copied())
            .chain(self.module.local_types.iter().copied())
            .any(|ty| matches!(ty, Type::Buffer(_)))
        {
            self.runtime("recs_buffer_grow", PVOID, &[PVOID, U32, U32, size, PCHAR]);
            self.runtime("recs_buffer_copy", PVOID, &[PVOID, U32, size]);
        }
        self.runtime("recs_capacity", size, &[size, size, size]);
        self.runtime("recs_print", VOID, &[ppiece, size, BOOL, PCHAR, PCHAR]);
        self.runtime("recs_join", string, &[ppiece, size, PCHAR]);
        self.runtime("recs_text_unsigned", piece, &[pchar, U64]);
        self.runtime("recs_text_signed", piece, &[pchar, I64]);
        self.runtime("recs_text_duration", piece, &[pchar, U64]);
        self.runtime("recs_text_float", piece, &[pchar, F64, BOOL]);
        self.runtime("recs_seconds", F64, &[U64]);
        self.runtime("recs_chosen", U32, &[U32]);
        self.runtime("free", VOID, &[PVOID]);
        self.runtime("malloc", PVOID, &[size]);
        self.runtime("realloc", PVOID, &[PVOID, size]);
        self.runtime("calloc", PVOID, &[size, size]);
        self.runtime("memcmp", I32, &[PVOID, PVOID, size]);
        self.runtime("exit", VOID, &[I32]);
        self.runtime("atexit", I32, &[PVOID]);
        self.runtime("atan2", F64, &[F64, F64]);
        self.runtime("atan2f", F32, &[F32, F32]);
        if !self.module.parallel_loops.is_empty() {
            let claims = self.struct_ty(
                "recs_claims",
                &[("stamps", PVOID), ("capacity", U32), ("gen", U32)],
            );
            let pclaims = self.ptr(claims);
            self.runtime(
                "recs_parallel_partition",
                VOID,
                &[
                    PVOID, U32, U32, PVOID, PVOID, U32, U32, PVOID, U32, U32, PVOID, PVOID,
                ],
            );
            self.runtime("recs_parallel_range", VOID, &[PVOID, U32, U32, U32, PVOID]);
            self.runtime("recs_claims_begin", U64, &[pclaims, U32]);
            self.runtime(
                "recs_claims_check",
                VOID,
                &[pclaims, U32, U64, U32, U32, PCHAR],
            );
            self.runtime("recs_claims_drop", VOID, &[pclaims]);
        }
    }

    pub(super) fn program(&mut self) {
        self.plan_row_moves();
        self.profile_declarations();
        self.engine_runtime();
        self.audio_runtime();
        if self.module.host.uses_subscriptions() {
            self.derived_reads();
        }
        self.dynamic_storage();
        self.change_runtime();
        self.world_storage();
        self.projection_storage();
        self.relation_storage();
        self.row_reaction_storage();
        self.spatial_audio_storage();
        self.changes_storage();
        let construct = self.world_constructor();
        for (index, global) in self.module.globals.iter().enumerate() {
            let Some(global) = global else {
                continue;
            };
            let ty = self.rty(global.ty);
            let value = if matches!(global.ty, Type::Buffer(_)) {
                self.zero(ty)
            } else {
                self.prepared(global.initial, global.ty)
            };
            let init = self.const_init(global.ty, value);
            let place = self.global(&format!("g{index}"), ty, Some(init));
            if !global.mutable {
                self.constant(place);
            }
        }
        for id in &self.module.buffers.versioned {
            self.global(&format!("partition_stamp_{id}"), U64, None);
        }
        self.dense_query_storage();
        if !self.module.parallel_loops.is_empty() {
            let claims_ty = self.named("recs_claims");
            let zero = self.zero(claims_ty);
            let mut created = std::collections::BTreeSet::new();
            for ploop in &self.module.parallel_loops {
                for &g in ploop.claims.iter() {
                    if created.insert(g.index()) {
                        self.global(
                            &format!("recs_claims_{}", g.index()),
                            claims_ty,
                            Some(zero.v),
                        );
                    }
                }
            }
        }
        self.persist_runtime();
        self.command_helpers();
        for (index, function) in self.module.functions.iter().enumerate() {
            if let Some(function) = function {
                self.signature(index, function);
            }
        }
        self.host_storage();
        self.event_storage();
        self.dense_query_events();
        self.projection_helpers();
        for (index, function) in self.module.functions.iter().enumerate() {
            let Some(function) = function else {
                continue;
            };

            if let Some(profile) = &mut self.profile {
                profile.caller = Some(crate::syntax::ast::DeclId::from_index(index));
            }
            if let Some(expr) = &function.expression
                && !self.module.host.activation_handles_condition(index)
                && !self
                    .module
                    .host
                    .scans
                    .iter()
                    .any(|scan| scan.guard == Some(index))
            {
                self.expression(index, function, expr);
            }
            if !function.blocks.is_empty() {
                self.shared_render_changes = self
                    .module
                    .execution
                    .systems
                    .get(&index)
                    .is_some_and(|system| system.effects.render_changes());
                self.function(index, function);
                self.shared_render_changes = false;
            }
        }
        if let Some(profile) = &mut self.profile {
            profile.caller = None;
        }
        self.host_helpers();

        self.row_reaction_helpers();
        self.event_routes();
        self.host(construct);
        self.profile_storage();
    }

    /// The read logs of the runtime archive.
    fn derived_reads(&mut self) {
        let source = self.struct_ty("recs_read_source", &[("address", U64), ("size", SIZE)]);
        let small = self.array(source, 2);
        let psource = self.ptr(source);
        let fields = [
            ("sources", psource),
            ("small", small),
            ("buckets", PVOID),
            ("count", SIZE),
            ("capacity", SIZE),
            ("bucket_count", SIZE),
            ("epoch", U64),
        ];
        let log = self.struct_ty("recs_read_log", &fields);
        let plog = self.ptr(log);
        self.extern_global("recs_active_reads", plog);
        self.runtime("recs_record_read", VOID, &[plog, PVOID, SIZE]);
        self.runtime("recs_finish_reads", VOID, &[plog]);
        self.runtime("recs_begin_reads", VOID, &[plog]);
        self.runtime("recs_reads_overlap", BOOL, &[plog, PVOID, SIZE]);
        self.runtime("recs_merge_reads", VOID, &[plog, plog]);

        self.runtime("recs_drop_reads", VOID, &[plog]);
        if self.module.host.scopes_captures() {
            self.global("recs_projection_capture", U32, None);
        }
    }

    pub(super) fn include_reads(&mut self, log: V) {
        let active = self.get("recs_active_reads");
        self.if_(self.truth(active), |g| {
            g.call("recs_merge_reads", &[active, log]);
        });
    }

    /// Record a dynamic read of `pointer` in the active read log.
    pub(super) fn record_read(&mut self, step: usize, pointer: V, ty: Ty) {
        let active = self.get("recs_active_reads");
        let mut check = self.ne(active, self.null(active.t));
        if let Some(excluded) = self.module.host.subscription_read_exclusions.get(&step) {
            let capture = self.get("recs_projection_capture");
            for field in excluded {
                let other = self.ne(capture, self.u32(*field as u64 + 1));
                check = self.band(check, other);
            }
        }
        let size = self.size(self.size_of(ty));
        self.if_(check, |g| {
            let pointer = g.cast(pointer, PVOID);
            g.call("recs_record_read", &[active, pointer, size]);
        });
    }

    fn expression(&mut self, index: usize, function: &Function, expr: &Expression) {
        let name = if function.blocks.is_empty() {
            self.signature(index, function)
        } else {
            let name = format!("recs_guard_{index}");
            self.func(&name, BOOL, &[], 0);
            (name, Vec::new())
        };
        let (name, params) = name;
        let params: Vec<&str> = params.iter().map(String::as_str).collect();
        self.define_named(&name, &params, |g| {
            if g.hooks().count == Some(index) {
                g.runtime("recs_test_count", VOID, &[]);
                g.call("recs_test_count", &[]);
            }
            g.temps(expr.temps.clone());
            if let Some(dest) = g.frame().sret {
                g.set_temporary(expr.result, Temporary::Place(dest));
            }
            g.steps(expr.code.clone());
            let result = g.tv(expr.result);
            g.ret(Some(result));
        });
    }

    /// Declare `f{index}`. Returns the name and the parameter names.
    pub(super) fn signature(&mut self, index: usize, function: &Function) -> (String, Vec<String>) {
        let result = if function.result == Type::Unit {
            VOID
        } else {
            self.rty(function.result)
        };
        let mut names = Vec::new();
        let mut types = Vec::new();
        let hidden = &self.module.loans.parameters[index];
        let event = self.module.host.works[index].handler;
        if let Some((event, local, _)) = event {
            let ty = self.rty(Type::Record(event));
            names.push(format!("l{}", local.index()));
            types.push(self.ptr(ty));
        } else if self.module.host.works[index].rows.is_some() {
            names.push("recs_observe_rows".into());
            types.push(BOOL);
        }
        let mut apart = Vec::new();
        for local in function.parameters.clone() {
            let ty = self.module.local_types[local as usize];
            let alone = match self.module.storage[local as usize] {
                // Derived reads may reborrow a source through its global address.
                Storage::Exclusive => {
                    self.module.host.derives.is_empty() && self.module.projections.is_empty()
                }
                // Nothing writes it during the call: its length and its address
                // are read once, whatever the function writes elsewhere.
                Storage::Shared => matches!(ty, Type::Buffer(_)),
                Storage::Value => false,
            };
            if alone {
                apart.push(types.len());
            }
            names.push(format!("l{local}"));
            types.push(self.declaration(ty, self.module.storage[local as usize]));
            if self.module.host.projection_parameters.contains(&local) {
                names.push(format!("p{local}"));
                types.push(self.named("recs_projection_reference"));
            }
        }
        for param in hidden {
            let id = param.id;
            names.push(format!("a{id}"));
            types.push(PVOID);
            if param.trace {
                self.services.loan = true;
                names.push(format!("c{id}"));
                let frame = self.named("recs_loan_frame");
                types.push(self.ptr(frame));
            }
        }
        let name = format!("f{index}");
        let flags = if function.inline {
            attr::INLINE | attr::ALWAYS_INLINE
        } else if function.parameters.is_empty()
            && function.result == Type::Unit
            && function.blocks.len() >= 32
        {
            // Keep large independent systems out of the scheduler's loop.
            attr::NOINLINE
        } else {
            0
        };
        let f = self.func(&name, result, &types, flags);
        // Borrow checking reserves the arguments for the entire call.
        // Internal parameters each occupy one slot, following any sret pointer.
        for parameter in apart {
            self.param_attr(f, parameter + usize::from(self.indirect(result)), "noalias");
        }
        (name, names)
    }

    pub(super) fn function_locals(&mut self, index: usize, function: &Function) {
        let inputs = function.parameters.len()
            + usize::from(self.module.host.works[index].handler.is_some());
        for local in function.locals.iter().skip(inputs) {
            let index = local.index();

            if self.module.storage[index] != Storage::Value && !self.module.world_use.locals[index]
            {
                continue;
            }
            let ty = self.module.local_types[index];
            let mut storage = self.module.storage[index];
            if storage == Storage::Exclusive
                && let Type::Record(component) = ty
                && self.module.world_use.read_only(component)
            {
                storage = Storage::Shared;
            }
            let ty = self.declaration(ty, storage);
            self.local(&format!("l{index}"), ty);
            if self.module.host.point_version_locals.contains(&local.0) {
                let column = self.named("recs_changed_column");
                let ty = self.ptr(column);
                self.local(&format!("l{index}_versions"), ty);
                self.local(&format!("l{index}_row"), U32);
            }
        }
        for block in function.blocks.clone() {
            if let Exit::Present { input, alias, .. } = self.module.blocks[block].exit
                && self.memoized_presence(block, input, alias)
            {
                let index = alias.index();
                let memo = self.local(&format!("memo{index}"), U64);
                self.assign(memo, self.u64(0));
                let at = self.local(&format!("memo{index}_at"), PVOID);
                self.store(at, self.null(PVOID));
            }
        }
    }

    /// A lookup through the target of a pair term usually repeats: a prefab
    /// spawns its parts together, so neighbouring rows share their target.
    /// Structural changes wait for publication, so a found address stays
    /// valid for the whole invocation and the last lookup can be reused.
    pub(super) fn memoized_presence(
        &self,
        block: usize,
        input: Presence,
        alias: crate::ir::LocalId,
    ) -> bool {
        let Presence::Dynamic(_) = input else {
            return false;
        };
        let Type::Record(component) = self.module.local_types[alias.index()] else {
            return false;
        };
        if self.module.projections.contains_key(&component.index())
            || self.module.host.point_version_locals.contains(&alias.0)
            || self
                .module
                .host
                .point_version_components
                .contains(&component.index())
            || self.module.host.subscription_blocks.contains(&block)
        {
            return false;
        }
        self.module.target_presences.contains(&alias)
    }

    fn function(&mut self, index: usize, function: &Function) {
        let (name, params) = self.signature(index, function);
        let params: Vec<&str> = params.iter().map(String::as_str).collect();
        self.define_named(&name, &params, |g| {
            g.function_body(index, function);
        });
    }

    fn function_body(&mut self, index: usize, function: &Function) {
        if self.persist_function(index, function) || self.engine_function(index, function) {
            return;
        }
        if self.hooks().count == Some(index) {
            self.runtime("recs_test_count", VOID, &[]);
            self.call("recs_test_count", &[]);
        }
        if let Some(kernel) = self.module.execution.parallel.get(&index) {
            self.row_kernel(kernel);
            self.ret(None);
            return;
        }
        if let Some(batch) = self.spawn_batches.remove(&index) {
            self.spawn_batch(index, batch);
            return;
        }

        self.function_locals(index, function);
        let first = if !function.scans.is_empty()
            && self.module.host.scans[function.scans.start]
                .guard
                .is_some_and(|owner| !self.module.host.activation_handles_condition(owner))
        {
            function.temps.start
        } else {
            function
                .expression
                .as_ref()
                .map_or(function.temps.start, |expr| expr.temps.end)
        };
        self.temps(first..function.temps.end);
        for scan in function.scans.clone() {
            self.scan_locals(scan);
        }
        let counts = self.profile.is_some()
            && (!function.scans.is_empty()
                || self.module.blocks[function.blocks.clone()]
                    .iter()
                    .any(|block| {
                        matches!(
                            block.exit,
                            Exit::Present {
                                input: Presence::Dynamic(_) | Presence::Pair { .. },
                                ..
                            }
                        )
                    }));
        self.profile_function = counts;
        if counts {
            for counter in super::profile::LOCAL_COUNTERS {
                self.let_(counter, self.u64(0));
            }
        }
        self.moving = self.moves.get(&index).cloned();
        if self.moving.is_some() {
            self.row_move_locals();
        }
        let mut cloned = vec![false; function.blocks.len()];
        let mut pfor_blocks: std::collections::BTreeMap<usize, Vec<BlockId>> =
            std::collections::BTreeMap::new();
        for block_idx in function.blocks.clone() {
            if let Exit::ParallelFor { loop_id, body, .. } = self.module.blocks[block_idx].exit {
                let mut body_list = Vec::new();
                let mut seen = std::collections::BTreeSet::new();
                let mut stack = vec![body];
                while let Some(b) = stack.pop() {
                    if !seen.insert(b.0) {
                        continue;
                    }
                    cloned[b.0 - function.blocks.start] = true;
                    body_list.push(b);
                    let exit = self.module.blocks[b.0].exit;
                    if matches!(exit, Exit::ParallelEnd) {
                        continue;
                    }
                    for target in exit.targets().into_iter().flatten() {
                        stack.push(target);
                    }
                }
                body_list.sort_by_key(|b| b.0);
                pfor_blocks.insert(loop_id, body_list);
            }
        }
        self.parallel_function = index;
        self.parallel_blocks = pfor_blocks;
        for (relative, cloned) in cloned.into_iter().enumerate() {
            if cloned {
                continue;
            }
            let index = function.blocks.start + relative;
            self.label(&format!("b{index}"));
            let next = Some(BlockId(index + 1));
            self.emit_block(BlockId(index), function.result, next);
        }
        self.moving = None;
        self.profile_function = false;
        self.parallel_blocks.clear();
    }

    fn emit_parallel_for(
        &mut self,
        loop_id: usize,
        start: Temp,
        end: Temp,
        body: BlockId,
        next: BlockId,
        result: Type,
    ) {
        let fn_index = self.parallel_function;
        let function = self.module.functions[fn_index].as_ref().unwrap();
        let ploop = &self.module.parallel_loops[loop_id];
        let blocks = self
            .parallel_blocks
            .get(&loop_id)
            .cloned()
            .unwrap_or_default();
        let mut site = ParallelSite {
            id: loop_id,
            captures: &ploop.captures,
            claims: &ploop.claims,
            index: ploop.index,
            blocks,
            loans: Vec::new(),
            context: VOID,
        };
        self.parallel_context(&mut site);

        // A callback through the worker pool hides constant arguments from
        // LLVM. Specialize one small by-value enum at dispatch so its branches
        // fold inside the loop, even when the caller has been inlined.
        let mode = ploop.captures.iter().find_map(|cap| {
            let i = cap.index();
            let Type::Enum(id) = self.module.local_types[i] else {
                return None;
            };
            let count = self.module.enum_variants[id.index()].len();
            (ploop.partition.is_some()
                && function.parameters.contains(&(i as u32))
                && self.module.storage[i] == Storage::Value
                && (2..=4).contains(&count))
            .then_some((i, count))
        });
        let mut worker = None;
        let prev_done = self.parallel_done.take();
        let prev_profile = self.profile_function;
        self.profile_function = false;
        for variant in 0..mode.map_or(1, |(_, count)| count) {
            let worker_name = format!("recs_pfor_{fn_index}_{loop_id}_{variant}");
            self.func(&worker_name, VOID, &[U32, U32, PVOID], 0);
            self.parallel_worker(
                &site,
                &worker_name,
                mode.map(|(i, _)| (i, variant)),
                body,
                result,
            );
            let addr = self.fn_addr(&worker_name);
            worker = Some(match (mode, worker) {
                (Some((i, _)), Some(prev)) => {
                    let hit = self.eq(self.load(self.lp(i)), self.u8(variant as u64));
                    self.select(hit, addr, prev)
                }
                _ => addr,
            });
        }
        self.parallel_done = prev_done;
        self.profile_function = prev_profile;

        self.mark_parallel_meshes(&site.blocks);
        self.mark_parallel_tables(&site.blocks);
        // Invalidate once on the dispatcher, never concurrently per row.
        for id in &ploop.writes {
            self.invalidate_table(*id);
        }
        let raw_ctx = self.fill_parallel_context(&site);
        let s = self.tv(start);
        let e = self.tv(end);
        if let Some(([rows, ends, dst], width)) = ploop.partition {
            let row_stamp = self.addr(self.g(&format!("partition_stamp_{}", rows.index())));
            let end_stamp = self.addr(self.g(&format!("partition_stamp_{}", ends.index())));
            let buffer = |id: crate::syntax::ast::DeclId| self.g(&format!("g{}", id.index()));
            let data = |id| self.cast(self.load(self.member(buffer(id), "base")), PVOID);
            let count = |id| self.load(self.member(buffer(id), "count"));
            self.call(
                "recs_parallel_partition",
                &[
                    worker.unwrap(),
                    s,
                    e,
                    raw_ctx,
                    data(rows),
                    count(rows),
                    self.u32(width.into()),
                    data(ends),
                    count(ends),
                    count(dst),
                    self.cast(row_stamp, PVOID),
                    self.cast(end_stamp, PVOID),
                ],
            );
        } else {
            self.call(
                "recs_parallel_range",
                &[
                    worker.unwrap(),
                    s,
                    e,
                    self.u32(if ploop.claims.is_empty() {
                        RANGE_GRAIN
                    } else {
                        48
                    }),
                    raw_ctx,
                ],
            );
        }
        self.join_gathered(&site.blocks);
        self.goto(&format!("b{}", next.0));
    }

    /// Opens the lists of a range for the buffers that it pushes to.
    pub(super) fn gather(&mut self, buffers: &[crate::syntax::ast::DeclId]) {
        for &id in buffers {
            let index = id.index();
            let list = self.ptr(PVOID);
            let gather = self.struct_ty(
                "recs_gather",
                &[
                    ("lock", U32),
                    ("count", U32),
                    ("capacity", U32),
                    ("parts", list),
                ],
            );
            if self.gathers.insert(index) {
                let zero = self.zero(gather);
                self.global(&format!("recs_gather_{index}"), gather, Some(zero.v));
                let pointer = self.ptr(gather);
                self.runtime("recs_gather_add", VOID, &[pointer, U32, PVOID, U32]);
                self.runtime("recs_gather_join", VOID, &[pointer, PVOID, SIZE, PCHAR]);
            }
            let ty = self.g(&format!("g{index}")).t;
            let part = self.local(&format!("gathered_{index}"), ty);
            self.store(part, self.zero(ty));
            self.gathering.push((id, part));
        }
    }

    /// Hands over the lists of a range that starts at `first`.
    pub(super) fn gathered(&mut self, first: V) {
        for (id, part) in std::mem::take(&mut self.gathering) {
            let gather = self.addr(self.g(&format!("recs_gather_{}", id.index())));
            let base = self.load(self.member(part, "base"));
            let base = self.cast(base, PVOID);
            let count = self.load(self.member(part, "count"));
            self.call("recs_gather_add", &[gather, first, base, count]);
        }
    }

    /// Adds to each buffer what the ranges pushed, once they are done.
    pub(super) fn join_gathered(&mut self, blocks: &[BlockId]) {
        let module = self.module;
        let mut joined = std::collections::BTreeSet::new();
        for block in blocks {
            for step in &module.steps[module.blocks[block.0].code.clone()] {
                if let Op::Buffer {
                    base,
                    op: crate::ir::BufferOp::Push,
                    ..
                } = step.op
                    && let Address::Global(id) = module.places[base.0].address
                    && self.gathers.contains(&id.index())
                {
                    let buffer = self.address(base);
                    if joined.insert(id.index()) {
                        let gather = self.addr(self.g(&format!("recs_gather_{}", id.index())));
                        let data = self.member(buffer, "base");
                        let stride = self.size_of(self.pointee(data.t));
                        let into = self.addr(buffer);
                        let into = self.cast(into, PVOID);
                        let site = self.location(step.span);
                        self.call("recs_gather_join", &[gather, into, self.size(stride), site]);
                        self.invalidate_place(base);
                        self.persist_table(base, 0);
                    }
                    if module.host.writes.contains_key(&base.0) {
                        self.store_signals(base.0, buffer, true, step.span);
                    }
                }
            }
        }
    }

    /// Declares what the function hands to the workers of a loop.
    fn parallel_context(&mut self, site: &mut ParallelSite<'_>) {
        let fn_index = self.parallel_function;
        let mut field_specs: Vec<(String, Ty)> = Vec::new();
        for &cap in site.captures.iter() {
            let place = self.lp(cap.index());
            let ptr_ty = self.ptr(place.t);
            field_specs.push((format!("cap_{}", cap.index()), ptr_ty));
        }
        for &g in site.claims.iter() {
            field_specs.push((format!("gen_{}", g.index()), U64));
        }
        // The body checks loans against those that the function received.
        let mut loans: Vec<String> = Vec::new();
        for param in &self.module.loans.parameters[fn_index] {
            loans.push(format!("a{}", param.id));
            if param.trace {
                loans.push(format!("c{}", param.id));
            }
        }
        for name in &loans {
            let ty = self.get(name).t;
            field_specs.push((name.clone(), ty));
        }
        if field_specs.is_empty() {
            field_specs.push(("empty".into(), U8));
        }
        let field_refs: Vec<(&str, Ty)> =
            field_specs.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        let ctx_name = format!("recs_pfor_ctx_{fn_index}_{}", site.id);
        let ctx_ty = self.struct_ty(&ctx_name, &field_refs);
        site.loans = loans;
        site.context = ctx_ty;
    }

    /// The function that runs a range of a loop. With a `mode`, the captured
    /// enum has a value known at compile time.
    fn parallel_worker(
        &mut self,
        site: &ParallelSite<'_>,
        name: &str,
        mode: Option<(usize, usize)>,
        body: BlockId,
        result: Type,
    ) {
        let fn_index = self.parallel_function;
        let function = self.module.functions[fn_index].as_ref().unwrap();
        let pctx_ty = self.ptr(site.context);
        let captured_set: std::collections::BTreeSet<usize> =
            site.captures.iter().map(|l| l.index()).collect();
        self.define(name, |g, [first, end, raw_ctx]| {
            let ctx = g.cast(raw_ctx, pctx_ty);
            for &cap in site.captures.iter() {
                if let Some((_, variant)) = mode.filter(|&(i, _)| i == cap.index()) {
                    let local = g.local(&format!("l{}", cap.index()), U8);
                    g.assign(local, g.u8(variant as u64));
                    continue;
                }
                let p = g.load(g.arrow(ctx, &format!("cap_{}", cap.index())));
                let ty = g.pointee(p.t);
                g.bind_place(&format!("l{}", cap.index()), L::new(p.v, ty));
            }
            for &id in site.claims.iter() {
                let epoch = g.load(g.arrow(ctx, &format!("gen_{}", id.index())));
                g.let_(&format!("pgen_{}", id.index()), epoch);
            }
            for name in &site.loans {
                let loan = g.load(g.arrow(ctx, name));
                g.let_(name, loan);
            }
            let inputs = function.parameters.len()
                + usize::from(g.module.host.works[fn_index].handler.is_some());
            for local in function.locals.iter().skip(inputs) {
                let li = local.index();
                if captured_set.contains(&li) {
                    continue;
                }

                if g.module.storage[li] != Storage::Value && !g.module.world_use.locals[li] {
                    continue;
                }
                let ty = g.module.local_types[li];
                let mut storage = g.module.storage[li];
                if storage == Storage::Exclusive
                    && let Type::Record(component) = ty
                    && g.module.world_use.read_only(component)
                {
                    storage = Storage::Shared;
                }
                let ty = g.declaration(ty, storage);
                g.local(&format!("l{li}"), ty);
            }
            g.temps(function.temps.clone());
            g.gather(&g.module.parallel_loops[site.id].pushes);
            let done_label = format!("pfor_done_{}", site.id);
            g.parallel_done = Some(done_label.clone());
            g.range(U32, first, end, |g, pfor_iter| {
                let iter_val = pfor_iter;
                g.assign(g.lp(site.index.index()), iter_val);
                g.goto(&format!("b{}", body.0));
                for (pos, &b) in site.blocks.iter().enumerate() {
                    g.label(&format!("b{}", b.0));
                    let fallthrough = site.blocks.get(pos + 1).copied();
                    g.emit_block(b, result, fallthrough);
                }
                g.label(&done_label);
            });
            g.gathered(first);
        });
    }

    /// Fills the context on the stack of the dispatcher, and returns its address.
    fn fill_parallel_context(&mut self, site: &ParallelSite<'_>) -> V {
        let ctx = self.local(&format!("pfor_ctx_{}", site.id), site.context);
        for &cap in site.captures.iter() {
            let ptr = self.addr(self.lp(cap.index()));
            self.store(self.member(ctx, &format!("cap_{}", cap.index())), ptr);
        }
        for name in &site.loans {
            let loan = self.get(name);
            self.store(self.member(ctx, name), loan);
        }
        for &id in site.claims.iter() {
            let count = if let Some(&query) = self.module.buffers.columns.get(&id) {
                self.dense_count(query, true)
            } else {
                let storage = self.g(&format!("g{}", id.index()));
                self.load(self.member(storage, "count"))
            };
            let claims_ptr = self.addr(self.g(&format!("recs_claims_{}", id.index())));
            let epoch = self.call("recs_claims_begin", &[claims_ptr, count]);
            self.store(self.member(ctx, &format!("gen_{}", id.index())), epoch);
        }
        let ctx = self.addr(ctx);
        self.cast(ctx, PVOID)
    }

    pub(super) fn temps(&mut self, range: std::ops::Range<usize>) {
        let start = range.start;
        let items = range
            .map(|index| {
                let ty = self.module.ty(Temp(index));
                let ty = if self.module.views[index] {
                    let t = self.rty(ty);
                    self.ptr(t)
                } else {
                    self.declaration(ty, self.module.references[index])
                };
                Temporary::Pending(ty)
            })
            .collect();
        self.frame_mut().temps.push((start, items));
    }

    // Fused bodies can own several non-contiguous ranges of HIR temps.
    fn temporary(&self, temp: Temp) -> Temporary {
        *self
            .frame()
            .temps
            .iter()
            .rev()
            .find_map(|(start, items)| items.get(temp.0.wrapping_sub(*start)))
            .expect("declared temp")
    }

    fn set_temporary(&mut self, temp: Temp, value: Temporary) {
        *self
            .frame_mut()
            .temps
            .iter_mut()
            .rev()
            .find_map(|(start, items)| items.get_mut(temp.0.wrapping_sub(*start)))
            .unwrap() = value;
    }

    pub(super) fn temp_type(&self, temp: Temp) -> Ty {
        match self.temporary(temp) {
            Temporary::Pending(t)
            | Temporary::Scalar(V { t, .. })
            | Temporary::Place(L { t, .. }) => t,
        }
    }

    pub(super) fn put(&mut self, temp: Temp, v: V) {
        let t = self.temp_type(temp);
        if matches!(self.kind(t), Kind::Array(..) | Kind::Struct(_)) {
            let dest = self.output_slot(temp);
            self.assign(dest, v);
        } else {
            self.set_temporary(temp, Temporary::Scalar(self.convert(v, t)));
        }
    }

    pub(super) fn put_constant(&mut self, temp: Temp, value: V) {
        if self.indirect(value.t) {
            let image = self.image_place(value);
            self.set_temporary(temp, Temporary::Place(image));
        } else {
            self.put(temp, value);
        }
    }

    pub(super) fn assign_temp(&self, dest: L, input: Temp) {
        if let Temporary::Place(src) = self.temporary(input)
            && src.t == dest.t
        {
            self.copy(dest, src);
        } else {
            self.assign(dest, self.tv(input));
        }
    }

    // Multi-definition results need a join slot. A scalar whose address
    // is needed only for a particular operation spills at that use.
    pub(super) fn output_slot(&mut self, temp: Temp) -> L {
        match self.temporary(temp) {
            Temporary::Place(p) => p,
            Temporary::Pending(t) | Temporary::Scalar(V { t, .. }) => {
                let p = self.temp(t);
                self.set_temporary(temp, Temporary::Place(p));
                p
            }
        }
    }

    pub(super) fn tp(&self, temp: Temp) -> L {
        match self.temporary(temp) {
            Temporary::Place(p) => p,
            Temporary::Scalar(v) => self.spill(v),
            Temporary::Pending(_) => panic!("undefined temp {}", temp.0),
        }
    }

    pub(super) fn tv(&self, temp: Temp) -> V {
        match self.temporary(temp) {
            Temporary::Scalar(v) => v,
            _ => self.load(self.tp(temp)),
        }
    }

    /// The place of a local.
    pub(super) fn lp(&self, local: usize) -> L {
        self.var(&format!("l{local}"))
    }

    pub(super) fn emit_block(&mut self, id: BlockId, result: Type, next: Option<BlockId>) {
        let block = &self.module.blocks[id.0];
        self.steps(block.code.clone());
        if self.profile_function && matches!(block.exit, Exit::Return(_)) {
            self.profile_flush_function();
        }
        let unmoved = self.unmoved_label(id);
        let label = |to: BlockId| match &unmoved {
            Some((latch, label)) if *latch == to => label.clone(),
            _ => format!("b{}", to.0),
        };
        match block.exit {
            Exit::Jump(target) if Some(target) == next && unmoved.is_none() => {}
            Exit::Jump(target) => self.goto(&label(target)),
            Exit::Branch(cond, yes, no) => {
                let c = self.tv(cond);
                let from = self.current();
                self.branch(c, &label(yes), &label(no));
                if let Some(rare) = self.moving_side(id, yes, no) {
                    self.rarely(from, rare);
                }
            }
            Exit::StaticPresence {
                location,
                alias,
                next,
                ..
            } => {
                if let Some(at) = location {
                    self.bind_static(at, alias, Site::Flow(block.origin));
                }
                self.goto(&label(next));
            }
            Exit::EmptyScan { end, .. } => self.goto(&label(end)),
            Exit::Present {
                input,
                alias,
                yes,
                no,
                ..
            } => {
                let memo = self.memoized_presence(id.0, input, alias);
                self.present(
                    input,
                    alias,
                    &label(yes),
                    &label(no),
                    Site::Flow(block.origin),
                    memo,
                );
            }
            Exit::ScanStart { scan, next } => {
                self.scan_start(scan, next);
            }
            Exit::ScanNext { scan, row, end } => {
                self.flush_row_move(scan);
                self.scan_next(scan, row, end, id);
            }
            Exit::ParallelFor {
                loop_id,
                start,
                end,
                body,
                next,
            } => {
                self.emit_parallel_for(loop_id, start, end, body, next, result);
            }
            Exit::ParallelEnd => {
                let done = self
                    .parallel_done
                    .clone()
                    .expect("ParallelEnd inside parallel worker");
                self.goto(&done);
            }
            Exit::Return(Some(value)) if result != Type::Unit => {
                let v = self.tv(value);
                self.ret(Some(v));
            }
            Exit::Return(_) => self.ret(None),
        }
    }

    /// The stop flag shared with the signal handlers.
    pub(super) fn stop_flag(&mut self) -> V {
        let stop = self.extern_global("recs_stop", I32);
        let v = self.load(stop);
        unsafe { llvm_sys::core::LLVMSetVolatile(v.v, 1) };
        self.ne(v, self.i32(0))
    }

    pub(super) fn request_stop(&mut self) {
        let stop = self.extern_global("recs_stop", I32);
        let one = self.i32(1);
        let s = unsafe { llvm_sys::core::LLVMBuildStore(self.builder(), one.v, stop.p) };
        unsafe { llvm_sys::core::LLVMSetVolatile(s, 1) };
    }

    pub(super) fn interpolate(&mut self, out: Temp, args: &[Temp], span: Span) {
        let place = self.location(span);
        let parts = self.text_pieces(args);
        let n = self.size(args.len() as u64);
        let value = self.call("recs_join", &[parts, n, place]);
        self.put(out, value);
        for &arg in args {
            self.drop_temp(arg);
        }
    }

    pub(super) fn print(
        &mut self,
        out: Temp,
        args: &[Temp],
        newline: bool,
        interpolation: Option<Span>,
        span: Span,
    ) {
        self.services.print = true;
        let site = self.location(span);
        let interpolation = match interpolation {
            Some(span) => self.location(span),
            None => self.null(PCHAR),
        };
        let parts = self.text_pieces(args);
        let n = self.size(args.len() as u64);
        let newline = self.bool(newline);
        self.call("recs_print", &[parts, n, newline, site, interpolation]);
        for &arg in args {
            self.drop_temp(arg);
        }
        self.put(out, self.u8(0));
    }

    fn text_pieces(&mut self, args: &[Temp]) -> V {
        let piece = self.named("recs_piece");
        let array = self.array(piece, args.len() as u64);
        let parts = self.temp(array);
        for (i, &part) in args.iter().enumerate() {
            let ty = self.module.ty(part);
            let slot = self.elem(parts, self.u32(i as u64));
            let value = match ty {
                Type::String => {
                    let text = if self.module.views[part.0] {
                        let p = self.tv(part);
                        self.deref(p)
                    } else {
                        self.tp(part)
                    };
                    let data = self.load(self.member(text, "data"));
                    let length = self.load(self.member(text, "length"));
                    self.record(piece, &[("data", data), ("length", length)])
                }
                Type::Bool => {
                    let v = self.tv(part);
                    let yes = self.cstr("true");
                    let no = self.cstr("false");
                    let data = self.select(v, yes, no);
                    let length = self.select(v, self.size(4), self.size(5));
                    self.record(piece, &[("data", data), ("length", length)])
                }
                Type::Int { .. } | Type::Entity => {
                    let buffer = self.array(I8, 24);
                    let text = self.temp(buffer);
                    let text = self.decay(text);
                    let v = self.tv(part);
                    let name = if matches!(ty, Type::Int { signed: true, .. }) {
                        "recs_text_signed"
                    } else {
                        "recs_text_unsigned"
                    };
                    self.call(name, &[text, v])
                }
                Type::Duration => {
                    let buffer = self.array(I8, 24);
                    let text = self.temp(buffer);
                    let text = self.decay(text);
                    let v = self.tv(part);
                    self.call("recs_text_duration", &[text, v])
                }
                Type::Float { bits } => {
                    let buffer = self.array(I8, 328);
                    let text = self.temp(buffer);
                    let text = self.decay(text);
                    let v = self.tv(part);
                    let narrow = self.bool(bits == 32);
                    self.call("recs_text_float", &[text, v, narrow])
                }
                Type::Enum(id) => {
                    let table = self.variant_names(id.index());
                    let v = self.tv(part);
                    self.load(self.elem(table, v))
                }
                _ => unreachable!("verified text operand"),
            };
            self.store(slot, value);
        }
        self.decay(parts)
    }

    /// One constant table per formatted enum: printing a variant is one load.
    fn variant_names(&mut self, id: usize) -> L {
        let name = format!("recs_variants_{id}");
        if self.has_global(&name) {
            return self.g(&name);
        }
        let piece = self.named("recs_piece");
        let range = self.module.enum_variants[id].clone();
        let mut items = Vec::new();
        for variant in &self.module.variant_names[range.start as usize..range.end as usize] {
            let mut bytes = variant.as_bytes().to_vec();
            bytes.push(0);
            let text = self.cbytes(&bytes[..bytes.len() - 1]);
            let length = self.size(variant.len() as u64);
            items.push(self.const_struct(piece, &mut [text.v, length.v]));
        }
        let init = self.const_array(piece, &mut items);
        let ty = self.array(piece, items.len() as u64);
        let place = self.global(&name, ty, Some(init));
        self.constant(place);
        place
    }

    pub(super) fn address(&mut self, mut id: PlaceId) -> L {
        if !self.row_fields.is_empty()
            && let Some(path) = crate::native::execution::row_kernels::field_path(self.module, id)
            && let Some(&(_, place)) = self.row_fields.iter().find(|(field, _)| *field == path)
        {
            return place;
        }
        let mut path = Vec::new();
        let mut result = loop {
            match self.module.places[id.0].address {
                Address::Local(local) => {
                    let index = local.index();
                    break if self.module.storage[index] == Storage::Value {
                        self.lp(index)
                    } else {
                        let p = self.get(&format!("l{index}"));
                        self.deref(p)
                    };
                }
                Address::Global(global) => break self.g(&format!("g{}", global.index())),
                Address::Field(base, field) => {
                    path.push(Ok(field));
                    id = base;
                }
                Address::Index(base, index) => {
                    path.push(Err((index, base)));
                    id = base;
                }
            }
        };
        for step in path.into_iter().rev() {
            result = match step {
                Ok(field) => self.member(result, &format!("m{}", field.index())),
                Err((index, base)) => {
                    let i = self.tv(index);
                    if matches!(self.module.places[base.0].ty, Type::Buffer(_)) {
                        // An assignment RHS can change the length after the LHS check.
                        let span = self.module.places[base.0].span;
                        if self.checks_indices()
                            && self.dense_buffer(base).is_none()
                            && self.parallel_done.is_none()
                        {
                            self.check_buffer_index(
                                self.load(self.member(result, "count")),
                                i,
                                span,
                            );
                        }
                        let dense = self.dense_buffer(base).is_some();
                        let element = self.elem(self.member(result, "base"), i);
                        if dense {
                            element
                        } else {
                            element.tagged(Tag::Element)
                        }
                    } else {
                        self.elem(result, i)
                    }
                }
            };
        }
        result.tagged(Tag::Value)
    }

    fn invalidate_table(&mut self, id: crate::syntax::ast::DeclId) {
        if self.module.buffers.versioned.contains(&id.index()) {
            self.store(
                self.g(&format!("partition_stamp_{}", id.index())),
                self.u64(0),
            );
        }
    }

    pub(super) fn invalidate_place(&mut self, mut place: PlaceId) {
        if self.parallel_done.is_some() || self.module.buffers.versioned.is_empty() {
            return;
        }
        loop {
            match self.module.places[place.0].address {
                Address::Global(id) => return self.invalidate_table(id),
                Address::Field(base, _) | Address::Index(base, _) => place = base,
                Address::Local(_) => return,
            }
        }
    }

    /// A program promises valid indices. Only `-O0` checks them, to find the
    /// place of a mistake.
    pub(super) fn checks_indices(&self) -> bool {
        self.o.opt == crate::native::Optimization::O0
    }

    /// Stop on an invalid index, at `-O0`.
    pub(super) fn check_index(&mut self, outside: V, message: &str, span: Span) {
        if self.checks_indices() {
            self.fail_if(outside, "N111", message, span);
        }
    }

    pub(super) fn check_buffer_index(&mut self, count: V, index: V, span: Span) {
        self.check_index(self.ge(index, count), "buffer index out of bounds", span);
    }

    pub(super) fn buffer_op(
        &mut self,
        out: Temp,
        base: PlaceId,
        op: crate::ir::BufferOp,
        arguments: [Option<Temp>; 2],
        span: Span,
    ) {
        use crate::ir::BufferOp;
        let [first, second] = arguments;
        if op == BufferOp::Push
            && let Address::Global(id) = self.module.places[base.0].address
            && let Some(&(_, part)) = self.gathering.iter().find(|(buffer, _)| *buffer == id)
        {
            let count = self.member(part, "count");
            let capacity = self.member(part, "capacity");
            let data = self.member(part, "base");
            let value = self.tv(first.expect("element"));
            let length = self.load(count);
            let needed = self.add(length, self.u32(1));
            self.grow_buffer(data, capacity, needed, span);
            let slot = self.elem(data, length);
            self.assign(slot, value);
            self.assign(count, needed);
            self.put(out, self.u8(0));
            return;
        }
        if op.writes() && op != BufferOp::Reserve {
            self.invalidate_place(base);
            self.persist_table(base, if op == BufferOp::Push { 0 } else { u64::MAX });
        }
        if op.writes() {
            let dirty = self.store_dirty(base);
            if dirty != 0 {
                self.mark_dirty(dirty.into());
            }
            self.mark_mesh(base);
        }
        let buffer = self.address(base);
        let metadata = self
            .dense_buffer(base)
            .map_or(buffer, |query| self.dense_entities(query));
        let count = self.member(metadata, "count");
        let capacity = self.member(metadata, "capacity");
        let data = self.member(buffer, "base");
        let value = match op {
            BufferOp::CheckedEnd => {
                let end = self.tv(first.expect("exclusive end"));
                let length = self.load(count);
                self.check_index(self.gt(end, length), "buffer range out of bounds", span);
                end
            }
            BufferOp::Count => self.load(count),
            BufferOp::Capacity => self.load(capacity),
            BufferOp::Clear => {
                self.assign(count, self.u32(0));
                self.u8(0)
            }
            BufferOp::Truncate => {
                let requested = self.tv(first.expect("length"));
                let old = self.load(count);
                self.assign(count, self.select(self.lt(requested, old), requested, old));
                self.u8(0)
            }
            BufferOp::Resize => {
                let needed = self.tv(first.expect("length"));
                let value = self.tv(second.expect("element"));
                let old = self.load(count);
                self.grow_buffer(data, capacity, needed, span);
                self.range(U32, old, needed, |g, i| {
                    g.assign(g.elem(data, i), value);
                });
                self.assign(count, needed);
                self.u8(0)
            }
            BufferOp::Fill => {
                let value = self.tv(first.expect("element"));
                let length = self.load(count);
                self.range(U32, self.u32(0), length, |g, i| {
                    g.assign(g.elem(data, i), value);
                });
                self.u8(0)
            }
            BufferOp::Reserve => {
                let needed = self.tv(first.expect("capacity"));
                self.grow_buffer(data, capacity, needed, span);
                self.u8(0)
            }
            BufferOp::Push | BufferOp::Insert => {
                let length = self.load(count);
                let value = if op == BufferOp::Push { first } else { second };
                let value = self.tv(value.expect("element"));
                let at = if op == BufferOp::Push {
                    length
                } else {
                    let at = self.tv(first.expect("index"));
                    self.check_index(self.gt(at, length), "buffer index out of bounds", span);
                    at
                };
                let needed = self.add(length, self.u32(1));
                if !self.module.buffers.reserved.contains(&out.0) {
                    let available = self.load(capacity);
                    self.if_(self.eq(length, available), |g| {
                        g.fail_if(
                            g.eq(length, g.u32(u32::MAX.into())),
                            "N107",
                            "buffer length exhausted",
                            span,
                        );
                        g.grow_buffer_now(data, capacity, needed, span);
                    });
                }
                if op == BufferOp::Insert {
                    let next = self.add(at, self.u32(1));
                    let tail = self.sub(length, at);
                    self.move_elements(data, at, next, tail);
                }
                let slot = self.elem(data, at);
                self.assign(slot, value);
                self.assign(count, needed);
                self.u8(0)
            }
            BufferOp::Append => {
                // The source can be this buffer: its elements are found again
                // after the growth.
                let source = self.deref(self.tv(first.expect("source")));
                let more = self.load(self.member(source, "count"));
                let length = self.load(count);
                let needed = self.add(length, more);
                self.fail_if(
                    self.lt(needed, length),
                    "N107",
                    "buffer length exhausted",
                    span,
                );
                self.grow_buffer(data, capacity, needed, span);
                self.if_(self.ne(more, self.u32(0)), |g| {
                    let from = g.load(g.member(source, "base"));
                    let to = g.addr(g.elem(data, length));
                    let size = g.size_of(g.pointee(data.t));
                    let bytes = g.mul(g.cast(more, SIZE), g.size(size));
                    g.memcpy(to, g.cast(from, PVOID), bytes);
                });
                self.assign(count, needed);
                self.u8(0)
            }
            BufferOp::Remove | BufferOp::SwapRemove => {
                let at = self.tv(first.expect("index"));
                let length = self.load(count);
                self.check_buffer_index(length, at, span);
                let last = self.sub(length, self.u32(1));
                if op == BufferOp::Remove {
                    let next = self.add(at, self.u32(1));
                    let tail = self.sub(last, at);
                    self.move_elements(data, next, at, tail);
                } else {
                    let from = self.load(self.elem(data, last));
                    let slot = self.elem(data, at);
                    self.assign(slot, from);
                }
                self.assign(count, last);
                self.u8(0)
            }
        };
        if op.writes() && self.module.host.writes.contains_key(&base.0) {
            self.store_signals(base.0, buffer, true, span);
        }
        self.put(out, value);
    }

    /// Tell the save that a table of a global changed.
    pub(super) fn persist_table(&mut self, place: PlaceId, length: u64) {
        if self.module.persist.fields.is_empty() {
            return;
        }
        let (Address::Global(id), path) =
            crate::native::publication::writes::root(self.module, place)
        else {
            return;
        };
        let plan = self.module.persist;
        for i in plan.parts(id, &path) {
            self.persist_mark(i, self.null(PVOID), length);
        }
    }

    /// Give a buffer room for `needed` elements.
    fn grow_buffer(&mut self, data: L, capacity: L, needed: V, span: Span) {
        let available = self.load(capacity);
        self.if_(self.gt(needed, available), |g| {
            g.grow_buffer_now(data, capacity, needed, span);
        });
    }

    fn grow_buffer_now(&mut self, data: L, capacity: L, needed: V, span: Span) {
        let available = self.load(capacity);
        let size = self.size_of(self.pointee(data.t));
        let pointer = self.load(data);
        let site = self.location(span);
        let limit = self.size((u32::MAX as u64).min(i64::MAX as u64 / size));
        let next = self.call(
            "recs_capacity",
            &[self.cast(available, SIZE), self.cast(needed, SIZE), limit],
        );
        let next = self.cast(next, U32);
        let grown = self.call(
            "recs_buffer_grow",
            &[pointer, available, next, self.size(size), site],
        );
        self.assign(data, grown);
        self.assign(capacity, next);
    }

    /// Move `length` elements inside a buffer. The ranges can overlap.
    fn move_elements(&mut self, data: L, from: V, to: V, length: V) {
        self.if_(self.ne(length, self.u32(0)), |g| {
            let from = g.addr(g.elem(data, from));
            let to = g.addr(g.elem(data, to));
            let size = g.size_of(g.pointee(data.t));
            let bytes = g.mul(g.cast(length, SIZE), g.size(size));
            g.memmove(to, from, bytes);
        });
    }

    /// The C type of a RECS type.
    pub(super) fn rty(&mut self, ty: Type) -> Ty {
        match ty {
            Type::Unit | Type::Enum(_) => U8,
            Type::Bool => BOOL,
            Type::AudioClip
            | Type::AvatarModel
            | Type::AnimationClip
            | Type::MeshFile
            | Type::Texture => U32,
            Type::String => self.named("recs_string"),
            Type::Duration | Type::Entity => U64,
            Type::Int { signed, bits } => self.int_ty(bits, signed),
            Type::Float { bits: 32 } => F32,
            Type::Float { .. } => F64,
            Type::Simd { lanes: 4 } => F32X4,
            Type::Simd { .. } => F32X8,
            Type::Record(id) => {
                let name = format!("recs_r{}", id.index());
                if self.has_struct(&name) {
                    return self.named(&name);
                }
                let members = self.module.records[id.index()].clone();
                let mut fields = Vec::new();
                for raw in members.clone() {
                    let field = self.rty(self.module.field_types[raw as usize]);
                    fields.push((format!("m{raw}"), field));
                }
                if fields.is_empty() {
                    fields.push(("unit".into(), U8));
                }
                let fields: Vec<_> = fields.iter().map(|(n, t)| (n.as_str(), *t)).collect();
                let raw = self.o.records[id.index()];
                self.raw_struct(&name, &fields, raw)
            }
            Type::Array(id) => {
                let array = self.module.layouts.arrays[id.index()];
                let element = self.rty(array.element);
                self.array(element, array.length.into())
            }
            Type::Buffer(id) => {
                let element = self.rty(self.module.layouts.arrays[id.index()].element);
                let pointer = self.ptr(element);
                self.struct_ty(
                    &format!("buffer{}", id.index()),
                    &[("base", pointer), ("count", U32), ("capacity", U32)],
                )
            }
            Type::Error => unreachable!("verified C type"),
        }
    }

    pub(super) fn declaration(&mut self, ty: Type, storage: Storage) -> Ty {
        let ty = self.rty(ty);
        match storage {
            Storage::Value => ty,
            Storage::Shared | Storage::Exclusive => self.ptr(ty),
        }
    }

    pub(super) fn location(&mut self, span: Span) -> V {
        let text = super::super::location_text(self.source, &self.lines, span);
        self.cstr(&text)
    }

    /// Retain an owned value in place.
    pub(super) fn retain_value(&mut self, ty: Type, value: L) {
        if self.module.layouts.get(ty).owned {
            let name = self.helper("retain", ty);
            let arg = self.helper_arg(ty, value);
            self.call(&name, &[arg]);
        }
    }

    pub(super) fn drop_temp(&mut self, temp: Temp) {
        if !self.module.views[temp.0] && self.module.layouts.get(self.module.ty(temp)).owned {
            self.drop_value(self.module.ty(temp), self.tp(temp));
        }
    }

    pub(super) fn drop_value(&mut self, ty: Type, value: L) {
        if self.module.layouts.get(ty).owned {
            let name = self.helper("drop", ty);
            let arg = self.helper_arg(ty, value);
            self.call(&name, &[arg]);
        }
    }

    /// Records, arrays and buffers pass by address; strings by value.
    pub(super) fn helper_arg(&mut self, ty: Type, value: L) -> V {
        if matches!(ty, Type::Record(_) | Type::Array(_) | Type::Buffer(_)) {
            self.addr(value)
        } else {
            self.load(value)
        }
    }

    fn stem(ty: Type) -> String {
        match ty {
            Type::String => "string".into(),
            Type::Record(id) => format!("r{}", id.index()),
            Type::Array(id) => format!("a{}", id.index()),
            Type::Buffer(id) => format!("b{}", id.index()),
            _ => unreachable!("scalar helper"),
        }
    }

    /// Define `recs_{action}_{stem}` on first use.
    pub(super) fn helper(&mut self, action: &str, ty: Type) -> String {
        let name = format!("recs_{action}_{}", Self::stem(ty));
        if !self.services.helpers.insert(name.clone()) {
            return name;
        }
        let c = self.rty(ty);
        // A shared helper per record keeps nested UI themes proportional
        // to the number of fields declared, even with repeated subrecords.
        let derived = action == "derived_equal";
        let flags = if self.module.layouts.get(ty).size > 128 {
            attr::NOINLINE
        } else {
            attr::INLINE
        };
        match ty {
            Type::String => {
                let string = c;
                match action {
                    "retain" => {
                        self.func(&name, VOID, &[string], attr::INLINE);
                        self.define(&name, |g, [value]| {
                            let value = g.spill(value);
                            let refs = g.load(g.member(value, "refs"));
                            let some = g.ne(refs, g.null(refs.t));
                            g.if_(some, |g| {
                                g.inc(g.deref(refs));
                            });
                        });
                    }
                    "drop" => {
                        self.func(&name, VOID, &[string], attr::INLINE);
                        self.define(&name, |g, [value]| {
                            let value = g.spill(value);
                            let refs = g.load(g.member(value, "refs"));
                            let some = g.ne(refs, g.null(refs.t));
                            g.if_(some, |g| {
                                let left = g.dec(g.deref(refs));
                                let last = g.eq(left, g.size(0));
                                g.if_(last, |g| {
                                    g.call("free", &[refs]);
                                });
                            });
                        });
                    }
                    _ => {
                        self.func(&name, BOOL, &[string, string], attr::INLINE);
                        self.define(&name, |g, [left, right]| {
                            let left = g.spill(left);
                            let right = g.spill(right);
                            let a = g.load(g.member(left, "length"));
                            let b = g.load(g.member(right, "length"));
                            let same = g.eq(a, b);
                            g.if_(g.not(same), |g| {
                                let no = g.bool(false);
                                g.ret(Some(no));
                            });
                            let x = g.load(g.member(left, "data"));
                            let y = g.load(g.member(right, "data"));
                            let alias = g.eq(x, y);
                            g.if_(alias, |g| {
                                let yes = g.bool(true);
                                g.ret(Some(yes));
                            });
                            let order = g.call("memcmp", &[x, y, a]);
                            let equal = g.eq(order, g.i32(0));
                            g.ret(Some(equal));
                        });
                    }
                }
            }
            // A copy owns its elements: retaining the header duplicates them.
            Type::Buffer(id) => {
                let element = self.module.layouts.arrays[id.index()].element;
                let size = self.module.layouts.get(element).size;
                let pointer = self.ptr(c);
                self.func(&name, VOID, &[pointer], attr::INLINE);
                let retain = action == "retain";
                self.define(&name, |g, [value]| {
                    let data = g.arrow(value, "base");
                    if !retain {
                        let old = g.cast(g.load(data), PVOID);
                        g.call("free", &[old]);
                        return;
                    }
                    let old = g.cast(g.load(data), PVOID);
                    let count = g.load(g.arrow(value, "count"));
                    let copy = g.call("recs_buffer_copy", &[old, count, g.size(size)]);
                    g.assign(data, g.cast(copy, data.t));
                    g.assign(g.arrow(value, "capacity"), count);
                });
            }
            Type::Record(owner) => {
                let pointer = self.ptr(c);
                let members = self.module.records[owner.index()].clone();
                if derived || action == "equal" {
                    self.func(&name, BOOL, &[pointer, pointer], flags);
                    self.define(&name, |g, [left, right]| {
                        for raw in members {
                            let ty = g.module.field_types[raw as usize];
                            let a = g.arrow(left, &format!("m{raw}"));
                            let b = g.arrow(right, &format!("m{raw}"));
                            let equal = if derived {
                                g.derived_equal(ty, a, b)
                            } else {
                                g.equal_places(ty, a, b)
                            };
                            g.if_(g.not(equal), |g| {
                                let no = g.bool(false);
                                g.ret(Some(no));
                            });
                        }
                        let yes = g.bool(true);
                        g.ret(Some(yes));
                    });
                } else {
                    self.func(&name, VOID, &[pointer], attr::INLINE);
                    let action = action.to_owned();
                    // Nobody has seen the tables of a copy, and it has no index yet.
                    let copied = action == "retain"
                        && self
                            .module
                            .engine
                            .and_then(|engine| engine.id(Known::MeshData))
                            == Some(owner);
                    self.define(&name, |g, [value]| {
                        let mut members = members;
                        if copied {
                            members.end -= 1;
                            let index = g.arrow(value, &format!("m{}", members.end));
                            let empty = g.zero(index.t);
                            g.store(index, empty);
                            let changes = g.arrow(value, &format!("m{}", members.end - 1));
                            g.store(changes, g.u32(0x1ff01ff));
                        }
                        for raw in members {
                            let ty = g.module.field_types[raw as usize];
                            if g.module.layouts.get(ty).owned {
                                let member = g.arrow(value, &format!("m{raw}"));
                                let helper = g.helper(&action, ty);
                                let arg = g.helper_arg(ty, member);
                                g.call(&helper, &[arg]);
                            }
                        }
                    });
                }
            }
            Type::Array(id) => {
                let pointer = self.ptr(c);
                let array = self.module.layouts.arrays[id.index()];
                self.func(&name, BOOL, &[pointer, pointer], flags);
                self.define(&name, |g, [left, right]| {
                    let (left, right) = (g.deref(left), g.deref(right));
                    g.range(U32, g.u32(0), g.u32(array.length.into()), |g, i| {
                        let a = g.elem(left, i);
                        let b = g.elem(right, i);
                        let equal = if derived {
                            g.derived_equal(array.element, a, b)
                        } else {
                            g.equal_places(array.element, a, b)
                        };
                        g.if_(g.not(equal), |g| {
                            let no = g.bool(false);
                            g.ret(Some(no));
                        });
                    });
                    let yes = g.bool(true);
                    g.ret(Some(yes));
                });
            }
            _ => unreachable!("scalar helper"),
        }
        name
    }

    /// Equality of two places of `ty`.
    pub(super) fn equal_places(&mut self, ty: Type, left: L, right: L) -> V {
        match ty {
            Type::String | Type::Record(_) | Type::Array(_) => {
                let name = self.helper("equal", ty);
                let a = self.helper_arg(ty, left);
                let b = self.helper_arg(ty, right);
                self.call(&name, &[a, b])
            }
            _ => {
                let a = self.load(left);
                let b = self.load(right);
                self.eq(a, b)
            }
        }
    }

    pub(super) fn equality(&mut self, ty: Type, left: Temp, right: Temp) -> V {
        if !matches!(ty, Type::Record(_) | Type::Array(_) | Type::String)
            && !self.module.views[left.0]
            && !self.module.views[right.0]
        {
            return self.eq(self.tv(left), self.tv(right));
        }
        let place = |g: &mut Self, input: Temp| {
            if g.module.views[input.0] {
                let p = g.tv(input);
                g.deref(p)
            } else {
                g.tp(input)
            }
        };
        let a = place(self, left);
        let b = place(self, right);
        if matches!(ty, Type::Float { .. } | Type::Simd { .. }) {
            let a = self.load(a);
            let b = self.load(b);
            return self.eq(a, b);
        }
        self.equal_places(ty, a, b)
    }

    pub(super) fn prepared(&mut self, id: ConstantId, ty: Type) -> V {
        let key = (id.index(), ty);
        if let Some(&v) = self.ir.prepared.get(&key) {
            return v;
        }
        let v = self.constant_value(&self.module.constants[id.index()], ty);
        self.ir.prepared.insert(key, v);
        v
    }

    pub(super) fn constant_value(&mut self, value: &Constant, ty: Type) -> V {
        let raw = self
            .o
            .constant(self.module, ty, value)
            .unwrap_or_else(|error| panic!("constant: {error}"));
        let t = self.rty(ty);
        V { v: raw, t }
    }

    /// A constant in its memory representation, for an initializer.
    pub(super) fn const_init(&self, ty: Type, value: V) -> Value {
        if ty == Type::Bool {
            self.const_mem(value)
        } else {
            value.v
        }
    }

    pub(super) fn fail_if(&mut self, condition: V, code: &str, message: &str, span: Span) {
        let place = self.location(span);
        self.fail_at(condition, code, message, place);
    }

    pub(super) fn fail_at(&mut self, condition: V, code: &str, message: &str, place: V) {
        let code = self.cstr(code);
        let message = self.cstr(message);
        self.if_(condition, |g| {
            g.call("recs_fail", &[code, place, message]);
            g.unreachable();
        });
    }

    /// A global table from target bytes, typed as `count` elements.
    pub(super) fn table_global(
        &mut self,
        name: &str,
        element: Ty,
        bytes: &[u8],
        read_only: bool,
    ) -> L {
        self.table_image(name, element, bytes.into(), read_only)
    }

    pub(super) fn table_image(
        &mut self,
        name: &str,
        element: Ty,
        bytes: std::borrow::Cow<'_, [u8]>,
        read_only: bool,
    ) -> L {
        let size = self.size_of(element).max(1);
        let count = bytes.len() as u64 / size;
        let ty = self.array(element, count);
        let place = if bytes.len() >= 4096 {
            self.o.tables.borrow_mut().push(super::super::data::Table {
                name: name.to_owned(),
                align: self.align_of(element),
                read_only,
                bytes: bytes.into_owned(),
            });
            self.extern_global(name, ty)
        } else {
            let init = self.const_bytes(&bytes);
            self.global(name, ty, Some(init))
        };
        unsafe { llvm_sys::core::LLVMSetAlignment(place.p, self.align_of(element).max(1) as u32) };
        if read_only {
            self.constant(place);
        }
        place
    }
}
