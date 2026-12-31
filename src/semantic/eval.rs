//! Evaluate compile-time expressions with the language's typed scalar operations.
mod calls;
mod compile;
mod initializers;
mod machine;

pub(super) use calls::Calls;

#[cfg(feature = "native")]
pub(super) use calls::bake_spawns;

use super::numeric;
use super::*;
use crate::ir::engine::Rotation;

pub(super) struct Evaluator(Mode);

enum Mode {
    Initializers(initializers::Initializers),
    Calls(calls::Calls),
}

impl Evaluator {
    pub fn new(values: usize, has_constant_functions: bool) -> Self {
        if has_constant_functions {
            Self(Mode::Calls(calls::Calls::new(values)))
        } else {
            Self(Mode::Initializers(initializers::Initializers::new(values)))
        }
    }

    pub fn cached(&self, value: ValueId) -> Option<ConstantId> {
        match &self.0 {
            Mode::Initializers(evaluator) => evaluator.cached(value),
            Mode::Calls(evaluator) => evaluator.cached(value),
        }
    }

    pub fn evaluate(
        &mut self,
        checker: &mut Checker<'_, '_>,
        value: ValueId,
    ) -> Option<ConstantId> {
        match &mut self.0 {
            Mode::Initializers(evaluator) => evaluator.evaluate(checker, value),
            Mode::Calls(evaluator) => evaluator.evaluate(checker, value),
        }
    }
}

/// A successful trial can replace a pure integer or boolean call. Faults and
/// calls outside the small trial budget keep their original runtime path.
pub(super) fn fold_calls(checker: &mut Checker<'_, '_>) {
    if !checker.has_constant_functions || !checker.diagnostics.is_empty() {
        return;
    }
    let mut evaluator = calls::Calls::new(checker.hir.values.len());
    for index in 0..checker.hir.values.len() {
        let value = &checker.hir.values[index];
        let Operation::Call(function, ref args) = value.operation else {
            continue;
        };
        if !matches!(value.ty, Type::Int { .. } | Type::Bool)
            || !checker.hir.declarations[function.index()].constant_function
            || !checker.hir.operands[args.start as usize..args.end as usize]
                .iter()
                .all(|arg| match checker.get(*arg).operation {
                    Operation::Literal(Constant::Int(_) | Constant::Bool(_)) => true,
                    Operation::Global(id) => {
                        checker.hir.declarations[id.index()]
                            .initial_value
                            .is_some_and(|id| {
                                matches!(
                                    checker.hir.constants[id.index()],
                                    Constant::Int(_) | Constant::Bool(_)
                                )
                            })
                            && matches!(
                                checker.hir.declaration_info[id.index()].kind,
                                DeclarationKind::Global { mutable: false }
                            )
                    }
                    _ => false,
                })
        {
            continue;
        }
        if let Some(result) = evaluator.try_scalar(checker, ValueId(index as u32)) {
            let literal = checker.hir.constants[result.index()].clone();
            if matches!(literal, Constant::Int(_) | Constant::Bool(_)) {
                checker.hir.values[index].operation = Operation::Literal(literal);
            }
        }
        checker.diagnostics = Diagnostics::default();
    }
}

pub(super) fn dependency(
    checker: &Checker<'_, '_>,
    id: ValueId,
    index: usize,
    evaluated: impl FnOnce(ValueId) -> Option<ConstantId>,
) -> Option<ValueId> {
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
        Operation::Unary(_, value)
        | Operation::Cast(value)
        | Operation::Field(value, _)
        | Operation::Repeat(value) => single(*value),
        Operation::Index {
            base, index: key, ..
        } => match index {
            0 => Some(*base),
            1 => Some(*key),
            _ => None,
        },
        Operation::Array(range) => hir.operands[range.start as usize..range.end as usize]
            .get(index)
            .copied(),
        Operation::Binary(_, left, right) => match index {
            0 => Some(*left),
            1 => Some(*right),
            _ => None,
        },
        Operation::ShortCircuit {
            left: lhs,
            right,
            evaluate_right_on,
            otherwise,
        } => match index {
            0 => Some(*lhs),
            1 => match evaluated(*lhs).map(|id| &hir.constants[id.index()]) {
                Some(Constant::Bool(flag)) if flag == evaluate_right_on => Some(*right),
                Some(Constant::Bool(_)) => *otherwise,
                _ => None,
            },
            _ => None,
        },
        Operation::Builtin(_, range) | Operation::String(range) | Operation::Simd(range) => hir
            .operands[range.start as usize..range.end as usize]
            .get(index)
            .copied(),
        Operation::Call(function, range)
            if hir.declarations[function.index()].constant_function
                || hir
                    .engine
                    .as_ref()
                    .and_then(|engine| engine.rotation(*function))
                    .is_some() =>
        {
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

pub(super) fn compute(
    checker: &mut Checker<'_, '_>,
    id: ValueId,
    operand: impl Fn(usize, ValueId) -> Option<ConstantId>,
    report: impl FnOnce(&mut Checker<'_, '_>, Span),
) -> Option<ConstantId> {
    let value = &checker.hir.values[id.index()];
    if value.ty == Type::Error {
        return None;
    }
    let hir = &checker.hir;
    let get = |index, value| operand(index, value).map(|id| &hir.constants[id.index()]);
    let result = match &value.operation {
        // The size of a mesh, read while scenes expand.
        Operation::Error => {
            let &extent = checker.extents.get(&id)?;
            let Type::Record(owner) = value.ty else {
                return None;
            };
            let Some(size) = checker.ast.extents[extent as usize].value else {
                checker.missing = Some(extent);
                return None;
            };
            let start = checker.hir.constant_fields.len() as u32;
            for value in size {
                let id = ConstantId(checker.hir.constants.len() as u32);
                checker.hir.constants.push(Constant::F32(value));
                checker.hir.constant_fields.push(id);
            }
            Some(Constant::Record {
                owner,
                fields: start..start + 3,
            })
        }
        Operation::Literal(value) => Some(value.clone()),
        Operation::Global(decl) => match checker.ast.declaration(*decl).kind {
            Decl::Entity { .. } => Some(Constant::Entity(*decl)),
            Decl::Global { mutable: false, .. } => {
                return operand(0, hir.declarations[decl.index()].value?);
            }
            _ => return None,
        },
        Operation::Default(field) => return operand(0, hir.fields[field.index()].default?),
        Operation::Cast(inner) => numeric::cast_to(hir, get(0, *inner)?, value.ty),
        Operation::Unary(op, arg) => numeric::unary(*op, get(0, *arg)?, value.ty),
        Operation::ShortCircuit {
            left,
            right,
            evaluate_right_on,
            otherwise,
        } => {
            let lhs = operand(0, *left)?;
            return if matches!(hir.constants[lhs.index()], Constant::Bool(value) if value == *evaluate_right_on)
            {
                operand(1, *right)
            } else if let Some(otherwise) = otherwise {
                operand(1, *otherwise)
            } else {
                Some(lhs)
            };
        }
        Operation::Binary(op, left, right) => {
            if matches!(op, Binary::Equal | Binary::NotEqual) {
                let equal = hir.equal(operand(0, *left)?, operand(1, *right)?);
                Some(Constant::Bool(equal == (*op == Binary::Equal)))
            } else {
                numeric::binary(*op, get(0, *left)?, get(1, *right)?, checker.get(*left).ty)
            }
        }
        Operation::Simd(range) => {
            let args = &hir.operands[range.start as usize..range.end as usize];
            let mut lanes = Vec::with_capacity(args.len());
            for (i, &arg) in args.iter().enumerate() {
                let Constant::F32(n) = *get(i, arg)? else {
                    return None;
                };
                lanes.push(n);
            }
            match value.ty {
                Type::Simd { lanes: 4 } => Some(Constant::Simd4(if lanes.len() == 1 {
                    [lanes[0]; 4]
                } else {
                    lanes.try_into().ok()?
                })),
                Type::Simd { lanes: 8 } => Some(Constant::Simd8(if lanes.len() == 1 {
                    [lanes[0]; 8]
                } else {
                    lanes.try_into().ok()?
                })),
                _ => None,
            }
        }
        Operation::Builtin(op, range) => {
            let args = &hir.operands[range.start as usize..range.end as usize];
            let first = *args.first()?;
            if matches!(op, Builtin::Copy) {
                return operand(0, first);
            }
            if op.counts_bits() {
                numeric::bit_count(*op, get(0, first)?, hir.values[first.index()].ty)
            } else {
                let second = args.get(1).and_then(|&arg| get(1, arg));
                let third = args.get(2).and_then(|&arg| get(2, arg));
                numeric::builtin(*op, get(0, first)?, second, third, value.ty)
            }
        }
        Operation::Call(function, range) => {
            let rotation = hir.engine.as_ref()?.rotation(*function)?;
            let args = &hir.operands[range.start as usize..range.end as usize];
            let f32_value = |index, value| match get(index, value)? {
                Constant::F32(number) => Some(*number),
                _ => None,
            };
            let vector = |index, value| {
                let Constant::Record { fields, .. } = get(index, value)? else {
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
            let rotation = match rotation {
                Rotation::LookAt => {
                    super::engine::look_at(vector(0, a)?, vector(1, b)?, vector(2, c)?)
                }
                Rotation::Euler => super::engine::rotation_euler(
                    f32_value(0, a)?,
                    f32_value(1, b)?,
                    f32_value(2, c)?,
                ),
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
            for (index, &part) in hir.operands[parts.start as usize..parts.end as usize]
                .iter()
                .enumerate()
            {
                append(
                    hir,
                    &mut string,
                    get(index, part)?,
                    hir.values[part.index()].ty,
                )?;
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
            for (index, &(field, value)) in fields.iter().enumerate() {
                let slot = start + (field.0 - declared.start) as usize;
                checker.hir.constant_fields[slot] = operand(index, value)?;
            }
            Some(Constant::Record {
                owner,
                fields: start as u32..checker.hir.constant_fields.len() as u32,
            })
        }
        Operation::Array(items) => {
            let Type::Array(ty) = value.ty else {
                return None;
            };
            let start = checker.hir.constant_fields.len();
            for (index, &item) in checker.hir.operands[items.start as usize..items.end as usize]
                .to_vec()
                .iter()
                .enumerate()
            {
                let id = operand(index, item)?;
                checker.hir.constant_fields.push(id);
            }
            Some(Constant::Array {
                ty,
                items: start as u32..checker.hir.constant_fields.len() as u32,
            })
        }
        Operation::Repeat(item) => {
            let Type::Array(ty) = value.ty else {
                return None;
            };
            let id = operand(0, *item)?;
            let length = checker.hir.arrays[ty.index()].length as usize;
            let start = checker.hir.constant_fields.len();
            checker.hir.constant_fields.resize(start + length, id);
            Some(Constant::Array {
                ty,
                items: start as u32..checker.hir.constant_fields.len() as u32,
            })
        }
        Operation::Index { base, index, .. } => {
            let Constant::Array { items, .. } = get(0, *base)? else {
                return None;
            };
            let Constant::Int(index) = *get(1, *index)? else {
                return None;
            };
            let index = u32::try_from(index)
                .ok()
                .filter(|&index| index < items.len() as u32)?;
            return hir
                .constant_fields
                .get((items.start + index) as usize)
                .copied();
        }
        Operation::Field(base, field) => {
            let Constant::Record { fields, .. } = get(0, *base)? else {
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
        report(checker, value.span);
        None
    }
}
const INSTRUCTION_LIMIT: u32 = 1_000_000;
const CALL_LIMIT: usize = 256;
const INVALID_CALCULATION: &str = "invalid constant calculation or result out of range";
pub(crate) fn append(hir: &Hir, output: &mut String, value: &Constant, ty: Type) -> Option<()> {
    if let (Constant::Int(index), Type::Enum(id)) = (value, ty) {
        output.push_str(hir.variant_name(id, *index));
        return Some(());
    }
    append_scalar(output, value)
}

fn append_scalar(output: &mut String, value: &Constant) -> Option<()> {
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
