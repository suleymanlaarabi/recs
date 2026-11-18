//! Scalar execution directly on ECS IR for differential tests.
use super::ecs;
use crate::ir::{
    Builtin, Constant, ConstantId, DeclarationKind, FieldId, Flow, Hir, LocalId, Operation, Type,
    ValueId,
};
use crate::semantic::{eval, numeric};
use crate::source::Span;
use crate::syntax::ast::{Assign, Binary, DeclId};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Scalar(Constant),
    Record(DeclId, Vec<Value>),
}

impl Value {
    fn scalar(&self) -> &Constant {
        match self {
            Self::Scalar(value) => value,
            Self::Record(..) => panic!("oracle expected a scalar"),
        }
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

type Frame = HashMap<LocalId, Value>;
type Result<T> = std::result::Result<T, Fault>;

pub(super) struct Machine<'a> {
    hir: &'a Hir,
    pub globals: Vec<Option<Value>>,
}

impl<'a> Machine<'a> {
    pub fn new(module: &ecs::Module<'a>) -> Self {
        let hir = module.hir;
        let globals = hir
            .declarations
            .iter()
            .zip(&hir.declaration_info)
            .map(|(declaration, info)| match info.kind {
                DeclarationKind::Global { .. } => {
                    declaration.initial_value.map(|id| prepared(hir, id))
                }
                _ => None,
            })
            .collect();
        Self { hir, globals }
    }

    pub fn startup(&mut self, module: &ecs::Module<'_>) -> Result<()> {
        for inv in &module.startup {
            self.call(inv.work, Vec::new())?;
        }
        Ok(())
    }

    fn call(&mut self, id: DeclId, args: Vec<Value>) -> Result<Value> {
        let hir = self.hir;
        let decl = &hir.declarations[id.index()];
        let mut frame: Frame = decl.parameters.clone().map(LocalId).zip(args).collect();
        let mut flow = decl.root.expect("oracle body");
        loop {
            let node = &hir.flows[flow.index()];
            flow = match node.kind {
                Flow::End => {
                    assert!(frame.is_empty());
                    return Ok(unit());
                }
                Flow::Jump(next) => next,
                Flow::Evaluate(value, next) => {
                    self.value(value, &frame)?;
                    next
                }
                Flow::Bind(local, value, next) => {
                    let value = self.value(value, &frame)?;
                    assert!(frame.insert(local, value).is_none());
                    next
                }
                Flow::Assign {
                    target,
                    op,
                    value,
                    next,
                } => {
                    let place = Address::of(hir, target);
                    let value = if op == Assign::Set {
                        self.value(value, &frame)?
                    } else {
                        let old = self.read(&place, &frame).clone();
                        let rhs = self.value(value, &frame)?;
                        let ty = hir.values[target.index()].ty;
                        binary(assign_op(op), &old, &rhs, ty, node.span)?
                    };
                    *self.write(&place, &mut frame) = value;
                    next
                }
                Flow::Branch { condition, yes, no } => {
                    if self.value(condition, &frame)?.truth() {
                        yes
                    } else {
                        no
                    }
                }
                Flow::Leave { from, until, next } => {
                    release(hir, &mut frame, Some(from), until);
                    next
                }
                Flow::Return(value, active) => {
                    let result = value
                        .map(|value| self.value(value, &frame))
                        .transpose()?
                        .unwrap_or_else(unit);
                    release(hir, &mut frame, active, None);
                    assert!(frame.is_empty());
                    return Ok(result);
                }
                _ => unreachable!("unsupported oracle flow"),
            };
        }
    }

    fn value(&mut self, id: ValueId, frame: &Frame) -> Result<Value> {
        let hir = self.hir;
        let value = &hir.values[id.index()];
        let ty = value.ty;
        let fault = |code| Fault {
            code,
            span: value.span,
        };
        Ok(match &value.operation {
            Operation::Local(..) | Operation::Global(..) => {
                self.read(&Address::of(hir, id), frame).clone()
            }
            Operation::Literal(value) => Value::Scalar(value.clone()),
            Operation::Default(field) => prepared(hir, hir.fields[field.index()].prepared.unwrap()),
            Operation::Field(base, field) => {
                let Value::Record(owner, mut fields) = self.value(*base, frame)? else {
                    unreachable!("oracle field receiver");
                };
                fields.swap_remove(member(hir, owner, *field))
            }
            Operation::Unary(op, arg) => {
                let arg = self.value(*arg, frame)?;
                Value::Scalar(numeric::unary(*op, arg.scalar(), ty).ok_or_else(|| fault("N101"))?)
            }
            Operation::Binary(op, left, right) => {
                let ty = hir.values[left.index()].ty;
                let left = self.value(*left, frame)?;
                let right = self.value(*right, frame)?;
                binary(*op, &left, &right, ty, value.span)?
            }
            Operation::Cast(input) => {
                let input = self.value(*input, frame)?;
                Value::Scalar(numeric::cast(input.scalar(), ty).ok_or_else(|| fault("N103"))?)
            }
            Operation::ShortCircuit {
                left,
                right,
                evaluate_right_on,
            } => {
                let left = self.value(*left, frame)?;
                if left.truth() == *evaluate_right_on {
                    self.value(*right, frame)?
                } else {
                    left
                }
            }
            Operation::Call(callee, args) => {
                let args = self.arguments(args.clone(), frame)?;
                self.call(*callee, args)?
            }
            Operation::Builtin(op, args) => {
                let args = self.arguments(args.clone(), frame)?;
                if matches!(op, Builtin::Copy) {
                    args.into_iter().next().unwrap()
                } else {
                    Value::Scalar(
                        numeric::builtin(*op, args[0].scalar(), args.get(1).map(Value::scalar))
                            .unwrap(),
                    )
                }
            }
            Operation::Record(range) => {
                let Type::Record(owner) = ty else {
                    unreachable!()
                };
                let mut fields = vec![unit(); range.len()];
                for &(field, value) in &hir.record_fields[range.start as usize..range.end as usize]
                {
                    fields[member(hir, owner, field)] = self.value(value, frame)?;
                }
                Value::Record(owner, fields)
            }
            Operation::String(parts) => {
                let mut text = String::new();
                for value in self.arguments(parts.clone(), frame)? {
                    eval::append(&mut text, value.scalar()).unwrap();
                }
                Value::Scalar(Constant::String(text.into()))
            }
            _ => unreachable!("unsupported oracle value"),
        })
    }

    fn arguments(&mut self, args: std::ops::Range<u32>, frame: &Frame) -> Result<Vec<Value>> {
        args.map(|arg| self.value(self.hir.operands[arg as usize], frame))
            .collect()
    }

    fn read<'m>(&'m self, place: &Address, frame: &'m Frame) -> &'m Value {
        let mut value = match place.root {
            Root::Local(local) => &frame[&local],
            Root::Global(global) => self.globals[global.index()].as_ref().unwrap(),
        };
        for &field in place.fields.iter().rev() {
            let Value::Record(owner, fields) = value else {
                unreachable!()
            };
            value = &fields[member(self.hir, *owner, field)];
        }
        value
    }

    fn write<'m>(&'m mut self, place: &Address, frame: &'m mut Frame) -> &'m mut Value {
        let mut value = match place.root {
            Root::Local(local) => frame.get_mut(&local).unwrap(),
            Root::Global(global) => self.globals[global.index()].as_mut().unwrap(),
        };
        for &field in place.fields.iter().rev() {
            let Value::Record(owner, fields) = value else {
                unreachable!()
            };
            value = &mut fields[member(self.hir, *owner, field)];
        }
        value
    }
}

enum Root {
    Global(DeclId),
    Local(LocalId),
}

struct Address {
    root: Root,
    fields: Vec<FieldId>,
}

impl Address {
    fn of(hir: &Hir, mut id: ValueId) -> Self {
        let mut fields = Vec::new();
        let root = loop {
            match hir.values[id.index()].operation {
                Operation::Global(global) => break Root::Global(global),
                Operation::Local(local) => break Root::Local(local),
                Operation::Field(base, field) => {
                    fields.push(field);
                    id = base;
                }
                _ => unreachable!("unsupported address"),
            }
        };
        Self { root, fields }
    }
}

fn member(hir: &Hir, owner: DeclId, field: FieldId) -> usize {
    field.index() - hir.declarations[owner.index()].fields.start as usize
}

fn prepared(hir: &Hir, id: ConstantId) -> Value {
    match &hir.constants[id.index()] {
        Constant::Record { owner, fields } => Value::Record(
            *owner,
            fields
                .clone()
                .map(|index| prepared(hir, hir.constant_fields[index as usize]))
                .collect(),
        ),
        constant => Value::Scalar(constant.clone()),
    }
}

fn release(hir: &Hir, frame: &mut Frame, mut from: Option<LocalId>, until: Option<LocalId>) {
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
        Assign::Set => unreachable!(),
    }
}

fn binary(op: Binary, a: &Value, b: &Value, ty: Type, span: Span) -> Result<Value> {
    if matches!(op, Binary::Equal | Binary::NotEqual) {
        return Ok(Value::Scalar(Constant::Bool(
            (a == b) == (op == Binary::Equal),
        )));
    }
    let result = numeric::binary(op, a.scalar(), b.scalar(), ty);
    result.map(Value::Scalar).ok_or_else(|| Fault {
        code: if matches!(op, Binary::Divide | Binary::Remainder)
            && matches!(b.scalar(), Constant::Int(0) | Constant::Duration(0))
        {
            "N102"
        } else {
            "N101"
        },
        span,
    })
}
