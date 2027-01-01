//! Each step has the types, ownership and origin its HIR operation requires.
use super::*;
use crate::ir::{BufferOp, QueryId, ValueId};
use crate::native::commands::{Action, CommandId};
use crate::source::Span;

impl Verifier<'_, '_> {
    pub(super) fn steps(
        &mut self,
        range: Range<usize>,
        top: bool,
        locals: &mut impl Iterator<Item = LocalId>,
    ) -> Result {
        // Inner ranges are stored before their parent. This also rules out recursive regions.
        for index in range {
            let step = get(&self.module.steps, index)?;
            let used = &mut self.step_used[index];
            require(
                !std::mem::replace(used, true),
                "overlapping instruction ranges",
            )?;
            match &step.op {
                Op::State(out, machine, variant, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Bool
                            && value.span == step.span
                            && matches!(value.operation, Operation::Variant { state, index } if (state, index) == (*machine, *variant)),
                        "state predicate origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Current(out, machine, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == value.ty
                            && value.span == step.span
                            && matches!(value.operation, Operation::Current(state) if state == *machine),
                        "state value origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Spent(out, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Duration
                            && value.span == step.span
                            && matches!(value.operation, Operation::Spent),
                        "wall clock origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Time(out, elapsed, since, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Duration
                            && value.span == step.span
                            && matches!(value.operation, Operation::Time { elapsed: e, since: s } if e == *elapsed && s == *since),
                        "time origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Observe(out, id) => {
                    let value = get(&self.ecs.hir.values, id.index())?;
                    require(
                        self.define(*out)? == Type::Bool
                            && value.span == step.span
                            && matches!(value.operation, Operation::Changed(_)),
                        "reaction predicate origin",
                    )?;
                    self.sequence.see(Event::HostValue(*id))?;
                }
                Op::Derived(out, decl, id) => self.derived(*out, *decl, *id, step.span)?,
                Op::NoopCommand { site, out, target } => {
                    self.sequence.see(Event::Command(*site))?;
                    require(
                        self.noops.contains(site)
                            && !self.module.commands.sites.contains_key(site)
                            && step.span == crate::native::loans::span(self.ecs.hir, *site)
                            && self.take(*target)? == Type::Entity
                            && self.define(*out)? == Type::Unit,
                        "unproved no-op command",
                    )?;
                }
                Op::Command {
                    site,
                    command,
                    out,
                    target,
                    payload,
                } => self.command(*site, *command, *out, *target, payload.clone(), step.span)?,
                Op::Emit(event, args) => {
                    let record = get(&self.module.records, event.index())?;
                    let args = self.module.args.get(args.clone()).ok_or("event operands")?;
                    require(top && args.len() == record.len(), "event operand count")?;
                    for (&temp, field) in args.iter().zip(record.clone()) {
                        require(
                            self.take(temp)? == self.module.field_types[field as usize],
                            "event field type",
                        )?;
                    }
                    self.sequence.see(Event::Emit(*event, step.span))?;
                }
                Op::Stop => self.sequence.see(Event::Stop(step.span))?,
                Op::Transition(machine, variant) => self
                    .sequence
                    .see(Event::Transition(*machine, *variant, step.span))?,
                Op::Literal(out, constant) => {
                    let ty = self.define(*out)?;
                    require(constant_matches(constant, ty), "literal type")?;
                }
                Op::Prepared(out, id) => {
                    let ty = self.define(*out)?;
                    require(
                        constant_matches(get(self.module.constants, id.index())?, ty),
                        "prepared type",
                    )?;
                }
                Op::Read { out, place, old } => self.read(*out, *place, *old)?,
                Op::Borrow(out, place, site) => self.borrow(*out, *place, *site)?,
                Op::TakeField(out, from, field) => {
                    let ty = field_type(self.module, self.take(*from)?, *field)?;
                    require(self.define(*out)? == ty, "field move type")?;
                }
                Op::QueryRows {
                    out,
                    query,
                    index,
                    site,
                    ..
                } => self.query_rows(*out, *query, *index, *site)?,
                Op::Subscript(index, _) => {
                    let ty = self.take(*index)?;
                    require(matches!(ty, Type::Int { .. } | Type::Enum(_)), "index type")?;
                }
                Op::QueryIndex(out, query, entity, site) => {
                    self.sequence.see(Event::QueryIndex(*site))?;
                    require(
                        self.module.dense_queries.contains_key(query)
                            && self.take(*entity)? == Type::Entity
                            && self.define(*out)? == crate::ir::U32,
                        "query index types",
                    )?;
                }
                Op::Follow(out, entity, relation) => {
                    require(
                        self.module.relations.contains_key(&relation.index())
                            && self.take(*entity)? == Type::Entity
                            && self.define(*out)? == Type::Entity,
                        "followed relation types",
                    )?;
                }
                Op::BufferSubscript(base, index) => {
                    let place = get(&self.module.places, base.0)?;
                    require(
                        !matches!(place.address, Address::Index(..))
                            && matches!(place.ty, Type::Buffer(_)),
                        "buffer index receiver",
                    )?;
                    require(self.take(*index)? == crate::ir::U32, "buffer index type")?;
                }
                Op::ParallelClaim {
                    global: id,
                    index,
                    iter,
                    ..
                } => {
                    let entry = global(self.module, *id)?;
                    require(
                        entry.mutable
                            && matches!(entry.ty, Type::Buffer(_))
                            && self.module.ty(*index) == crate::ir::U32
                            && self.module.local_types[iter.index()] == crate::ir::U32,
                        "parallel claim types",
                    )?;
                }
                Op::Buffer {
                    out,
                    base,
                    op,
                    arguments,
                    site,
                } => self.buffer(*out, *base, *op, *arguments, *site, step.span)?,
                Op::TakeIndex(out, from, index) => match self.take(*from)? {
                    Type::Array(id) => {
                        let array = *get(&self.module.layouts.arrays, id.index())?;
                        require(
                            array.index.map_or(
                                matches!(self.module.ty(*index), Type::Int { .. }),
                                |owner| self.module.ty(*index) == Type::Enum(owner),
                            ) && self.define(*out)? == array.element,
                            "element move type",
                        )?;
                    }
                    Type::Simd { .. } => {
                        require(
                            matches!(self.module.ty(*index), Type::Int { .. })
                                && self.define(*out)? == Type::Float { bits: 32 },
                            "SIMD lane move type",
                        )?;
                    }
                    _ => return Err("indexed value type".into()),
                },
                Op::Array(out, range) => self.array(*out, range.clone())?,
                Op::Simd(out, range) => self.simd(*out, range.clone())?,
                Op::Repeat(out, item) => {
                    let Type::Array(id) = self.define(*out)? else {
                        return Err("array result type".into());
                    };
                    let element = get(&self.module.layouts.arrays, id.index())?.element;
                    require(self.take(*item)? == element, "array item type")?;
                }
                Op::Compute {
                    out,
                    scalar,
                    guard,
                    site,
                } => {
                    let ty = *get(&self.module.temps, out.0)?;
                    self.scalar(*scalar, ty, *guard, *site)?;
                    self.define(*out)?;
                    if *guard != Guard::None {
                        self.sequence.see(Event::Check(*site, step.span))?;
                    }
                }
                Op::ShortCircuit {
                    site,
                    out,
                    left,
                    right,
                    result,
                    on,
                    otherwise,
                } => {
                    require(self.take(*left)? == Type::Bool, "short-circuit input type")?;
                    let ty = self.module.ty(*out);
                    let branches = std::iter::once((right, result, *on)).chain(
                        otherwise
                            .iter()
                            .map(|(range, result)| (range, result, !*on)),
                    );
                    let parent = self.region;
                    let live = self.live;
                    for (range, result, flag) in branches {
                        self.sequence.see(Event::ShortEnter(*site, flag))?;
                        require(
                            range.end <= index && range.start < range.end,
                            "invalid conditional region",
                        )?;
                        self.region = self.module.blocks.len() + range.end;
                        self.steps(range.clone(), false, locals)?;
                        require(
                            self.take(*result)? == ty && self.live == live,
                            "conditional result or cleanup",
                        )?;
                        self.sequence.see(Event::ShortLeave(*site))?;
                    }
                    self.region = parent;
                    require(self.define(*out)? == ty, "conditional output type")?;
                }
                Op::Call(out, callee, range, site) => {
                    self.call(*out, *callee, range.clone(), *site)?
                }
                Op::Print {
                    out,
                    parts,
                    site,
                    newline,
                    interpolation,
                } => self.print(
                    *out,
                    parts.clone(),
                    *site,
                    *newline,
                    *interpolation,
                    step.span,
                )?,
                Op::Interpolate(out, range) => self.interpolate(*out, range.clone())?,
                Op::Record(out, range) => self.record(*out, range.clone())?,
                Op::Bind(local, temp) => {
                    self.sequence.see(Event::Bind(*local))?;
                    require(top, "binding in nested expression")?;
                    let ty = self.take(*temp)?;
                    self.bind_scope(*local, ty, locals)?;
                }
                Op::Store(place, temp) => {
                    self.sequence
                        .see(Event::Store(get(&self.module.places, place.0)?.origin))?;
                    require(
                        top && self.live_views == 0
                            && self.place(*place, true)? == self.take(*temp)?,
                        "store type",
                    )?;
                }
                Op::Drop(temp) => {
                    self.take(*temp)?;
                }
                Op::EndLocal(local) => {
                    require(
                        top && self.live_views == 0 && self.scope == Some(*local),
                        "cleanup order",
                    )?;
                    self.scope = self.ecs.hir.locals[local.index()].previous;
                }
            }
        }
        Ok(())
    }

    fn derived(&mut self, out: Temp, decl: DeclId, id: ValueId, span: Span) -> Result {
        let value = get(&self.ecs.hir.values, id.index())?;
        require(
            self.define(out)? == value.ty
                && value.span == span
                && matches!(value.operation, Operation::Global(global) if global == decl)
                && self
                    .module
                    .functions
                    .get(decl.index())
                    .and_then(Option::as_ref)
                    .is_some_and(|f| f.result == value.ty && f.blocks.is_empty()),
            "derived load origin",
        )?;
        self.sequence.see(Event::HostValue(id))?;
        Ok(())
    }

    fn command(
        &mut self,
        site: Site,
        command: CommandId,
        out: Option<Temp>,
        target: Option<Temp>,
        payload: Range<usize>,
        span: Span,
    ) -> Result {
        self.sequence.see(Event::Command(site))?;
        require(
            self.module.commands.sites.get(&site) == Some(&command)
                && span == crate::native::loans::span(self.ecs.hir, site),
            "command origin",
        )?;
        let plan = get(&self.module.commands.commands, command.0)?;
        let spawn = matches!(plan.action, Action::Spawn { .. });
        require(spawn == target.is_none(), "command receiver presence")?;
        if let Some(target) = target {
            require(self.take(target)? == Type::Entity, "command receiver type")?;
        }
        match out {
            Some(temp) => {
                require(
                    !matches!(plan.action, Action::Despawn)
                        && self.define(temp)? == if spawn { Type::Entity } else { Type::Unit },
                    "command result type",
                )?;
            }
            None => require(
                matches!(plan.action, Action::Despawn),
                "missing command result",
            )?,
        }
        let args = self
            .module
            .payloads
            .get(payload.clone())
            .ok_or("payload references")?;
        require(args.len() == plan.fields.len(), "payload field count")?;
        let mut fields = Vec::with_capacity(args.len());
        for &(key, temp) in args {
            require(self.take(temp)? == key.ty(), "typed payload transfer")?;
            fields.push(key);
        }
        fields.sort_unstable();
        require(
            fields
                .into_iter()
                .eq(plan.fields.iter().map(|field| field.key)),
            "payload fields differ from command plan",
        )?;
        Ok(())
    }

    fn read(&mut self, out: Temp, place: PlaceId, old: bool) -> Result {
        if old {
            self.sequence
                .see(Event::ReadOld(get(&self.module.places, place.0)?.origin))?;
        }
        let ty = self.place(place, false)?;
        let view = *get(&self.module.views, out.0)?;
        require(
            !view || (self.module.stable(place) && crate::native::lower::viewable(ty)),
            "invalid borrowed load",
        )?;
        require(
            *get(&self.module.references, out.0)? == Storage::Value
                && self.define_read(out, view)? == ty,
            "load type",
        )?;
        Ok(())
    }

    fn borrow(&mut self, out: Temp, place: PlaceId, site: ValueId) -> Result {
        self.sequence.see(Event::Borrow(site))?;
        let value = get(&self.ecs.hir.values, site.index())?;
        let Operation::Unary(op @ (Unary::Borrow | Unary::BorrowMut), input) = value.operation
        else {
            return Err("borrow origin".into());
        };
        let write = op == Unary::BorrowMut;
        let mode = if write {
            Storage::Exclusive
        } else {
            Storage::Shared
        };
        require(
            get(&self.module.places, place.0)?.origin == input,
            "borrow target origin",
        )?;
        let ty = self.place(place, write)?;
        require(
            *get(&self.module.references, out.0)? == mode
                && self.define_read(out, false)? == ty
                && ty == value.ty,
            "borrow type or mode",
        )?;
        Ok(())
    }

    fn query_rows(
        &mut self,
        out: Temp,
        query: QueryId,
        index: Option<Temp>,
        site: ValueId,
    ) -> Result {
        self.sequence.see(Event::QueryRows(site))?;
        let value = get(&self.ecs.hir.values, site.index())?;
        require(
            matches!(value.operation, Operation::QueryRows { query: expected, index: arg, .. }
                        if expected == query && arg.is_some() == index.is_some()),
            "query operation differs from HIR",
        )?;
        if let Some(index) = index {
            require(self.take(index)? == crate::ir::U32, "query index type")?;
        }
        require(self.define(out)? == value.ty, "query result type")?;
        Ok(())
    }

    fn buffer(
        &mut self,
        out: Temp,
        base: PlaceId,
        op: BufferOp,
        arguments: [Option<Temp>; 2],
        site: ValueId,
        span: Span,
    ) -> Result {
        self.sequence.see(Event::Buffer(site))?;
        if op.checks_index() {
            self.sequence
                .see(Event::Check(crate::ir::Site::Value(site), span))?;
        }
        let value = get(&self.ecs.hir.values, site.index())?;
        let place = get(&self.module.places, base.0)?;
        let Type::Buffer(id) = place.ty else {
            return Err("buffer receiver type".into());
        };
        let owner = match place.address {
            Address::Global(global) => self.module.globals[global.index()]
                .as_ref()
                .is_some_and(|global| global.mutable),
            Address::Field(..) | Address::Local(_) => true,
            _ => false,
        };
        let shape = get(&self.module.layouts.arrays, id.index())?;
        let layout = self.module.layouts.get(shape.element);
        require(
            layout.size > 0 && layout.align <= 32 && !layout.owned && owner,
            "buffer element layout or ownership",
        )?;
        let expected = op.arguments(id, shape.element);
        let mut actual = [None; 2];
        for (slot, argument) in actual.iter_mut().zip(arguments) {
            let Some(argument) = argument else { continue };
            *slot = Some(if op == BufferOp::Append {
                require(
                    *get(&self.module.references, argument.0)? == Storage::Shared,
                    "appended buffer is borrowed",
                )?;
                self.consume(argument)?
            } else {
                self.take(argument)?
            });
        }
        require(
            actual == expected
                && self.define(out)? == value.ty
                && matches!(value.operation, Operation::Buffer { base, op: expected, .. }
                            if base == place.origin && expected == op),
            "buffer operation differs from HIR",
        )?;
        Ok(())
    }

    fn array(&mut self, out: Temp, range: Range<usize>) -> Result {
        let Type::Array(id) = self.define(out)? else {
            return Err("array result type".into());
        };
        let array = *get(&self.module.layouts.arrays, id.index())?;
        let items = self.module.args.get(range).ok_or("array operands")?;
        require(items.len() == array.length as usize, "array length")?;
        for &item in items {
            require(self.take(item)? == array.element, "array item type")?;
        }
        Ok(())
    }

    fn simd(&mut self, out: Temp, range: Range<usize>) -> Result {
        let Type::Simd { lanes } = self.define(out)? else {
            return Err("SIMD result type".into());
        };
        let items = self.module.args.get(range).ok_or("SIMD operands")?;
        require(
            items.len() == 1 || items.len() == usize::from(lanes),
            "SIMD operand count",
        )?;
        for &item in items {
            require(
                self.take(item)? == Type::Float { bits: 32 },
                "SIMD lane type",
            )?;
        }
        Ok(())
    }

    fn call(&mut self, out: Temp, callee: DeclId, range: Range<usize>, site: ValueId) -> Result {
        self.sequence.see(Event::Call(site))?;
        require(
            matches!(get(&self.ecs.hir.values, site.index())?.operation,
                        Operation::Call(target, _) if target == callee),
            "call target differs from HIR",
        )?;
        require(
            self.module
                .schedule
                .publication(ecs::WorkId(callee))
                .is_none(),
            "publication owner called from inside an invocation",
        )?;
        let function = get(&self.module.functions, callee.index())?
            .as_ref()
            .ok_or("missing callee")?;
        let args = self.module.args.get(range).ok_or("call arguments")?;
        require(args.len() == function.parameters.len(), "call arity")?;
        for (&temp, param) in args.iter().zip(function.parameters.clone()) {
            require(
                *get(&self.module.references, temp.0)? == self.module.storage[param as usize]
                    && self.consume(temp)? == self.module.local_types[param as usize],
                "call argument type",
            )?;
        }
        require(self.define(out)? == function.result, "call result type")?;
        Ok(())
    }

    fn print(
        &mut self,
        out: Temp,
        parts: Range<usize>,
        site: ValueId,
        newline: bool,
        interpolation: Option<Span>,
        span: Span,
    ) -> Result {
        self.sequence.see(Event::Print(site))?;
        let hir = self.ecs.hir;
        let source = get(&hir.values, site.index())?;
        let Operation::Print {
            input,
            newline: expected,
        } = source.operation
        else {
            return Err("output site is not a print call".into());
        };
        require(expected == newline && source.span == span, "output site")?;
        let arg = get(&hir.values, input.index())?;
        let args = self.module.args.get(parts).ok_or("output operands")?;
        if let Some(fragments) = interpolation {
            let Operation::String(range) = &arg.operation else {
                return Err("output fragments require interpolation".into());
            };
            require(
                fragments == arg.span && args.len() == range.len(),
                "output fragments",
            )?;
            for (&temp, index) in args.iter().zip(range.clone()) {
                let value = &hir.values[hir.operands[index as usize].index()];
                require(self.observe(temp)? == value.ty, "output fragment type")?;
            }
        } else {
            require(
                args.len() == 1 && self.observe(args[0])? == arg.ty,
                "output argument type",
            )?;
        }
        require(self.define(out)? == Type::Unit, "output result type")?;
        Ok(())
    }

    fn interpolate(&mut self, out: Temp, range: Range<usize>) -> Result {
        let args = self
            .module
            .args
            .get(range)
            .ok_or("interpolation operands")?;
        for &temp in args {
            require(
                self.observe(temp)?.is_formattable(),
                "interpolation operand type",
            )?;
        }
        require(
            self.define(out)? == Type::String,
            "interpolation result type",
        )?;
        Ok(())
    }

    fn record(&mut self, out: Temp, range: Range<usize>) -> Result {
        let ty = self.define(out)?;
        let Type::Record(record) = ty else {
            return Err("record result type".into());
        };
        let expected = &self.module.records[record.index()];
        let fields = self.module.fields.get(range).ok_or("record operands")?;
        require(fields.len() == expected.len(), "record field count")?;
        let mut seen = vec![false; fields.len()];
        for (position, &(field, temp)) in fields.iter().enumerate() {
            let member = field_type(self.module, ty, field)?;
            // Two fields can share one value that owns nothing.
            let shared = fields[..position].iter().any(|&(_, other)| other == temp)
                && !self.module.layouts.get(member).owned;
            let given = if shared {
                self.module.ty(temp)
            } else {
                self.take(temp)?
            };
            require(
                !std::mem::replace(&mut seen[field.index() - expected.start as usize], true)
                    && given == member,
                "duplicate field or field operand type",
            )?;
        }
        Ok(())
    }
}
