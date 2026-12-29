//! Logical execution directly on ECS IR for differential tests.
pub(super) mod host;
mod projections;
pub(super) mod world;
use super::ecs;
use crate::ir::Origin;
use crate::ir::{
    AccessMode, AccessRoot, Builtin, Constant, ConstantId, DeclarationKind, EffectKind, FieldId,
    Flow, FlowId, Hir, LocalId, Operation, Place, QueryId, Site, Trigger, Type, ValueId,
};
use crate::semantic::{eval, numeric};
use crate::source::Span;
use crate::syntax::ast::{Assign, Binary, DeclId, PassMode, Unary};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Scalar(Constant),
    Entity(world::Handle),
    Record(DeclId, Vec<Value>),
    Array(Vec<Value>),
    Simd(Vec<Value>),
}

impl Value {
    fn append_text(&self, hir: &Hir, output: &mut String, ty: Type) {
        use std::fmt::Write;
        match self {
            Self::Entity(handle) => write!(output, "{}", handle.0).unwrap(),
            _ => eval::append(hir, output, self.scalar(), ty).unwrap(),
        }
    }

    fn scalar(&self) -> &Constant {
        match self {
            Self::Scalar(value) => value,
            _ => panic!("oracle expected a scalar"),
        }
    }

    fn to_constant(&self) -> Constant {
        match self {
            Self::Scalar(value) => value.clone(),
            Self::Simd(items) => {
                let lanes = |i: usize| match items[i] {
                    Self::Scalar(Constant::F32(x)) => x,
                    _ => unreachable!("SIMD lane"),
                };
                if items.len() == 4 {
                    Constant::Simd4(std::array::from_fn(lanes))
                } else {
                    Constant::Simd8(std::array::from_fn(lanes))
                }
            }
            _ => panic!("oracle expected a scalar or SIMD value"),
        }
    }

    fn from_constant(value: Constant) -> Self {
        match value {
            Constant::Simd4(lanes) => Self::Simd(
                lanes
                    .into_iter()
                    .map(|x| Self::Scalar(Constant::F32(x)))
                    .collect(),
            ),
            Constant::Simd8(lanes) => Self::Simd(
                lanes
                    .into_iter()
                    .map(|x| Self::Scalar(Constant::F32(x)))
                    .collect(),
            ),
            other => Self::Scalar(other),
        }
    }

    fn entity(&self) -> world::Handle {
        let Self::Entity(handle) = self else {
            panic!("oracle expected an entity");
        };
        *handle
    }

    fn truth(&self) -> bool {
        match self.scalar() {
            Constant::Bool(value) => *value,
            _ => panic!("oracle expected a bool"),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Fault {
    pub code: &'static str,
    pub span: Span,
}

#[derive(Default)]
struct Frame {
    call: Option<ValueId>,
    locals: HashMap<LocalId, Binding>,
    arguments: HashMap<ValueId, Address>,
    scans: HashMap<FlowId, std::vec::IntoIter<world::Row>>,
    row: Option<world::Row>,
}

enum Binding {
    Owned(Value),
    Alias(Address),
    Absent,
}
type Result<T> = std::result::Result<T, Fault>;

/// Successful publication points, in execution order. Observers select the
/// world values relevant to their fixture without copying the entire world.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Publication {
    InitialWorld,
    Hook(DeclId),
    Initialization,
    Invocation(DeclId),
    StateWave,
    EventBatch {
        handler: DeclId,
        values: std::rc::Rc<[Value]>,
    },
    EventGuards,
    Clock {
        simulation: u64,
        delta: u64,
    },
}

type Observer<'a> = Box<dyn Fn(Publication, &Machine<'a>) + 'a>;

pub(super) struct Machine<'a> {
    pub observer: Option<Observer<'a>>,
    hir: &'a Hir,
    pub stdout: String,
    pub globals: Vec<Option<Value>>,
    pub entities: world::Entities,
    pub pairs: world::Pairs,
    pub handles: world::Handles,
    commands: Vec<world::Command>,
    frames: Vec<Frame>,
    host: host::Host,
    projections: projections::Projections,
}

impl<'a> Machine<'a> {
    pub fn new(module: &ecs::Module<'a>) -> Self {
        let hir = module.hir;
        let handles = world::Handles::initial(hir);
        let globals = hir
            .declarations
            .iter()
            .zip(&hir.declaration_info)
            .map(|(declaration, info)| match info.kind {
                DeclarationKind::Global { .. } => declaration
                    .initial_value
                    .map(|id| prepared(hir, &handles, id)),
                _ => None,
            })
            .collect();
        Self {
            hir,
            observer: None,
            stdout: String::new(),
            globals,
            entities: world::initial(hir, &handles),
            pairs: world::initial_pairs(hir, &handles),
            handles,
            commands: Vec::new(),
            frames: Vec::new(),
            host: host::Host::new(hir),
            projections: projections::Projections::new(hir),
        }
    }

    pub fn state(&self, machine: DeclId) -> u32 {
        self.host.state(machine)
    }

    fn published(&self, publication: Publication) {
        if let Some(observer) = &self.observer {
            observer(publication, self);
        }
    }

    pub fn startup(&mut self, module: &ecs::Module<'_>) -> Result<()> {
        self.initialize(module)?;
        for inv in module.schedule.in_stage(crate::native::ecs::Stage::Startup) {
            self.invoke(module, inv, true)?;
        }
        Ok(())
    }

    fn call(&mut self, id: DeclId, args: Vec<Binding>, site: Option<ValueId>) -> Result<Value> {
        let decl = &self.hir.declarations[id.index()];
        let event = match decl.trigger {
            Some(Trigger::Event(_, local)) => Some(local),
            _ => None,
        };
        self.frames.push(Frame {
            call: site,
            locals: decl
                .parameters
                .clone()
                .map(LocalId)
                .chain(event)
                .zip(args)
                .collect(),
            ..Frame::default()
        });
        let result = self.body(id);
        self.frames.pop();
        result
    }

    fn frame(&self) -> &Frame {
        self.frames.last().unwrap()
    }

    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    fn body(&mut self, id: DeclId) -> Result<Value> {
        let hir = self.hir;
        let decl = &hir.declarations[id.index()];
        let flow = decl.root.expect("oracle body");
        let row_condition = match hir.flows[flow.index()].kind {
            Flow::QueryStart { query, next } if decl.query == Some(query) => {
                decl.condition.map(|condition| (next, condition))
            }
            _ => None,
        };
        self.run_flow(id, flow, row_condition)
    }

    fn run_flow(
        &mut self,
        id: DeclId,
        mut flow: FlowId,
        row_condition: Option<(FlowId, ValueId)>,
    ) -> Result<Value> {
        let hir = self.hir;
        loop {
            let node = &hir.flows[flow.index()];
            flow = match node.kind {
                Flow::End => {
                    assert!(self.frame().locals.is_empty());
                    return Ok(unit());
                }
                Flow::ParallelEnd => {
                    return Ok(unit());
                }
                Flow::ParallelFor {
                    partition: _,
                    index,
                    start,
                    end,
                    body,
                    next,
                } => {
                    let Constant::Int(from) = *self.value(start)?.scalar() else {
                        unreachable!()
                    };
                    let Constant::Int(to) = *self.value(end)?.scalar() else {
                        unreachable!()
                    };
                    let (from, to) = (from as u32, to as u32);
                    for iter in from..to {
                        self.bind(
                            index,
                            Binding::Owned(Value::Scalar(Constant::Int(i128::from(iter)))),
                        );
                        self.run_flow(id, body, None)?;
                    }
                    next
                }
                Flow::Jump(next) => next,
                Flow::Evaluate(value, next) => {
                    self.value(value)?;
                    next
                }
                Flow::Bind(local, value, next) => {
                    let value = self.value(value)?;
                    self.bind(local, Binding::Owned(value));
                    next
                }
                Flow::Assign {
                    target,
                    op,
                    value,
                    next,
                } => {
                    let place = self.address(target)?;
                    let value = if op == Assign::Set {
                        self.value(value)?
                    } else {
                        self.check(Site::Value(target), AccessMode::Read, None, &place)?;
                        let old = self.read(&place).clone();
                        let rhs = self.value(value)?;
                        let ty = hir.values[target.index()].ty;
                        binary(assign_op(op), &old, &rhs, ty, node.span)?
                    };
                    self.check(Site::Value(target), AccessMode::Write, None, &place)?;
                    // Storing an equal value changes nothing.
                    let changed = !host::equal(self.read(&place), &value);
                    self.record_write(&place, changed);
                    *self.write(&place) = value;
                    next
                }
                Flow::Branch { condition, yes, no } => {
                    if self.value(condition)?.truth() {
                        yes
                    } else {
                        no
                    }
                }
                Flow::Present {
                    value,
                    alias,
                    yes,
                    no,
                } => {
                    if let Some(address) = self.optional(value)? {
                        self.bind_alias(Site::Flow(flow), alias, address)?;
                        yes
                    } else {
                        no
                    }
                }
                Flow::QueryStart { query, next } => {
                    self.host.traverse(self.hir, query);
                    let matching = self.matching(query);
                    self.frame_mut().scans.insert(next, matching.into_iter());
                    next
                }
                Flow::QueryNext {
                    query,
                    ref locals,
                    row,
                    end,
                } => {
                    if let Some(entity) = self.frame_mut().scans.get_mut(&flow).unwrap().next() {
                        if row_condition.is_some_and(|(scan, _)| scan == flow) {
                            self.frame_mut().row = Some(entity.clone());
                        }
                        self.bind_row(Site::Flow(flow), query, locals.clone(), entity)?;
                        if let Some((scan, condition)) = row_condition
                            && scan == flow
                            && !self.value(condition)?.truth()
                        {
                            for index in locals.clone() {
                                self.frame_mut()
                                    .locals
                                    .remove(&hir.local_lists[index as usize]);
                            }
                            continue;
                        }
                        if row_condition.is_some_and(|(scan, _)| scan == flow) {
                            self.acknowledge_row(id);
                        }
                        row
                    } else {
                        end
                    }
                }
                Flow::Leave { from, until, next } => {
                    release(hir, &mut self.frame_mut().locals, Some(from), until);
                    next
                }
                Flow::Return(value, active) => {
                    let result = value
                        .map(|value| self.value(value))
                        .transpose()?
                        .unwrap_or_else(unit);
                    release(hir, &mut self.frame_mut().locals, active, None);
                    assert!(self.frame().locals.is_empty());
                    return Ok(result);
                }
                Flow::Despawn(value, next) => {
                    let entity = self.value(value)?.entity();
                    self.queue_command(world::Command::Despawn(entity));
                    next
                }
                Flow::Stop(next) => {
                    self.host.stopped = true;
                    next
                }
                Flow::Transition(state, variant, next) => {
                    self.host.request(state, variant, node.span);
                    next
                }
                Flow::Emit(event, ref args, next) => {
                    let values = args
                        .clone()
                        .map(|index| self.value(hir.operands[index as usize]))
                        .collect::<Result<Vec<_>>>()?;
                    self.host.emit(event, Value::Record(event, values));
                    next
                }
            };
        }
    }

    fn standalone(&mut self, id: ValueId) -> Result<Value> {
        self.frames.push(Frame::default());
        let result = self.value(id);
        self.frames.pop();
        result
    }

    fn value(&mut self, id: ValueId) -> Result<Value> {
        let hir = self.hir;
        let value = &hir.values[id.index()];
        let ty = value.ty;
        let fault = |code| Fault {
            code,
            span: value.span,
        };
        Ok(match &value.operation {
            Operation::Global(decl)
                if matches!(
                    hir.declaration_info[decl.index()].kind,
                    DeclarationKind::Entity
                ) =>
            {
                Value::Entity(self.handles.named(*decl))
            }
            Operation::Local(..)
            | Operation::Global(..)
            | Operation::Field(..)
            | Operation::Index { .. }
                if matches!(value.place, Place::Addressable { .. }) =>
            {
                let place = self.address(id)?;
                self.check(Site::Value(id), AccessMode::Read, None, &place)?;
                self.read_value(&place)?
            }
            Operation::Global(decl)
                if matches!(
                    hir.declaration_info[decl.index()].kind,
                    DeclarationKind::Derive
                ) =>
            {
                self.derived(*decl)?
            }
            Operation::Variant { state, index } => {
                Value::Scalar(Constant::Bool(self.host.state(*state) == *index))
            }
            Operation::Time {
                since: Some(system),
                ..
            } => Value::Scalar(Constant::Duration(self.since(*system))),
            Operation::Time { elapsed, .. } => Value::Scalar(Constant::Duration(if *elapsed {
                self.host.elapsed
            } else {
                self.host.delta
            })),
            Operation::Spent => Value::Scalar(Constant::Duration(0)),
            Operation::Changed(_) => Value::Scalar(Constant::Bool(self.pending_reaction(id))),
            Operation::Literal(Constant::Entity(decl)) => Value::Entity(self.handles.named(*decl)),
            Operation::Literal(_) if hir.values[id.index()].ty == Type::Entity => {
                Value::Entity(world::Handle(0))
            }
            Operation::Literal(value) => Value::Scalar(value.clone()),
            Operation::Default(field) => prepared(
                hir,
                &self.handles,
                hir.fields[field.index()].prepared.unwrap(),
            ),
            Operation::Field(base, field) => {
                let Value::Record(owner, mut fields) = self.value(*base)? else {
                    unreachable!("oracle field receiver");
                };
                fields.swap_remove(member(hir, owner, *field))
            }
            Operation::Index { base, index, .. } => {
                let mut items = match self.value(*base)? {
                    Value::Array(items) | Value::Simd(items) => items,
                    _ => unreachable!("oracle array or SIMD receiver"),
                };
                let index = self.element(*base, *index)?;
                items.swap_remove(index)
            }
            Operation::Array(range) => Value::Array(self.arguments(range.clone())?),
            Operation::Simd(range) => {
                let Type::Simd { lanes } = ty else {
                    unreachable!()
                };
                let items = self.arguments(range.clone())?;
                if items.len() == 1 {
                    Value::Simd(vec![items[0].clone(); usize::from(lanes)])
                } else {
                    Value::Simd(items)
                }
            }
            Operation::Repeat(item) => {
                let Type::Array(id) = ty else { unreachable!() };
                let item = self.value(*item)?;
                Value::Array(vec![item; hir.arrays[id.index()].length as usize])
            }
            Operation::Unary(op, arg) => {
                let arg = self.value(*arg)?;
                Value::from_constant(
                    numeric::unary(*op, &arg.to_constant(), ty).ok_or_else(|| fault("N101"))?,
                )
            }
            Operation::Binary(op, left, right) => {
                let ty = hir.values[left.index()].ty;
                let left = self.value(*left)?;
                let right = self.value(*right)?;
                binary(*op, &left, &right, ty, value.span)?
            }
            Operation::Cast(input) => {
                let input = self.value(*input)?;
                Value::Scalar(
                    numeric::cast_to(self.hir, input.scalar(), ty).ok_or_else(|| fault("N103"))?,
                )
            }
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
                otherwise,
            } => {
                let left = self.value(*left)?;
                if left.truth() == *evaluate_right_on {
                    self.value(*right)?
                } else if let Some(otherwise) = otherwise {
                    self.value(*otherwise)?
                } else {
                    left
                }
            }
            Operation::QueryRows { query, index } => {
                let index = index.map(|id| self.value(id)).transpose()?;
                self.host.traverse(self.hir, *query);
                let rows = self.matching(*query);
                if let Some(index) = index {
                    let Constant::Int(index) = index.scalar() else {
                        unreachable!()
                    };
                    Value::Entity(
                        rows.get(*index as usize)
                            .ok_or_else(|| fault("N105"))?
                            .source,
                    )
                } else {
                    Value::Scalar(Constant::Int(rows.len() as i128))
                }
            }
            Operation::Call(callee, args) => {
                let mut bindings = Vec::with_capacity(args.len());
                for index in args.clone() {
                    let arg = hir.operands[index as usize];
                    let binding = match hir.values[arg.index()].operation {
                        Operation::Unary(op @ (Unary::Borrow | Unary::BorrowMut), input) => {
                            let mode = if op == Unary::Borrow {
                                AccessMode::Read
                            } else {
                                AccessMode::Write
                            };
                            let address = self.address(input)?;
                            self.check(Site::Value(arg), mode, None, &address)?;
                            self.frame_mut().arguments.insert(arg, address.clone());
                            Binding::Alias(address)
                        }
                        _ => Binding::Owned(self.value(arg)?),
                    };
                    bindings.push(binding);
                }
                self.call(*callee, bindings, Some(id))?
            }
            Operation::Builtin(op, args) => {
                let input_ty = hir.values[hir.operands[args.start as usize].index()].ty;
                let args = self.arguments(args.clone())?;
                if matches!(op, Builtin::Copy) {
                    args.into_iter().next().unwrap()
                } else if matches!(
                    op,
                    Builtin::TrailingZeros | Builtin::LeadingZeros | Builtin::CountOnes
                ) {
                    Value::Scalar(
                        numeric::bit_count(*op, args[0].scalar(), input_ty)
                            .ok_or_else(|| fault("N101"))?,
                    )
                } else if matches!(op, Builtin::Hash)
                    && let Value::Entity(handle) = args[0]
                {
                    let seed =
                        (handle.0 as u32) ^ ((handle.0 >> 32) as u32).wrapping_mul(0x9e3779b1);
                    Value::Scalar(
                        numeric::builtin(
                            Builtin::Hash,
                            &Constant::Int(i128::from(seed)),
                            None,
                            None,
                            ty,
                        )
                        .ok_or_else(|| fault("N101"))?,
                    )
                } else {
                    let a = args[0].to_constant();
                    let b = args.get(1).map(Value::to_constant);
                    let c = args.get(2).map(Value::to_constant);
                    Value::from_constant(
                        numeric::builtin(*op, &a, b.as_ref(), c.as_ref(), ty)
                            .ok_or_else(|| fault("N101"))?,
                    )
                }
            }
            Operation::Spawn(prefab, overrides) => {
                self.spawn(*prefab, overrides.clone(), value.span)?
            }
            Operation::Add(entity, entry) => {
                let entity = self.value(*entity)?.entity();
                let key = self.key(entry.key)?;
                let payload = entry.value.map(|value| self.value(value)).transpose()?;
                self.queue_command(world::Command::Add(entity, key, payload, value.span));
                unit()
            }
            Operation::Remove(entity, key) => {
                let entity = self.value(*entity)?.entity();
                let key = self.key(*key)?;
                self.queue_command(world::Command::Remove(entity, key, value.span));
                unit()
            }
            Operation::Record(range) => {
                let Type::Record(owner) = ty else {
                    unreachable!()
                };
                let mut fields = vec![unit(); range.len()];
                for &(field, value) in &hir.record_fields[range.start as usize..range.end as usize]
                {
                    fields[member(hir, owner, field)] = self.value(value)?;
                }
                Value::Record(owner, fields)
            }
            Operation::Print { input, newline } => {
                let ty = self.hir.values[input.index()].ty;
                let value = self.value(*input)?;
                value.append_text(self.hir, &mut self.stdout, ty);
                if *newline {
                    self.stdout.push('\n');
                }
                unit()
            }
            Operation::String(parts) => {
                let mut text = String::new();
                let hir = self.hir;
                for (arg, value) in parts.clone().zip(self.arguments(parts.clone())?) {
                    let ty = hir.values[hir.operands[arg as usize].index()].ty;
                    value.append_text(hir, &mut text, ty);
                }
                Value::Scalar(Constant::String(text.into()))
            }
            Operation::Buffer { .. } | Operation::QueryIndex { .. } => {
                unimplemented!("dense storage is exercised through native compilation")
            }
            Operation::Follow(entity, relation) => {
                let source = self.value(*entity)?.entity();
                let target = self
                    .pairs
                    .keys()
                    .find(|(from, by, _)| *from == source && by == relation)
                    .map_or(world::Handle(0), |&(_, _, target)| target);
                Value::Entity(target)
            }
            Operation::Access(..) => unreachable!("optional accesses use presence evaluation"),
            Operation::Error => unreachable!("verified HIR contains an error"),
            Operation::Local(_) | Operation::Global(_) => unreachable!("invalid storage place"),
        })
    }

    fn arguments(&mut self, args: std::ops::Range<u32>) -> Result<Vec<Value>> {
        args.map(|arg| self.value(self.hir.operands[arg as usize]))
            .collect()
    }

    fn bind(&mut self, local: LocalId, binding: Binding) {
        assert!(self.frame_mut().locals.insert(local, binding).is_none());
    }

    fn bind_alias(&mut self, site: Site, local: LocalId, address: Address) -> Result<()> {
        for mode in [AccessMode::Read, AccessMode::Write] {
            self.check(site, mode, Some(local), &address)?;
        }
        self.bind(local, Binding::Alias(address));
        Ok(())
    }

    fn optional(&mut self, id: ValueId) -> Result<Option<Address>> {
        Ok(match self.hir.values[id.index()].operation {
            Operation::Access(input, key) => {
                let source = self.value(input)?.entity();
                let key = self.key(key)?;
                self.existing(source, key).map(|root| Address {
                    root,
                    fields: Vec::new(),
                })
            }
            Operation::Local(local) => match &self.frame().locals[&local] {
                Binding::Alias(address) => {
                    let address = address.clone();
                    Some(address)
                }
                Binding::Absent => None,
                Binding::Owned(_) => Some(Address {
                    root: Root::Local(self.frames.len() - 1, local),
                    fields: Vec::new(),
                }),
            },
            _ => unreachable!("invalid optional input"),
        })
    }

    /// Evaluate and check an index, from the root outward like native code.
    fn element(&mut self, base: ValueId, index: ValueId) -> Result<usize> {
        let length = match self.hir.values[base.index()].ty {
            Type::Array(id) => self.hir.arrays[id.index()].length,
            Type::Simd { lanes } => u32::from(lanes),
            _ => unreachable!("oracle array or SIMD receiver"),
        };
        let span = self.hir.values[index.index()].span;
        match *self.value(index)?.scalar() {
            Constant::Int(value) if (0..i128::from(length)).contains(&value) => Ok(value as usize),
            _ => Err(Fault { code: "N111", span }),
        }
    }

    fn address(&mut self, mut id: ValueId) -> Result<Address> {
        let mut fields = Vec::new();
        let mut indices = Vec::new();
        loop {
            match self.hir.values[id.index()].operation {
                Operation::Index { base, index, .. } => {
                    indices.push((fields.len(), base, index));
                    fields.push(FieldId(0));
                    id = base;
                }
                Operation::Field(base, field) => {
                    fields.push(field);
                    id = base;
                }
                _ => break,
            }
        }
        for &(slot, base, index) in indices.iter().rev() {
            fields[slot] = element_step(self.element(base, index)?);
        }
        Ok(self.address_root(id, fields))
    }

    fn address_root(&self, id: ValueId, mut fields: Vec<FieldId>) -> Address {
        loop {
            match self.hir.values[id.index()].operation {
                Operation::Global(global) => {
                    fields.reverse();
                    return Address {
                        root: Root::Global(global),
                        fields,
                    };
                }
                Operation::Local(local) => {
                    fields.reverse();
                    return match &self.frame().locals[&local] {
                        Binding::Owned(_) => Address {
                            root: Root::Local(self.frames.len() - 1, local),
                            fields,
                        },
                        Binding::Alias(address) => {
                            let mut address = address.clone();
                            address.fields.extend(fields);
                            address
                        }
                        Binding::Absent => unreachable!("absent address"),
                    };
                }
                _ => unreachable!("unsupported address"),
            }
        }
    }

    fn read(&self, place: &Address) -> &Value {
        let mut value = match place.root {
            Root::Local(frame, local) => {
                let Binding::Owned(value) = &self.frames[frame].locals[&local] else {
                    unreachable!()
                };
                value
            }
            Root::Global(global) => self.globals[global.index()].as_ref().unwrap(),
            Root::Data(entity, key) => self.entities[&entity][&key].as_ref().unwrap(),
            Root::Pair(key) => self.pairs[&key].as_ref().unwrap(),
        };
        for &field in &place.fields {
            value = step(self.hir, value, field);
        }
        value
    }

    fn write(&mut self, place: &Address) -> &mut Value {
        let mut value = match place.root {
            Root::Local(frame, local) => {
                let Binding::Owned(value) = self.frames[frame].locals.get_mut(&local).unwrap()
                else {
                    unreachable!()
                };
                value
            }
            Root::Global(global) => self.globals[global.index()].as_mut().unwrap(),
            Root::Pair(key) => self.pairs.get_mut(&key).unwrap().as_mut().unwrap(),
            Root::Data(entity, key) => self
                .entities
                .get_mut(&entity)
                .unwrap()
                .get_mut(&key)
                .unwrap()
                .as_mut()
                .unwrap(),
        };
        for &field in &place.fields {
            value = match value {
                Value::Record(owner, fields) => &mut fields[member(self.hir, *owner, field)],
                Value::Array(items) | Value::Simd(items) => &mut items[element_index(field)],
                _ => unreachable!(),
            };
        }
        value
    }

    fn check(
        &self,
        site: Site,
        mode: AccessMode,
        alias: Option<LocalId>,
        second: &Address,
    ) -> Result<()> {
        for check in &self.hir.analysis.alias_checks {
            if (check.second.start, check.second.mode, check.second.alias) != (site, mode, alias) {
                continue;
            }
            let mut frame = self.frames.len() - 1;
            let conflicts = |frame| {
                let frame: &Frame = &self.frames[frame];
                let first = match (check.first.alias, check.first.start) {
                    (Some(local), _) => match frame.locals.get(&local) {
                        Some(Binding::Alias(address)) => Some(address),
                        _ => None,
                    },
                    (None, Site::Value(site)) => frame.arguments.get(&site),
                    _ => unreachable!("oracle loan origin"),
                };
                first.is_some_and(|first| first.overlaps(second))
            };
            let found = if let Some((root_call, mut effect)) = check.through_call {
                while let Some((_, next)) = self.hir.analysis.effects[effect.index()].via {
                    effect = next;
                }
                let (EffectKind::Access(access, _) | EffectKind::Acquire(access, ..)) =
                    self.hir.analysis.effects[effect.index()].kind
                else {
                    unreachable!("oracle access effect");
                };
                let mut parameter = match self.hir.analysis.accesses[access.index()].root {
                    AccessRoot::Parameter(local) => Some(local),
                    _ => None,
                };
                let mut found = false;
                while let Some(call) = self.frames[frame].call {
                    frame -= 1;
                    if call == root_call && parameter.is_none() && conflicts(frame) {
                        found = true;
                        break;
                    }
                    if let Some(local) = parameter {
                        let Some(next) = passed_parameter(self.hir, call, local) else {
                            break;
                        };
                        parameter = next;
                    }
                }
                found
            } else {
                conflicts(frame)
            };
            if found {
                return Err(Fault {
                    code: "N105",
                    span: super::loans::span(self.hir, site),
                });
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Root {
    Global(DeclId),
    Local(usize, LocalId),
    Data(world::Handle, DeclId),
    Pair(world::Pair),
}

#[derive(Clone)]
struct Address {
    root: Root,
    fields: Vec<FieldId>,
}

impl Address {
    fn overlaps(&self, other: &Self) -> bool {
        self.root == other.root
            && (self.fields.starts_with(&other.fields) || other.fields.starts_with(&self.fields))
    }
}

// Walk the actual pending call frames. An owned caller local stops the
// provenance chain. A world alias or global starts an independent chain.
fn passed_parameter(hir: &Hir, call: ValueId, parameter: LocalId) -> Option<Option<LocalId>> {
    let Operation::Call(callee, ref args) = hir.values[call.index()].operation else {
        unreachable!()
    };
    let index = parameter.0 - hir.declarations[callee.index()].parameters.start;
    let argument = hir.operands[(args.start + index) as usize];
    let Operation::Unary(_, mut target) = hir.values[argument.index()].operation else {
        unreachable!()
    };
    loop {
        match hir.values[target.index()].operation {
            Operation::Field(base, _) | Operation::Index { base, .. } => target = base,
            Operation::Global(_) => return Some(None),
            Operation::Local(local) => {
                return match hir.locals[local.index()].origin {
                    Origin::Parameter(PassMode::Shared | PassMode::Exclusive) => Some(Some(local)),
                    Origin::Presence(_) | Origin::Query(..) => Some(None),
                    _ => None,
                };
            }
            _ => unreachable!("oracle reference argument"),
        }
    }
}

/// Address paths store an array element as a reserved field id. Field ids
/// stay below `ELEMENT`, so an element step never matches a field step.
const ELEMENT: u32 = 1 << 31;

fn element_step(index: usize) -> FieldId {
    FieldId(ELEMENT + index as u32)
}

fn element_index(step: FieldId) -> usize {
    debug_assert!(step.0 >= ELEMENT);
    (step.0 - ELEMENT) as usize
}

/// One address step into a record or an array.
pub(in crate::native::oracle) fn step<'a>(
    hir: &Hir,
    value: &'a Value,
    field: FieldId,
) -> &'a Value {
    match value {
        Value::Record(owner, fields) => &fields[member(hir, *owner, field)],
        Value::Array(items) | Value::Simd(items) => &items[element_index(field)],
        _ => unreachable!(),
    }
}

fn member(hir: &Hir, owner: DeclId, field: FieldId) -> usize {
    field.index() - hir.declarations[owner.index()].fields.start as usize
}

fn prepared(hir: &Hir, handles: &world::Handles, id: ConstantId) -> Value {
    match &hir.constants[id.index()] {
        Constant::Record { owner, fields } => Value::Record(
            *owner,
            fields
                .clone()
                .map(|index| prepared(hir, handles, hir.constant_fields[index as usize]))
                .collect(),
        ),
        Constant::Array { items, .. } => Value::Array(
            items
                .clone()
                .map(|index| prepared(hir, handles, hir.constant_fields[index as usize]))
                .collect(),
        ),
        Constant::Entity(decl) => Value::Entity(handles.named(*decl)),
        constant => Value::from_constant(constant.clone()),
    }
}

fn release(
    hir: &Hir,
    frame: &mut HashMap<LocalId, Binding>,
    mut from: Option<LocalId>,
    until: Option<LocalId>,
) {
    while from != until {
        let local = from.unwrap();
        assert!(frame.remove(&local).is_some());
        from = hir.locals[local.index()].previous;
    }
}

fn unit() -> Value {
    Value::Scalar(Constant::Unit)
}

fn assign_op(op: Assign) -> Binary {
    match op {
        Assign::Add => Binary::Add,
        Assign::Subtract => Binary::Subtract,
        Assign::Multiply => Binary::Multiply,
        Assign::Divide => Binary::Divide,
        Assign::Remainder => Binary::Remainder,
        Assign::BitAnd => Binary::BitAnd,
        Assign::BitOr => Binary::BitOr,
        Assign::BitXor => Binary::BitXor,
        Assign::Shl => Binary::Shl,
        Assign::Shr => Binary::Shr,
        Assign::Set => unreachable!(),
    }
}

fn binary(op: Binary, a: &Value, b: &Value, ty: Type, span: Span) -> Result<Value> {
    if matches!(op, Binary::Equal | Binary::NotEqual) {
        return Ok(Value::Scalar(Constant::Bool(
            (a == b) == (op == Binary::Equal),
        )));
    }
    if let (Binary::Less, Value::Entity(a), Value::Entity(b)) = (op, a, b) {
        return Ok(Value::Scalar(Constant::Bool(a < b)));
    }
    let a = a.to_constant();
    let b = b.to_constant();
    let result = numeric::binary(op, &a, &b, ty);
    result.map(Value::from_constant).ok_or_else(|| Fault {
        code: if matches!(op, Binary::Divide | Binary::Remainder)
            && matches!(b, Constant::Int(0) | Constant::Duration(0))
        {
            "N102"
        } else {
            "N101"
        },
        span,
    })
}
