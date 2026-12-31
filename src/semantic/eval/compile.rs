//! Compile the bodies of constant functions to register code.
use super::machine::{Code, Input, Instruction, Op, Program, Source, Value};
use super::*;
use crate::ir::engine::Rotation;

/// Whether a trial can evaluate a value of this type.
pub(super) fn plain(ty: Type) -> bool {
    matches!(ty, Type::Unit | Type::Bool | Type::Int { .. })
}

/// The code of a function, once its body is checked.
pub(super) fn function(
    checker: &Checker<'_, '_>,
    program: &mut Program,
    id: DeclId,
) -> Option<Code> {
    let declaration = &checker.hir.declarations[id.index()];
    let root = declaration.root?;
    let mut compiler = Compiler::new(checker, program, true);
    for local in declaration.parameters.clone() {
        compiler.local(LocalId(local));
    }
    compiler.code.parameters = declaration.parameters.len();
    compiler.body(root);
    Some(compiler.code)
}

/// The code of an expression whose `axes` are globals passed as arguments.
/// Its own operations are not steps of a function.
pub(super) fn expression(
    checker: &Checker<'_, '_>,
    program: &mut Program,
    root: ValueId,
    axes: &[DeclId],
) -> Code {
    let mut compiler = Compiler::new(checker, program, false);
    compiler.axes = axes;
    compiler.code.parameters = axes.len();
    compiler.next = axes.len() as u32;
    compiler.code.registers = compiler.next;
    let result = compiler.value(root, None);
    compiler.emit(Op::Return(result), 0, checker.get(root).span);
    compiler.code
}

struct Compiler<'a, 'c, 's> {
    checker: &'a Checker<'c, 's>,
    program: &'a mut Program,
    code: Code,
    axes: &'a [DeclId],
    locals: HashMap<LocalId, u32>,
    /// The first free register.
    next: u32,
    /// Whether operations are steps, and the instruction that counts them.
    counted: bool,
    charge: usize,
}

impl<'a, 'c, 's> Compiler<'a, 'c, 's> {
    fn new(checker: &'a Checker<'c, 's>, program: &'a mut Program, counted: bool) -> Self {
        Self {
            checker,
            program,
            code: Code::default(),
            axes: &[],
            locals: HashMap::default(),
            next: 0,
            counted,
            charge: 0,
        }
    }

    fn emit(&mut self, op: Op, to: u32, span: Span) -> usize {
        self.code.instructions.push(Instruction { op, to, span });
        self.code.instructions.len() - 1
    }

    fn here(&self) -> u32 {
        self.code.instructions.len() as u32
    }

    fn register(&mut self) -> u32 {
        self.next += 1;
        self.code.registers = self.code.registers.max(self.next);
        self.next - 1
    }

    /// The register of a local. Locals come before the temporary values.
    fn local(&mut self, id: LocalId) -> u32 {
        if let Some(&register) = self.locals.get(&id) {
            return register;
        }
        let register = self.register();
        self.locals.insert(id, register);
        register
    }

    fn literal(&mut self, value: Value) -> Source {
        self.code.literals.push(value);
        Source::Literal(self.code.literals.len() as u32 - 1)
    }

    fn fail(&mut self, span: Span) -> Source {
        self.emit(Op::Fail, 0, span);
        self.literal(Value::Scalar(Constant::Unit))
    }

    /// Start counting the steps of code that a branch can skip.
    fn segment(&mut self, span: Span) {
        if self.counted {
            let start = self.code.steps.len() as u32;
            let op = Op::Charge {
                steps: start..start,
                globals: 0,
                plain: true,
            };
            self.charge = self.emit(op, 0, span);
        }
    }

    fn step(&mut self, span: Span, scalar: bool, global: bool) {
        if !self.counted {
            return;
        }
        self.code.steps.push(span);
        let Op::Charge {
            steps,
            globals,
            plain,
        } = &mut self.code.instructions[self.charge].op
        else {
            unreachable!("steps follow the start of their segment");
        };
        steps.end += 1;
        *globals += u32::from(global);
        *plain &= scalar;
    }

    fn patch(&mut self, at: usize, target: u32) {
        match &mut self.code.instructions[at].op {
            Op::Jump(to) | Op::Branch(_, _, to) => *to = target,
            _ => unreachable!("only jumps have a target"),
        }
    }

    fn body(&mut self, root: FlowId) {
        let checker = self.checker;
        let hir = &checker.hir;
        // Every local has its register before the first temporary value.
        let mut seen: HashMap<FlowId, ()> = HashMap::default();
        let mut pending = vec![root];
        while let Some(flow) = pending.pop() {
            if seen.insert(flow, ()).is_some() {
                continue;
            }
            let node = &hir.flows[flow.index()].kind;
            if let Flow::Bind(local, ..) = node {
                self.local(*local);
            }
            pending.extend(node.successors().into_iter().flatten());
        }
        let temporaries = self.next;
        let mut starts: HashMap<FlowId, u32> = HashMap::default();
        let mut branches = Vec::new();
        let mut current = Some(root);
        loop {
            let Some(flow) = current else {
                let Some((flow, at)) = branches.pop() else {
                    return;
                };
                let known = starts.get(&flow).copied();
                self.patch(at, known.unwrap_or(self.here()));
                current = known.is_none().then_some(flow);
                continue;
            };
            let span = hir.flows[flow.index()].span;
            if let Some(&start) = starts.get(&flow) {
                self.emit(Op::Jump(start), 0, span);
                current = None;
                continue;
            }
            starts.insert(flow, self.here());
            self.segment(span);
            self.step(span, true, false);
            self.next = temporaries;
            current = match hir.flows[flow.index()].kind {
                Flow::Jump(next) | Flow::Leave { next, .. } => Some(next),
                Flow::Evaluate(value, next) => {
                    self.value(value, None);
                    Some(next)
                }
                Flow::Bind(local, value, next) => {
                    let to = self.local(local);
                    self.store(value, to, true);
                    Some(next)
                }
                Flow::Assign {
                    target,
                    op,
                    value,
                    next,
                } => {
                    self.assign(target, op, value, span);
                    Some(next)
                }
                Flow::Branch { condition, yes, no } => {
                    let condition = self.value(condition, None);
                    let at = self.emit(Op::Branch(condition, true, 0), 0, span);
                    branches.push((no, at));
                    Some(yes)
                }
                Flow::Return(value, _) => {
                    let result = match value {
                        Some(value) => self.value(value, None),
                        None => self.literal(Value::Scalar(Constant::Unit)),
                    };
                    self.emit(Op::Return(result), 0, span);
                    None
                }
                _ => {
                    self.fail(span);
                    None
                }
            };
        }
    }

    /// Evaluate into a register. `fresh` tells that the expression cannot
    /// read this register.
    fn store(&mut self, value: ValueId, to: u32, fresh: bool) {
        let node = self.checker.get(value);
        let direct = fresh || !matches!(node.operation, Operation::ShortCircuit { .. });
        let from = self.value(value, direct.then_some(to));
        self.copy(from, to, node.span);
    }

    fn copy(&mut self, from: Source, to: u32, span: Span) {
        if from != Source::Register(to) {
            self.emit(Op::Move(from), to, span);
        }
    }

    fn assign(&mut self, target: ValueId, op: Assign, value: ValueId, span: Span) {
        let mut path = Vec::new();
        let mut base = target;
        while let Operation::Field(parent, field) = self.checker.get(base).operation {
            path.push(self.offset(field));
            base = parent;
        }
        path.reverse();
        let Operation::Local(local) = self.checker.get(base).operation else {
            self.fail(span);
            return;
        };
        let local = self.local(local);
        let op = match op {
            Assign::Set => None,
            Assign::Add => Some(Binary::Add),
            Assign::Subtract => Some(Binary::Subtract),
            Assign::Multiply => Some(Binary::Multiply),
            Assign::Divide => Some(Binary::Divide),
            Assign::Remainder => Some(Binary::Remainder),
            Assign::BitAnd => Some(Binary::BitAnd),
            Assign::BitOr => Some(Binary::BitOr),
            Assign::BitXor => Some(Binary::BitXor),
            Assign::Shl => Some(Binary::Shl),
            Assign::Shr => Some(Binary::Shr),
        };
        let Some(op) = op else {
            if path.is_empty() {
                self.store(value, local, false);
            } else {
                let from = self.value(value, None);
                self.emit(Op::Set(path.into(), from), local, span);
            }
            return;
        };
        let mut old = Source::Register(local);
        for &field in &path {
            let to = self.register();
            self.emit(Op::Field(old, field), to, span);
            old = Source::Register(to);
        }
        let right = self.value(value, None);
        let ty = self.checker.get(target).ty;
        if path.is_empty() {
            self.emit(Op::Binary(op, old, right, ty), local, span);
        } else {
            let to = self.register();
            self.emit(Op::Binary(op, old, right, ty), to, span);
            self.emit(Op::Set(path.into(), Source::Register(to)), local, span);
        }
    }

    /// The position of a field in its record.
    fn offset(&self, field: FieldId) -> u32 {
        let hir = &self.checker.hir;
        let owner = hir.fields[field.index()].owner;
        field.0 - hir.declarations[owner.index()].fields.start
    }

    fn values(&mut self, range: &std::ops::Range<u32>) -> Box<[Source]> {
        let checker = self.checker;
        checker.hir.operands[range.start as usize..range.end as usize]
            .iter()
            .map(|&value| self.value(value, None))
            .collect()
    }

    /// Evaluate an expression, into `to` when its result needs a register.
    fn value(&mut self, value: ValueId, to: Option<u32>) -> Source {
        let checker = self.checker;
        // Long chains of operators nest on their left side.
        let mut chain = Vec::new();
        let mut first = value;
        while let Operation::Binary(_, left, _) | Operation::ShortCircuit { left, .. } =
            checker.get(first).operation
        {
            let node = checker.get(first);
            self.step(node.span, plain(node.ty), false);
            chain.push(first);
            first = left;
        }
        if chain.is_empty() {
            return self.operation(value, to);
        }
        let to = to.unwrap_or_else(|| self.register());
        let temporary = if chain.len() > 1 { self.register() } else { to };
        let mark = self.next;
        let mut left = self.operation(first, None);
        while let Some(value) = chain.pop() {
            let to = if chain.is_empty() { to } else { temporary };
            self.operator(value, left, to);
            left = Source::Register(to);
            self.next = mark;
        }
        left
    }

    /// Apply a binary operator whose left side is evaluated.
    fn operator(&mut self, value: ValueId, left: Source, to: u32) {
        let checker = self.checker;
        let node = checker.get(value);
        let span = node.span;
        if node.ty == Type::Error {
            self.fail(span);
        }
        match node.operation {
            Operation::Binary(op, first, right) => {
                let right = self.value(right, None);
                let op = match op {
                    Binary::Equal => Op::Equal(left, right, true),
                    Binary::NotEqual => Op::Equal(left, right, false),
                    _ => Op::Binary(op, left, right, checker.get(first).ty),
                };
                self.emit(op, to, span);
            }
            Operation::ShortCircuit {
                right,
                evaluate_right_on,
                otherwise,
                ..
            } => {
                if otherwise.is_none() {
                    self.copy(left, to, span);
                }
                let skip = self.emit(Op::Branch(left, evaluate_right_on, 0), 0, span);
                self.segment(span);
                self.store(right, to, true);
                let mut end = skip;
                if let Some(otherwise) = otherwise {
                    end = self.emit(Op::Jump(0), 0, span);
                    self.patch(skip, self.here());
                    self.segment(span);
                    self.store(otherwise, to, true);
                }
                self.patch(end, self.here());
                self.segment(span);
            }
            _ => unreachable!("only operators have a left side"),
        }
    }

    fn operation(&mut self, value: ValueId, to: Option<u32>) -> Source {
        let checker = self.checker;
        let hir = &checker.hir;
        let node = checker.get(value);
        let (ty, span) = (node.ty, node.span);
        let global = matches!(node.operation, Operation::Global(_));
        self.step(span, plain(ty), global);
        if ty == Type::Error {
            return self.fail(span);
        }
        // These are read where they are.
        match node.operation {
            Operation::Literal(ref literal) => {
                let value = Value::import(hir, literal);
                return self.literal(value);
            }
            Operation::Local(id) => {
                return match self.locals.get(&id) {
                    Some(&register) => Source::Register(register),
                    None => self.fail(span),
                };
            }
            Operation::Global(id) => {
                if let Some(axis) = self.axes.iter().position(|&axis| axis == id) {
                    return Source::Register(axis as u32);
                }
                return match checker.ast.declaration(id).kind {
                    Decl::Global { mutable: false, .. } | Decl::Entity { .. } => {
                        self.program.input(Input::Global(id))
                    }
                    _ => self.fail(span),
                };
            }
            Operation::Default(field) => return self.program.input(Input::Default(field)),
            Operation::Error if checker.extents.contains_key(&value) => {
                return self.program.input(Input::Extent(value));
            }
            Operation::Builtin(Builtin::Copy, ref range) if !range.is_empty() => {
                return self.value(hir.operands[range.start as usize], None);
            }
            _ => {}
        }
        let to = to.unwrap_or_else(|| self.register());
        let mark = self.next;
        let three = |values: &[Source]| -> [Option<Source>; 3] {
            std::array::from_fn(|index| values.get(index).copied())
        };
        let op = match node.operation {
            Operation::Unary(op, arg) => Op::Unary(op, self.value(arg, None), ty),
            Operation::Cast(arg) => {
                let arg = self.value(arg, None);
                match ty {
                    Type::Enum(id) => {
                        Op::Variant(arg, hir.declarations[id.index()].variants.len() as u32)
                    }
                    _ => Op::Cast(arg, ty),
                }
            }
            Operation::Field(base, field) => Op::Field(self.value(base, None), self.offset(field)),
            Operation::Index { base, index, .. } => {
                Op::Index(self.value(base, None), self.value(index, None))
            }
            Operation::Repeat(item) => {
                let item = self.value(item, None);
                match ty {
                    Type::Array(id) => Op::Repeat(id, item, hir.arrays[id.index()].length),
                    _ => Op::Fail,
                }
            }
            Operation::Array(ref range) => {
                let items = self.values(range);
                match ty {
                    Type::Array(id) => Op::Array(id, items),
                    _ => Op::Fail,
                }
            }
            Operation::Simd(ref range) => {
                let items = self.values(range);
                match ty {
                    Type::Simd { lanes } => Op::Simd(items, lanes),
                    _ => Op::Fail,
                }
            }
            Operation::String(ref range) => {
                let sources = self.values(range);
                let parts = &hir.operands[range.start as usize..range.end as usize];
                let named = |&part: &ValueId| {
                    let ty = checker.get(part).ty;
                    let names = match ty {
                        Type::Enum(id) => {
                            let range = &hir.declarations[id.index()].variants;
                            hir.variant_names[range.start as usize..range.end as usize]
                                .iter()
                                .map(|name| name.as_ref().into())
                                .collect()
                        }
                        _ => Box::default(),
                    };
                    (ty, names)
                };
                let parts = sources.iter().zip(parts.iter().map(named));
                Op::String(
                    parts
                        .map(|(&from, (ty, names))| (from, ty, names))
                        .collect(),
                )
            }
            Operation::Record(ref range) => {
                let fields = &hir.record_fields[range.start as usize..range.end as usize];
                let sources: Vec<_> = fields
                    .iter()
                    .map(|&(field, value)| (self.offset(field), self.value(value, None)))
                    .collect();
                let mut slots = vec![None; sources.len()];
                for (slot, from) in sources {
                    if let Some(place) = slots.get_mut(slot as usize) {
                        *place = Some(from);
                    }
                }
                match (ty, slots.into_iter().collect::<Option<Box<[_]>>>()) {
                    (Type::Record(owner), Some(slots))
                        if slots.len() == hir.declarations[owner.index()].fields.len() =>
                    {
                        Op::Record(owner, slots)
                    }
                    _ => Op::Fail,
                }
            }
            Operation::Builtin(op, ref range) => {
                let args = self.values(range);
                if op.counts_bits() && !args.is_empty() {
                    let input = hir.operands[range.start as usize];
                    Op::BitCount(op, args[0], checker.get(input).ty)
                } else {
                    Op::Builtin(op, three(&args), ty)
                }
            }
            Operation::Call(function, ref range) => {
                if hir.declarations[function.index()].constant_function {
                    let args = self.values(range);
                    Op::Call(self.program.function(function), args)
                } else {
                    let rotation = hir
                        .engine
                        .as_ref()
                        .and_then(|engine| engine.rotation(function));
                    let args = match rotation {
                        Some(_) => three(&self.values(range)),
                        None => [None; 3],
                    };
                    match (rotation, args, ty) {
                        (
                            Some(Rotation::LookAt),
                            [Some(a), Some(b), Some(c)],
                            Type::Record(owner),
                        ) => Op::LookAt([a, b, c], owner),
                        (
                            Some(Rotation::Euler),
                            [Some(a), Some(b), Some(c)],
                            Type::Record(owner),
                        ) => Op::Euler([a, b, c], owner),
                        _ => Op::Fail,
                    }
                }
            }
            _ => Op::Fail,
        };
        self.next = mark;
        self.emit(op, to, span);
        Source::Register(to)
    }
}
