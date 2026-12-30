use super::*;
use crate::syntax::ast::{Binary, PassMode, Unary};

impl Verify<'_, '_> {
    pub(super) fn operation(&self, at: Row, value: &Value, record_seen: &mut [usize]) -> Result {
        let hir = self.hir;
        let input = |id: ValueId| {
            at.check(
                id.index() < at.index,
                "expression operand must precede its user",
            )?;
            self.value(at, id)
        };
        let valid = match &value.operation {
            Operation::Error => false,
            Operation::Literal(constant) => {
                self.constant_type(at, constant, value.ty)?;
                value.place == Place::Owned
                    && !matches!(constant, Constant::Record { .. } | Constant::Array { .. })
            }
            Operation::Local(id) => {
                let local = at.get(&hir.locals, id.index())?;
                value.ty == local.ty && value.place == local.place
            }
            Operation::Global(id) => {
                let (ty, place) = match self.kind(at, *id)? {
                    DeclarationKind::Entity => (Some(Type::Entity), Place::Owned),
                    DeclarationKind::Global { mutable } => (
                        hir.declarations[id.index()].result,
                        Place::Addressable {
                            mutable: mutable
                                && (Some(value.span) == hir.persist.anchor
                                    || !hir.persist.api.values().any(|api| api == id)),
                            alias: false,
                        },
                    ),
                    DeclarationKind::Derive => (hir.declarations[id.index()].result, Place::Owned),
                    _ => return Err(at.error("invalid global reference")),
                };
                ty == Some(value.ty) && place == value.place
            }
            Operation::Variant { state, index } => {
                self.variant(at, *state, *index)?;
                value.ty == Type::Bool
            }
            Operation::Time { .. } | Operation::Spent => value.ty == Type::Duration,
            Operation::Field(base, id) => {
                let base = input(*base)?;
                let field = at.get(&hir.fields, id.index())?;
                base.ty == Type::Record(field.owner) && value.ty == field.ty && readable(base)
            }
            Operation::Index {
                base,
                index,
                checked,
            } => {
                let base = input(*base)?;
                let index = input(*index)?;
                at.check(
                    !*checked || matches!(index.ty, Type::Int { .. }),
                    "checked index type",
                )?;
                let id = match base.ty {
                    Type::Array(id) => id,
                    Type::Buffer(id) => {
                        let array = at.get(&hir.arrays, id.index())?;
                        return at.check(
                            *checked
                                && index.ty == crate::ir::U32
                                && value.ty == array.element
                                && matches!(
                                    base.operation,
                                    Operation::Global(_)
                                        | Operation::Field(..)
                                        | Operation::Local(_)
                                )
                                // The element of a loop can be read only.
                                && match (value.place, base.place) {
                                    (
                                        Place::Addressable { mutable, alias },
                                        Place::Addressable {
                                            mutable: owner,
                                            alias: other,
                                        },
                                    ) => mutable <= owner && alias == other,
                                    (place, owner) => place == owner,
                                },
                            "buffer index types",
                        );
                    }
                    Type::Simd { .. } => {
                        return at.check(
                            matches!(index.ty, Type::Int { .. })
                                && value.ty == Type::Float { bits: 32 }
                                && readable(base)
                                && readable(index),
                            "SIMD lane index types",
                        );
                    }
                    _ => return Err(at.error("index receiver type")),
                };
                let array = at.get(&hir.arrays, id.index())?;
                let key = match array.index {
                    Some(owner) => index.ty == Type::Enum(owner),
                    None => matches!(index.ty, Type::Int { .. }),
                };
                key && value.ty == array.element && readable(base) && readable(index)
            }
            Operation::Buffer {
                base,
                op,
                arguments,
            } => {
                use crate::ir::{BufferOp, U32};
                let base = input(*base)?;
                let Type::Buffer(id) = base.ty else {
                    return Err(at.error("buffer operation receiver type"));
                };
                let element = at.get(&hir.arrays, id.index())?.element;
                let expected = op.arguments(id, element);
                let mut actual = [None; 2];
                for (slot, &id) in actual.iter_mut().zip(arguments) {
                    if let Some(id) = id {
                        let argument = input(id)?;
                        at.check(
                            matches!(argument.place, Place::Reference { mutable: false })
                                == (*op == BufferOp::Append),
                            "buffer operation argument mode",
                        )?;
                        *slot = Some(argument.ty);
                    }
                }
                matches!(
                    base.operation,
                    Operation::Global(_) | Operation::Field(..) | Operation::Local(_)
                ) && match base.place {
                    Place::Addressable { mutable, .. } => mutable || !op.writes(),
                    _ => false,
                } && expected == actual
                    && value.ty == if op.writes() { Type::Unit } else { U32 }
            }
            Operation::Array(range) => {
                let Type::Array(id) = value.ty else {
                    return Err(at.error("array operation has no array type"));
                };
                let array = at.get(&hir.arrays, id.index())?;
                let items = at.slice(&hir.operands, range)?;
                at.check(
                    items.len() == array.length as usize,
                    "array length mismatch",
                )?;
                for &item in items {
                    let item = input(item)?;
                    at.check(
                        item.ty == array.element && by_value(item),
                        "invalid array item",
                    )?;
                }
                value.place == Place::Owned
            }
            Operation::Simd(range) => {
                let Type::Simd { lanes } = value.ty else {
                    return Err(at.error("SIMD operation has no SIMD type"));
                };
                let items = at.slice(&hir.operands, range)?;
                at.check(
                    items.len() == 1 || items.len() == usize::from(lanes),
                    "SIMD operand count mismatch",
                )?;
                for &item in items {
                    let item = input(item)?;
                    at.check(
                        item.ty == Type::Float { bits: 32 } && readable(item),
                        "invalid SIMD lane operand",
                    )?;
                }
                value.place == Place::Owned
            }
            Operation::Repeat(item) => {
                let Type::Array(id) = value.ty else {
                    return Err(at.error("array operation has no array type"));
                };
                let item = input(*item)?;
                item.ty == at.get(&hir.arrays, id.index())?.element
                    && by_value(item)
                    && value.place == Place::Owned
            }
            Operation::Access(base, key) => {
                let owner = self.key(at, *key, true)?;
                let mutable = !matches!(self.kind(at, owner)?, DeclarationKind::Projection);
                input(*base)?.ty == Type::Entity
                    && value.ty == Type::Record(owner)
                    && value.place == Place::Optional { mutable }
            }
            Operation::Follow(base, relation) => {
                let kind = self.kind(at, *relation)?;
                input(*base)?.ty == Type::Entity
                    && matches!(
                        kind,
                        DeclarationKind::Relation {
                            exclusive: true,
                            ..
                        }
                    )
                    && value.ty == Type::Entity
                    && value.place == Place::Owned
            }
            Operation::Unary(op, id) => {
                let arg = input(*id)?;
                value.ty == arg.ty
                    && match op {
                        Unary::Not => arg.ty == Type::Bool && readable(arg),
                        Unary::Negate => {
                            matches!(
                                arg.ty,
                                Type::Int { signed: true, .. }
                                    | Type::Float { .. }
                                    | Type::Simd { .. }
                            ) && readable(arg)
                        }
                        Unary::BitNot => arg.ty.is_integer() && readable(arg),
                        Unary::Borrow => {
                            matches!(arg.place, Place::Addressable { .. })
                                && value.place == Place::Reference { mutable: false }
                        }
                        Unary::BorrowMut => {
                            writable(arg) && value.place == Place::Reference { mutable: true }
                        }
                    }
            }
            Operation::Binary(op, left, right) => {
                let left = input(*left)?;
                let right = input(*right)?;
                left.ty == right.ty
                    && readable(left)
                    && readable(right)
                    && match op {
                        Binary::And | Binary::Or => false,
                        Binary::Equal | Binary::NotEqual => {
                            left.ty != Type::Unit && value.ty == Type::Bool
                        }
                        // Handles only have an order for the row a search keeps.
                        Binary::Less if left.ty == Type::Entity => value.ty == Type::Bool,
                        Binary::Less
                        | Binary::LessEqual
                        | Binary::Greater
                        | Binary::GreaterEqual => left.ty.is_numeric() && value.ty == Type::Bool,
                        Binary::BitAnd
                        | Binary::BitOr
                        | Binary::BitXor
                        | Binary::Shl
                        | Binary::Shr => left.ty.is_integer() && value.ty == left.ty,
                        Binary::Add | Binary::Subtract | Binary::Multiply | Binary::Divide => {
                            (left.ty.is_numeric() || left.ty.is_simd()) && value.ty == left.ty
                        }
                        _ => left.ty.is_numeric() && value.ty == left.ty,
                    }
            }
            Operation::ShortCircuit {
                left,
                right,
                otherwise,
                ..
            } => {
                let left = input(*left)?;
                let right = input(*right)?;
                let alternative = otherwise.map(input).transpose()?.unwrap_or(left);
                left.ty == Type::Bool
                    && readable(left)
                    && [right, alternative]
                        .into_iter()
                        .all(|arg| arg.ty == value.ty && readable(arg))
            }
            Operation::QueryIndex { query, entity } => {
                hir.query_locals.contains_key(&query.index())
                    && input(*entity)?.ty == Type::Entity
                    && value.ty == U32
            }
            Operation::QueryRows { query, index } => {
                let query = at.get(&hir.queries, query.index())?;
                let terms = at.slice(&hir.terms, &query.terms)?;
                let valid = !query.changed
                    && terms.iter().all(|term| match term.selector {
                        Match::Pair { .. } => false,
                        Match::Component(id) => !matches!(
                            hir.declaration_info[id.index()].kind,
                            DeclarationKind::Projection
                        ),
                        Match::Source => true,
                    });
                valid
                    && value.place == Place::Owned
                    && if let Some(index) = index {
                        let index = input(*index)?;
                        value.ty == Type::Entity && index.ty == U32 && readable(index)
                    } else {
                        value.ty == U32
                    }
            }
            Operation::Cast(id) => {
                let arg = input(*id)?;
                arg.ty.converts_to(value.ty) && readable(arg)
            }
            Operation::Call(id, args) => {
                at.check(
                    matches!(self.kind(at, *id)?, DeclarationKind::Function),
                    "invalid callee",
                )?;
                let decl = &hir.declarations[id.index()];
                let params = at.slice(&hir.locals, &decl.parameters)?;
                let args = at.slice(&hir.operands, args)?;
                at.check(params.len() == args.len(), "call arity mismatch")?;
                for (param, &arg) in params.iter().zip(args) {
                    let arg = input(arg)?;
                    let valid_mode = match param.origin {
                        Origin::Parameter(PassMode::Value) => by_value(arg),
                        Origin::Parameter(mode) => {
                            arg.place
                                == Place::Reference {
                                    mutable: matches!(mode, PassMode::Exclusive),
                                }
                        }
                        _ => false,
                    };
                    at.check(
                        arg.ty == param.ty && valid_mode,
                        "call argument violates signature",
                    )?;
                }
                decl.result == Some(value.ty) && value.place == Place::Owned
            }
            Operation::Builtin(op, args) => {
                let args = at.slice(&hir.operands, args)?;
                match (op, args) {
                    (Builtin::Min | Builtin::Max | Builtin::Atan2, [left, right]) => {
                        let left = input(*left)?;
                        let right = input(*right)?;
                        (value.ty.is_numeric() || value.ty.is_simd())
                            && (!matches!(op, Builtin::Atan2)
                                || matches!(value.ty, Type::Float { .. }))
                            && left.ty == value.ty
                            && right.ty == value.ty
                            && readable(left)
                            && readable(right)
                    }
                    (Builtin::Clamp, [arg, low, high]) => {
                        let operands = [input(*arg)?, input(*low)?, input(*high)?];
                        (value.ty.is_numeric() || value.ty.is_simd())
                            && operands
                                .into_iter()
                                .all(|operand| operand.ty == value.ty && readable(operand))
                    }
                    (Builtin::Fma | Builtin::Select, [a, b, c]) => {
                        let operands = [input(*a)?, input(*b)?, input(*c)?];
                        value.ty.is_float_like()
                            && operands
                                .into_iter()
                                .all(|operand| operand.ty == value.ty && readable(operand))
                    }
                    (
                        Builtin::Sqrt
                        | Builtin::Abs
                        | Builtin::Floor
                        | Builtin::Fract
                        | Builtin::Hash
                        | Builtin::Stir
                        | Builtin::Chosen
                        | Builtin::Rand01
                        | Builtin::TrailingZeros
                        | Builtin::LeadingZeros
                        | Builtin::CountOnes
                        | Builtin::Sin
                        | Builtin::Cos
                        | Builtin::Tan
                        | Builtin::Copy
                        | Builtin::Seconds,
                        [arg],
                    ) => {
                        let arg = input(*arg)?;
                        readable(arg)
                            && match op {
                                Builtin::Abs => {
                                    value.ty == arg.ty && (arg.ty.is_numeric() || arg.ty.is_simd())
                                }
                                Builtin::Hash => {
                                    value.ty == U32 && (arg.ty == U32 || arg.ty == Type::Entity)
                                }
                                Builtin::Stir | Builtin::Chosen => value.ty == U32 && arg.ty == U32,
                                Builtin::TrailingZeros
                                | Builtin::LeadingZeros
                                | Builtin::CountOnes => value.ty == U32 && arg.ty.is_integer(),
                                Builtin::Rand01 => {
                                    value.ty == Type::Float { bits: 32 } && arg.ty == U32
                                }
                                Builtin::Sqrt | Builtin::Floor | Builtin::Fract => {
                                    value.ty.is_float_like() && value.ty == arg.ty
                                }
                                Builtin::Sin | Builtin::Cos | Builtin::Tan => {
                                    matches!(value.ty, Type::Float { .. }) && value.ty == arg.ty
                                }
                                Builtin::Copy => value.ty == arg.ty,
                                Builtin::Seconds => {
                                    arg.ty == Type::Duration && value.ty == Type::Float { bits: 64 }
                                }
                                _ => unreachable!(),
                            }
                    }
                    _ => false,
                }
            }
            Operation::Print { input: arg, .. } => {
                let arg = input(*arg)?;
                readable(arg)
                    && arg.ty.is_formattable()
                    && value.ty == Type::Unit
                    && value.place == Place::Owned
            }
            Operation::String(args) | Operation::Changed(args) => {
                let string = matches!(value.operation, Operation::String(_));
                for &arg in at.slice(&hir.operands, args)? {
                    let arg = input(arg)?;
                    at.check(
                        readable(arg) && (!string || arg.ty.is_formattable()),
                        "invalid expression list operand",
                    )?;
                }
                value.ty == if string { Type::String } else { Type::Bool }
            }
            Operation::Record(range) => {
                let Type::Record(id) = value.ty else {
                    return Err(at.error("record operation has no record type"));
                };
                let declared = &hir.declarations[id.index()].fields;
                let fields = at.slice(&hir.record_fields, range)?;
                at.check(declared.len() == fields.len(), "record arity mismatch")?;
                for &(field, id) in fields {
                    at.check(
                        declared.contains(&field.0),
                        "field belongs to a different record",
                    )?;
                    at.check(
                        std::mem::replace(&mut record_seen[field.index()], at.index) != at.index
                            && by_value(input(id)?),
                        "invalid or duplicate record field",
                    )?;
                }
                true
            }
            Operation::Default(id) => {
                let field = at.get(&hir.fields, id.index())?;
                field.has_default && value.ty == field.ty
            }
            Operation::Spawn(prefab, entries) => {
                if let Some(id) = prefab {
                    self.prefab(at, *id)?;
                }
                for entry in at.slice(&hir.entries, entries)? {
                    self.entry_inputs(*entry, input)?;
                }
                value.ty == Type::Entity
            }
            Operation::Add(base, entry) => {
                self.entry(at, *entry)?;
                self.entry_inputs(*entry, input)?;
                input(*base)?.ty == Type::Entity && value.ty == Type::Unit
            }
            Operation::Remove(base, key) => {
                self.key(at, *key, false)?;
                if let Key::Pair { target, .. } = key {
                    at.check(readable(input(*target)?), "invalid pair target")?;
                }
                input(*base)?.ty == Type::Entity && value.ty == Type::Unit
            }
        };
        at.check(valid, "operation violates its type or operand contract")
    }

    fn entry_inputs<'a>(
        &self,
        entry: Entry,
        input: impl Fn(ValueId) -> Result<&'a Value>,
    ) -> Result {
        if let Key::Pair { target, .. } = entry.key {
            input(target)?;
        }
        if let Some(id) = entry.value {
            input(id)?;
        }
        Ok(())
    }
}

pub(super) fn readable(value: &Value) -> bool {
    matches!(value.place, Place::Owned | Place::Addressable { .. })
}

pub(super) fn by_value(value: &Value) -> bool {
    matches!(
        value.place,
        Place::Owned | Place::Addressable { alias: false, .. }
    )
}

pub(super) fn writable(value: &Value) -> bool {
    matches!(value.place, Place::Addressable { mutable: true, .. })
}
