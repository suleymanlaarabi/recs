//! Check that observable work stays in its source execution order.
use crate::ir::{Flow, FlowId, Hir, LocalId, Operation, Site, ValueId};
use crate::source::Span;
use crate::syntax::ast::{Assign, DeclId};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Check(Site, Span),
    Call(ValueId),
    Print(ValueId),
    Borrow(ValueId),
    Presence(ValueId),
    ShortEnter(ValueId, bool),
    ShortLeave(ValueId),
    Bind(LocalId),
    ReadOld(ValueId),
    Store(ValueId),
    HostValue(ValueId),
    QueryRows(ValueId),
    QueryIndex(ValueId),
    Buffer(ValueId),
    Transition(DeclId, u32, Span),
    Command(Site),
    Emit(DeclId, Span),
    Stop(Span),
}

enum Visit {
    Expression(ValueId),
    Operands(Range<u32>),
    Fields(u32, Range<u32>),
    Entries(Range<u32>),
    Emit(Event),
}

#[derive(Default)]
pub(super) struct Sequence {
    pending: Vec<Visit>,
    expected: Vec<Event>,
    cursor: usize,
}

impl Sequence {
    pub fn prepare(&mut self, hir: &Hir, flow: FlowId) {
        self.expected.clear();
        self.cursor = 0;
        let node = &hir.flows[flow.index()];
        let root = match node.kind {
            Flow::Evaluate(value, _) | Flow::Return(Some(value), _) => value,
            Flow::Bind(local, value, _) => {
                self.pending.push(Visit::Emit(Event::Bind(local)));
                value
            }
            Flow::Assign {
                target, op, value, ..
            } => {
                // Target indices run first, from the root outward, then the
                // old value is read, then the value is computed and stored.
                self.pending.push(Visit::Emit(Event::Store(target)));
                if node.kind.runtime_check(hir).is_some() {
                    self.pending
                        .push(Visit::Emit(Event::Check(Site::Flow(flow), node.span)));
                }
                self.pending.push(Visit::Expression(value));
                if op != Assign::Set {
                    self.pending.push(Visit::Emit(Event::ReadOld(target)));
                }
                let mut place = target;
                loop {
                    match hir.values[place.index()].operation {
                        Operation::Field(base, _) => place = base,
                        Operation::Index { base, index, .. } => {
                            self.pending.push(Visit::Expression(index));
                            place = base;
                        }
                        _ => break,
                    }
                }
                self.finish_walk(hir);
                return;
            }
            Flow::ParallelFor { start, end, .. } => {
                self.pending.push(Visit::Expression(end));
                start
            }
            Flow::Present { value, .. } => value,
            Flow::Branch { condition, .. } if hir.known_bool(condition).is_none() => condition,
            Flow::Despawn(entity, _) => {
                self.pending
                    .push(Visit::Emit(Event::Command(Site::Flow(flow))));
                entity
            }
            Flow::Stop(_) => {
                self.expected.push(Event::Stop(node.span));
                return;
            }
            Flow::Emit(event, ref args, _) => {
                self.pending
                    .push(Visit::Emit(Event::Emit(event, node.span)));
                self.pending.push(Visit::Operands(args.clone()));
                self.finish_walk(hir);
                return;
            }
            Flow::Transition(machine, variant, _) => {
                self.expected
                    .push(Event::Transition(machine, variant, node.span));
                return;
            }
            _ => return,
        };
        self.walk(hir, root);
    }

    pub fn prepare_expression(&mut self, hir: &Hir, root: ValueId) {
        self.expected.clear();
        self.cursor = 0;
        self.walk(hir, root);
    }

    fn walk(&mut self, hir: &Hir, root: ValueId) {
        self.pending.push(Visit::Expression(root));
        self.finish_walk(hir);
    }

    fn finish_walk(&mut self, hir: &Hir) {
        while let Some(visit) = self.pending.pop() {
            match visit {
                Visit::Emit(event) => self.expected.push(event),
                Visit::Operands(mut operands) => {
                    if let Some(index) = operands.next() {
                        if !operands.is_empty() {
                            self.pending.push(Visit::Operands(operands));
                        }
                        self.pending
                            .push(Visit::Expression(hir.operands[index as usize]));
                    }
                }
                Visit::Entries(mut entries) => {
                    if let Some(index) = entries.next() {
                        if !entries.is_empty() {
                            self.pending.push(Visit::Entries(entries));
                        }
                        let entry = hir.entries[index as usize];
                        self.pending.extend(entry.value.map(Visit::Expression));
                        self.key(entry.key);
                    }
                }
                Visit::Fields(first, mut fields) => {
                    if let Some(index) = fields.next() {
                        if !fields.is_empty() {
                            self.pending.push(Visit::Fields(first, fields));
                        }
                        // Two fields can share one value, computed once.
                        let (before, rest) =
                            hir.record_fields[first as usize..].split_at((index - first) as usize);
                        let value = rest[0].1;
                        if before.iter().all(|&(_, other)| other != value) {
                            self.pending.push(Visit::Expression(value));
                        }
                    }
                }
                Visit::Expression(id) => self.expression(hir, id),
            }
        }
    }

    fn expression(&mut self, hir: &Hir, id: ValueId) {
        let value = &hir.values[id.index()];
        if value.runtime_check().is_some()
            && !matches!(
                value.operation,
                Operation::Access(..)
                    | Operation::Index { .. }
                    | Operation::QueryRows { .. }
                    | Operation::Spawn(..)
                    | Operation::Add(..)
                    | Operation::Remove(..)
            )
        {
            self.pending
                .push(Visit::Emit(Event::Check(Site::Value(id), value.span)));
        }
        use Visit::Expression as Child;
        match &value.operation {
            Operation::Access(entity, key) => {
                self.pending.push(Visit::Emit(Event::Presence(id)));
                self.key(*key);
                self.pending.push(Child(*entity));
            }
            Operation::Local(_) if matches!(value.place, crate::ir::Place::Optional { .. }) => {
                self.pending.push(Visit::Emit(Event::Presence(id)));
            }
            Operation::Unary(
                crate::syntax::ast::Unary::Borrow | crate::syntax::ast::Unary::BorrowMut,
                arg,
            ) => {
                self.pending
                    .extend([Visit::Emit(Event::Borrow(id)), Child(*arg)]);
            }
            Operation::Unary(_, arg)
            | Operation::Cast(arg)
            | Operation::Field(arg, _)
            | Operation::Follow(arg, _)
            | Operation::Repeat(arg) => {
                self.pending.push(Child(*arg));
            }
            Operation::Index { base, index, .. } => {
                self.pending.extend([Child(*index), Child(*base)]);
            }
            Operation::Array(items) | Operation::Simd(items) => {
                self.pending.push(Visit::Operands(items.clone()))
            }
            Operation::Binary(_, left, right) => self.pending.extend([Child(*right), Child(*left)]),
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
                otherwise,
            } => {
                if let Some(flag) = hir.known_bool(*left) {
                    self.pending.push(Child(if flag == *evaluate_right_on {
                        *right
                    } else {
                        otherwise.unwrap_or(*left)
                    }));
                } else {
                    if let Some(otherwise) = otherwise {
                        self.pending.extend([
                            Visit::Emit(Event::ShortLeave(id)),
                            Child(*otherwise),
                            Visit::Emit(Event::ShortEnter(id, !*evaluate_right_on)),
                        ]);
                    }
                    self.pending.extend([
                        Visit::Emit(Event::ShortLeave(id)),
                        Child(*right),
                        Visit::Emit(Event::ShortEnter(id, *evaluate_right_on)),
                        Child(*left),
                    ]);
                }
            }
            Operation::Buffer { arguments, .. } => {
                self.pending.push(Visit::Emit(Event::Buffer(id)));
                self.pending
                    .extend(arguments.iter().rev().flatten().copied().map(Child));
            }
            Operation::QueryIndex { entity, .. } => {
                self.pending
                    .extend([Visit::Emit(Event::QueryIndex(id)), Child(*entity)]);
            }
            Operation::QueryRows { index, .. } => {
                self.pending.push(Visit::Emit(Event::QueryRows(id)));
                self.pending.extend(index.map(Child));
            }
            Operation::Call(_, args) => self
                .pending
                .extend([Visit::Emit(Event::Call(id)), Visit::Operands(args.clone())]),
            Operation::Print { input, .. } => self
                .pending
                .extend([Visit::Emit(Event::Print(id)), Child(*input)]),
            Operation::Builtin(_, args) | Operation::String(args) => {
                self.pending.push(Visit::Operands(args.clone()))
            }
            Operation::Changed(_)
            | Operation::Time { .. }
            | Operation::Spent
            | Operation::Variant { .. }
            | Operation::Current(_) => {
                self.pending.push(Visit::Emit(Event::HostValue(id)));
            }
            Operation::Global(decl)
                if matches!(
                    hir.declaration_info[decl.index()].kind,
                    crate::ir::DeclarationKind::Derive
                ) =>
            {
                self.pending.push(Visit::Emit(Event::HostValue(id)));
            }
            Operation::Spawn(_, entries) => self.pending.extend([
                Visit::Emit(Event::Command(Site::Value(id))),
                Visit::Entries(entries.clone()),
            ]),
            Operation::Add(entity, entry) => {
                self.pending
                    .push(Visit::Emit(Event::Command(Site::Value(id))));
                self.pending.extend(entry.value.map(Child));
                self.key(entry.key);
                self.pending.push(Child(*entity));
            }
            Operation::Remove(entity, key) => {
                self.pending
                    .push(Visit::Emit(Event::Command(Site::Value(id))));
                self.key(*key);
                self.pending.push(Child(*entity));
            }
            Operation::Record(fields) => self
                .pending
                .push(Visit::Fields(fields.start, fields.clone())),
            _ => {}
        }
    }

    fn key(&mut self, key: crate::ir::Key) {
        if let crate::ir::Key::Pair { target, .. } = key {
            self.pending.push(Visit::Expression(target));
        }
    }

    pub fn see(&mut self, event: Event) -> Result<(), String> {
        let expected = self.expected.get(self.cursor);
        if expected == Some(&event) {
            self.cursor += 1;
            Ok(())
        } else {
            Err(format!(
                "operation order: expected {expected:?}, found {event:?}"
            ))
        }
    }

    pub fn finish(&self) -> Result<(), String> {
        match self.expected.get(self.cursor) {
            None => Ok(()),
            Some(event) => Err(format!("missing ordered operation {event:?}")),
        }
    }
}
