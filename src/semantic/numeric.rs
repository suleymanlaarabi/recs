//! Constant arithmetic, with the results of the target.
use super::*;

pub(super) fn number_type(number: Number, expected: Option<Type>) -> Type {
    let numeric = expected.filter(|ty| ty.is_numeric());
    match number {
        Number::Integer | Number::Generated(_) | Number::Iteration { .. } => numeric.unwrap_or(I32),
        Number::Decimal => numeric.unwrap_or(F64),
        Number::I8 => int(true, 8),
        Number::I16 => int(true, 16),
        Number::I32 => I32,
        Number::I64 => int(true, 64),
        Number::U8 => int(false, 8),
        Number::U16 => int(false, 16),
        Number::U32 => int(false, 32),
        Number::U64 => int(false, 64),
        Number::F32 | Number::GeneratedF32(_) | Number::Degrees => Type::Float { bits: 32 },
        Number::F64 => F64,
        _ => Type::Duration,
    }
}

fn int(signed: bool, bits: u8) -> Type {
    Type::Int { signed, bits }
}
pub(super) fn integer(value: i128, ty: Type) -> Option<Constant> {
    if let Type::Int { signed, bits } = ty {
        let (min, max) = integer_bounds(signed, bits);
        (min..=max).contains(&value).then_some(Constant::Int(value))
    } else if ty == Type::Duration {
        u64::try_from(value).ok().map(Constant::Duration)
    } else {
        None
    }
}

pub(super) fn literal(text: &str, number: Number, ty: Type, negative: bool) -> Option<Constant> {
    if let Number::GeneratedF32(bits) = number {
        let value = f32::from_bits(bits);
        return (ty == Type::Float { bits: 32 }).then_some(Constant::F32(if negative {
            -value
        } else {
            value
        }));
    }
    if let Number::GeneratedDuration(nanos) = number {
        return (!negative && ty == Type::Duration).then_some(Constant::Duration(nanos));
    }
    if let Number::Generated(value) | Number::Iteration { value, .. } = number {
        let signed = if negative {
            -i128::from(value)
        } else {
            i128::from(value)
        };
        return match ty {
            Type::Float { bits: 32 } => Some(Constant::F32(signed as f32)),
            Type::Float { .. } => Some(Constant::F64(signed as f64)),
            _ => integer(signed, ty),
        };
    }
    if ty == Type::Duration {
        return if negative {
            None
        } else {
            crate::syntax::duration_literal(text, number).map(Constant::Duration)
        };
    }
    let suffix = match number {
        Number::Integer | Number::Decimal => 0,
        Number::I8 | Number::U8 => 2,
        Number::Seconds => 1,
        Number::Nanoseconds | Number::Microseconds | Number::Milliseconds => 2,
        _ => 3,
    };
    let text = &text[..text.len() - suffix];
    match ty {
        Type::Int { signed, .. } if signed || !negative => {
            let value = if number == Number::Decimal {
                i128::from(crate::syntax::duration(text, 0)?)
            } else {
                text.parse().ok()?
            };
            integer(if negative { -value } else { value }, ty)
        }
        Type::Float { bits: 32 } => {
            let value: f32 = text.parse().ok()?;
            let value = if number == Number::Degrees {
                value.to_radians()
            } else {
                value
            };
            Some(Constant::F32(if negative { -value } else { value }))
        }
        Type::Float { .. } => {
            let value: f64 = text.parse().ok()?;
            Some(Constant::F64(if negative { -value } else { value }))
        }
        _ => None,
    }
}

/// Convert a constant. An enum target accepts an integer naming a variant.
pub(crate) fn cast_to(hir: &crate::ir::Hir, value: &Constant, ty: Type) -> Option<Constant> {
    match (value, ty) {
        (Constant::Int(index), Type::Enum(_)) => {
            let (min, max) = hir.integer_range(ty)?;
            (min..=max).contains(index).then_some(Constant::Int(*index))
        }
        _ => cast(value, ty),
    }
}

pub(crate) fn cast(value: &Constant, ty: Type) -> Option<Constant> {
    use Constant::*;
    match (value, ty) {
        (Int(value), Type::Float { bits: 32 }) => Some(F32(*value as f32)),
        (Int(value), Type::Float { .. }) => Some(F64(*value as f64)),
        (Int(value), _) => integer(*value, ty),
        (Duration(value), _) => cast(&Int(i128::from(*value)), ty),
        (F32(value), Type::Float { bits: 32 }) => Some(F32(*value)),
        (F64(value), Type::Float { bits: 32 }) => Some(F32(*value as f32)),
        (F32(value), _) => cast(&F64(f64::from(*value)), ty),
        (F64(value), Type::Float { .. }) => Some(F64(*value)),
        (F64(value), _) if value.is_finite() && value.abs() < 2f64.powi(65) => {
            integer(*value as i128, ty)
        }
        _ => None,
    }
}

pub(crate) fn unary(op: Unary, value: &Constant, ty: Type) -> Option<Constant> {
    match (op, value) {
        (Unary::Not, Constant::Bool(value)) => Some(Constant::Bool(!value)),
        (Unary::Negate, Constant::Int(value)) => integer(value.checked_neg()?, ty),
        (Unary::Negate, Constant::F32(value)) => Some(Constant::F32(-value)),
        (Unary::Negate, Constant::F64(value)) => Some(Constant::F64(-value)),
        (Unary::Negate, Constant::Simd4(v)) => Some(Constant::Simd4(v.map(|x| -x))),
        (Unary::Negate, Constant::Simd8(v)) => Some(Constant::Simd8(v.map(|x| -x))),
        (Unary::BitNot, Constant::Int(value)) => match ty {
            Type::Int { signed: true, .. } => integer(!*value, ty),
            Type::Int {
                signed: false,
                bits,
            } => {
                let mask = (1i128 << bits) - 1;
                integer((!*value) & mask, ty)
            }
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn binary(op: Binary, left: &Constant, right: &Constant, ty: Type) -> Option<Constant> {
    use Binary::*;
    use Constant::*;
    macro_rules! arithmetic {
        ($l:expr, $r:expr, $ctor:path) => {
            Some(match op {
                Add => $ctor($l + $r),
                Subtract => $ctor($l - $r),
                Multiply => $ctor($l * $r),
                Divide => $ctor($l / $r),
                Remainder => $ctor($l % $r),
                Less => Bool($l < $r),
                LessEqual => Bool($l <= $r),
                Greater => Bool($l > $r),
                GreaterEqual => Bool($l >= $r),
                _ => return None,
            })
        };
    }
    match (op, left, right) {
        (_, F32(l), F32(r)) => arithmetic!(l, r, F32),
        (_, F64(l), F64(r)) => arithmetic!(l, r, F64),
        (_, Simd4(l), Simd4(r)) => {
            let mut out = [0.0f32; 4];
            for i in 0..4 {
                out[i] = match op {
                    Add => l[i] + r[i],
                    Subtract => l[i] - r[i],
                    Multiply => l[i] * r[i],
                    Divide => l[i] / r[i],
                    _ => return None,
                };
            }
            Some(Simd4(out))
        }
        (_, Simd8(l), Simd8(r)) => {
            let mut out = [0.0f32; 8];
            for i in 0..8 {
                out[i] = match op {
                    Add => l[i] + r[i],
                    Subtract => l[i] - r[i],
                    Multiply => l[i] * r[i],
                    Divide => l[i] / r[i],
                    _ => return None,
                };
            }
            Some(Simd8(out))
        }
        (_, Duration(l), Duration(r)) => binary(op, &Int(i128::from(*l)), &Int(i128::from(*r)), ty),
        (_, Int(l), Int(r)) => match op {
            Less => Some(Bool(l < r)),
            LessEqual => Some(Bool(l <= r)),
            Greater => Some(Bool(l > r)),
            GreaterEqual => Some(Bool(l >= r)),
            BitAnd => integer(*l & *r, ty),
            BitOr => integer(*l | *r, ty),
            BitXor => integer(*l ^ *r, ty),
            Shl | Shr => {
                let Type::Int { signed, bits } = ty else {
                    return None;
                };
                if *r < 0 || *r >= i128::from(bits) {
                    return None;
                }
                let shift = *r as u32;
                let value = if op == Shl {
                    let mask = (1u128 << bits) - 1;
                    let raw = (*l as u128).wrapping_shl(shift) & mask;
                    if signed {
                        ((raw << (128 - bits)) as i128) >> (128 - bits)
                    } else {
                        raw as i128
                    }
                } else if signed {
                    *l >> shift
                } else {
                    ((*l as u128) >> shift) as i128
                };
                integer(value, ty)
            }
            _ => {
                if matches!(op, Remainder)
                    && matches!(ty, Type::Int { signed: true, bits } if *l == integer_bounds(true, bits).0)
                    && *r == -1
                {
                    return None;
                }
                integer(
                    match op {
                        Add => l.checked_add(*r),
                        Subtract => l.checked_sub(*r),
                        Multiply => l.checked_mul(*r),
                        Divide => l.checked_div(*r),
                        Remainder => l.checked_rem(*r),
                        _ => None,
                    }?,
                    ty,
                )
            }
        },
        _ => None,
    }
}

// Normalize the rational n / 10^9, then round the significand to nearest
// even. The exponent is in [-30, 34], so the scaled numerator fits u128.
fn seconds(nanos: u64) -> f64 {
    const SCALE: u128 = 1_000_000_000;
    if nanos == 0 {
        return 0.0;
    }
    let nanos = u128::from(nanos);
    let mut exponent = SCALE.leading_zeros() as i32 - nanos.leading_zeros() as i32;
    if if exponent >= 0 {
        nanos < SCALE << exponent
    } else {
        nanos << -exponent < SCALE
    } {
        exponent -= 1;
    }
    let numerator = nanos << (52 - exponent);
    let quotient = numerator / SCALE;
    let remainder = numerator % SCALE;
    let round = remainder * 2 > SCALE || remainder * 2 == SCALE && quotient % 2 == 1;
    let significand = quotient as u64 + u64::from(round);
    f64::from_bits(((exponent + 1022) as u64 * (1 << 52)) + significand)
}

pub(crate) fn bit_count(op: Builtin, value: &Constant, input_ty: Type) -> Option<Constant> {
    let (Constant::Int(x), Type::Int { bits, .. }) = (value, input_ty) else {
        return None;
    };
    let mask = (1u128 << bits) - 1;
    let raw = (*x as u128) & mask;
    let count = match op {
        Builtin::TrailingZeros => {
            if raw == 0 {
                u32::from(bits)
            } else {
                raw.trailing_zeros()
            }
        }
        Builtin::LeadingZeros => {
            if raw == 0 {
                u32::from(bits)
            } else {
                raw.leading_zeros() - (128 - u32::from(bits))
            }
        }
        Builtin::CountOnes => raw.count_ones(),
        _ => return None,
    };
    Some(Constant::Int(i128::from(count)))
}

pub(crate) fn builtin(
    op: Builtin,
    left: &Constant,
    right: Option<&Constant>,
    high: Option<&Constant>,
    ty: Type,
) -> Option<Constant> {
    macro_rules! extremum {
        ($left:expr, $right:expr, $min:expr) => {{
            let (left, right, min) = (*$left, *$right, $min);
            if left.is_nan() {
                left
            } else if right.is_nan() {
                right
            } else if left == right {
                if left == 0.0 {
                    let negative = if min {
                        left.is_sign_negative() || right.is_sign_negative()
                    } else {
                        left.is_sign_negative() && right.is_sign_negative()
                    };
                    if negative { -0.0 } else { 0.0 }
                } else {
                    left
                }
            } else if (left < right) == min {
                left
            } else {
                right
            }
        }};
    }
    use Constant::*;
    if op == Builtin::Fma {
        return Some(match (left, right?, high?) {
            (F32(a), F32(b), F32(c)) => F32(a.mul_add(*b, *c)),
            (F64(a), F64(b), F64(c)) => F64(a.mul_add(*b, *c)),
            (Simd4(a), Simd4(b), Simd4(c)) => {
                Simd4(std::array::from_fn(|i| a[i].mul_add(b[i], c[i])))
            }
            (Simd8(a), Simd8(b), Simd8(c)) => {
                Simd8(std::array::from_fn(|i| a[i].mul_add(b[i], c[i])))
            }
            _ => return None,
        });
    }
    if op == Builtin::Select {
        return Some(match (left, right?, high?) {
            (F32(c), F32(y), F32(n)) => F32(if *c > 0.0 { *y } else { *n }),
            (F64(c), F64(y), F64(n)) => F64(if *c > 0.0 { *y } else { *n }),
            (Simd4(c), Simd4(y), Simd4(n)) => {
                Simd4(std::array::from_fn(
                    |i| if c[i] > 0.0 { y[i] } else { n[i] },
                ))
            }
            (Simd8(c), Simd8(y), Simd8(n)) => {
                Simd8(std::array::from_fn(
                    |i| if c[i] > 0.0 { y[i] } else { n[i] },
                ))
            }
            _ => return None,
        });
    }
    if op == Builtin::Clamp {
        macro_rules! clamp {
            ($value:expr, $low:expr, $high:expr) => {
                if $value < $low {
                    $low
                } else if $value > $high {
                    $high
                } else {
                    $value
                }
            };
        }
        return Some(match (left, right?, high?) {
            (Int(x), Int(lo), Int(hi)) => Int(*clamp!(x, lo, hi)),
            (Duration(x), Duration(lo), Duration(hi)) => Duration(*clamp!(x, lo, hi)),
            (F32(x), F32(lo), F32(hi)) => F32(*clamp!(x, lo, hi)),
            (F64(x), F64(lo), F64(hi)) => F64(*clamp!(x, lo, hi)),
            (Simd4(x), Simd4(lo), Simd4(hi)) => {
                Simd4(std::array::from_fn(|i| clamp!(x[i], lo[i], hi[i])))
            }
            (Simd8(x), Simd8(lo), Simd8(hi)) => {
                Simd8(std::array::from_fn(|i| clamp!(x[i], lo[i], hi[i])))
            }
            _ => return None,
        });
    }
    match (op, left, right) {
        (Builtin::Abs, Int(x), _) => integer(x.abs(), ty),
        (Builtin::Abs, Duration(_), _) => Some(left.clone()),
        (Builtin::Floor, F32(x), _) => Some(F32(x.floor())),
        (Builtin::Floor, F64(x), _) => Some(F64(x.floor())),
        (Builtin::Floor, Simd4(v), _) => Some(Simd4(v.map(f32::floor))),
        (Builtin::Floor, Simd8(v), _) => Some(Simd8(v.map(f32::floor))),
        (Builtin::Fract, F32(x), _) => Some(F32(x - x.floor())),
        (Builtin::Fract, F64(x), _) => Some(F64(x - x.floor())),
        (Builtin::Fract, Simd4(v), _) => Some(Simd4(v.map(|x| x - x.floor()))),
        (Builtin::Fract, Simd8(v), _) => Some(Simd8(v.map(|x| x - x.floor()))),
        (Builtin::Stir, Int(x), _) => {
            let x = *x as u32;
            let x = (x ^ (x >> 15)).wrapping_mul(0x2c1b3c6d);
            Some(Int(i128::from(x ^ (x >> 14))))
        }
        (Builtin::Hash | Builtin::Rand01, Int(x), _) => {
            let mut x = *x as u32;
            x = (x ^ (x >> 16)).wrapping_mul(0x7feb352d);
            x = (x ^ (x >> 15)).wrapping_mul(0x846ca68b);
            x ^= x >> 16;
            if op == Builtin::Hash {
                Some(Int(i128::from(x)))
            } else {
                Some(F32((x >> 9) as f32 * (1.0 / 8_388_608.0)))
            }
        }
        (Builtin::Seconds, Duration(value), _) => Some(F64(seconds(*value))),
        (Builtin::Sin, F32(x), _) => Some(F32(x.sin())),
        (Builtin::Sin, F64(x), _) => Some(F64(x.sin())),
        (Builtin::Cos, F32(x), _) => Some(F32(x.cos())),
        (Builtin::Cos, F64(x), _) => Some(F64(x.cos())),
        (Builtin::Tan, F32(x), _) => Some(F32(x.tan())),
        (Builtin::Tan, F64(x), _) => Some(F64(x.tan())),
        (Builtin::Atan2, F32(x), Some(F32(y))) => Some(F32(x.atan2(*y))),
        (Builtin::Atan2, F64(x), Some(F64(y))) => Some(F64(x.atan2(*y))),
        (Builtin::Abs, F32(value), _) => Some(F32(value.abs())),
        (Builtin::Abs, F64(value), _) => Some(F64(value.abs())),
        (Builtin::Abs, Simd4(v), _) => Some(Simd4(v.map(f32::abs))),
        (Builtin::Abs, Simd8(v), _) => Some(Simd8(v.map(f32::abs))),
        (Builtin::Sqrt, F32(value), _) => Some(F32(value.sqrt())),
        (Builtin::Sqrt, F64(value), _) => Some(F64(value.sqrt())),
        (Builtin::Sqrt, Simd4(v), _) => Some(Simd4(v.map(f32::sqrt))),
        (Builtin::Sqrt, Simd8(v), _) => Some(Simd8(v.map(f32::sqrt))),
        (op @ (Builtin::Min | Builtin::Max), l, Some(r)) => {
            let min = matches!(op, Builtin::Min);
            Some(match (l, r) {
                (F32(l), F32(r)) => F32(extremum!(l, r, min)),
                (F64(l), F64(r)) => F64(extremum!(l, r, min)),
                (Simd4(l), Simd4(r)) => {
                    Simd4(std::array::from_fn(|i| extremum!(&l[i], &r[i], min)))
                }
                (Simd8(l), Simd8(r)) => {
                    Simd8(std::array::from_fn(|i| extremum!(&l[i], &r[i], min)))
                }
                (Int(l), Int(r)) => Int(if min { *l.min(r) } else { *l.max(r) }),
                (Duration(l), Duration(r)) => Duration(if min { *l.min(r) } else { *l.max(r) }),
                _ => return None,
            })
        }
        _ => None,
    }
}
