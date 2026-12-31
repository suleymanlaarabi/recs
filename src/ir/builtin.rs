//! The functions of the language, one row each. A row gives the name, the types,
//! the cost, the evaluation and the documentation. Typing, both verifiers,
//! constants, native code, surfaces and the editor all read it, so a function
//! such as `tan` is this one row. A function that is more than an LLVM intrinsic
//! also needs an arm in `codegen/llvm/scalar.rs` and `semantic/numeric.rs`.
use super::{Type, U32};
use std::ffi::CStr;

/// What a declaration of the program with the same name means.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Naming {
    /// An error.
    Reserved,
    /// The program calls its own.
    Replaceable,
    /// Calls still reach the function of the language.
    Fixed,
}

/// The types an operand can have. All the operands of a call share one type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operand {
    Any,
    Numeric,
    Float,
    /// A float or a vector of floats.
    FloatLike,
    Integer,
    U32,
    Seed,
    Duration,
}

impl Operand {
    pub fn accepts(self, ty: Type) -> bool {
        match self {
            Self::Any => true,
            Self::Numeric => ty.is_numeric() || ty.is_simd(),
            Self::Float => matches!(ty, Type::Float { .. }),
            Self::FloatLike => ty.is_float_like(),
            Self::Integer => ty.is_integer(),
            Self::U32 => ty == U32,
            Self::Seed => ty == U32 || ty == Type::Entity,
            Self::Duration => ty == Type::Duration,
        }
    }
}

/// The evaluation of a function of one real number.
type Real = (fn(f32) -> f32, fn(f64) -> f64);

pub struct Row {
    /// None for a function that a program writes another way.
    pub name: Option<&'static str>,
    pub naming: Naming,
    pub operands: usize,
    pub takes: Operand,
    /// The type of the result, or that of the operands.
    pub gives: Option<Type>,
    /// One unit is about one arithmetic operation.
    pub cost: usize,
    /// Applied to each lane of a vector.
    pub real: Option<Real>,
    /// The LLVM intrinsic that is the whole function.
    pub intrinsic: Option<&'static CStr>,
    /// The instruction of `GLSL.std.450` that is the whole function.
    pub glsl: Option<u32>,
    pub signature: &'static str,
    pub doc: &'static str,
}

const ROW: Row = Row {
    name: None,
    naming: Naming::Fixed,
    operands: 1,
    takes: Operand::Any,
    gives: None,
    cost: 2,
    real: None,
    intrinsic: None,
    glsl: None,
    signature: "",
    doc: "",
};

macro_rules! builtins {
    ($($id:ident { $($field:ident: $value:expr),* $(,)? })*) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Builtin { $($id),* }

        impl Builtin {
            pub const ALL: &[Builtin] = &[$(Self::$id),*];

            pub fn row(self) -> &'static Row {
                static ROWS: &[Row] = &[$(Row { $($field: $value,)* ..ROW }),*];
                &ROWS[self as usize]
            }
        }
    };
}

builtins! {
    Min {
        name: Some("min"),
        naming: Naming::Reserved,
        operands: 2,
        takes: Operand::Numeric,
        signature: "fn min(a: T, b: T) -> T",
        doc: "The smaller of two numbers of the same type.",
    }
    Max {
        name: Some("max"),
        naming: Naming::Reserved,
        operands: 2,
        takes: Operand::Numeric,
        signature: "fn max(a: T, b: T) -> T",
        doc: "The larger of two numbers of the same type.",
    }
    Sqrt {
        name: Some("sqrt"),
        naming: Naming::Reserved,
        takes: Operand::FloatLike,
        cost: 8,
        real: Some((f32::sqrt, f64::sqrt)),
        intrinsic: Some(c"llvm.sqrt"),
        // The root of a negative number is undefined in a surface.
        glsl: Some(31),
        signature: "fn sqrt(value: F) -> F",
        doc: "Square root. Keeps the float type of its argument.",
    }
    Sin {
        name: Some("sin"),
        naming: Naming::Reserved,
        takes: Operand::Float,
        cost: 24,
        real: Some((f32::sin, f64::sin)),
        intrinsic: Some(c"llvm.sin"),
        glsl: Some(13),
        signature: "fn sin(angle: F) -> F",
        doc: "Sine of an angle in radians. Keeps the float type of its argument.",
    }
    Cos {
        name: Some("cos"),
        naming: Naming::Reserved,
        takes: Operand::Float,
        cost: 24,
        real: Some((f32::cos, f64::cos)),
        intrinsic: Some(c"llvm.cos"),
        glsl: Some(14),
        signature: "fn cos(angle: F) -> F",
        doc: "Cosine of an angle in radians. Keeps the float type of its argument.",
    }
    Tan {
        name: Some("tan"),
        naming: Naming::Replaceable,
        takes: Operand::Float,
        cost: 24,
        real: Some((f32::tan, f64::tan)),
        intrinsic: Some(c"llvm.tan"),
        glsl: Some(15),
        signature: "fn tan(angle: F) -> F",
        doc: "Tangent of an angle in radians. Keeps the float type of its argument.",
    }
    Atan2 {
        name: Some("atan2"),
        naming: Naming::Reserved,
        operands: 2,
        takes: Operand::Float,
        cost: 24,
        glsl: Some(25),
        signature: "fn atan2(y: F, x: F) -> F",
        doc: "Angle in radians of the point `(x, y)`, from -π to π.",
    }
    Copy {
        name: Some("copy"),
        naming: Naming::Reserved,
        signature: "fn copy(alias: T) -> T",
        doc: "Copies a borrowed alias into an independent value, including string contents. Required to pass an alias to a by-value parameter.",
    }
    // The method `seconds` of a duration.
    Seconds {
        takes: Operand::Duration,
        gives: Some(Type::Float { bits: 64 }),
    }
    Abs {
        name: Some("abs"),
        takes: Operand::Numeric,
        real: Some((f32::abs, f64::abs)),
        signature: "fn abs(value: T) -> T",
        doc: "Magnitude of a number. Keeps its type. The most negative signed integer overflows.",
    }
    Clamp {
        name: Some("clamp"),
        operands: 3,
        takes: Operand::Numeric,
        signature: "fn clamp(value: T, low: T, high: T) -> T",
        doc: "Returns the lower bound if the value is below it, the upper bound if it exceeds it, and the original value otherwise.",
    }
    Floor {
        name: Some("floor"),
        takes: Operand::FloatLike,
        real: Some((f32::floor, f64::floor)),
        glsl: Some(8),
        signature: "fn floor(value: T) -> T",
        doc: "Rounds toward negative infinity and keeps the float type.",
    }
    Fract {
        name: Some("fract"),
        takes: Operand::FloatLike,
        real: Some((|x| x - x.floor(), |x| x - x.floor())),
        glsl: Some(10),
        signature: "fn fract(value: T) -> T",
        doc: "Returns the value minus its floor and keeps the float type.",
    }
    Hash {
        name: Some("hash"),
        takes: Operand::Seed,
        gives: Some(U32),
        signature: "fn hash(value: u32 | entity) -> u32",
        doc: "Mixes a `u32` seed or an `entity` handle with wrapping arithmetic.",
    }
    // One round of a hash, for the noise of surfaces.
    Stir {
        name: Some("__stir"),
        takes: Operand::U32,
        gives: Some(U32),
    }
    Rand01 {
        name: Some("rand01"),
        takes: Operand::U32,
        gives: Some(Type::Float { bits: 32 }),
        signature: "fn rand01(seed: u32) -> f32",
        doc: "Returns a deterministic value in [0, 1) from a seed.",
    }
    TrailingZeros {
        name: Some("trailing_zeros"),
        takes: Operand::Integer,
        gives: Some(U32),
        signature: "fn trailing_zeros(value: Int) -> u32",
        doc: "Number of trailing zero bits in an integer value (bit width if zero).",
    }
    LeadingZeros {
        name: Some("leading_zeros"),
        takes: Operand::Integer,
        gives: Some(U32),
        signature: "fn leading_zeros(value: Int) -> u32",
        doc: "Number of leading zero bits in an integer value (bit width if zero).",
    }
    CountOnes {
        name: Some("count_ones"),
        takes: Operand::Integer,
        gives: Some(U32),
        signature: "fn count_ones(value: Int) -> u32",
        doc: "Number of set bits in an integer value.",
    }
    Fma {
        name: Some("fma"),
        operands: 3,
        takes: Operand::FloatLike,
        glsl: Some(50),
        signature: "fn fma(a: T, b: T, c: T) -> T",
        doc: "Fused multiply-add `a * b + c` with a single rounding, for floats and SIMD vectors.",
    }
    Select {
        name: Some("select"),
        naming: Naming::Replaceable,
        operands: 3,
        takes: Operand::FloatLike,
        signature: "fn select(cond: T, yes: T, no: T) -> T",
        doc: "Selects `yes` where `cond > 0` and `no` otherwise, lane-wise for SIMD vectors.",
    }
    // The number that the caller of the program chose, or its argument.
    Chosen {
        name: Some("__chosen"),
        takes: Operand::U32,
        gives: Some(U32),
    }
}

impl Builtin {
    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::ALL.iter().copied();
        all.find(|builtin| builtin.row().name == Some(name))
    }

    /// Whether a call with these operands has this result.
    pub(crate) fn accepts(self, operands: &[Type], result: Type) -> bool {
        let row = self.row();
        operands.len() == row.operands
            && row.takes.accepts(operands[0])
            && operands.iter().all(|&ty| ty == operands[0])
            && result == row.gives.unwrap_or(operands[0])
    }

    /// Counts bits: the width of the operand matters, not only its value.
    pub(crate) fn counts_bits(self) -> bool {
        self.row().takes == Operand::Integer
    }
}
