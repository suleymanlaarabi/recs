//! Functions, blocks, steps, values and ownership of the planned module.
use super::cg::*;
use super::{EMPTY, Gen, Object, Result, Value};
use llvm_sys::core::*;
use crate::ir::{AccessMode, Constant, ConstantId, Site, Type};
use crate::native::codegen::bindings::ScanClone;
use crate::native::low::*;
use crate::source::{Source, Span};
use std::collections::BTreeSet;

pub(super) const RANGE_GRAIN: u64 = 16;

/// The resource of a query membership in a read log.
pub(super) const QUERY_MEMBERSHIP: u32 = u32::MAX - 1;

#[derive(Default)]
pub(super) struct Services {
    pub engine: Option<super::engine::EngineLink>,
    pub print: bool,
    pub loan: bool,
    pub theme_checked: bool,
    helpers: BTreeSet<String>,
}

pub(super) fn emit(
    o: &Object,
    source: &Source<'_>,
    module: &Module<'_>,
    spawn_batches: super::spawn_batches::Batches,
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
        feedback_scans: &module.execution.feedback_scans,
        feedback_projections: &module.execution.feedback_projections,
        fusions: &module.execution.fusions,
        state_dispatch: &module.execution.state_dispatch,
        source,
        lines,
        features: super::super::features::Features::plan(module),
        mesh_runs: Default::default(),
        fixed_parent: None,
        max_catch_up: catch_up,
        services: Services::default(),
        profile,
        profile_function: false,
        deferred_render_changes: false,
        row_fields: Vec::new(),
        parallel_function: 0,
        parallel_done: None,
        parallel_blocks: Default::default(),
    };
    g.runtime_types();
    g.program();
    Ok(g.services.engine)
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
            .any(|global| matches!(global.ty, Type::Buffer(_)))
        {
            self.runtime("recs_buffer_grow", PVOID, &[PVOID, U32, U32, size, PCHAR]);
        }
        self.runtime("recs_capacity", size, &[size, size, size]);
        self.runtime("recs_print", VOID, &[ppiece, size, BOOL, PCHAR, PCHAR]);
        self.runtime("recs_join", string, &[ppiece, size, PCHAR]);
        self.runtime("recs_text_unsigned", piece, &[pchar, U64]);
        self.runtime("recs_text_signed", piece, &[pchar, I64]);
        self.runtime("recs_text_duration", piece, &[pchar, U64]);
        self.runtime("recs_text_float", piece, &[pchar, F64, BOOL]);
        self.runtime("recs_seconds", F64, &[U64]);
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
                &[PVOID, U32, U32, PVOID, PVOID, U32, U32, PVOID, U32, U32, PVOID, PVOID],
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
        self.profile_declarations();
        self.engine_runtime();
        if self.module.host.uses_subscriptions() {
            self.derived_reads();
        }
        self.tween_storage();
        self.feedback_storage();
        if self.module.world.dynamic {
            self.dynamic_storage();
        }
        self.change_runtime();
        self.world_storage();
        self.projection_storage();
        self.relation_storage();
        self.row_reaction_storage();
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
                        self.global(&format!("recs_claims_{}", g.index()), claims_ty, Some(zero.v));
                    }
                }
            }
        }
        if self.module.world.dynamic {
            self.command_helpers();
        }
        for (index, function) in self.module.functions.iter().enumerate() {
            if let Some(function) = function
                && !self.fusions.contains(index)
            {
                self.signature(index, function);
            }
        }
        self.host_storage();
        self.event_storage();
        self.dense_query_events();
        self.projection_helpers();
        let deferred_render: BTreeSet<_> = if self.profile.is_none() {
            self.module.execution.systems.values()
                .flat_map(|graph| &graph.tasks)
                .filter(|task| task.render_changes)
                .map(|task| task.work.index())
                .collect()
        } else {
            BTreeSet::new()
        };
        for (index, function) in self.module.functions.iter().enumerate() {
            let Some(function) = function else {
                continue;
            };
            if self.fusions.contains(index) {
                continue;
            }
            if let Some(profile) = &mut self.profile {
                profile.caller = Some(crate::syntax::ast::DeclId::from_index(index));
            }
            if let Some(expr) = &function.expression
                && !self.module.host.activation_handles_condition(index)
                && !self
                    .module
                    .host
                    .row_guards
                    .values()
                    .any(|&owner| owner == index)
            {
                self.expression(index, function, expr);
            }
            if !function.blocks.is_empty() {
                self.function(index, function, deferred_render.contains(&index));
            }
        }
        if let Some(profile) = &mut self.profile {
            profile.caller = None;
        }
        self.fused_functions();
        self.system_graphs();
        self.host_helpers();
        self.feedback_helpers();
        if self.module.world.dynamic {
            self.feedback_bound_value_helper();
        }
        if self.has_composition_feedback() {
            self.composition_feedback_helpers();
        }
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
            ("memberships", PVOID),
            ("membership_count", SIZE),
            ("membership_capacity", SIZE),
        ];
        let fields = if self.module.host.feedback.is_empty() {
            &fields[..7]
        } else {
            &fields[..]
        };
        let log = self.struct_ty("recs_read_log", fields);
        let plog = self.ptr(log);
        self.extern_global("recs_active_reads", plog);
        self.runtime("recs_record_read", VOID, &[plog, PVOID, SIZE]);
        self.runtime("recs_finish_reads", VOID, &[plog]);
        self.runtime("recs_begin_reads", VOID, &[plog]);
        self.runtime("recs_reads_overlap", BOOL, &[plog, PVOID, SIZE]);
        self.runtime("recs_record_membership", VOID, &[plog, U64, U32, U64]);
        self.runtime(
            "recs_record_binding",
            VOID,
            &[plog, U64, U32, U64, PVOID, SIZE],
        );
        self.runtime(
            "recs_reads_replaced_value",
            BOOL,
            &[plog, U64, U32, U64, PVOID, SIZE, SIZE],
        );
        self.runtime("recs_merge_reads", VOID, &[plog, plog]);

        self.runtime("recs_drop_reads", VOID, &[plog]);
        self.runtime("recs_reads_membership", BOOL, &[plog, U64, U32, U64]);
        self.runtime("recs_ranges_overlap", BOOL, &[PVOID, SIZE, PVOID, SIZE]);
        if !self.module.host.scoped_projection_captures.is_empty() {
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
    fn record_read(&mut self, step: usize, pointer: V, ty: Ty) {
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

    /// Record a membership dependency in the active read log.
    pub(super) fn record_membership(&mut self, source: V, resource: V, target: V) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let active = self.get("recs_active_reads");
        let some = self.ne(active, self.null(active.t));
        self.if_(some, |g| {
            g.call(
                "recs_record_membership",
                &[active, source, resource, target],
            );
        });
    }

    /// The membership of a query, keyed by `id`.
    pub(super) fn record_query_membership(&mut self, id: usize) {
        let zero = self.u64(0);
        let query = self.u32(QUERY_MEMBERSHIP.into());
        let id = self.u64(id as u64);
        self.record_membership(zero, query, id);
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
        self.define(&name, &params, |g| {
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
        let event = self.module.host.handlers.get(&index);
        if let Some(&(event, local, _)) = event {
            let ty = self.rty(Type::Record(event));
            names.push(format!("l{}", local.index()));
            types.push(self.ptr(ty));
        } else if self.module.host.row_reactions.contains_key(&index) {
            names.push("recs_observe_rows".into());
            types.push(BOOL);
        }
        let mut exclusive = Vec::new();
        for local in function.parameters.clone() {
            // Derived reads may reborrow a source through its global address.
            if self.module.storage[local as usize] == Storage::Exclusive
                && self.module.host.derives.is_empty()
                && self.module.projections.is_empty()
            {
                exclusive.push(types.len());
            }
            let ty = self.module.local_types[local as usize];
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
        // Borrow checking reserves exclusive arguments for the entire call.
        // Internal parameters each occupy one slot, following any sret pointer.
        for parameter in exclusive {
            self.param_attr(f, parameter + usize::from(self.indirect(result)), "noalias");
        }
        (name, names)
    }

    pub(super) fn function_locals(&mut self, index: usize, function: &Function) {
        let inputs =
            function.parameters.len() + usize::from(self.module.host.handlers.contains_key(&index));
        for local in function.locals.iter().skip(inputs) {
            let index = local.index();
            if self.module.world_use.shared_slots.get(local) == Some(local) {
                let slot = self.named("recs_slot");
                let ty = self.ptr(slot);
                self.local(&format!("slot_{index}"), ty);
            }
            if self.module.world_use.point_fields.contains_key(local) {
                self.local(&format!("l{index}"), U32);
                continue;
            }
            if self.module.world_use.field_scan(*local).is_some() {
                continue;
            }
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
            || self.module.world_use.shared_slots.contains_key(&alias)
            || self.module.host.subscription_blocks.contains(&block)
        {
            return false;
        }
        self.module.target_presences.contains(&alias)
    }

    fn function(&mut self, index: usize, function: &Function, defer_render: bool) {
        let (name, params) = self.signature(index, function);
        let params: Vec<&str> = params.iter().map(String::as_str).collect();
        if defer_render {
            assert!(params.is_empty() && function.result == Type::Unit);
            let worker = format!("recs_render_work_{index}");
            self.func(&worker, U32, &[], 0);
            self.deferred_render_changes = true;
            self.define(&worker, &[], |g| {
                g.let_("recs_render_changes", g.u32(0));
                g.function_body(index, function);
            });
            self.deferred_render_changes = false;
            self.define(&name, &[], |g| {
                let changes = g.call(&worker, &[]);
                g.merge_render_changes(changes);
            });
            return;
        }
        self.define(&name, &params, |g| {
            g.function_body(index, function);
        });
    }

    fn function_body(&mut self, index: usize, function: &Function) {
        if self.tween_function(index, function) || self.engine_function(index, function) {
            return;
        }
        if self.hooks().count == Some(index) {
            self.runtime("recs_test_count", VOID, &[]);
            self.call("recs_test_count", &[]);
        }
        if let Some(kernel) = self.module.execution.parallel.get(&index) {
            if self.module.commands.migrates() {
                self.archetype_row_kernel(&[kernel]);
            } else {
                for &table in self.module.scans[kernel.scan].tables.iter() {
                    self.row_kernel(table, &[kernel]);
                }
            }
            // The kernels publish their own renderer flags.
            let changes = self.deferred_render_changes.then(|| self.u32(0));
            self.ret(changes);
            return;
        }
        if let Some(batch) = self.spawn_batches.remove(&index) {
            self.spawn_batch(index, batch);
            return;
        }
        if let Some(lookup) = self.module.world_use.lookups.get(&index) {
            let bytes: Vec<_> = lookup
                .slots
                .iter()
                .flat_map(|slot| slot.to_le_bytes())
                .collect();
            let slots = self.table_global(&format!("f{index}_slots"), U32, &bytes, true);
            let key = self.let_("key", self.size(0));
            for &(arg, min, width) in &lookup.axes {
                let k = self.load(key);
                let scaled = self.mul(k, self.size(width as u64));
                self.store(key, scaled);
                let l = self.get(&format!("l{}", arg.index()));
                let l = self.cast(l, I64);
                let offset = self.sub(l, self.i64(min as i64));
                let axis = self.cast(offset, U64);
                let missing = self.u64(lookup.missing);
                let outside = self.ge(axis, self.u64(width as u64));
                self.if_(outside, |g| g.ret(Some(missing)));
                let k = self.load(key);
                let sum = self.add(k, axis);
                self.store(key, sum);
            }
            let base = crate::native::world::STATIC_HANDLE_BASE;
            let k = self.load(key);
            let slot = self.load(self.elem(slots, k));
            let slot = self.cast(slot, U64);
            let handle = self.bor(self.u64(base), slot);
            self.ret(Some(handle));
            return;
        }
        self.function_locals(index, function);
        let first = if !function.scans.is_empty()
            && self
                .module
                .host
                .row_guards
                .get(&function.scans.start)
                .is_some_and(|&owner| !self.module.host.activation_handles_condition(owner))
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
        for id in function.scans.clone() {
            if let Some(count) = &self.module.world_use.scans[id].cardinality {
                for block in &count.body {
                    cloned[block.0 - function.blocks.start] = true;
                }
            }
            if self.cloned_scan(id)
                && let Some(small) = &self.module.world_use.scans[id].small
            {
                for block in &small.blocks {
                    cloned[block.0 - function.blocks.start] = true;
                }
            }
        }
        for (relative, cloned) in cloned.into_iter().enumerate() {
            if cloned {
                continue;
            }
            let index = function.blocks.start + relative;
            self.label(&format!("b{index}"));
            let next = Some(BlockId(index + 1));
            self.emit_block(BlockId(index), function.result, next, None);
        }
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
        let captures = ploop.captures.clone();
        let claims = ploop.claims.clone();
        let index_local = ploop.index;
        let body_blocks = self
            .parallel_blocks
            .get(&loop_id)
            .cloned()
            .unwrap_or_default();

        let mut field_specs: Vec<(String, Ty)> = Vec::new();
        for &cap in captures.iter() {
            let place = self.lp(cap.index());
            let ptr_ty = self.ptr(place.t);
            field_specs.push((format!("cap_{}", cap.index()), ptr_ty));
        }
        for &g in claims.iter() {
            field_specs.push((format!("gen_{}", g.index()), U64));
        }
        if field_specs.is_empty() {
            field_specs.push(("empty".into(), U8));
        }
        let field_refs: Vec<(&str, Ty)> =
            field_specs.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        let ctx_name = format!("recs_pfor_ctx_{fn_index}_{loop_id}");
        let ctx_ty = self.struct_ty(&ctx_name, &field_refs);
        let pctx_ty = self.ptr(ctx_ty);

        // A callback through the worker pool hides constant arguments from
        // LLVM. Specialize one small by-value enum at dispatch so its branches
        // fold inside the loop, even when the caller has been inlined.
        let mode = captures.iter().find_map(|cap| {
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
        let captured_set: std::collections::BTreeSet<usize> =
            captures.iter().map(|l| l.index()).collect();
        let prev_done = self.parallel_done.take();
        let prev_profile = self.profile_function;
        self.profile_function = false;
        for variant in 0..mode.map_or(1, |(_, count)| count) {
            let worker_name = format!("recs_pfor_{fn_index}_{loop_id}_{variant}");
            self.func(&worker_name, VOID, &[U32, U32, PVOID], 0);
            self.define(&worker_name, &["first", "end", "raw_ctx"], |g| {
                let ctx = g.cast(g.get("raw_ctx"), pctx_ty);
                for &cap in captures.iter() {
                    if mode.is_some_and(|(i, _)| i == cap.index()) {
                        let local = g.local(&format!("l{}", cap.index()), U8);
                        g.assign(local, g.u8(variant as u64));
                        continue;
                    }
                    let p = g.load(g.arrow(ctx, &format!("cap_{}", cap.index())));
                    let ty = g.pointee(p.t);
                    g.bind_place(&format!("l{}", cap.index()), L::new(p.v, ty));
                }
                for &id in claims.iter() {
                    let epoch = g.load(g.arrow(ctx, &format!("gen_{}", id.index())));
                    g.let_(&format!("pgen_{}", id.index()), epoch);
                }
                let inputs = function.parameters.len()
                    + usize::from(g.module.host.handlers.contains_key(&fn_index));
                for local in function.locals.iter().skip(inputs) {
                    let li = local.index();
                    if captured_set.contains(&li) {
                        continue;
                    }
                    if g.module.world_use.shared_slots.get(local) == Some(local) {
                        let slot = g.named("recs_slot");
                        let ty = g.ptr(slot);
                        g.local(&format!("slot_{li}"), ty);
                    }
                    if g.module.world_use.point_fields.contains_key(local) {
                        g.local(&format!("l{li}"), U32);
                        continue;
                    }
                    if g.module.world_use.field_scan(*local).is_some() {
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
                let done_label = format!("pfor_done_{loop_id}");
                g.parallel_done = Some(done_label.clone());
                let first = g.get("first");
                let end = g.get("end");
                g.range("pfor_iter", U32, first, end, |g| {
                    let iter_val = g.get("pfor_iter");
                    g.assign(g.lp(index_local.index()), iter_val);
                    g.goto(&format!("b{}", body.0));
                    for (pos, &b) in body_blocks.iter().enumerate() {
                        g.label(&format!("b{}", b.0));
                        let fallthrough = body_blocks.get(pos + 1).copied();
                        g.emit_block(b, result, fallthrough, None);
                    }
                    g.label(&done_label);
                });
            });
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

        // Invalidate once on the dispatcher, never concurrently per row.
        for id in &ploop.writes {
            self.invalidate_table(*id);
        }
        let ctx = self.local(&format!("pfor_ctx_{loop_id}"), ctx_ty);
        for &cap in captures.iter() {
            let ptr = self.addr(self.lp(cap.index()));
            self.store(self.member(ctx, &format!("cap_{}", cap.index())), ptr);
        }
        for &id in claims.iter() {
            let count = if let Some(&query) = self.module.buffers.columns.get(&id) {
                self.dense_count(query)
            } else {
                let storage = self.g(&format!("g{}", id.index()));
                self.load(self.member(storage, "count"))
            };
            let claims_ptr = self.addr(self.g(&format!("recs_claims_{}", id.index())));
            let epoch = self.call("recs_claims_begin", &[claims_ptr, count]);
            self.store(self.member(ctx, &format!("gen_{}", id.index())), epoch);
        }
        let s = self.tv(start);
        let e = self.tv(end);
        let ctx_ptr = self.addr(ctx);
        let raw_ctx = self.cast(ctx_ptr, PVOID);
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
                    self.u32(if claims.is_empty() { RANGE_GRAIN } else { 48 }),
                    raw_ctx,
                ],
            );
        }
        self.goto(&format!("b{}", next.0));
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

    fn temp_type(&self, temp: Temp) -> Ty {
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

    fn put_constant(&mut self, temp: Temp, value: V) {
        if self.indirect(value.t) {
            let image = self.image_place(value);
            self.set_temporary(temp, Temporary::Place(image));
        } else {
            self.put(temp, value);
        }
    }

    fn assign_temp(&self, dest: L, input: Temp) {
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

    /// The value a branch reaches: a block label, or a renamed clone.
    fn block_label(id: BlockId, clone: Option<ScanClone<'_>>) -> String {
        clone.map_or_else(|| format!("b{}", id.0), |clone| clone.label(id))
    }

    pub(super) fn emit_block(
        &mut self,
        id: BlockId,
        result: Type,
        next: Option<BlockId>,
        clone: Option<ScanClone<'_>>,
    ) {
        let block = &self.module.blocks[id.0];
        self.steps(block.code.clone());
        if self.profile_function && matches!(block.exit, Exit::Return(_)) {
            self.profile_flush_function();
        }
        let label = |id: BlockId| Self::block_label(id, clone);
        match block.exit {
            Exit::Jump(target) if Some(target) == next && clone.is_none() => {}
            Exit::Jump(target) => self.goto(&label(target)),
            Exit::Branch(cond, yes, no) => {
                let c = self.tv(cond);
                self.branch(c, &label(yes), &label(no));
            }
            Exit::StaticPresence {
                location,
                alias,
                next,
                ..
            } => {
                if let Some(at) = location {
                    if self.module.host.subscription_blocks.contains(&id.0)
                        && self.module.world.dynamic
                    {
                        let Type::Record(key) = self.module.local_types[alias.index()] else {
                            unreachable!("point record")
                        };
                        let entity = self.u64(at.handle());
                        let zero = self.u64(0);
                        self.capture_membership(entity, key.index(), zero);
                    }
                    self.bind_static(at, alias, Site::Flow(block.origin));
                    if self.module.world.dynamic && self.module.world_use.locals[alias.index()] {
                        let Type::Record(key) = self.module.local_types[alias.index()] else {
                            unreachable!()
                        };
                        let capture = self.module.host.subscription_blocks.contains(&id.0);
                        let entity = self.u64(at.handle());
                        let zero = self.u64(0);
                        let value = self.get(&format!("l{}", alias.index()));
                        self.capture_value_binding(capture, entity, key.index(), zero, value);
                    }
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
                let known_table = match (input, clone) {
                    (Presence::Scan { scan, .. }, Some(clone)) if scan == clone.scan => {
                        Some(clone.table)
                    }
                    _ => None,
                };
                if self.module.host.subscription_blocks.contains(&id.0) && self.module.world.dynamic
                {
                    match input {
                        Presence::Dynamic(entity) => {
                            let Type::Record(key) = self.module.local_types[alias.index()] else {
                                unreachable!("point record")
                            };
                            if !self.module.projections.contains_key(&key.index()) {
                                let entity = self.tv(entity);
                                let zero = self.u64(0);
                                self.capture_membership(entity, key.index(), zero);
                            }
                        }
                        Presence::Pair {
                            relation,
                            source,
                            target,
                        } => {
                            let source = self.tv(source);
                            let target = self.tv(target);
                            self.capture_membership(source, relation.index(), target);
                        }
                        Presence::Scan { scan, .. } => {
                            let Type::Record(key) = self.module.local_types[alias.index()] else {
                                unreachable!("optional query component")
                            };
                            let sources = self.var(&format!("q{scan}_virtual_sources"));
                            let row = self.get(&format!("q{scan}_row"));
                            let entity = self.load(self.elem(sources, row));
                            let zero = self.u64(0);
                            self.capture_membership(entity, key.index(), zero);
                        }
                        Presence::OptionalLocal { .. } => {}
                    }
                }
                let memo = self.memoized_presence(id.0, input, alias);
                let capture = self.module.world.dynamic
                    && self.module.host.subscription_blocks.contains(&id.0);
                self.present(
                    input,
                    alias,
                    &label(yes),
                    &label(no),
                    Site::Flow(block.origin),
                    known_table,
                    capture,
                    memo,
                );
            }
            Exit::ScanStart { scan, next } => {
                if self.feedback_scans.binary_search(&scan).is_ok() {
                    self.record_query_membership(scan);
                }
                self.scan_start(scan, next);
            }
            Exit::ScanNext { scan, row, end } => {
                if self.cloned_scan(scan)
                    && let Some(small) = &self.module.world_use.scans[scan].small
                {
                    self.small_scan(scan, small, row, end, result);
                } else {
                    self.scan_next(scan, row, end, id);
                }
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
            Exit::Return(_) if self.deferred_render_changes => {
                self.ret(Some(self.get("recs_render_changes")));
            }
            Exit::Return(_) => self.ret(None),
        }
    }

    /// Float results of `local = local op value`. These sums and products can
    /// be regrouped, which lets LLVM keep one partial result per vector lane.
    fn accumulations(&self, range: std::ops::Range<usize>) -> BTreeSet<usize> {
        let m = self.module;
        let steps = &m.steps[range];
        let local = |place: PlaceId| match m.places[place.0].address {
            Address::Local(local) if m.storage[local.index()] == Storage::Value => Some(local),
            _ => None,
        };
        let mut result = BTreeSet::new();
        for (i, step) in steps.iter().enumerate() {
            let Op::Store(place, value) = step.op else {
                continue;
            };
            let Some(target) = local(place) else { continue };
            if !matches!(m.ty(value), Type::Float { .. }) {
                continue;
            }
            for before in steps[..i].iter().rev() {
                if let Op::Compute {
                    out,
                    scalar: Scalar::Binary(op, a, b),
                    ..
                } = before.op
                    && out == value
                {
                    use crate::syntax::ast::Binary;
                    let previous = |t: Temp| {
                        steps[..i].iter().any(|s| {
                            matches!(s.op, Op::Read { out, place, .. }
                                if out == t && local(place) == Some(target))
                        })
                    };
                    let commutes = matches!(op, Binary::Add | Binary::Multiply);
                    if (commutes || op == Binary::Subtract) && previous(a)
                        || commutes && previous(b)
                    {
                        result.insert(value.0);
                    }
                    break;
                }
            }
        }
        result
    }

    fn allow_reassociation(&self, value: V) {
        use llvm_sys::{LLVMFastMathAllowReassoc, LLVMOpcode::*};
        unsafe {
            if !LLVMIsAInstruction(value.v).is_null()
                && matches!(LLVMGetInstructionOpcode(value.v), LLVMFAdd | LLVMFSub | LLVMFMul)
            {
                LLVMSetFastMathFlags(value.v, LLVMFastMathAllowReassoc);
            }
        }
    }

    pub(super) fn steps(&mut self, range: std::ops::Range<usize>) {
        let mut refreshed = Vec::new();
        let mut table_loans = Vec::new();
        let sums = self.accumulations(range.clone());
        for index in range {
            let step = &self.module.steps[index];
            // These operations can change a source, enter a different capture
            // scope, or rebind an alias. Start a new proof after each one.
            if matches!(
                step.op,
                Op::Store(..)
                    | Op::Call(..)
                    | Op::Command { .. }
                    | Op::Observe(..)
                    | Op::Derived(..)
                    | Op::ShortCircuit { .. }
                    | Op::Emit(..)
                    | Op::Transition(..)
                    | Op::Bind(..)
                    | Op::EndLocal(..)
            ) {
                refreshed.clear();
            }
            match &step.op {
                Op::Literal(out, constant) => {
                    let ty = self.module.ty(*out);
                    let value = self.constant_value(constant, ty);
                    self.put_constant(*out, value);
                }
                Op::Prepared(out, id) => {
                    let value = self.prepared(*id, self.module.ty(*out));
                    self.put_constant(*out, value);
                }
                Op::Read { out, place, .. } => {
                    if let Some((byte, mask)) = self.dense_bit(*place) {
                        let bit = self.band(self.cast(self.load(byte), U32), mask);
                        self.put(*out, self.ne(bit, self.u32(0)));
                        continue;
                    }
                    self.refresh_projection_read(*place, &mut refreshed);
                    let site = Site::Value(self.module.places[place.0].origin);
                    let place = self.address(*place);
                    let ty = self.module.ty(*out);
                    let pointer = self.addr(place);
                    self.loan_checks(site, AccessMode::Read, None, pointer, ty, false);
                    if self.module.host.dynamic_read_steps.contains(&index)
                        || self.module.host.subscription_reads.contains(&index)
                    {
                        self.record_read(index, pointer, place.t);
                    }
                    if self.module.views[out.0] {
                        self.put(*out, pointer);
                    } else if matches!(self.kind(place.t), Kind::Struct(_) | Kind::Array(..)) {
                        let target = self.output_slot(*out);
                        self.copy(target, place);
                        self.retain_value(ty, target);
                    } else {
                        self.put(*out, self.load(place));
                    }
                }
                Op::Borrow(out, place, site) => {
                    if self.module.references[out.0] == Storage::Exclusive
                        && !self.module.buffers.versioned.is_empty()
                        && self.parallel_done.is_none()
                    {
                        table_loans.push((*out, *place));
                    }
                    let target = self.address(*place);
                    let pointer = self.addr(target);
                    self.put(*out, pointer);
                    let mode = if self.module.references[out.0] == Storage::Exclusive {
                        AccessMode::Write
                    } else {
                        AccessMode::Read
                    };
                    self.loan_checks(
                        Site::Value(*site),
                        mode,
                        None,
                        pointer,
                        self.module.ty(*out),
                        false,
                    );
                    // A borrowed field reaches the callee without its ECS
                    // component type, so the callee cannot mark the store.
                    if mode == AccessMode::Write
                        && matches!(
                            self.module.places[place.0].address,
                            Address::Field(..) | Address::Index(..)
                        )
                    {
                        let dirty = self.store_dirty(*place);
                        if dirty != 0 {
                            self.mark_dirty(dirty.into());
                        }
                    }
                }
                Op::TakeField(out, base, field) => {
                    let ty = self.module.ty(*base);
                    let Type::Record(owner) = ty else {
                        unreachable!("verified field");
                    };
                    let base = self.tp(*base);
                    let member = self.member(base, &format!("m{}", field.index()));
                    let value = self.load(member);
                    self.put(*out, value);
                    for raw in self.module.records[owner.index()].clone() {
                        if raw as usize != field.index() {
                            let ty = self.module.field_types[raw as usize];
                            if self.module.layouts.get(ty).owned {
                                let member = self.member(base, &format!("m{raw}"));
                                self.drop_value(ty, member);
                            }
                        }
                    }
                }
                Op::Compute {
                    out, scalar, guard, ..
                } => {
                    self.scalar(*out, *scalar, *guard, step.span);
                    if sums.contains(&out.0) {
                        self.allow_reassociation(self.tv(*out));
                    }
                }
                Op::ShortCircuit {
                    out,
                    left,
                    on,
                    right,
                    result,
                    otherwise,
                    ..
                } => {
                    let left_value = self.tv(*left);
                    let condition = if *on {
                        left_value
                    } else {
                        self.not(left_value)
                    };
                    let (out, result, left) = (*out, *result, *left);
                    let dest = self.output_slot(out);
                    let right = right.clone();
                    let otherwise = otherwise.clone();
                    self.if_else(
                        condition,
                        |g| {
                            g.steps(right);
                            g.assign_temp(dest, result);
                        },
                        |g| {
                            let alternative = if let Some((code, result)) = otherwise {
                                g.steps(code);
                                result
                            } else {
                                left
                            };
                            g.assign_temp(dest, alternative);
                        },
                    );
                }
                Op::Call(out, func, range, site) => {
                    let args = &self.module.args[range.clone()];
                    let mut values = Vec::new();
                    let parameters = self.module.functions[func.index()]
                        .as_ref()
                        .unwrap()
                        .parameters
                        .clone();
                    for (param, &arg) in parameters.zip(args) {
                        values.push(self.tv(arg));
                        if self.module.host.projection_parameters.contains(&param) {
                            values.push(self.projection_argument(arg.0));
                        }
                    }
                    for param in self.module.loans.parameters[func.index()].clone() {
                        self.loan_argument(&mut values, *site, param);
                    }
                    let name = format!("f{}", func.index());
                    let sample = self.profile.is_some()
                        && !self.module.functions[func.index()].as_ref().unwrap().inline;
                    if sample {
                        let caller = self.profile.as_ref().and_then(|p| p.caller);
                        self.profile_begin(super::profile::Series::Function(
                            *func, step.span, caller,
                        ));
                    }
                    if self.indirect(self.temp_type(*out)) {
                        let dest = self.output_slot(*out);
                        self.call_into(&name, &values, dest);
                    } else {
                        let result = self.call(&name, &values);
                        if self.module.ty(*out) == Type::Unit {
                            self.put(*out, self.u8(0));
                        } else {
                            self.put(*out, result);
                        }
                    }
                    if sample {
                        self.profile_end();
                    }
                    // Other arguments may dispatch a partition before the
                    // callee writes through the borrowed table element.
                    for &(arg, place) in &table_loans {
                        if args.contains(&arg) {
                            self.invalidate_place(place);
                        }
                    }
                }
                Op::Print {
                    out,
                    parts,
                    newline,
                    interpolation,
                    ..
                } => {
                    self.print(
                        *out,
                        &self.module.args[parts.clone()],
                        *newline,
                        *interpolation,
                        step.span,
                    );
                }
                Op::Interpolate(out, range) => {
                    self.interpolate(*out, &self.module.args[range.clone()], step.span)
                }
                Op::TakeIndex(out, base, index) => {
                    let i = self.tv(*index);
                    if matches!(self.module.ty(*base), Type::Simd { .. }) {
                        let vec = self.tv(*base);
                        let lane = V {
                            v: unsafe {
                                LLVMBuildExtractElement(self.builder(), vec.v, i.v, EMPTY)
                            },
                            t: F32,
                        };
                        self.put(*out, lane);
                    } else {
                        let slot = self.elem(self.tp(*base), i);
                        if matches!(self.kind(slot.t), Kind::Struct(_) | Kind::Array(..)) {
                            let dest = self.output_slot(*out);
                            self.copy(dest, slot);
                        } else {
                            self.put(*out, self.load(slot));
                        }
                    }
                }
                Op::QueryIndex(out, query, entity, ..) => {
                    let index = self.dense_index(
                        *query,
                        self.tv(*entity),
                        self.module.buffers.members.get(&out.0) == Some(query),
                    );
                    self.put(*out, index);
                }
                Op::QueryRows {
                    out, query, index, ..
                } => {
                    self.query_rows(*out, *query, *index, step.span);
                }
                Op::Subscript(_, None) => {}
                Op::Subscript(index, Some(length)) => {
                    let i = self.tv(*index);
                    let i = self.cast(i, U64);
                    let outside = self.ge(i, self.u64((*length).into()));
                    self.fail_if(outside, "N111", "array index out of bounds", step.span);
                }
                Op::BufferSubscript(base, index) => {
                    if let Address::Global(id) = self.module.places[base.0].address
                        && self.module.buffers.proves_index(id, *index)
                    {
                        continue;
                    }
                    if self.module.buffers.partition_entries.contains(&index.0) {
                        // The dispatcher validated all non-sentinel entries.
                        self.fail_if(
                            self.eq(self.tv(*index), self.u32(u32::MAX.into())),
                            "N111", "buffer index out of bounds", step.span,
                        );
                        continue;
                    }
                    let count = if let Some(query) = self.dense_buffer(*base) {
                        self.dense_count(query)
                    } else {
                        let storage = self.address(*base);
                        self.load(self.member(storage, "count"))
                    };
                    self.check_buffer_index(count, self.tv(*index), step.span);
                }
                Op::ParallelClaim {
                    global,
                    index,
                    iter,
                    write,
                } => {
                    let claims = self.addr(self.g(&format!("recs_claims_{}", global.index())));
                    let idx = self.tv(*index);
                    let epoch = self.get(&format!("pgen_{}", global.index()));
                    let k = self.load(self.lp(iter.index()));
                    let site = self.location(step.span);
                    self.call("recs_claims_check", &[claims, idx, epoch, k, self.u32(*write as u64), site]);
                }
                Op::Buffer {
                    out,
                    base,
                    op,
                    argument,
                    ..
                } => {
                    self.buffer_op(*out, *base, *op, *argument, step.span);
                }
                Op::Array(out, range) => {
                    let out = self.output_slot(*out);
                    for (i, &item) in self.module.args[range.clone()].iter().enumerate() {
                        let v = self.tv(item);
                        let slot = self.elem(out, self.u32(i as u64));
                        self.assign(slot, v);
                    }
                }
                Op::Simd(out, range) => {
                    let Type::Simd { lanes } = self.module.ty(*out) else {
                        unreachable!("verified SIMD");
                    };
                    let target = self.rty(Type::Simd { lanes });
                    let args: Vec<_> = self.module.args[range.clone()]
                        .iter()
                        .map(|&item| self.tv(item))
                        .collect();
                    let raw = self.raw(target);
                    let vec = unsafe {
                        let b = self.builder();
                        if args.len() == 1 {
                            let undef = LLVMGetUndef(raw);
                            let zero = self.u32(0).v;
                            let inserted = LLVMBuildInsertElement(b, undef, args[0].v, zero, EMPTY);
                            let mut zeros = vec![zero; usize::from(lanes)];
                            let mask = LLVMConstVector(zeros.as_mut_ptr(), u32::from(lanes));
                            LLVMBuildShuffleVector(b, inserted, undef, mask, EMPTY)
                        } else {
                            let mut acc = LLVMGetUndef(raw);
                            for (i, item) in args.iter().enumerate() {
                                acc = LLVMBuildInsertElement(
                                    b,
                                    acc,
                                    item.v,
                                    self.u32(i as u64).v,
                                    EMPTY,
                                );
                            }
                            acc
                        }
                    };
                    self.put(*out, V { v: vec, t: target });
                }
                Op::Repeat(out, item) => {
                    let Type::Array(id) = self.module.ty(*out) else {
                        unreachable!("verified array");
                    };
                    let length = self.module.layouts.arrays[id.index()].length;
                    let out = self.output_slot(*out);
                    let v = self.tv(*item);
                    self.range("i", U32, self.u32(0), self.u32(length.into()), |g| {
                        let i = g.get("i");
                        g.assign(g.elem(out, i), v);
                    });
                }
                Op::Record(out, range) => {
                    let fields = &self.module.fields[range.clone()];
                    let out = self.output_slot(*out);
                    if fields.is_empty() {
                        self.assign(self.member(out, "unit"), self.u8(0));
                    }
                    for &(field, value) in fields {
                        let v = self.tv(value);
                        self.assign(self.member(out, &format!("m{}", field.index())), v);
                    }
                }
                Op::Bind(local, temp) => {
                    self.assign_temp(self.lp(local.index()), *temp);
                }
                Op::Store(place, temp) => {
                    self.invalidate_place(*place);
                    if let Some((byte, mask)) = self.dense_bit(*place) {
                        let keep = self.band(self.cast(self.load(byte), U32), self.compl(mask));
                        let bits = self.select(self.tv(*temp), mask, self.u32(0));
                        let value = self.bor(keep, bits);
                        self.assign(byte, value);
                        continue;
                    }
                    let site = Site::Value(self.module.places[place.0].origin);
                    let id = place.0;
                    let target = self.address(*place);
                    let ty = self.module.ty(*temp);
                    let pointer = self.addr(target);
                    self.loan_checks(site, AccessMode::Write, None, pointer, ty, false);
                    let dirty = self.store_dirty(PlaceId(id));
                    self.store_value(id, target, *temp, step.span, dirty);
                }
                Op::State(out, machine, variant, _) => {
                    let machine = machine.index();
                    if self.module.host.machines.contains(&machine) {
                        if self.module.host.subscription_reads.contains(&index) {
                            let zero = self.u64(0);
                            let target = self.u64(u64::from(*variant) + 1);
                            self.capture_membership(zero, machine, target);
                        }
                        let state = self.var(&format!("recs_state_{machine}"));
                        let active = self.load(self.member(state, "active"));
                        let same = self.eq(active, self.u32((*variant).into()));
                        self.put(*out, same);
                    } else {
                        let v = self.bool(*variant == 0);
                        self.put(*out, v);
                    }
                }
                Op::Time(out, _, Some(system), _) => {
                    // The last deadline is one period before the next one.
                    let id = system.index();
                    let timer = self.var(&format!("recs_timer_{id}"));
                    let deadline = self.load(self.member(timer, "deadline"));
                    let period = self.load(self.member(timer, "period"));
                    let elapsed = self.get("recs_elapsed");
                    let next = self.add(elapsed, period);
                    let late = self.le(deadline, next);
                    let since = self.sub(next, deadline);
                    let v = self.select(late, since, self.u64(0));
                    self.put(*out, v);
                }
                Op::Time(out, elapsed, None, _) => {
                    let field = if *elapsed { "elapsed" } else { "delta" };
                    let v = self.get(&format!("recs_{field}"));
                    self.put(*out, v);
                }
                Op::Observe(out, id) => {
                    if let Some(group) = self.module.host.row_observations.get(&id.index()) {
                        let row = self.get("recs_observed_row");
                        let v = self.load(self.arrow(row, &format!("pending_{group}")));
                        self.put(*out, v);
                    } else {
                        let group = self.module.host.changed[&id.index()];
                        let v = self.get(&format!("recs_eligible_{group}"));
                        self.put(*out, v);
                    }
                }
                Op::Derived(out, id, _) => self.load_derived(*out, *id),
                Op::NoopCommand { out, .. } => self.put(*out, self.u64(0)),
                Op::Command {
                    command,
                    out,
                    target,
                    payload,
                    ..
                } => self.enqueue_command(
                    *command,
                    *out,
                    *target,
                    &self.module.payloads[payload.clone()],
                    step.span,
                ),
                Op::Emit(event, args) => {
                    self.emit_event(*event, &self.module.args[args.clone()], step.span)
                }
                Op::Transition(machine, variant) => {
                    self.request_transition(*machine, *variant, step.span)
                }
                Op::Stop => self.request_stop(),
                Op::Drop(temp) => self.drop_temp(*temp),
                Op::EndLocal(id) => {
                    let local = id.index();
                    if self.module.storage[local] == Storage::Value {
                        self.drop_value(self.module.local_types[local], self.lp(local));
                    }
                }
            }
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

    fn interpolate(&mut self, out: Temp, args: &[Temp], span: Span) {
        let place = self.location(span);
        let parts = self.text_pieces(args);
        let n = self.size(args.len() as u64);
        let value = self.call("recs_join", &[parts, n, place]);
        self.put(out, value);
        for &arg in args {
            self.drop_temp(arg);
        }
    }

    fn print(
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
            && let Some(path) = crate::native::execution::fusion::field_path(self.module, id)
            && let Some(&(_, place)) = self.row_fields.iter().find(|(field, _)| *field == path)
        {
            return place;
        }
        let mut path = Vec::new();
        let mut result = loop {
            match self.module.places[id.0].address {
                Address::Local(local) => {
                    if let Some(&table) = self.module.world_use.point_fields.get(&local) {
                        let [Ok(field)] = path[..] else {
                            unreachable!("proved field access")
                        };
                        let column = self.var(&super::super::bindings::field_column(table, field));
                        let l = self.get(&format!("l{}", local.index()));
                        let row = self.sub(l, self.u32(1));
                        return self.elem(column, row);
                    }
                    if let Some(scan) = self.module.world_use.field_scan(local) {
                        let [Ok(field)] = path[..] else {
                            unreachable!("proved single-field storage access");
                        };
                        let column = self.var(&super::super::bindings::scan_field(scan, field));
                        let row = self.get(&format!("q{scan}_row"));
                        return self.elem(column, row);
                    }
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
                        if self.dense_buffer(base).is_none()
                            && !self.module.buffers.stable_shape.contains(&index.0)
                            && self.parallel_done.is_none()
                        {
                            self.check_buffer_index(
                                self.load(self.member(result, "count")),
                                i,
                                span,
                            );
                        }
                        self.elem(self.member(result, "base"), i)
                    } else {
                        self.elem(result, i)
                    }
                }
            };
        }
        result
    }

    fn invalidate_table(&mut self, id: crate::syntax::ast::DeclId) {
        if self.module.buffers.versioned.contains(&id.index()) {
            self.store(self.g(&format!("partition_stamp_{}", id.index())), self.u64(0));
        }
    }

    fn invalidate_place(&mut self, mut place: PlaceId) {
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

    fn check_buffer_index(&mut self, count: V, index: V, span: Span) {
        self.fail_if(
            self.ge(index, count),
            "N111",
            "buffer index out of bounds",
            span,
        );
    }

    fn buffer_op(
        &mut self,
        out: Temp,
        base: PlaceId,
        op: crate::ir::BufferOp,
        argument: Option<Temp>,
        span: Span,
    ) {
        use crate::ir::BufferOp;
        if matches!(op, BufferOp::Push | BufferOp::Clear | BufferOp::Truncate) {
            self.invalidate_place(base);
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
                let end = self.tv(argument.expect("exclusive end"));
                let length = self.load(count);
                self.fail_if(
                    self.gt(end, length),
                    "N111",
                    "buffer range out of bounds",
                    span,
                );
                end
            }
            BufferOp::Count => self.load(count),
            BufferOp::Capacity => self.load(capacity),
            BufferOp::Clear => {
                self.assign(count, self.u32(0));
                self.u8(0)
            }
            BufferOp::Truncate => {
                let requested = self.tv(argument.expect("length"));
                let old = self.load(count);
                self.assign(count, self.select(self.lt(requested, old), requested, old));
                self.u8(0)
            }
            BufferOp::Reserve | BufferOp::Push => {
                let value = self.tv(argument.expect("buffer argument"));
                let length = self.load(count);
                let needed = if op == BufferOp::Push {
                    self.add(length, self.u32(1))
                } else {
                    value
                };
                if !self.module.buffers.reserved.contains(&out.0) {
                    let available = self.load(capacity);
                    let grow = if op == BufferOp::Push {
                        self.eq(length, available)
                    } else {
                        self.gt(needed, available)
                    };
                    self.if_(grow, |g| {
                        if op == BufferOp::Push {
                            g.fail_if(
                                g.eq(length, g.u32(u32::MAX.into())),
                                "N107",
                                "buffer length exhausted",
                                span,
                            );
                        }
                        let size = g.size_of(g.pointee(data.t));
                        let pointer = g.load(data);
                        let site = g.location(span);
                        let limit = g.size((u32::MAX as u64).min(i64::MAX as u64 / size));
                        let next = g.call(
                            "recs_capacity",
                            &[g.cast(available, SIZE), g.cast(needed, SIZE), limit],
                        );
                        let next = g.cast(next, U32);
                        let grown = g.call(
                            "recs_buffer_grow",
                            &[pointer, available, next, g.size(size), site],
                        );
                        g.assign(data, grown);
                        g.assign(capacity, next);
                    });
                }
                if op == BufferOp::Push {
                    let slot = self.elem(data, length);
                    self.assign(slot, value);
                    self.assign(count, needed);
                }
                self.u8(0)
            }
        };
        self.put(out, value);
    }

    /// The C type of a RECS type.
    pub(super) fn rty(&mut self, ty: Type) -> Ty {
        match ty {
            Type::Unit | Type::Enum(_) => U8,
            Type::Bool => BOOL,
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

    /// Records and arrays pass by address; strings by value.
    pub(super) fn helper_arg(&mut self, ty: Type, value: L) -> V {
        if matches!(ty, Type::Record(_) | Type::Array(_)) {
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
                        self.define(&name, &["value"], |g| {
                            let value = g.var("value");
                            let refs = g.load(g.member(value, "refs"));
                            let some = g.ne(refs, g.null(refs.t));
                            g.if_(some, |g| {
                                g.inc(g.deref(refs));
                            });
                        });
                    }
                    "drop" => {
                        self.func(&name, VOID, &[string], attr::INLINE);
                        self.define(&name, &["value"], |g| {
                            let value = g.var("value");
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
                        self.define(&name, &["left", "right"], |g| {
                            let left = g.var("left");
                            let right = g.var("right");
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
            Type::Record(owner) => {
                let pointer = self.ptr(c);
                let members = self.module.records[owner.index()].clone();
                if derived || action == "equal" {
                    self.func(&name, BOOL, &[pointer, pointer], flags);
                    self.define(&name, &["left", "right"], |g| {
                        let left = g.get("left");
                        let right = g.get("right");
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
                    self.define(&name, &["value"], |g| {
                        let value = g.get("value");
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
                self.define(&name, &["left", "right"], |g| {
                    let left = g.get("left");
                    let right = g.get("right");
                    let (left, right) = (g.deref(left), g.deref(right));
                    g.range("i", U32, g.u32(0), g.u32(array.length.into()), |g| {
                        let i = g.get("i");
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

    /// `recs_fail` without a condition.
    pub(super) fn fail(&mut self, code: &str, place: V, message: &str) {
        let code = self.cstr(code);
        let message = self.cstr(message);
        self.call("recs_fail", &[code, place, message]);
        self.unreachable();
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
