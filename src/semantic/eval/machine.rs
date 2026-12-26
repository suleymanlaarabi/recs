//! Run constant functions compiled to register code. A program refers to
//! nothing outside of itself, so several threads can run it.
use super::*;
use std::sync::Arc;

/// The value of a register. A scalar is never a record or an array.
#[derive(Clone, Debug)]
pub(super) enum Value {
    Scalar(Constant),
    Record(DeclId, Arc<[Value]>),
    Array(ArrayId, Arc<[Value]>),
}

const UNIT: Value = Value::Scalar(Constant::Unit);

impl Value {
    pub fn read(hir: &Hir, id: ConstantId) -> Self {
        Self::import(hir, &hir.constants[id.index()])
    }

    pub fn import(hir: &Hir, constant: &Constant) -> Self {
        let items = |range: &std::ops::Range<u32>| {
            hir.constant_fields[range.start as usize..range.end as usize]
                .iter()
                .map(|&id| Self::read(hir, id))
                .collect()
        };
        match constant {
            Constant::Record { owner, fields } => Self::Record(*owner, items(fields)),
            Constant::Array { ty, items: range } => Self::Array(*ty, items(range)),
            scalar => Self::Scalar(scalar.clone()),
        }
    }

    pub fn store(&self, hir: &mut Hir) -> ConstantId {
        let mut children = |items: &[Value]| {
            let ids: Vec<_> = items.iter().map(|item| item.store(hir)).collect();
            let start = hir.constant_fields.len() as u32;
            hir.constant_fields.extend(ids);
            start..hir.constant_fields.len() as u32
        };
        let constant = match self {
            Self::Scalar(constant) => constant.clone(),
            Self::Record(owner, items) => Constant::Record {
                owner: *owner,
                fields: children(items),
            },
            Self::Array(ty, items) => Constant::Array {
                ty: *ty,
                items: children(items),
            },
        };
        hir.constants.push(constant);
        ConstantId(hir.constants.len() as u32 - 1)
    }

    pub fn data(&self) -> Option<Data> {
        Some(match self {
            Self::Scalar(Constant::Int(v)) => Data::Number(*v as f64),
            Self::Scalar(Constant::F32(v)) => Data::Number(f64::from(*v)),
            Self::Scalar(Constant::F64(v)) => Data::Number(*v),
            Self::Scalar(Constant::Bool(v)) => Data::Bool(*v),
            Self::Record(_, items) | Self::Array(_, items) => {
                Data::Items(items.iter().map(Self::data).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }

    /// No scalar operation accepts the constant that stands for an aggregate.
    fn scalar(&self) -> &Constant {
        match self {
            Self::Scalar(constant) => constant,
            _ => &Constant::EmptyBuffer,
        }
    }

    fn f32(&self) -> Option<f32> {
        match self {
            Self::Scalar(Constant::F32(value)) => Some(*value),
            _ => None,
        }
    }

    fn vector(&self) -> Option<[f32; 3]> {
        match self {
            Self::Record(_, items) => Some([
                items.first()?.f32()?,
                items.get(1)?.f32()?,
                items.get(2)?.f32()?,
            ]),
            _ => None,
        }
    }

    fn equal(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Scalar(a), Self::Scalar(b)) => a == b,
            (Self::Record(a, x), Self::Record(b, y)) => a == b && Self::all_equal(x, y),
            (Self::Array(a, x), Self::Array(b, y)) => a == b && Self::all_equal(x, y),
            _ => false,
        }
    }

    fn all_equal(a: &[Self], b: &[Self]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.equal(b))
    }

    fn set(&mut self, path: &[u32], value: Self) -> Option<()> {
        let Some((&field, rest)) = path.split_first() else {
            *self = value;
            return Some(());
        };
        let Self::Record(_, items) = self else {
            return None;
        };
        Arc::make_mut(items)
            .get_mut(field as usize)?
            .set(rest, value)
    }
}

/// Where an instruction reads an operand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Source {
    Register(u32),
    Literal(u32),
    Input(u32),
}

/// A value from outside of the functions, resolved when it is first read.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Input {
    Global(DeclId),
    Default(FieldId),
    /// The size of a mesh.
    Extent(ValueId),
}

pub(super) enum Op {
    /// Count the steps up to the next branch. Their places are in `steps`.
    Charge {
        steps: std::ops::Range<u32>,
        /// Steps that only read a global.
        globals: u32,
        /// Whether every value is an integer, a boolean or a unit.
        plain: bool,
    },
    Move(Source),
    Set(Box<[u32]>, Source),
    Unary(Unary, Source, Type),
    Binary(Binary, Source, Source, Type),
    Equal(Source, Source, bool),
    Cast(Source, Type),
    /// An integer that names one of this many variants, or an enum.
    Variant(Source, u32),
    Builtin(Builtin, [Option<Source>; 3], Type),
    BitCount(Builtin, Source, Type),
    LookAt([Source; 3], DeclId),
    Euler([Source; 3], DeclId),
    Record(DeclId, Box<[Source]>),
    Array(ArrayId, Box<[Source]>),
    Repeat(ArrayId, Source, u32),
    Simd(Box<[Source]>, u8),
    /// Each part has its type and the names of an enum.
    String(Box<[(Source, Type, Box<[Box<str>]>)]>),
    Index(Source, Source),
    Field(Source, u32),
    Call(u32, Box<[Source]>),
    Jump(u32),
    /// Continue when the condition has this value, or jump.
    Branch(Source, bool, u32),
    Return(Source),
    /// An operation without a constant value.
    Fail,
}

pub(super) struct Instruction {
    pub op: Op,
    /// The register that receives the result.
    pub to: u32,
    pub span: Span,
}

#[derive(Default)]
pub(super) struct Code {
    pub instructions: Vec<Instruction>,
    pub literals: Vec<Value>,
    pub steps: Vec<Span>,
    pub parameters: usize,
    pub registers: u32,
}

/// The code of a single expression, which is not a call.
pub(super) const EXPRESSION: u32 = u32::MAX;

#[derive(Default)]
pub(super) struct Program {
    pub functions: Vec<(DeclId, Option<Code>)>,
    function_slots: HashMap<DeclId, u32>,
    pub inputs: Vec<(Input, Option<Value>)>,
    input_slots: HashMap<Input, u32>,
    pub expression: Code,
}

impl Program {
    pub fn function(&mut self, id: DeclId) -> u32 {
        *self.function_slots.entry(id).or_insert_with(|| {
            self.functions.push((id, None));
            self.functions.len() as u32 - 1
        })
    }

    pub fn input(&mut self, input: Input) -> Source {
        Source::Input(*self.input_slots.entry(input).or_insert_with(|| {
            self.inputs.push((input, None));
            self.inputs.len() as u32 - 1
        }))
    }

    fn code(&self, slot: u32) -> Option<&Code> {
        if slot == EXPRESSION {
            return Some(&self.expression);
        }
        self.functions[slot as usize].1.as_ref()
    }
}

struct Frame {
    code: u32,
    next: usize,
    base: usize,
    /// The register of the caller that receives the result.
    to: u32,
    call: Span,
}

pub(super) enum Need {
    Function(u32),
    Input(u32),
}

pub(super) enum Exit {
    Done(Value),
    /// Run again once the program contains this.
    Need(Need),
    Fault(Option<(&'static str, Span, &'static str)>),
}

/// What the evaluation of an expression accepts.
#[derive(Clone, Copy)]
pub(super) struct Rules {
    /// Refuse values that are not integers, booleans or units.
    pub plain: bool,
    /// Globals are already prepared and cost no step.
    pub prepared: bool,
    /// Refuse the functions that the engine also implements.
    pub no_math: bool,
}

pub(super) struct Machine {
    registers: Vec<Value>,
    frames: Vec<Frame>,
    rules: Rules,
    /// Calls that are active around this machine.
    depth: usize,
    pub remaining: u32,
    pub steps: u64,
}

impl Machine {
    pub fn new(rules: Rules, depth: usize, remaining: u32) -> Self {
        Self {
            registers: Vec::new(),
            frames: Vec::new(),
            rules,
            depth,
            remaining,
            steps: 0,
        }
    }

    /// Start code that the program contains.
    pub fn start(&mut self, program: &Program, code: u32, call: Span, arguments: &[Value]) {
        self.registers.clear();
        self.frames.clear();
        self.registers.extend_from_slice(arguments);
        let registers = program.code(code).unwrap().registers as usize;
        self.registers.resize(registers, UNIT);
        self.frames.push(Frame {
            code,
            next: 0,
            base: 0,
            to: 0,
            call,
        });
    }

    /// The active calls, from the outermost.
    pub fn calls(&self) -> impl Iterator<Item = Span> {
        self.frames
            .iter()
            .filter(|frame| frame.code != EXPRESSION)
            .map(|frame| frame.call)
    }

    pub fn run(&mut self, program: &Program) -> Exit {
        const INVALID: &str = INVALID_CALCULATION;
        let Some(frame) = self.frames.last() else {
            return Exit::Fault(None);
        };
        let (mut next, mut base) = (frame.next, frame.base);
        let mut code = program.code(frame.code).unwrap();
        loop {
            let Instruction { op, to, span } = &code.instructions[next];
            macro_rules! need {
                ($need:expr) => {{
                    self.registers.truncate(base + code.registers as usize);
                    self.frames.last_mut().unwrap().next = next;
                    return Exit::Need($need);
                }};
            }
            macro_rules! read {
                ($source:expr) => {
                    match $source {
                        Source::Register(index) => &self.registers[base + index as usize],
                        Source::Literal(index) => &code.literals[index as usize],
                        Source::Input(index) => match &program.inputs[index as usize].1 {
                            Some(value) => value,
                            None => need!(Need::Input(index)),
                        },
                    }
                };
            }
            macro_rules! read_all {
                ($sources:expr) => {{
                    let mut values = Vec::with_capacity($sources.len());
                    for &source in $sources.iter() {
                        values.push(read!(source).clone());
                    }
                    values
                }};
            }
            macro_rules! some {
                ($value:expr) => {
                    match $value {
                        Some(value) => value,
                        None => return Exit::Fault(None),
                    }
                };
            }
            macro_rules! computed {
                ($value:expr) => {
                    match $value {
                        Some(value) => Value::Scalar(value),
                        None => return Exit::Fault(Some(("E307", *span, INVALID))),
                    }
                };
            }
            let rotation = |owner: DeclId, values: [f32; 4]| {
                Value::Record(
                    owner,
                    values.map(|v| Value::Scalar(Constant::F32(v))).into(),
                )
            };
            let result = match *op {
                Op::Charge {
                    ref steps,
                    globals,
                    plain,
                } => {
                    if self.rules.plain && !plain {
                        return Exit::Fault(None);
                    }
                    let mut cost = steps.len() as u32;
                    if self.rules.prepared {
                        cost -= globals;
                    }
                    if cost > self.remaining {
                        let at = code.steps[(steps.start + self.remaining) as usize];
                        self.steps += u64::from(self.remaining);
                        self.remaining = 0;
                        let message = "constant instruction limit exceeded";
                        return Exit::Fault(Some(("E341", at, message)));
                    }
                    self.remaining -= cost;
                    self.steps += u64::from(cost);
                    next += 1;
                    continue;
                }
                Op::Move(from) => read!(from).clone(),
                Op::Set(ref path, from) => {
                    let value = read!(from).clone();
                    some!(self.registers[base + *to as usize].set(path, value));
                    next += 1;
                    continue;
                }
                Op::Unary(op, arg, ty) => computed!(numeric::unary(op, read!(arg).scalar(), ty)),
                Op::Binary(op, left, right, ty) => computed!(numeric::binary(
                    op,
                    read!(left).scalar(),
                    read!(right).scalar(),
                    ty
                )),
                Op::Equal(left, right, expected) => {
                    Value::Scalar(Constant::Bool(read!(left).equal(read!(right)) == expected))
                }
                Op::Cast(arg, ty) => computed!(numeric::cast(read!(arg).scalar(), ty)),
                Op::Variant(arg, count) => computed!(match read!(arg).scalar() {
                    Constant::Int(index) if (0..i128::from(count)).contains(index) =>
                        Some(Constant::Int(*index)),
                    _ => None,
                }),
                Op::Builtin(op, [first, second, third], ty) => {
                    let first = read!(some!(first)).scalar();
                    let second = match second {
                        Some(source) => Some(read!(source).scalar()),
                        None => None,
                    };
                    let third = match third {
                        Some(source) => Some(read!(source).scalar()),
                        None => None,
                    };
                    computed!(numeric::builtin(op, first, second, third, ty))
                }
                Op::BitCount(op, arg, ty) => {
                    computed!(numeric::bit_count(op, read!(arg).scalar(), ty))
                }
                Op::LookAt(_, _) | Op::Euler(_, _) if self.rules.no_math => {
                    return Exit::Fault(None);
                }
                Op::LookAt([a, b, c], owner) => {
                    let [a, b, c] = [read!(a).vector(), read!(b).vector(), read!(c).vector()];
                    rotation(owner, engine::look_at(some!(a), some!(b), some!(c)))
                }
                Op::Euler([a, b, c], owner) => {
                    let [a, b, c] = [read!(a).f32(), read!(b).f32(), read!(c).f32()];
                    rotation(owner, engine::rotation_euler(some!(a), some!(b), some!(c)))
                }
                Op::Record(owner, ref items) => Value::Record(owner, read_all!(items).into()),
                Op::Array(ty, ref items) => Value::Array(ty, read_all!(items).into()),
                Op::Repeat(ty, item, count) => {
                    Value::Array(ty, vec![read!(item).clone(); count as usize].into())
                }
                Op::Simd(ref items, lanes) => {
                    let mut values = [0.0f32; 8];
                    for (slot, &item) in values.iter_mut().zip(items.iter()) {
                        *slot = some!(read!(item).f32());
                    }
                    if items.len() == 1 {
                        values = [values[0]; 8];
                    } else if items.len() != usize::from(lanes) {
                        return Exit::Fault(None);
                    }
                    Value::Scalar(match lanes {
                        4 => Constant::Simd4([values[0], values[1], values[2], values[3]]),
                        _ => Constant::Simd8(values),
                    })
                }
                Op::String(ref parts) => {
                    let mut text = String::new();
                    for (source, ty, names) in parts {
                        match (read!(*source).scalar(), ty) {
                            (Constant::Int(index), Type::Enum(_)) => {
                                text.push_str(some!(names.get(*index as usize)));
                            }
                            (value, _) => some!(append_scalar(&mut text, value)),
                        }
                    }
                    Value::Scalar(Constant::String(text.into()))
                }
                Op::Index(items, index) => {
                    let (Value::Array(_, items), Constant::Int(index)) =
                        (read!(items), read!(index).scalar())
                    else {
                        return Exit::Fault(None);
                    };
                    some!(usize::try_from(*index).ok().and_then(|i| items.get(i))).clone()
                }
                Op::Field(record, field) => {
                    let Value::Record(_, items) = read!(record) else {
                        return Exit::Fault(None);
                    };
                    some!(items.get(field as usize)).clone()
                }
                Op::Call(function, ref arguments) => {
                    let Some(callee) = program.code(function) else {
                        need!(Need::Function(function));
                    };
                    if arguments.len() != callee.parameters {
                        return Exit::Fault(None);
                    }
                    let outer = usize::from(self.frames[0].code == EXPRESSION);
                    if self.depth + self.frames.len() - outer >= CALL_LIMIT {
                        let message = "constant call depth limit exceeded";
                        return Exit::Fault(Some(("E341", *span, message)));
                    }
                    let start = self.registers.len();
                    for &argument in arguments.iter() {
                        let value = read!(argument).clone();
                        self.registers.push(value);
                    }
                    self.registers
                        .resize(start + callee.registers as usize, UNIT);
                    self.frames.last_mut().unwrap().next = next + 1;
                    self.frames.push(Frame {
                        code: function,
                        next: 0,
                        base: start,
                        to: *to,
                        call: *span,
                    });
                    (next, base, code) = (0, start, callee);
                    continue;
                }
                Op::Jump(target) => {
                    next = target as usize;
                    continue;
                }
                Op::Branch(condition, expected, target) => {
                    let Constant::Bool(value) = *read!(condition).scalar() else {
                        return Exit::Fault(None);
                    };
                    next = if value == expected {
                        next + 1
                    } else {
                        target as usize
                    };
                    continue;
                }
                Op::Return(from) => {
                    let value = read!(from).clone();
                    self.registers.truncate(base);
                    let to = self.frames.pop().unwrap().to;
                    let Some(frame) = self.frames.last() else {
                        return Exit::Done(value);
                    };
                    (next, base) = (frame.next, frame.base);
                    code = program.code(frame.code).unwrap();
                    self.registers[base + to as usize] = value;
                    continue;
                }
                Op::Fail => return Exit::Fault(None),
            };
            self.registers[base + *to as usize] = result;
            next += 1;
        }
    }
}
