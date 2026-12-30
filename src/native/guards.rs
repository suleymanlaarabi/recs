//! The run-time check that each operation needs.
use super::low::{CastBounds, Guard};
use crate::ir::{Flow, Hir, Operation, RuntimeCheck, Site, Type};
use crate::syntax::ast::{Assign, Binary};

/// Bind all dynamic failure edges, including their typed bounds, before emission.
pub(super) fn for_site(hir: &Hir, site: Site) -> Guard {
    match site {
        Site::Flow(id) => {
            let flow = &hir.flows[id.index()].kind;
            let Flow::Assign { op, target, .. } = *flow else {
                unreachable!("guard on a non-assignment");
            };
            if flow.runtime_check(hir).is_none() {
                Guard::None
            } else if hir.flow_check(id).is_none() {
                Guard::Proven(site)
            } else {
                let ty = hir.values[target.index()].ty;
                if matches!(op, Assign::Shl | Assign::Shr) {
                    shift(ty)
                } else {
                    arithmetic(matches!(op, Assign::Divide | Assign::Remainder), ty)
                }
            }
        }
        Site::Value(id) => {
            let value = &hir.values[id.index()];
            match value.runtime_check() {
                // `Op::Subscript` checks indices.
                None
                | Some(
                    RuntimeCheck::SpawnAtPublication
                    | RuntimeCheck::AddAtPublication
                    | RuntimeCheck::IndexBounds,
                ) => Guard::None,
                Some(RuntimeCheck::CheckedArithmetic) => {
                    if matches!(
                        value.operation,
                        Operation::Binary(Binary::Shl | Binary::Shr, ..)
                    ) {
                        shift(value.ty)
                    } else {
                        arithmetic(
                            matches!(
                                value.operation,
                                Operation::Binary(Binary::Divide | Binary::Remainder, ..)
                            ),
                            value.ty,
                        )
                    }
                }
                Some(RuntimeCheck::NumericConversion) => {
                    let Operation::Cast(input) = value.operation else {
                        unreachable!()
                    };
                    conversion(hir, hir.values[input.index()].ty, value.ty)
                }
                _ => unreachable!("unsupported native check"),
            }
        }
        Site::Declaration(_) => unreachable!("declaration guard"),
    }
}

fn shift(ty: Type) -> Guard {
    let Type::Int { bits, .. } = ty else {
        unreachable!("verified shift type");
    };
    Guard::Shift(bits)
}

fn arithmetic(divide: bool, ty: Type) -> Guard {
    if divide {
        let signed_min = match ty {
            Type::Int { signed: true, bits } => Some(bits),
            _ => None,
        };
        Guard::Division { signed_min }
    } else {
        Guard::Overflow
    }
}

fn conversion(hir: &Hir, input: Type, output: Type) -> Guard {
    let (signed, bits) = integer(output);
    let (min, max) = hir.integer_range(output).unwrap();
    if let Type::Float { bits: float_bits } = input {
        let precision = if float_bits == 32 { 24 } else { 53 };
        // Truncation admits values immediately below the minimum. If
        // min - 1 rounds to min in the input format, check min inclusively.
        let inclusive = signed && bits > precision;
        return Guard::Conversion(CastBounds::Float {
            lower: min - i128::from(!inclusive),
            inclusive,
            upper_power: bits - u8::from(signed),
            narrow: float_bits == 32,
        });
    }
    let (signed_input, _) = integer(input);
    let (input_min, input_max) = hir.integer_range(input).unwrap();
    let below = (min > input_min).then_some(min);
    let above = (max < input_max).then_some(max as u64);
    if below.is_none() && above.is_none() {
        Guard::InfallibleCast
    } else {
        Guard::Conversion(CastBounds::Integer {
            below,
            above,
            signed_input,
        })
    }
}

fn integer(ty: Type) -> (bool, u8) {
    match ty {
        Type::Duration => (false, 64),
        Type::Int { signed, bits } => (signed, bits),
        Type::Enum(_) => (false, 8),
        _ => unreachable!("verified integer conversion"),
    }
}
