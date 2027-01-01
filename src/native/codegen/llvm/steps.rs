//! Emission of the typed steps of a block.
use super::cg::*;
use super::{EMPTY, Gen};
use crate::ir::{AccessMode, FieldId, LocalId, Site, Type, ValueId};
use crate::native::low::*;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use llvm_sys::core::*;
use std::collections::BTreeSet;
use std::ops::Range;

impl Gen<'_> {
    pub(super) fn steps(&mut self, range: Range<usize>) {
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
                Op::Read { out, place, .. } => self.read(*out, *place, index, &mut refreshed),
                Op::Borrow(out, place, site) => self.borrow(*out, *place, *site, &mut table_loans),
                Op::TakeField(out, base, field) => self.take_field(*out, *base, *field),
                Op::Compute {
                    out, scalar, guard, ..
                } => {
                    self.scalar(*out, *scalar, *guard, step.span);
                    if sums.contains(&out.0) {
                        self.allow_reassociation(self.tv(*out));
                    }
                }
                Op::ShortCircuit { .. } => self.short_circuit(&step.op),
                Op::Call(out, func, range, site) => {
                    self.call_function(*out, *func, range.clone(), *site, step.span, &table_loans)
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
                Op::TakeIndex(out, base, index) => self.take_index(*out, *base, *index),
                Op::QueryIndex(out, query, entity, ..) => {
                    let index = self.dense_index(
                        *query,
                        self.tv(*entity),
                        self.module.buffers.members.get(&out.0) == Some(query),
                    );
                    self.put(*out, index);
                }
                Op::Follow(out, entity, relation) => {
                    let graph = self.graph(relation.index());
                    let row = self.first_pair(relation.index(), self.tv(*entity));
                    let target = self.ternary(
                        self.truth(row),
                        |g| g.pair_endpoint(graph, row, 1),
                        |g| g.u64(0),
                    );
                    self.put(*out, target);
                }
                Op::QueryRows {
                    out,
                    query,
                    index,
                    rows,
                    ..
                } => {
                    self.query_rows(*out, *query, *index, *rows, step.span);
                }
                Op::Subscript(_, None) => {}
                Op::Subscript(index, Some(length)) => {
                    if !self.checks_indices() {
                        continue;
                    }
                    let i = self.tv(*index);
                    let i = self.cast(i, U64);
                    let outside = self.ge(i, self.u64((*length).into()));
                    self.check_index(outside, "array index out of bounds", step.span);
                }
                Op::BufferSubscript(base, index) => self.buffer_subscript(*base, *index, step.span),
                Op::ParallelClaim {
                    global,
                    index,
                    iter,
                    write,
                } => self.parallel_claim(*global, *index, *iter, *write, step.span),
                Op::Buffer {
                    out,
                    base,
                    op,
                    arguments,
                    ..
                } => {
                    self.buffer_op(*out, *base, *op, *arguments, step.span);
                }
                Op::Array(out, range) => {
                    let out = self.output_slot(*out);
                    for (i, &item) in self.module.args[range.clone()].iter().enumerate() {
                        let v = self.tv(item);
                        let slot = self.elem(out, self.u32(i as u64));
                        self.assign(slot, v);
                    }
                }
                Op::Simd(out, range) => self.simd(*out, range.clone()),
                Op::Repeat(out, item) => self.repeat(*out, *item),
                Op::Record(out, range) => self.record_value(*out, range.clone()),
                Op::Bind(local, temp) => {
                    self.assign_temp(self.lp(local.index()), *temp);
                }
                Op::Store(place, temp) => self.store_place(*place, *temp, step.span),
                Op::State(out, machine, variant, _) => self.state_test(*out, *machine, *variant),
                Op::Current(out, machine, _) => self.current_state(*out, *machine),
                Op::Time(out, _, Some(system), _) => self.time_since(*out, *system),
                Op::Time(out, elapsed, None, _) => {
                    let field = if *elapsed { "elapsed" } else { "delta" };
                    let v = self.get(&format!("recs_{field}"));
                    self.put(*out, v);
                }
                Op::Spent(out, _) => {
                    let start = self.get("recs_frame_start");
                    let real = self.ne(start, self.u64(0));
                    let v = self.ternary(
                        real,
                        |g| {
                            let now = g.call("recs_now", &[]);
                            g.sub(now, start)
                        },
                        |g| g.u64(0),
                    );
                    self.put(*out, v);
                }
                Op::Observe(out, id) => self.observe_change(*out, *id),
                Op::Derived(out, id, _) => self.load_derived(*out, *id),
                Op::NoopCommand { out, .. } => self.put(*out, self.u64(0)),
                Op::Command {
                    command,
                    out,
                    target,
                    payload,
                    ..
                } => {
                    if !self.note_row_move(*command, *out) {
                        self.enqueue_command(
                            *command,
                            *out,
                            *target,
                            &self.module.payloads[payload.clone()],
                            step.span,
                        );
                    }
                }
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

    fn read(
        &mut self,
        out: Temp,
        place: PlaceId,
        index: usize,
        refreshed: &mut Vec<(usize, Option<u32>)>,
    ) {
        if let Some((byte, mask)) = self.dense_bit(place) {
            let bit = self.band(self.cast(self.load(byte), U32), mask);
            self.put(out, self.ne(bit, self.u32(0)));
            return;
        }
        self.refresh_projection_read(place, refreshed);
        let site = Site::Value(self.module.places[place.0].origin);
        let place = self.address(place);
        let ty = self.module.ty(out);
        let pointer = self.addr(place);
        self.loan_checks(site, AccessMode::Read, None, pointer, ty, false);
        if self.module.host.dynamic_read_steps.contains(&index)
            || self.module.host.subscription_reads.contains(&index)
        {
            self.record_read(index, pointer, place.t);
        }
        if self.module.views[out.0] {
            self.put(out, pointer);
        } else if matches!(self.kind(place.t), Kind::Struct(_) | Kind::Array(..)) {
            let target = self.output_slot(out);
            self.copy(target, place);
            self.retain_value(ty, target);
        } else {
            self.put(out, self.load(place));
        }
    }

    fn borrow(
        &mut self,
        out: Temp,
        place: PlaceId,
        site: ValueId,
        table_loans: &mut Vec<(Temp, PlaceId)>,
    ) {
        if self.module.references[out.0] == Storage::Exclusive
            && !self.module.buffers.versioned.is_empty()
            && self.parallel_done.is_none()
        {
            table_loans.push((out, place));
        }
        let target = self.address(place);
        let pointer = self.addr(target);
        self.put(out, pointer);
        // The callee can change the length: whole tables are dirty.
        let ty = self.module.places[place.0].ty;
        if self.module.references[out.0] == Storage::Exclusive
            && matches!(ty, Type::Buffer(_) | Type::Record(_))
            && self.module.layouts.get(ty).owned
        {
            self.persist_table(place, u64::MAX);
        }
        let mode = if self.module.references[out.0] == Storage::Exclusive {
            AccessMode::Write
        } else {
            AccessMode::Read
        };
        self.loan_checks(
            Site::Value(site),
            mode,
            None,
            pointer,
            self.module.ty(out),
            false,
        );
        if mode == AccessMode::Write
            && let Some(resource) = self.audio_write_resource(place.0)
        {
            let address = self.address(place);
            self.audio_write(resource, address);
        }
        // A borrowed field reaches the callee without its ECS
        // component type, so the callee cannot mark the store.
        if mode == AccessMode::Write
            && matches!(
                self.module.places[place.0].address,
                Address::Field(..) | Address::Index(..)
            )
        {
            let dirty = self.store_dirty(place);
            if dirty != 0 {
                self.mark_dirty(dirty.into());
            }
            self.mark_mesh(place);
        }
    }

    /// Move one field out and drop the others.
    fn take_field(&mut self, out: Temp, base: Temp, field: FieldId) {
        let ty = self.module.ty(base);
        let Type::Record(owner) = ty else {
            unreachable!("verified field");
        };
        let base = self.tp(base);
        let member = self.member(base, &format!("m{}", field.index()));
        let value = self.load(member);
        self.put(out, value);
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

    fn call_function(
        &mut self,
        out: Temp,
        func: DeclId,
        range: Range<usize>,
        site: ValueId,
        span: Span,
        table_loans: &[(Temp, PlaceId)],
    ) {
        let args = &self.module.args[range];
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
            self.loan_argument(&mut values, site, param);
        }
        let name = format!("f{}", func.index());
        let sample = self.profile.as_ref().is_some_and(|p| p.samples(func))
            && !self.module.functions[func.index()].as_ref().unwrap().inline;
        if sample {
            let caller = self.profile.as_ref().and_then(|p| p.caller);
            self.profile_begin(super::profile::Series::Function(func, span, caller));
        }
        if self.indirect(self.temp_type(out)) {
            let dest = self.output_slot(out);
            self.call_into(&name, &values, dest);
        } else {
            let result = self.call(&name, &values);
            if self.module.ty(out) == Type::Unit {
                self.put(out, self.u8(0));
            } else {
                self.put(out, result);
            }
        }
        if sample {
            self.profile_end();
        }
        // Other arguments may dispatch a partition before the
        // callee writes through the borrowed table element.
        for &(arg, place) in table_loans {
            if args.contains(&arg) {
                self.invalidate_place(place);
            }
        }
    }

    fn short_circuit(&mut self, op: &Op) {
        let Op::ShortCircuit {
            out,
            left,
            on,
            right,
            result,
            otherwise,
            ..
        } = op
        else {
            unreachable!("short-circuit step");
        };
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

    fn take_index(&mut self, out: Temp, base: Temp, index: Temp) {
        let i = self.tv(index);
        if matches!(self.module.ty(base), Type::Simd { .. }) {
            let vec = self.tv(base);
            let lane = V {
                v: unsafe { LLVMBuildExtractElement(self.builder(), vec.v, i.v, EMPTY) },
                t: F32,
            };
            self.put(out, lane);
        } else {
            let slot = self.elem(self.tp(base), i);
            if matches!(self.kind(slot.t), Kind::Struct(_) | Kind::Array(..)) {
                let dest = self.output_slot(out);
                self.copy(dest, slot);
            } else {
                self.put(out, self.load(slot));
            }
        }
    }

    fn buffer_subscript(&mut self, base: PlaceId, index: Temp, span: Span) {
        if !self.checks_indices() {
            return;
        }
        let count = if let Some(query) = self.dense_buffer(base) {
            self.dense_count(query, true)
        } else {
            let storage = self.address(base);
            self.load(self.member(storage, "count"))
        };
        self.check_buffer_index(count, self.tv(index), span);
    }

    fn parallel_claim(
        &mut self,
        global: DeclId,
        index: Temp,
        iter: LocalId,
        write: bool,
        span: Span,
    ) {
        let claims = self.addr(self.g(&format!("recs_claims_{}", global.index())));
        let idx = self.tv(index);
        let epoch = self.get(&format!("pgen_{}", global.index()));
        let k = self.load(self.lp(iter.index()));
        let site = self.location(span);
        self.call(
            "recs_claims_check",
            &[claims, idx, epoch, k, self.u32(write as u64), site],
        );
    }

    fn simd(&mut self, out: Temp, range: Range<usize>) {
        let Type::Simd { lanes } = self.module.ty(out) else {
            unreachable!("verified SIMD");
        };
        let target = self.rty(Type::Simd { lanes });
        let args: Vec<_> = self.module.args[range]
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
                    acc = LLVMBuildInsertElement(b, acc, item.v, self.u32(i as u64).v, EMPTY);
                }
                acc
            }
        };
        self.put(out, V { v: vec, t: target });
    }

    fn repeat(&mut self, out: Temp, item: Temp) {
        let Type::Array(id) = self.module.ty(out) else {
            unreachable!("verified array");
        };
        let length = self.module.layouts.arrays[id.index()].length;
        let out = self.output_slot(out);
        let v = self.tv(item);
        self.range(U32, self.u32(0), self.u32(length.into()), |g, i| {
            g.assign(g.elem(out, i), v);
        });
    }

    fn record_value(&mut self, out: Temp, range: Range<usize>) {
        let fields = &self.module.fields[range];
        let out = self.output_slot(out);
        if fields.is_empty() {
            self.assign(self.member(out, "unit"), self.u8(0));
        }
        for &(field, value) in fields {
            let v = self.tv(value);
            self.assign(self.member(out, &format!("m{}", field.index())), v);
        }
    }

    fn store_place(&mut self, place: PlaceId, temp: Temp, span: Span) {
        self.invalidate_place(place);
        if let Some((byte, mask)) = self.dense_bit(place) {
            let keep = self.band(self.cast(self.load(byte), U32), self.compl(mask));
            let bits = self.select(self.tv(temp), mask, self.u32(0));
            let value = self.bor(keep, bits);
            self.assign(byte, value);
            return;
        }
        let site = Site::Value(self.module.places[place.0].origin);
        let id = place.0;
        let target = self.address(place);
        let ty = self.module.ty(temp);
        let pointer = self.addr(target);
        self.loan_checks(site, AccessMode::Write, None, pointer, ty, false);
        let dirty = self.store_dirty(PlaceId(id));
        self.store_value(id, target, temp, span, dirty);
        self.mark_mesh(place);
    }

    fn state_test(&mut self, out: Temp, machine: DeclId, variant: u32) {
        let machine = machine.index();
        if self.module.host.machines.contains(&machine) {
            let state = self.var(&format!("recs_state_{machine}"));
            let active = self.load(self.member(state, "active"));
            let same = self.eq(active, self.u32((variant).into()));
            self.put(out, same);
        } else {
            let initial = self.module.host.initial_states[&machine];
            let v = self.bool(variant == initial);
            self.put(out, v);
        }
    }

    fn current_state(&mut self, out: Temp, machine: DeclId) {
        let v = self.state_index(machine);
        self.put(out, v);
    }

    /// The variant a state is in, as a byte.
    pub(super) fn state_index(&mut self, machine: DeclId) -> V {
        let active = if self.module.host.machines.contains(&machine.index()) {
            let state = self.var(&format!("recs_state_{}", machine.index()));
            self.load(self.member(state, "active"))
        } else {
            self.u32(self.module.host.initial_states[&machine.index()].into())
        };
        let ty = self.rty(crate::ir::Type::Int {
            signed: false,
            bits: 8,
        });
        self.cast(active, ty)
    }

    /// Time since the last deadline of `system`.
    fn time_since(&mut self, out: Temp, system: DeclId) {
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
        self.put(out, v);
    }

    fn observe_change(&mut self, out: Temp, id: ValueId) {
        if let Some(group) = self.module.host.row_observations.get(&id.index()) {
            let row = self.get("recs_observed_row");
            let v = self.load(self.arrow(row, &format!("pending_{group}")));
            self.put(out, v);
        } else {
            let group = self.module.host.changed[&id.index()];
            let v = self.get(&format!("recs_eligible_{group}"));
            self.put(out, v);
        }
    }

    /// Float results of `local = local op value`. These sums and products can
    /// be regrouped, which lets LLVM keep one partial result per vector lane.
    fn accumulations(&self, range: Range<usize>) -> BTreeSet<usize> {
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
                && matches!(
                    LLVMGetInstructionOpcode(value.v),
                    LLVMFAdd | LLVMFSub | LLVMFMul
                )
            {
                LLVMSetFastMathFlags(value.v, LLVMFastMathAllowReassoc);
            }
        }
    }
}
