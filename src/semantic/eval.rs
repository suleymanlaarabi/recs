//! Evaluate typed operations using an explicit, memoized dependency stack.
use super::numeric;
use super::*;

#[derive(Clone, Copy)]
enum State {
    New,
    Active,
    Done(Option<ConstantId>),
}

pub(super) struct Evaluator {
    state: Vec<State>,
    handle_use: Vec<Option<Span>>,
    stack: Vec<(ValueId, usize)>,
}

impl Evaluator {
    pub fn new(values: usize) -> Self {
        Self {
            state: vec![State::New; values],
            handle_use: vec![None; values],
            stack: Vec::new(),
        }
    }

    pub fn cached(&self, value: ValueId) -> Option<ConstantId> {
        match self.state[value.index()] {
            State::Done(id) => id,
            _ => None,
        }
    }

    pub fn evaluate(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
        constant: bool,
    ) -> Option<ConstantId> {
        if matches!(self.state[root.index()], State::New) {
            self.state[root.index()] = State::Active;
            self.stack.push((root, 0));
        }
        while let Some(&(value, index)) = self.stack.last() {
            if let Some(child) = self.dependency(checker, value, index) {
                match self.state[child.index()] {
                    State::New => {
                        self.state[child.index()] = State::Active;
                        self.stack.push((child, 0));
                    }
                    State::Active => {
                        let mut diagnostic = Diagnostic::new(
                            "E312",
                            checker.get(value).span,
                            "cyclic initializer dependency",
                        );
                        for &(parent, _) in self.stack.iter().rev().skip(1) {
                            diagnostic = diagnostic.note(
                                checker.get(parent).span,
                                "evaluation depends on this expression",
                            );
                            if parent == child {
                                break;
                            }
                        }
                        checker.diagnostics.push(diagnostic);
                        self.fail_path();
                    }
                    State::Done(None) => self.fail_path(),
                    State::Done(Some(_)) => {
                        self.handle_use[value.index()] =
                            self.handle_use[value.index()].or(self.handle_use[child.index()]);
                        self.stack.last_mut().unwrap().1 += 1;
                    }
                }
            } else {
                self.stack.pop();
                let computed = self.compute(checker, value);
                self.state[value.index()] = State::Done(computed);
            }
        }
        let value = self.cached(root)?;
        if constant && let Some(span) = self.handle_use[root.index()] {
            checker.world_read(span);
            return None;
        }
        Some(value)
    }

    fn fail_path(&mut self) {
        for (value, _) in self.stack.drain(..) {
            self.state[value.index()] = State::Done(None);
        }
    }

    fn dependency(&self, checker: &Checker<'_, '_>, id: ValueId, index: usize) -> Option<ValueId> {
        let hir = &checker.hir;
        let single = |value| (index == 0).then_some(value);
        match &checker.get(id).operation {
            Operation::Global(decl)
                if matches!(
                    checker.ast.declaration(*decl).kind,
                    Decl::Global { mutable: false, .. }
                ) =>
            {
                (index == 0)
                    .then(|| hir.declarations[decl.index()].value)
                    .flatten()
            }
            Operation::Default(field) => (index == 0)
                .then(|| hir.fields[field.index()].default)
                .flatten(),
            Operation::Unary(_, value) | Operation::Cast(value) | Operation::Field(value, _) => {
                single(*value)
            }
            Operation::Binary(_, left, right) => match index {
                0 => Some(*left),
                1 => Some(*right),
                _ => None,
            },
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
            } => match index {
                0 => Some(*left),
                1 if self.take_right(checker, *left, *evaluate_right_on) => Some(*right),
                _ => None,
            },
            Operation::Builtin(_, range) | Operation::String(range) => hir.operands
                [range.start as usize..range.end as usize]
                .get(index)
                .copied(),
            Operation::Call(function, range) if hir.engine.as_ref()?.math(*function).is_some() => {
                hir.operands[range.start as usize..range.end as usize]
                    .get(index)
                    .copied()
            }
            Operation::Record(range) => hir.record_fields[range.start as usize..range.end as usize]
                .get(index)
                .map(|&(_, value)| value),
            _ => None,
        }
    }

    fn take_right(&self, checker: &Checker<'_, '_>, left: ValueId, on: bool) -> bool {
        self.cached(left).is_some_and(|id| {
            matches!(&checker.hir.constants[id.index()],
            Constant::Bool(value) if *value == on)
        })
    }

    fn compute(&mut self, checker: &mut Checker<'_, '_>, id: ValueId) -> Option<ConstantId> {
        let value = &checker.hir.values[id.index()];
        if value.ty == Type::Error {
            return None;
        }
        let hir = &checker.hir;
        let get = |id| self.cached(id).map(|id| &hir.constants[id.index()]);
        let result = match &value.operation {
            Operation::Literal(value) => Some(value.clone()),
            Operation::Global(decl) => match checker.ast.declaration(*decl).kind {
                Decl::Entity { .. } => {
                    self.handle_use[id.index()] = Some(value.span);
                    Some(Constant::Entity(*decl))
                }
                Decl::Global { mutable: false, .. } => {
                    return self.cached(hir.declarations[decl.index()].value?);
                }
                _ => return None,
            },
            Operation::Default(field) => return self.cached(hir.fields[field.index()].default?),
            Operation::Cast(inner) => numeric::cast(get(*inner)?, value.ty),
            Operation::Unary(op, arg) => numeric::unary(*op, get(*arg)?, value.ty),
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
            } => {
                return self.cached(if self.take_right(checker, *left, *evaluate_right_on) {
                    *right
                } else {
                    *left
                });
            }
            Operation::Binary(op, left, right) => {
                if matches!(op, Binary::Equal | Binary::NotEqual) {
                    let equal = hir.equal(self.cached(*left)?, self.cached(*right)?);
                    Some(Constant::Bool(equal == (*op == Binary::Equal)))
                } else {
                    numeric::binary(*op, get(*left)?, get(*right)?, checker.get(*left).ty)
                }
            }
            Operation::Builtin(op, range) => {
                let args = &hir.operands[range.start as usize..range.end as usize];
                let first = *args.first()?;
                if matches!(op, Builtin::Copy) {
                    return self.cached(first);
                }
                let second = args.get(1).and_then(|&arg| get(arg));
                numeric::builtin(*op, get(first)?, second)
            }
            Operation::Call(function, range) => {
                let name = hir.engine.as_ref()?.math(*function)?;
                let args = &hir.operands[range.start as usize..range.end as usize];
                let f32_value = |value| match get(value)? {
                    Constant::F32(number) => Some(*number),
                    _ => None,
                };
                let vector = |value| {
                    let Constant::Record { fields, .. } = get(value)? else {
                        return None;
                    };
                    let load = |offset| match hir.constants
                        [hir.constant_fields[(fields.start + offset) as usize].index()]
                    {
                        Constant::F32(number) => Some(number),
                        _ => None,
                    };
                    Some([load(0)?, load(1)?, load(2)?])
                };
                let &[a, b, c] = args else { return None };
                let rotation = if name == "look_at" {
                    super::engine::look_at(vector(a)?, vector(b)?, vector(c)?)
                } else {
                    super::engine::rotation_euler(f32_value(a)?, f32_value(b)?, f32_value(c)?)
                };
                let Type::Record(owner) = value.ty else {
                    return None;
                };
                let start = checker.hir.constant_fields.len() as u32;
                for value in rotation {
                    let id = ConstantId(checker.hir.constants.len() as u32);
                    checker.hir.constants.push(Constant::F32(value));
                    checker.hir.constant_fields.push(id);
                }
                Some(Constant::Record {
                    owner,
                    fields: start..start + 4,
                })
            }
            Operation::String(parts) => {
                let mut string = String::new();
                for &part in &hir.operands[parts.start as usize..parts.end as usize] {
                    append(&mut string, get(part)?)?;
                }
                Some(Constant::String(string.into_boxed_str()))
            }
            Operation::Record(fields) => {
                let Type::Record(owner) = value.ty else {
                    return None;
                };
                let declared = checker.hir.declarations[owner.index()].fields.clone();
                let fields = &checker.hir.record_fields[fields.start as usize..fields.end as usize];
                if fields.len() != declared.len() {
                    return None;
                }
                let start = checker.hir.constant_fields.len();
                checker
                    .hir
                    .constant_fields
                    .resize(start + fields.len(), ConstantId(0));
                for &(field, value) in fields {
                    let slot = start + (field.0 - declared.start) as usize;
                    checker.hir.constant_fields[slot] = self.cached(value)?;
                }
                Some(Constant::Record {
                    owner,
                    fields: start as u32..checker.hir.constant_fields.len() as u32,
                })
            }
            Operation::Field(base, field) => {
                let Constant::Record { fields, .. } = get(*base)? else {
                    return None;
                };
                let owner = hir.fields[field.index()].owner;
                let index = field.0 - hir.declarations[owner.index()].fields.start;
                return hir
                    .constant_fields
                    .get((fields.start + index) as usize)
                    .copied();
            }
            _ => return None, // Illegal initializer operations were rejected during typing.
        };
        if let Some(result) = result {
            let id = ConstantId(checker.hir.constants.len() as u32);
            checker.hir.constants.push(result);
            Some(id)
        } else {
            checker.error(
                "E307",
                value.span,
                "invalid constant calculation or result out of range",
            );
            None
        }
    }
}

pub(crate) fn append(output: &mut String, value: &Constant) -> Option<()> {
    use std::fmt::Write;
    match value {
        Constant::String(value) => output.push_str(value),
        Constant::Bool(value) => write!(output, "{value}").ok()?,
        Constant::Int(value) => write!(output, "{value}").ok()?,
        Constant::F32(value) => write!(output, "{value}").ok()?,
        Constant::F64(value) => write!(output, "{value}").ok()?,
        Constant::Duration(value) => write!(output, "{value}ns").ok()?,
        _ => return None,
    }
    Some(())
}
