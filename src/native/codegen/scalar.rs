use super::c::{C, c_type, t};
use crate::ir::{Builtin, Type};
use crate::native::low::{CastBounds, Guard, Scalar, Temp};
use crate::source::Span;
use crate::syntax::ast::{Binary, Unary};

impl C<'_, '_> {
    pub(super) fn scalar(&mut self, out: Temp, scalar: Scalar, guard: Guard, span: Span) {
        let ty = self.module.ty(out);
        let out = t(out);
        match scalar {
            Scalar::Unary(op, arg) => {
                let arg = t(arg);
                if guard == Guard::Overflow {
                    self.overflow("sub", &out, "0", &arg, span);
                } else {
                    let symbol = match op {
                        Unary::Not => "!",
                        Unary::Negate => "-",
                        _ => unreachable!("verified scalar"),
                    };
                    self.line(format_args!("{out} = {symbol}{arg};"));
                }
            }
            Scalar::Binary(op, left, right) => {
                let operand = self.module.ty(left);
                if matches!(op, Binary::Equal | Binary::NotEqual) {
                    self.use_equal(operand);
                    let equal = self.equality(operand, left, right);
                    let not = if op == Binary::NotEqual { "!" } else { "" };
                    self.line(format_args!("{out} = {not}({equal});"));
                } else {
                    self.binary(&out, op, operand, &t(left), &t(right), guard, span);
                }
                self.drop_temp(right);
                self.drop_temp(left);
            }
            Scalar::Cast(arg) => {
                let arg = t(arg);
                if let Guard::Conversion(bounds) = guard {
                    self.check_cast(&arg, bounds, span);
                }
                self.line(format_args!("{out} = ({}){arg};", c_type(ty)));
            }
            Scalar::Builtin(op, arg, extra, third) => {
                let arg = t(arg);
                match op {
                    Builtin::Clamp => {
                        let low = t(extra.expect("verified lower bound"));
                        let high = t(third.expect("verified upper bound"));
                        self.line(format_args!(
                            "{out} = {arg} < {low} ? {low} : {arg} > {high} ? {high} : {arg};"
                        ));
                    }
                    Builtin::Hash | Builtin::Rand01 => {
                        self.line(format_args!("{{"));
                        self.line(format_args!("uint32_t x = {arg};"));
                        self.line(format_args!("x = (x ^ (x >> 16)) * UINT32_C(0x7feb352d);"));
                        self.line(format_args!("x = (x ^ (x >> 15)) * UINT32_C(0x846ca68b);"));
                        self.line(format_args!("x ^= x >> 16;"));
                        if op == Builtin::Hash {
                            self.line(format_args!("{out} = x;"));
                        } else {
                            self.line(format_args!("{out} = (float)(x >> 9) * 0x1p-23f;"));
                        }
                        self.line(format_args!("}}"));
                    }
                    Builtin::Abs if let Type::Int { signed: true, bits } = ty => {
                        self.fail_if(
                            &format!("{arg} == INT{bits}_MIN"),
                            "N101",
                            "integer overflow",
                            span,
                        );
                        self.line(format_args!("{out} = {arg} < 0 ? -{arg} : {arg};"));
                    }
                    Builtin::Abs if !matches!(ty, Type::Float { .. }) => {
                        self.line(format_args!("{out} = {arg};"));
                    }
                    Builtin::Sin | Builtin::Cos | Builtin::Atan2 => {
                        self.services.math = true;
                        let name = match op {
                            Builtin::Sin => "sin",
                            Builtin::Cos => "cos",
                            _ => "atan2",
                        };
                        let suffix = if ty == (Type::Float { bits: 32 }) {
                            "f"
                        } else {
                            ""
                        };
                        let second = extra.map(|v| format!(", {}", t(v))).unwrap_or_default();
                        self.line(format_args!("{out} = {name}{suffix}({arg}{second});"));
                    }
                    Builtin::Floor | Builtin::Fract => {
                        self.services.floor = true;
                        let bits = if ty == (Type::Float { bits: 32 }) {
                            32
                        } else {
                            64
                        };
                        if op == Builtin::Fract {
                            self.line(format_args!("{out} = {arg} - recs_floor_f{bits}({arg});"));
                        } else {
                            self.line(format_args!("{out} = recs_floor_f{bits}({arg});"));
                        }
                    }
                    Builtin::Sqrt | Builtin::Abs => {
                        self.services.math = true;
                        let name = if op == Builtin::Sqrt { "sqrt" } else { "fabs" };
                        let suffix = if ty == (Type::Float { bits: 32 }) {
                            "f"
                        } else {
                            ""
                        };
                        self.line(format_args!("{out} = {name}{suffix}({arg});"));
                    }
                    Builtin::Seconds => {
                        self.services.seconds = true;
                        self.line(format_args!("{out} = recs_seconds({arg});"));
                    }
                    Builtin::Min | Builtin::Max => {
                        let extra = t(extra.expect("verified builtin"));
                        let less = matches!(op, Builtin::Min);
                        let op = if less { "<" } else { ">" };
                        if matches!(ty, Type::Float { .. }) {
                            self.services.math = true;
                            let suffix = if ty == (Type::Float { bits: 32 }) {
                                "f"
                            } else {
                                ""
                            };
                            // Choose the ordered value after NaN and signed-zero handling.
                            let zero = if less { "||" } else { "&&" };
                            self.line(format_args!(
                                "{out} = isnan({arg}) ? {arg} : isnan({extra}) ? {extra}"
                            ));
                            self.line(format_args!("    : {arg} == 0 && {extra} == 0 ? (signbit({arg}) {zero} signbit({extra}) ? -0.0{suffix} : 0.0{suffix})"));
                            self.line(format_args!("    : {arg} {op} {extra} ? {arg} : {extra};"));
                        } else {
                            self.line(format_args!(
                                "{out} = {arg} {op} {extra} ? {arg} : {extra};"
                            ));
                        }
                    }
                    Builtin::Copy => unreachable!("copy was bound to a typed read"),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn binary(
        &mut self,
        out: &str,
        op: Binary,
        ty: Type,
        a: &str,
        b: &str,
        guard: Guard,
        span: Span,
    ) {
        use Binary::*;
        let symbol = match op {
            Add => "+",
            Subtract => "-",
            Multiply => "*",
            Divide => "/",
            Remainder => "%",
            Less => "<",
            LessEqual => "<=",
            Greater => ">",
            GreaterEqual => ">=",
            And | Or | Equal | NotEqual => unreachable!("handled by the caller"),
        };
        if guard == Guard::Overflow {
            let builtin = match op {
                Add => "add",
                Subtract => "sub",
                Multiply => "mul",
                _ => unreachable!("verified checked arithmetic"),
            };
            self.overflow(builtin, out, a, b, span);
            return;
        }
        if let Guard::Division { signed_min } = guard {
            self.fail_if(&format!("{b} == 0"), "N102", "division by zero", span);
            if let Some(bits) = signed_min {
                self.fail_if(
                    &format!("{b} == -1 && {a} == INT{bits}_MIN"),
                    "N101",
                    "integer overflow",
                    span,
                );
            }
        } else if op == Remainder
            && let Type::Float { bits } = ty
        {
            self.services.math = true;
            let suffix = if bits == 32 { "f" } else { "" };
            self.line(format_args!("{out} = fmod{suffix}({a}, {b});"));
            return;
        }
        self.line(format_args!("{out} = {a} {symbol} {b};"));
    }

    fn overflow(&mut self, op: &str, out: &str, a: &str, b: &str, span: Span) {
        self.fail_if(
            &format!("__builtin_{op}_overflow({a}, {b}, &{out})"),
            "N101",
            "integer overflow",
            span,
        );
    }

    fn check_cast(&mut self, arg: &str, bounds: CastBounds, span: Span) {
        let condition = match bounds {
            CastBounds::Float {
                lower,
                inclusive,
                upper_power,
                narrow,
            } => {
                let suffix = if narrow { "f" } else { "" };
                let op = if inclusive { ">=" } else { ">" };
                // Ordered comparisons reject NaN and both infinities.
                format!("!({arg} {op} {lower}.0{suffix} && {arg} < 0x1p{upper_power}{suffix})")
            }
            CastBounds::Integer {
                below,
                above,
                signed_input,
            } => {
                let mut tests = Vec::new();
                if let Some(min) = below {
                    tests.push(format!("{arg} < {min}"));
                }
                if let Some(max) = above {
                    // The upper bound is representable in the input type.
                    let stem = if signed_input { "INT64_C" } else { "UINT64_C" };
                    tests.push(format!("{arg} > {stem}({max})"));
                }
                tests.join(" || ")
            }
        };
        self.fail_if(&condition, "N103", "numeric conversion out of range", span);
    }
}
