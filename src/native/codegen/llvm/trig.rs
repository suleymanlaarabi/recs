//! `sin` and `cos` of an `f32` without a call or a branch, so that loops over
//! rows keep their registers and are vectorized.
use super::cg::*;
use super::{EMPTY, Gen};
use llvm_sys::core::*;

/// Polynomials on [-π/4, π/4], exact to 0.56 units in the last place of `f32`.
/// Terms of x² from the highest power down.
const SIN: [f64; 3] = [
    -0.00019517298981385725,
    0.008332178146138854,
    -0.16666654943701084,
];
const COS: [f64; 4] = [
    2.4390450703564542e-05,
    -0.001388676379437604,
    0.041666623324344516,
    -0.49999999725108224,
];

/// π/2 as the nearest `f64` and what it misses.
const QUARTER: f64 = std::f64::consts::FRAC_PI_2;
const QUARTER_REST: f64 = 6.123233995736766e-17;

/// Adding it to a value leaves its nearest integer in the low bits.
const ROUND: f64 = 6755399441055744.0;

impl Gen<'_> {
    pub(super) fn sine(&mut self, x: V) -> V {
        self.quarter_wave("recs_sin", 0, x)
    }

    pub(super) fn cosine(&mut self, x: V) -> V {
        self.quarter_wave("recs_cos", 1, x)
    }

    /// The cosine is a sine that starts one quarter turn later.
    fn quarter_wave(&mut self, name: &str, start: u64, x: V) -> V {
        if !self.has_function(name) {
            self.func(name, F32, &[F32], attr::INLINE);
            self.define(name, |g, [x]| {
                let x = g.cast(x, F64);
                let turns = g.fused(x, g.f64(1.0 / QUARTER), g.f64(ROUND));
                let quarter = g.f64_bits(turns);
                let count = g.sub(turns, g.f64(ROUND));
                let rest = g.fused(count, g.f64(-QUARTER), x);
                let rest = g.fused(count, g.f64(-QUARTER_REST), rest);
                // Past 2^30 the angle has no precision left. Stay in the range
                // of the polynomials. NaN goes through.
                let rest = g.bounded(rest, 0.8);
                let square = g.mul(rest, rest);
                let mut sine = g.f64(SIN[0]);
                for &term in &SIN[1..] {
                    sine = g.fused(sine, square, g.f64(term));
                }
                let cube = g.mul(square, rest);
                let sine = g.fused(sine, cube, rest);
                let mut cosine = g.f64(COS[0]);
                for &term in &COS[1..] {
                    cosine = g.fused(cosine, square, g.f64(term));
                }
                let cosine = g.fused(cosine, square, g.f64(1.0));
                let quarter = g.add(quarter, g.u64(start));
                let odd = g.band(quarter, g.u64(1));
                let odd = g.ne(odd, g.u64(0));
                let wave = g.select(odd, cosine, sine);
                // The second half turn is the first one below zero.
                let sign = g.shl(quarter, g.u64(62));
                let sign = g.band(sign, g.u64(1 << 63));
                let bits = g.f64_bits(wave);
                let bits = g.arith(Arith::Xor, bits, sign);
                let wave = V {
                    v: unsafe { LLVMBuildBitCast(g.builder(), bits.v, g.raw(F64), EMPTY) },
                    t: F64,
                };
                let wave = g.cast(wave, F32);
                g.ret(Some(wave));
            });
        }
        self.call(name, &[x])
    }

    fn f64_bits(&self, x: V) -> V {
        V {
            v: unsafe { LLVMBuildBitCast(self.builder(), x.v, self.raw(U64), EMPTY) },
            t: U64,
        }
    }

    /// `x`, or the bound that it passes. NaN stays NaN.
    fn bounded(&mut self, x: V, bound: f64) -> V {
        let above = self.gt(x, self.f64(bound));
        let x = self.select(above, self.f64(bound), x);
        let below = self.lt(x, self.f64(-bound));
        self.select(below, self.f64(-bound), x)
    }

    /// `a * b + c`, rounded once.
    fn fused(&self, a: V, b: V, c: V) -> V {
        let name = c"llvm.fma";
        unsafe {
            let id = LLVMLookupIntrinsicID(name.as_ptr(), name.count_bytes());
            let mut ty = self.raw(a.t);
            let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut ty, 1);
            let mut args = [a.v, b.v, c.v];
            let ty = LLVMGlobalGetValueType(f);
            V {
                v: LLVMBuildCall2(self.builder(), ty, f, args.as_mut_ptr(), 3, EMPTY),
                t: a.t,
            }
        }
    }
}
