//! Checked arithmetic, conversions and builtins.
use super::cg::*;
use super::{EMPTY, Gen, Object};
use crate::ir::{Builtin, Type};
use crate::native::low::{CastBounds, Guard, Scalar, Temp};
use crate::source::Span;
use crate::syntax::ast::{Binary, Unary};
use llvm_sys::{LLVMIntPredicate::*, LLVMRealPredicate::*, core::*};

impl Gen<'_> {
    pub(super) fn scalar(&mut self, out: Temp, scalar: Scalar, guard: Guard, span: Span) {
        let ty = self.module.ty(out);
        let result = match scalar {
            Scalar::Unary(op, arg) => {
                let value = self.tv(arg);
                if guard == Guard::Overflow {
                    let zero = self.zero(value.t);
                    self.overflow(Binary::Subtract, zero, value, span)
                } else {
                    match op {
                        Unary::Not => self.not(value),
                        Unary::Negate => {
                            let negated = self.neg(value);
                            self.convert(negated, value.t)
                        }
                        Unary::BitNot => {
                            let inverted = self.compl(value);
                            self.convert(inverted, value.t)
                        }
                        _ => unreachable!("verified scalar"),
                    }
                }
            }
            Scalar::Binary(op, left, right) => {
                let operand = self.module.ty(left);
                let result = if matches!(op, Binary::Equal | Binary::NotEqual) {
                    let equal = self.equality(operand, left, right);
                    if op == Binary::NotEqual {
                        self.not(equal)
                    } else {
                        equal
                    }
                } else {
                    let a = self.tv(left);
                    let b = self.tv(right);
                    self.binary(op, operand, a, b, guard, span)
                };
                self.drop_temp(right);
                self.drop_temp(left);
                result
            }
            Scalar::Cast(arg) => {
                let value = self.tv(arg);
                if let Guard::Conversion(bounds) = guard {
                    self.check_cast(value, bounds, span);
                }
                let target = self.rty(ty);
                self.cast(value, target)
            }
            Scalar::Builtin(op, arg, extra, third) => {
                let x = self.tv(arg);
                let y = extra.map(|t| self.tv(t));
                let z = third.map(|t| self.tv(t));
                self.builtin(op, ty, x, y, z, span)
            }
        };
        self.put(out, result);
    }

    pub(super) fn overflow(&mut self, op: Binary, a: V, b: V, span: Span) -> V {
        let signed = matches!(self.kind(a.t), Kind::Int(_, true));
        let name = match (op, signed) {
            (Binary::Add, true) => c"llvm.sadd.with.overflow",
            (Binary::Add, false) => c"llvm.uadd.with.overflow",
            (Binary::Subtract, true) => c"llvm.ssub.with.overflow",
            (Binary::Subtract, false) => c"llvm.usub.with.overflow",
            (_, true) => c"llvm.smul.with.overflow",
            (_, false) => c"llvm.umul.with.overflow",
        };
        let b = self.convert(b, a.t);
        if self.deferred_overflows.is_some() {
            return self.deferred_overflow(op, a, b, signed, span);
        }
        unsafe {
            let id = LLVMLookupIntrinsicID(name.as_ptr(), name.count_bytes());
            let mut raw = self.raw(a.t);
            let intrinsic = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut raw, 1);
            let mut args = [a.v, b.v];
            let pair = LLVMBuildCall2(
                self.builder(),
                LLVMGlobalGetValueType(intrinsic),
                intrinsic,
                args.as_mut_ptr(),
                2,
                EMPTY,
            );
            let failed = V {
                v: LLVMBuildExtractValue(self.builder(), pair, 1, EMPTY),
                t: BOOL,
            };
            self.fail_if(failed, "N101", "integer overflow", span);
            V {
                v: LLVMBuildExtractValue(self.builder(), pair, 0, EMPTY),
                t: a.t,
            }
        }
    }

    /// Wrap, and remember the first row that overflowed. LLVM vectorizes this
    /// form. The kernel reports the failure when its loop ends.
    fn deferred_overflow(&mut self, op: Binary, a: V, b: V, signed: bool, span: Span) -> V {
        let builder = self.builder();
        let raw = self.raw(a.t);
        let (result, failed) = unsafe {
            let zero = LLVMConstNull(raw);
            match op {
                Binary::Add => {
                    let sum = LLVMBuildAdd(builder, a.v, b.v, EMPTY);
                    let failed = if signed {
                        let x = LLVMBuildXor(builder, a.v, sum, EMPTY);
                        let y = LLVMBuildXor(builder, b.v, sum, EMPTY);
                        let both = LLVMBuildAnd(builder, x, y, EMPTY);
                        LLVMBuildICmp(builder, LLVMIntSLT, both, zero, EMPTY)
                    } else {
                        LLVMBuildICmp(builder, LLVMIntULT, sum, a.v, EMPTY)
                    };
                    (sum, failed)
                }
                Binary::Subtract => {
                    let rest = LLVMBuildSub(builder, a.v, b.v, EMPTY);
                    let failed = if signed {
                        let x = LLVMBuildXor(builder, a.v, b.v, EMPTY);
                        let y = LLVMBuildXor(builder, a.v, rest, EMPTY);
                        let both = LLVMBuildAnd(builder, x, y, EMPTY);
                        LLVMBuildICmp(builder, LLVMIntSLT, both, zero, EMPTY)
                    } else {
                        LLVMBuildICmp(builder, LLVMIntULT, a.v, b.v, EMPTY)
                    };
                    (rest, failed)
                }
                // The planner admits products of at most 32 bits.
                _ => {
                    let wide = LLVMIntTypeInContext(LLVMGetTypeContext(raw), 64);
                    let extend = |v| {
                        if signed {
                            LLVMBuildSExt(builder, v, wide, EMPTY)
                        } else {
                            LLVMBuildZExt(builder, v, wide, EMPTY)
                        }
                    };
                    let product = LLVMBuildMul(builder, extend(a.v), extend(b.v), EMPTY);
                    let result = LLVMBuildTrunc(builder, product, raw, EMPTY);
                    let failed = LLVMBuildICmp(builder, LLVMIntNE, extend(result), product, EMPTY);
                    (result, failed)
                }
            }
        };
        let (scan, cells, spans) = self.deferred_overflows.as_mut().unwrap();
        let cell = cells[spans.len()];
        spans.push(span);
        let row = format!("q{scan}_row");
        let row = self.get(&row);
        let failed = V { v: failed, t: BOOL };
        let here = self.select(failed, row, self.u32(u32::MAX.into()));
        let first = self.load(cell);
        let earlier = self.lt(first, here);
        let first = self.select(earlier, first, here);
        self.store(cell, first);
        V { v: result, t: a.t }
    }

    /// Report the overflow that serial execution reaches first: the lowest
    /// row, then the first check of the body.
    pub(super) fn report_overflows(&mut self) {
        let Some((_, cells, spans)) = self.deferred_overflows.take() else {
            return;
        };
        let none = self.u32(u32::MAX.into());
        let mut first = none;
        for &cell in &cells {
            let row = self.load(cell);
            let earlier = self.lt(row, first);
            first = self.select(earlier, row, first);
        }
        let failed = self.ne(first, none);
        self.if_(failed, |g| {
            for (&cell, &span) in cells.iter().zip(&spans) {
                let here = g.eq(g.load(cell), first);
                g.fail_if(here, "N101", "integer overflow", span);
            }
            g.unreachable();
        });
    }

    fn binary(&mut self, op: Binary, ty: Type, a: V, b: V, guard: Guard, span: Span) -> V {
        use Binary::*;
        if guard == Guard::Overflow {
            return self.overflow(op, a, b, span);
        }
        if let Guard::Division { signed_min } = guard {
            let zero = self.zero(b.t);
            let failed = self.eq(b, zero);
            self.fail_if(failed, "N102", "division by zero", span);
            if let Some(bits) = signed_min {
                let minus = self.int(b.t, -1);
                let min = self.int(a.t, -(1i128 << (bits - 1)));
                let x = self.eq(b, minus);
                let y = self.eq(a, min);
                let failed = self.band(x, y);
                self.fail_if(failed, "N101", "integer overflow", span);
            }
        }
        if let Guard::Shift(bits) = guard {
            let limit = self.int(b.t, i128::from(bits));
            let failed = V {
                v: unsafe { LLVMBuildICmp(self.builder(), LLVMIntUGE, b.v, limit.v, EMPTY) },
                t: BOOL,
            };
            self.fail_if(failed, "N101", "shift count out of range", span);
        }
        let float = matches!(ty, Type::Float { .. } | Type::Simd { .. });
        let result = match op {
            Add => self.add(a, b),
            Subtract => self.sub(a, b),
            Multiply => self.mul(a, b),
            Divide => self.div(a, b),
            Remainder => self.rem(a, b),
            BitAnd => self.band(a, b),
            BitOr => self.bor(a, b),
            BitXor => self.arith(Arith::Xor, a, b),
            Shl => self.shl(a, b),
            Shr => self.shr(a, b),
            Less => return self.lt(a, b),
            LessEqual => return self.le(a, b),
            Greater => return self.gt(a, b),
            GreaterEqual => return self.ge(a, b),
            And | Or | Equal | NotEqual => unreachable!("handled by the caller"),
        };
        if float {
            result
        } else {
            self.convert(result, a.t)
        }
    }

    fn check_cast(&mut self, arg: V, bounds: CastBounds, span: Span) {
        let b = self.builder();
        let failed = match bounds {
            CastBounds::Float {
                lower,
                inclusive,
                upper_power,
                ..
            } => unsafe {
                // Ordered comparisons reject NaN and both infinities.
                let raw = self.raw(arg.t);
                let pred = if inclusive { LLVMRealOGE } else { LLVMRealOGT };
                let low = LLVMBuildFCmp(b, pred, arg.v, LLVMConstReal(raw, lower as f64), EMPTY);
                let max = LLVMConstReal(raw, 2f64.powi(upper_power.into()));
                let high = LLVMBuildFCmp(b, LLVMRealOLT, arg.v, max, EMPTY);
                let inside = LLVMBuildAnd(b, low, high, EMPTY);
                V {
                    v: LLVMBuildNot(b, inside, EMPTY),
                    t: BOOL,
                }
            },
            CastBounds::Integer {
                below,
                above,
                signed_input,
            } => unsafe {
                let raw = self.raw(arg.t);
                let mut failed = self.o.number(1, 0);
                if let Some(min) = below {
                    let pred = if signed_input { LLVMIntSLT } else { LLVMIntULT };
                    failed = LLVMBuildICmp(b, pred, arg.v, Object::integer(raw, min as u64), EMPTY);
                }
                if let Some(max) = above {
                    let pred = if signed_input { LLVMIntSGT } else { LLVMIntUGT };
                    let high = LLVMBuildICmp(b, pred, arg.v, Object::integer(raw, max), EMPTY);
                    failed = LLVMBuildOr(b, failed, high, EMPTY);
                }
                V { v: failed, t: BOOL }
            },
        };
        self.fail_if(failed, "N103", "numeric conversion out of range", span);
    }

    fn builtin(
        &mut self,
        op: Builtin,
        ty: Type,
        x: V,
        y: Option<V>,
        z: Option<V>,
        span: Span,
    ) -> V {
        let float = matches!(ty, Type::Float { .. } | Type::Simd { .. });
        let simd = matches!(ty, Type::Simd { .. });
        let narrow = matches!(ty, Type::Float { bits: 32 } | Type::Simd { .. });
        let target = self.rty(ty);
        match op {
            Builtin::Fma => {
                let b = y.expect("verified fma operand");
                let c = z.expect("verified fma operand");
                unsafe {
                    let id = LLVMLookupIntrinsicID(c"llvm.fma".as_ptr(), 8);
                    let mut raw = self.raw(x.t);
                    let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut raw, 1);
                    let mut args = [x.v, b.v, c.v];
                    V {
                        v: LLVMBuildCall2(
                            self.builder(),
                            LLVMGlobalGetValueType(f),
                            f,
                            args.as_mut_ptr(),
                            3,
                            EMPTY,
                        ),
                        t: x.t,
                    }
                }
            }
            Builtin::Select => {
                let yes = y.expect("verified select operand");
                let no = z.expect("verified select operand");
                let b = self.builder();
                unsafe {
                    let zero = LLVMConstNull(self.raw(x.t));
                    let mask = LLVMBuildFCmp(b, LLVMRealOGT, x.v, zero, EMPTY);
                    V {
                        v: LLVMBuildSelect(b, mask, yes.v, no.v, EMPTY),
                        t: x.t,
                    }
                }
            }
            Builtin::Clamp => {
                let low = y.expect("verified lower bound");
                let high = z.expect("verified upper bound");
                if simd {
                    let b = self.builder();
                    unsafe {
                        let above = LLVMBuildFCmp(b, LLVMRealOGT, x.v, high.v, EMPTY);
                        let capped = LLVMBuildSelect(b, above, high.v, x.v, EMPTY);
                        let below = LLVMBuildFCmp(b, LLVMRealOLT, x.v, low.v, EMPTY);
                        return V {
                            v: LLVMBuildSelect(b, below, low.v, capped, EMPTY),
                            t: x.t,
                        };
                    }
                }
                let above = self.gt(x, high);
                let capped = self.select(above, high, x);
                let below = self.lt(x, low);
                let v = self.select(below, low, capped);
                self.convert(v, target)
            }
            Builtin::Stir => {
                let top = self.shr(x, self.u32(15));
                let mixed = self.arith(Arith::Xor, x, top);
                let mixed = self.mul(mixed, self.u32(0x2c1b3c6d));
                let top = self.shr(mixed, self.u32(14));
                self.arith(Arith::Xor, mixed, top)
            }
            Builtin::Hash | Builtin::Rand01 => {
                let mut n = if x.t == U64 {
                    let lo = self.convert(x, U32);
                    let s32 = self.u64(32);
                    let shifted = self.shr(x, s32);
                    let hi = self.convert(shifted, U32);
                    let mask = self.u32(0x9e3779b1);
                    let mixed = self.mul(hi, mask);
                    self.arith(Arith::Xor, lo, mixed)
                } else {
                    self.convert(x, U32)
                };
                for (shift, multiplier) in [(16, 0x7feb352d), (15, 0x846ca68b), (16, 1)] {
                    let top = self.shr(n, self.u32(shift));
                    n = self.arith(Arith::Xor, n, top);
                    if multiplier != 1 {
                        n = self.mul(n, self.u32(multiplier));
                    }
                }
                if op == Builtin::Hash {
                    return n;
                }
                let fraction = self.shr(n, self.u32(9));
                let fraction = self.cast(fraction, F32);
                self.mul(fraction, self.f32(2f32.powi(-23)))
            }
            Builtin::TrailingZeros | Builtin::LeadingZeros | Builtin::CountOnes => {
                let raw = unsafe {
                    let name = match op {
                        Builtin::TrailingZeros => c"llvm.cttz",
                        Builtin::LeadingZeros => c"llvm.ctlz",
                        Builtin::CountOnes => c"llvm.ctpop",
                        _ => unreachable!(),
                    };
                    let id = LLVMLookupIntrinsicID(name.as_ptr(), name.count_bytes());
                    let mut ty = self.raw(x.t);
                    let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut ty, 1);
                    let mut args = [x.v, self.bool(false).v];
                    let argc = if op == Builtin::CountOnes { 1 } else { 2 };
                    V {
                        v: LLVMBuildCall2(
                            self.builder(),
                            LLVMGlobalGetValueType(f),
                            f,
                            args.as_mut_ptr(),
                            argc,
                            EMPTY,
                        ),
                        t: x.t,
                    }
                };
                self.convert(raw, U32)
            }
            Builtin::Abs if let Type::Int { signed: true, bits } = ty => {
                let min = self.int(x.t, -(1i128 << (bits - 1)));
                let failed = self.eq(x, min);
                self.fail_if(failed, "N101", "integer overflow", span);
                let zero = self.zero(x.t);
                let negative = self.lt(x, zero);
                let negated = self.neg(x);
                let negated = self.convert(negated, x.t);
                self.select(negative, negated, x)
            }
            Builtin::Abs if !float => x,
            Builtin::Sin => self.intrinsic(c"llvm.sin", x),
            Builtin::Cos => self.intrinsic(c"llvm.cos", x),
            Builtin::Tan => self.intrinsic(c"llvm.tan", x),
            Builtin::Atan2 => self.call(if narrow { "atan2f" } else { "atan2" }, &[x, y.unwrap()]),
            Builtin::Floor | Builtin::Fract => {
                let floor = if simd {
                    self.intrinsic(c"llvm.floor", x)
                } else {
                    self.floor(x)
                };
                if op == Builtin::Fract {
                    self.sub(x, floor)
                } else {
                    floor
                }
            }
            Builtin::Sqrt | Builtin::Abs => {
                let name = if op == Builtin::Sqrt {
                    c"llvm.sqrt"
                } else {
                    c"llvm.fabs"
                };
                self.intrinsic(name, x)
            }
            Builtin::Seconds => self.call("recs_seconds", &[x]),
            Builtin::Chosen => self.call("recs_chosen", &[x]),
            Builtin::Min | Builtin::Max => {
                let y = y.expect("verified builtin");
                let less = op == Builtin::Min;
                if simd {
                    let b = self.builder();
                    let Type::Simd { lanes } = ty else {
                        unreachable!()
                    };
                    unsafe {
                        let pred = if less { LLVMRealOLT } else { LLVMRealOGT };
                        let pick = LLVMBuildFCmp(b, pred, x.v, y.v, EMPTY);
                        let result = LLVMBuildSelect(b, pick, x.v, y.v, EMPTY);
                        let int = LLVMVectorType(self.o.int(32), u32::from(lanes));
                        let left = LLVMBuildBitCast(b, x.v, int, EMPTY);
                        let right = LLVMBuildBitCast(b, y.v, int, EMPTY);
                        let combined = if less {
                            LLVMBuildOr(b, left, right, EMPTY)
                        } else {
                            LLVMBuildAnd(b, left, right, EMPTY)
                        };
                        let same = LLVMBuildFCmp(b, LLVMRealOEQ, x.v, y.v, EMPTY);
                        let tied = LLVMBuildSelect(
                            b,
                            same,
                            LLVMBuildBitCast(b, combined, self.raw(x.t), EMPTY),
                            result,
                            EMPTY,
                        );
                        let nan = LLVMBuildFCmp(b, LLVMRealUNO, x.v, x.v, EMPTY);
                        return V {
                            v: LLVMBuildSelect(b, nan, x.v, tied, EMPTY),
                            t: x.t,
                        };
                    }
                }
                let pick = if less { self.lt(x, y) } else { self.gt(x, y) };
                let result = self.select(pick, x, y);
                if !float {
                    return self.convert(result, target);
                }
                // Choose the ordered value after NaN and signed-zero handling.
                let b = self.builder();
                unsafe {
                    let int = self.o.int(if narrow { 32 } else { 64 });
                    let left = LLVMBuildBitCast(b, x.v, int, EMPTY);
                    let right = LLVMBuildBitCast(b, y.v, int, EMPTY);
                    let combined = if less {
                        LLVMBuildOr(b, left, right, EMPTY)
                    } else {
                        LLVMBuildAnd(b, left, right, EMPTY)
                    };
                    let same = LLVMBuildFCmp(b, LLVMRealOEQ, x.v, y.v, EMPTY);
                    let tied = LLVMBuildSelect(
                        b,
                        same,
                        LLVMBuildBitCast(b, combined, self.raw(x.t), EMPTY),
                        result.v,
                        EMPTY,
                    );
                    let nan = LLVMBuildFCmp(b, LLVMRealUNO, x.v, x.v, EMPTY);
                    V {
                        v: LLVMBuildSelect(b, nan, x.v, tied, EMPTY),
                        t: x.t,
                    }
                }
            }
            Builtin::Copy => unreachable!("copy was bound to a typed read"),
        }
    }

    pub(super) fn intrinsic(&mut self, name: &std::ffi::CStr, x: V) -> V {
        unsafe {
            let id = LLVMLookupIntrinsicID(name.as_ptr(), name.count_bytes());
            let mut raw = self.raw(x.t);
            let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut raw, 1);
            let mut args = [x.v];
            V {
                v: LLVMBuildCall2(
                    self.builder(),
                    LLVMGlobalGetValueType(f),
                    f,
                    args.as_mut_ptr(),
                    1,
                    EMPTY,
                ),
                t: x.t,
            }
        }
    }

    /// Above the precision of the mantissa every finite value is integral.
    /// Mask those inputs, zeros and non-finite inputs before converting, and
    /// select their original value afterwards.
    pub(super) fn floor(&mut self, x: V) -> V {
        let narrow = self.kind(x.t) == &Kind::Float(32);
        let limit = if narrow {
            self.f32(2f32.powi(23))
        } else {
            self.f64(2f64.powi(52))
        };
        let zero = self.zero(x.t);
        let magnitude = self.intrinsic(c"llvm.fabs", x);
        let nonzero = self.ne(x, zero);
        let small = self.lt(magnitude, limit);
        let round = self.band(nonzero, small);
        let masked = self.select(round, x, zero);
        let int = if narrow { I32 } else { I64 };
        let truncated = self.cast(masked, int);
        let truncated = self.cast(truncated, x.t);
        let above = self.lt(x, truncated);
        let one = if narrow { self.f32(1.0) } else { self.f64(1.0) };
        let correction = self.select(above, one, zero);
        let rounded = self.sub(truncated, correction);
        self.select(round, rounded, x)
    }
}
