//! Operator and function tables, ported from `expr_operator.h` and
//! `expr_function.h`.
//!
//! libmapper discards an assignment when an operation raises the floating
//! point "invalid" or "divide by zero" exception (`fetestexcept`). Portable
//! Rust cannot read the FPU flags, so the [`Fe`] accumulator derives them from
//! the operands and results instead: a NaN produced from non-NaN inputs is
//! "invalid" and a pole (`1/0`, `log(0)`, ...) is "divide by zero". Overflow and underflow are not
//! checked, as in libmapper on macOS (glibc additionally sets `errno` for
//! range errors).

use core::num::Wrapping;

use super::math as m;
use super::value::{EVal, FLT, INT32, Type};

/// Floating point exception flags raised while evaluating one token.
#[derive(Clone, Copy, Default, Debug)]
pub struct Fe(pub u8);

impl Fe {
    pub const INVALID: u8 = 1;
    pub const DIVBYZERO: u8 = 2;
    #[inline]
    pub fn any(self) -> bool {
        self.0 != 0
    }
    #[inline]
    pub fn invalid(&mut self) {
        self.0 |= Self::INVALID;
    }
    #[inline]
    pub fn divbyzero(&mut self) {
        self.0 |= Self::DIVBYZERO;
    }
    /// NaN result from non-NaN operands.
    #[inline]
    pub fn check_nan(&mut self, r: f64, args: &[f64]) {
        if r.is_nan() && !args.iter().any(|a| a.is_nan()) {
            self.invalid();
        }
    }
    /// Ordered comparison (`<`, `<=`, `>`, `>=`). IEEE 754 says a NaN operand
    /// raises "invalid", but compilers emit quiet comparisons for C's
    /// relational operators, so libmapper never sees the flag. Kept as a
    /// marker of where the C code compares.
    #[inline]
    pub fn ordered(&mut self, _a: f64, _b: f64) {}
}

// ---------------------------------------------------------------------------
// Operators

pub type Op = i32;
pub const OP_UNKNOWN: Op = -1;
pub const OP_INCREMENT_PRE: Op = 0;
pub const OP_DECREMENT_PRE: Op = 1;
pub const OP_INCREMENT_POST: Op = 2;
pub const OP_DECREMENT_POST: Op = 3;
pub const OP_MULTIPLY: Op = 4;
pub const OP_DIVIDE: Op = 5;
pub const OP_MODULO: Op = 6;
pub const OP_ADD: Op = 7;
pub const OP_SUBTRACT: Op = 8;
pub const OP_LEFT_BIT_SHIFT: Op = 9;
pub const OP_RIGHT_BIT_SHIFT: Op = 10;
pub const OP_IS_GREATER_THAN_OR_EQUAL: Op = 11;
pub const OP_IS_GREATER_THAN: Op = 12;
pub const OP_IS_LESS_THAN_OR_EQUAL: Op = 13;
pub const OP_IS_LESS_THAN: Op = 14;
pub const OP_IS_EQUAL: Op = 15;
pub const OP_IS_NOT_EQUAL: Op = 16;
pub const OP_LOGICAL_AND: Op = 17;
pub const OP_LOGICAL_OR: Op = 18;
pub const OP_BITWISE_AND: Op = 19;
pub const OP_BITWISE_XOR: Op = 20;
pub const OP_BITWISE_OR: Op = 21;
pub const OP_LOGICAL_NOT: Op = 22;
pub const OP_PRIME: Op = 23;
pub const OP_NULL_COALESCE: Op = 24;
pub const OP_IF_ELSE: Op = 25;
pub const OP_IF: Op = 26;
pub const OP_IF_THEN_ELSE: Op = 27;

pub const NONE: u16 = 0x0;
pub const GET_ZERO: u16 = 0x1;
pub const GET_ONE: u16 = 0x2;
pub const GET_OPER: u16 = 0x4;
pub const BAD_EXPR: u16 = 0x8;

pub struct OpInfo {
    pub name: &'static str,
    pub arity: u8,
    pub precedence: u8,
    /// Nibbles for: left==0, right==0, left==1, right==1.
    pub optimize_const_ops: u16,
    pub assignment: bool,
}

const fn opt(l0: u16, r0: u16, l1: u16, r1: u16) -> u16 {
    l0 | (r0 << 4) | (l1 << 8) | (r1 << 12)
}

pub static OP_TBL: [OpInfo; 28] = [
    OpInfo {
        name: "++",
        arity: 1,
        precedence: 12,
        optimize_const_ops: opt(GET_ONE, NONE, NONE, NONE),
        assignment: false,
    },
    OpInfo {
        name: "--",
        arity: 1,
        precedence: 12,
        optimize_const_ops: opt(NONE, NONE, GET_ZERO, NONE),
        assignment: false,
    },
    OpInfo {
        name: "++",
        arity: 1,
        precedence: 12,
        optimize_const_ops: opt(GET_ONE, NONE, NONE, NONE),
        assignment: false,
    },
    OpInfo {
        name: "--",
        arity: 1,
        precedence: 12,
        optimize_const_ops: opt(NONE, NONE, GET_ZERO, NONE),
        assignment: false,
    },
    OpInfo {
        name: "*",
        arity: 2,
        precedence: 10,
        optimize_const_ops: opt(GET_ZERO, GET_ZERO, GET_OPER, GET_OPER),
        assignment: true,
    },
    OpInfo {
        name: "/",
        arity: 2,
        precedence: 10,
        optimize_const_ops: opt(GET_ZERO, BAD_EXPR, NONE, GET_OPER),
        assignment: true,
    },
    OpInfo {
        name: "%",
        arity: 2,
        precedence: 10,
        optimize_const_ops: opt(GET_ZERO, GET_OPER, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: "+",
        arity: 2,
        precedence: 9,
        optimize_const_ops: opt(GET_OPER, GET_OPER, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: "-",
        arity: 2,
        precedence: 9,
        optimize_const_ops: opt(NONE, GET_OPER, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: "<<",
        arity: 2,
        precedence: 8,
        optimize_const_ops: opt(GET_ZERO, GET_OPER, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: ">>",
        arity: 2,
        precedence: 8,
        optimize_const_ops: opt(GET_ZERO, GET_OPER, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: ">=",
        arity: 2,
        precedence: 7,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: ">",
        arity: 2,
        precedence: 7,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "<=",
        arity: 2,
        precedence: 7,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "<",
        arity: 2,
        precedence: 7,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "==",
        arity: 2,
        precedence: 6,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "!=",
        arity: 2,
        precedence: 6,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "&&",
        arity: 2,
        precedence: 2,
        optimize_const_ops: opt(GET_ZERO, GET_ZERO, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: "||",
        arity: 2,
        precedence: 1,
        optimize_const_ops: opt(GET_OPER, GET_OPER, GET_ONE, GET_ONE),
        assignment: true,
    },
    OpInfo {
        name: "&",
        arity: 2,
        precedence: 5,
        optimize_const_ops: opt(GET_ZERO, GET_ZERO, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: "^",
        arity: 2,
        precedence: 4,
        optimize_const_ops: opt(GET_OPER, GET_OPER, NONE, NONE),
        assignment: true,
    },
    OpInfo {
        name: "|",
        arity: 2,
        precedence: 3,
        optimize_const_ops: opt(GET_OPER, GET_OPER, GET_ONE, GET_ONE),
        assignment: true,
    },
    OpInfo {
        name: "!",
        arity: 1,
        precedence: 11,
        optimize_const_ops: opt(GET_ONE, GET_ONE, GET_ZERO, GET_ZERO),
        assignment: false,
    },
    OpInfo {
        name: "'",
        arity: 1,
        precedence: 12,
        optimize_const_ops: opt(GET_ZERO, NONE, GET_ZERO, NONE),
        assignment: false,
    },
    OpInfo {
        name: "??",
        arity: 2,
        precedence: 12,
        optimize_const_ops: opt(GET_OPER, NONE, GET_OPER, NONE),
        assignment: false,
    },
    OpInfo {
        name: "?:",
        arity: 2,
        precedence: 0,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "?",
        arity: 2,
        precedence: 0,
        optimize_const_ops: 0,
        assignment: false,
    },
    OpInfo {
        name: "IFTHENELSE",
        arity: 3,
        precedence: 0,
        optimize_const_ops: 0,
        assignment: false,
    },
];

pub fn op_is_int_only(op: Op) -> bool {
    matches!(
        op,
        OP_LEFT_BIT_SHIFT | OP_RIGHT_BIT_SHIFT | OP_BITWISE_AND | OP_BITWISE_XOR | OP_BITWISE_OR
    )
}

// ---------------------------------------------------------------------------
// Scalar functions

pub type Fn = i32;
pub const FN_UNKNOWN: Fn = -1;
pub const FN_ABS: Fn = 0;
pub const FN_ACOS: Fn = 1;
pub const FN_ACOSH: Fn = 2;
pub const FN_ASIN: Fn = 3;
pub const FN_ASINH: Fn = 4;
pub const FN_ATAN: Fn = 5;
pub const FN_ATAN2: Fn = 6;
pub const FN_ATANH: Fn = 7;
pub const FN_CBRT: Fn = 8;
pub const FN_CEIL: Fn = 9;
pub const FN_COS: Fn = 10;
pub const FN_COSH: Fn = 11;
pub const FN_EXP: Fn = 12;
pub const FN_EXP2: Fn = 13;
pub const FN_FLOOR: Fn = 14;
pub const FN_HYPOT: Fn = 15;
pub const FN_HZTOMIDI: Fn = 16;
pub const FN_LOG: Fn = 17;
pub const FN_LOG10: Fn = 18;
pub const FN_LOG2: Fn = 19;
pub const FN_LOGB: Fn = 20;
pub const FN_MAX: Fn = 21;
pub const FN_MIDITOHZ: Fn = 22;
pub const FN_MIN: Fn = 23;
pub const FN_POW: Fn = 24;
pub const FN_ROUND: Fn = 25;
pub const FN_SIGN: Fn = 26;
pub const FN_SIN: Fn = 27;
pub const FN_SINH: Fn = 28;
pub const FN_SQRT: Fn = 29;
pub const FN_TAN: Fn = 30;
pub const FN_TANH: Fn = 31;
pub const FN_TRUNC: Fn = 32;
pub const FN_DEL_IDX: Fn = 33;
pub const FN_INST_IDX: Fn = 34;
pub const FN_SIG_IDX: Fn = 35;
pub const FN_VEC_IDX: Fn = 36;
pub const FN_NORMAL: Fn = 37;
pub const FN_UNIFORM: Fn = 38;
pub const FN_PERIODIC: Fn = 39;
pub const N_FN: usize = 40;

pub struct FnInfo {
    pub name: &'static str,
    pub arity: u8,
    pub int: bool,
    pub flt: bool,
    pub dbl: bool,
}

const fn f(name: &'static str, arity: u8, int: bool, flt: bool, dbl: bool) -> FnInfo {
    FnInfo {
        name,
        arity,
        int,
        flt,
        dbl,
    }
}

pub static FN_TBL: [FnInfo; N_FN] = [
    f("abs", 1, true, true, true),
    f("acos", 1, false, true, true),
    f("acosh", 1, false, true, true),
    f("asin", 1, false, true, true),
    f("asinh", 1, false, true, true),
    f("atan", 1, false, true, true),
    f("atan2", 2, false, true, true),
    f("atanh", 1, false, true, true),
    f("cbrt", 1, false, true, true),
    f("ceil", 1, true, true, true),
    f("cos", 1, false, true, true),
    f("cosh", 1, false, true, true),
    f("exp", 1, false, true, true),
    f("exp2", 1, false, true, true),
    f("floor", 1, true, true, true),
    f("hypot", 2, false, true, true),
    f("hzToMidi", 1, false, true, true),
    f("log", 1, false, true, true),
    f("log10", 1, false, true, true),
    f("log2", 1, false, true, true),
    f("logb", 1, false, true, true),
    f("max", 2, true, true, true),
    f("midiToHz", 1, false, true, true),
    f("min", 2, true, true, true),
    f("pow", 2, false, true, true),
    f("round", 1, true, true, true),
    f("sign", 1, true, true, true),
    f("sin", 1, false, true, true),
    f("sinh", 1, false, true, true),
    f("sqrt", 1, false, true, true),
    f("tan", 1, false, true, true),
    f("tanh", 1, false, true, true),
    f("trunc", 1, false, true, true),
    f("delay", 1, true, false, false),
    f("inst_idx", 1, true, false, false),
    f("sig_idx", 1, true, false, false),
    f("vec_idx", 1, true, false, false),
    f("normal", 1, false, true, true),
    f("uniform", 1, false, true, true),
    f("periodic", 2, false, false, true),
];

/// Pseudo random numbers in [0, 1) for `uniform()` and `normal()`.
pub trait Random {
    fn next_unit(&mut self) -> f64;
}

fn periodic(period: f64, t_start: f64, t_now: f64) -> f64 {
    let period = if period <= 0.0 { 1.0 } else { period };
    if t_start > t_now {
        return t_start;
    }
    (m::floor((t_now - t_start + 0.001) / period) + 1.0) * period + t_start
}

/// Evaluate a scalar function on one set of arguments.
pub fn call_fn(idx: Fn, ty: Type, a: &[EVal], rng: &mut dyn Random, fe: &mut Fe) -> EVal {
    match ty {
        INT32 => {
            let x = a[0].i();
            let r = match idx {
                FN_ABS => x.wrapping_abs(),
                FN_CEIL | FN_FLOOR | FN_ROUND => x,
                FN_MAX => {
                    let y = a[1].i();
                    if x > y { x } else { y }
                }
                FN_MIN => {
                    let y = a[1].i();
                    if x < y { x } else { y }
                }
                FN_SIGN => {
                    if x >= 0 {
                        1
                    } else {
                        -1
                    }
                }
                _ => x,
            };
            EVal::from_i(r)
        }
        FLT => {
            let x = a[0].f();
            let y = a.get(1).map(|v| v.f()).unwrap_or(0.0);
            let r = match idx {
                FN_ABS => m::fabsf(x),
                FN_ACOS => m::acosf(x),
                FN_ACOSH => m::acoshf(x),
                FN_ASIN => m::asinf(x),
                FN_ASINH => m::asinhf(x),
                FN_ATAN => m::atanf(x),
                FN_ATAN2 => m::atan2f(x, y),
                FN_ATANH => m::atanhf(x),
                FN_CBRT => m::cbrtf(x),
                FN_CEIL => m::ceilf(x),
                FN_COS => m::cosf(x),
                FN_COSH => m::coshf(x),
                FN_EXP => m::expf(x),
                FN_EXP2 => m::exp2f(x),
                FN_FLOOR => m::floorf(x),
                FN_HYPOT => m::hypotf(x, y),
                FN_HZTOMIDI => 69.0f32 + 12.0f32 * m::log2f(x / 440.0f32),
                FN_LOG => m::logf(x),
                FN_LOG10 => m::log10f(x),
                FN_LOG2 => m::log2f(x),
                FN_LOGB => m::logbf(x),
                FN_MAX => {
                    fe.ordered(x as f64, y as f64);
                    if x > y { x } else { y }
                }
                FN_MIDITOHZ => 440.0f32 * m::powf(2.0f32, (x - 69.0f32) / 12.0f32),
                FN_MIN => {
                    fe.ordered(x as f64, y as f64);
                    if x < y { x } else { y }
                }
                FN_POW => m::powf(x, y),
                FN_ROUND => m::roundf(x),
                FN_SIGN => {
                    fe.ordered(x as f64, 0.0);
                    if x >= 0.0 { 1.0 } else { -1.0 }
                }
                FN_SIN => m::sinf(x),
                FN_SINH => m::sinhf(x),
                FN_SQRT => m::sqrtf(x),
                FN_TAN => m::tanf(x),
                FN_TANH => m::tanh(x as f64) as f32,
                FN_TRUNC => m::truncf(x),
                FN_UNIFORM => (rng.next_unit() as f32) * m::fabsf(x),
                FN_NORMAL => {
                    let v1 = 1.0 - rng.next_unit() as f32;
                    let v2 = 1.0 - rng.next_unit() as f32;
                    m::cosf((2.0 * core::f64::consts::PI * v2 as f64) as f32)
                        * m::sqrtf(-2.0 * m::logf(v1))
                        * m::fabsf(x)
                }
                _ => x,
            };
            check_fn(idx, r as f64, x as f64, y as f64, a.len(), fe);
            EVal::from_f(r)
        }
        _ => {
            let x = a[0].d();
            let y = a.get(1).map(|v| v.d()).unwrap_or(0.0);
            let r = match idx {
                FN_ABS => m::fabs(x),
                FN_ACOS => m::acos(x),
                FN_ACOSH => m::acosh(x),
                FN_ASIN => m::asin(x),
                FN_ASINH => m::asinh(x),
                FN_ATAN => m::atan(x),
                FN_ATAN2 => m::atan2(x, y),
                FN_ATANH => m::atanh(x),
                FN_CBRT => m::cbrt(x),
                FN_CEIL => m::ceil(x),
                FN_COS => m::cos(x),
                FN_COSH => m::cosh(x),
                FN_EXP => m::exp(x),
                FN_EXP2 => m::exp2(x),
                FN_FLOOR => m::floor(x),
                FN_HYPOT => m::hypot(x, y),
                FN_HZTOMIDI => 69.0 + 12.0 * m::log2(x / 440.0),
                FN_LOG => m::log(x),
                FN_LOG10 => m::log10(x),
                FN_LOG2 => m::log2(x),
                FN_LOGB => m::logb(x),
                FN_MAX => {
                    fe.ordered(x, y);
                    if x > y { x } else { y }
                }
                FN_MIDITOHZ => 440.0 * m::pow(2.0, (x - 69.0) / 12.0),
                FN_MIN => {
                    fe.ordered(x, y);
                    if x < y { x } else { y }
                }
                FN_POW => m::pow(x, y),
                FN_ROUND => m::round(x),
                FN_SIGN => {
                    fe.ordered(x, 0.0);
                    if x >= 0.0 { 1.0 } else { -1.0 }
                }
                FN_SIN => m::sin(x),
                FN_SINH => m::sinh(x),
                FN_SQRT => m::sqrt(x),
                FN_TAN => m::tan(x),
                FN_TANH => m::tanh(x),
                FN_TRUNC => m::trunc(x),
                FN_UNIFORM => rng.next_unit() * m::fabs(x),
                FN_NORMAL => {
                    let v1 = 1.0 - rng.next_unit();
                    let v2 = 1.0 - rng.next_unit();
                    m::cos(2.0 * core::f64::consts::PI * v2)
                        * m::sqrt(-2.0 * m::log(v1))
                        * m::fabs(x)
                }
                FN_PERIODIC => periodic(x, y, a[2].d()),
                _ => x,
            };
            check_fn(idx, r, x, y, a.len(), fe);
            EVal::from_d(r)
        }
    }
}

fn check_fn(idx: Fn, r: f64, x: f64, y: f64, arity: usize, fe: &mut Fe) {
    let args = [x, y];
    let args = &args[..arity.min(2)];
    fe.check_nan(r, args);
    if r.is_infinite() && args.iter().all(|a| a.is_finite()) {
        let pole = match idx {
            FN_LOG | FN_LOG10 | FN_LOG2 | FN_LOGB | FN_ATANH | FN_HZTOMIDI => true,
            FN_POW => x == 0.0 && y < 0.0,
            _ => false,
        };
        if pole {
            fe.divbyzero();
        }
    }
}

// ---------------------------------------------------------------------------
// Vector functions

pub type Vfn = i32;
pub const VFN_UNKNOWN: Vfn = -1;
pub const VFN_ALL: Vfn = 0;
pub const VFN_ANY: Vfn = 1;
pub const VFN_CENTER: Vfn = 2;
pub const VFN_MAX: Vfn = 3;
pub const VFN_MEAN: Vfn = 4;
pub const VFN_MIN: Vfn = 5;
pub const VFN_SUM: Vfn = 6;
pub const VFN_PRODUCT: Vfn = 7;
pub const VFN_CONCAT: Vfn = 8;
pub const VFN_NORM: Vfn = 9;
pub const VFN_REVERSE: Vfn = 10;
pub const VFN_SORT: Vfn = 11;
pub const VFN_MAXMIN: Vfn = 12;
pub const VFN_SUMNUM: Vfn = 13;
pub const VFN_ANGLE: Vfn = 14;
pub const VFN_DIFF: Vfn = 15;
pub const VFN_DIFF2: Vfn = 16;
pub const VFN_DOT: Vfn = 17;
pub const VFN_EDGE: Vfn = 18;
pub const VFN_INDEX: Vfn = 19;
pub const VFN_LENGTH: Vfn = 20;
pub const VFN_MEDIAN: Vfn = 21;
pub const VFN_EMA: Vfn = 22;
pub const VFN_EMD: Vfn = 23;
pub const VFN_SCHMITT: Vfn = 24;
pub const QFN_CONJ: Vfn = 25;
pub const QFN_INV: Vfn = 26;
pub const QFN_MUL: Vfn = 27;
pub const QFN_SLERP: Vfn = 28;
pub const N_VFN: usize = 29;

pub struct VfnInfo {
    pub name: &'static str,
    pub arity: u8,
    pub memory: u8,
    pub reduce: bool,
    pub len: u8,
    pub int: bool,
}

const fn v(name: &'static str, arity: u8, memory: u8, reduce: bool, len: u8, int: bool) -> VfnInfo {
    VfnInfo {
        name,
        arity,
        memory,
        reduce,
        len,
        int,
    }
}

pub static VFN_TBL: [VfnInfo; N_VFN] = [
    v("all", 1, 0, true, 0, true),
    v("any", 1, 0, true, 0, true),
    v("center", 1, 0, true, 0, false),
    v("max", 1, 0, true, 0, true),
    v("mean", 1, 0, true, 0, false),
    v("min", 1, 0, true, 0, true),
    v("sum", 1, 0, true, 0, true),
    v("product", 1, 0, true, 0, true),
    v("concat", 3, 0, false, 0, true),
    v("norm", 1, 0, true, 0, false),
    v("rev", 1, 0, false, 0, true),
    v("sort", 2, 0, false, 0, true),
    v("maxmin", 3, 0, false, 0, true),
    v("sumnum", 3, 0, false, 0, true),
    v("angle", 2, 0, true, 2, false),
    v("diff", 2, 1, false, 0, true),
    v("diff2", 2, 1, false, 0, true),
    v("dot", 2, 0, true, 0, true),
    v("edge", 3, 2, false, 0, true),
    v("index", 2, 0, true, 0, true),
    v("length", 1, 0, true, 0, true),
    v("median", 1, 0, true, 0, true),
    v("ema", 3, 1, false, 0, false),
    v("emd", 4, 2, false, 0, false),
    v("schmitt", 4, 1, false, 0, true),
    v("qconj", 1, 0, false, 4, false),
    v("qinv", 1, 0, false, 4, false),
    v("qmult", 2, 0, false, 4, false),
    v("qslerp", 3, 0, false, 4, false),
];

/// A typed view over evaluation slots, so the vector functions can be written
/// once for `int`, `float` and `double` like the C macros.
trait Num:
    Copy
    + PartialOrd
    + core::ops::Add<Output = Self>
    + core::ops::Sub<Output = Self>
    + core::ops::Mul<Output = Self>
{
    fn get(v: EVal) -> Self;
    fn set(v: &mut EVal, x: Self);
    fn from_i(i: i32) -> Self;
    fn from_f64(d: f64) -> Self;
    fn to_f64(self) -> f64;
    fn div(self, o: Self) -> Self;
    fn is_zero(self) -> bool;
    fn abs(self) -> Self;
}

/// Integers wrap on overflow, as the C code does on every supported platform.
impl Num for Wrapping<i32> {
    fn get(v: EVal) -> Self {
        Wrapping(v.i())
    }
    fn set(v: &mut EVal, x: Self) {
        v.set_i(x.0)
    }
    fn from_i(i: i32) -> Self {
        Wrapping(i)
    }
    fn from_f64(d: f64) -> Self {
        Wrapping(d as i32)
    }
    fn to_f64(self) -> f64 {
        self.0 as f64
    }
    fn div(self, o: Self) -> Self {
        if o.0 == 0 {
            Wrapping(0)
        } else {
            Wrapping(self.0.wrapping_div(o.0))
        }
    }
    fn is_zero(self) -> bool {
        self.0 == 0
    }
    fn abs(self) -> Self {
        Wrapping(self.0.wrapping_abs())
    }
}

impl Num for f32 {
    fn get(v: EVal) -> Self {
        v.f()
    }
    fn set(v: &mut EVal, x: Self) {
        v.set_f(x)
    }
    fn from_i(i: i32) -> Self {
        i as f32
    }
    fn from_f64(d: f64) -> Self {
        d as f32
    }
    fn to_f64(self) -> f64 {
        self as f64
    }
    fn div(self, o: Self) -> Self {
        self / o
    }
    fn is_zero(self) -> bool {
        self == 0.0
    }
    fn abs(self) -> Self {
        m::fabsf(self)
    }
}

impl Num for f64 {
    fn get(v: EVal) -> Self {
        v.d()
    }
    fn set(v: &mut EVal, x: Self) {
        v.set_d(x)
    }
    fn from_i(i: i32) -> Self {
        i as f64
    }
    fn from_f64(d: f64) -> Self {
        d
    }
    fn to_f64(self) -> f64 {
        self
    }
    fn div(self, o: Self) -> Self {
        self / o
    }
    fn is_zero(self) -> bool {
        self == 0.0
    }
    fn abs(self) -> Self {
        m::fabs(self)
    }
}

/// Floating point only helpers (sqrt, trig) for the functions that have no
/// integer version.
trait Float: Num {
    fn sqrt(self) -> Self;
    fn atan2(self, x: Self) -> Self;
    fn acos(self) -> Self;
    fn cos(self) -> Self;
    fn sin(self) -> Self;
    fn pow2(self) -> Self;
}

impl Float for f32 {
    fn sqrt(self) -> Self {
        m::sqrtf(self)
    }
    fn atan2(self, x: Self) -> Self {
        m::atan2f(self, x)
    }
    fn acos(self) -> Self {
        m::acosf(self)
    }
    fn cos(self) -> Self {
        m::cosf(self)
    }
    fn sin(self) -> Self {
        m::sinf(self)
    }
    fn pow2(self) -> Self {
        m::powf(self, 2.0)
    }
}

impl Float for f64 {
    fn sqrt(self) -> Self {
        m::sqrt(self)
    }
    fn atan2(self, x: Self) -> Self {
        m::atan2(self, x)
    }
    fn acos(self) -> Self {
        m::acos(self)
    }
    fn cos(self) -> Self {
        m::cos(self)
    }
    fn sin(self) -> Self {
        m::sin(self)
    }
    fn pow2(self) -> Self {
        m::pow(self, 2.0)
    }
}

// Bounds checked: a malformed expression must never crash the program.
#[inline]
fn g<T: Num>(v: &[EVal], i: usize) -> T {
    T::get(v.get(i).copied().unwrap_or_default())
}
#[inline]
fn s<T: Num>(v: &mut [EVal], i: usize, x: T) {
    if let Some(slot) = v.get_mut(i) {
        T::set(slot, x)
    }
}

/// Sort like the C `qsort` call, whose comparator returns `a > b` (or
/// `b > a`) and never a negative number. For the short vectors used in maps
/// the BSD `qsort` falls back to this insertion sort, which only swaps on a
/// positive comparison.
fn sort_slice<T: Num>(v: &mut [EVal], n: usize, ascending: bool, fe: &mut Fe) {
    let mut tmp: alloc::vec::Vec<T> = (0..n).map(|i| g::<T>(v, i)).collect();
    fe.ordered(0.0, 0.0);
    for m in 1..tmp.len() {
        let mut l = m;
        while l > 0
            && (if ascending {
                tmp[l - 1] > tmp[l]
            } else {
                tmp[l] > tmp[l - 1]
            })
        {
            tmp.swap(l, l - 1);
            l -= 1;
        }
    }
    for (i, x) in tmp.into_iter().enumerate() {
        s(v, i, x);
    }
}

fn vfn_num<T: Num>(idx: Vfn, val: &mut [EVal], dim: &mut [u8], inc: usize, fe: &mut Fe) -> bool {
    let len = dim.first().copied().unwrap_or(0) as usize;
    match idx {
        VFN_ALL | VFN_ANY => {
            let (want_zero, ret) = if idx == VFN_ALL {
                (true, 0)
            } else {
                (false, 1)
            };
            let mut r = 1 - ret;
            for i in 0..len {
                let z = g::<T>(val, i).is_zero();
                if z == want_zero {
                    r = ret;
                    break;
                }
            }
            s(val, 0, T::from_i(r));
        }
        VFN_LENGTH => s(val, 0, T::from_i(len as i32)),
        VFN_SUM => {
            let mut a = T::from_i(0);
            for i in 0..len {
                a = a + g::<T>(val, i);
            }
            s(val, 0, a);
        }
        VFN_PRODUCT => {
            // libmapper starts the product at 0, so the result is always 0.
            let mut p = T::from_i(0);
            for i in 0..len {
                p = p * g::<T>(val, i);
            }
            s(val, 0, p);
        }
        VFN_MAX | VFN_MIN => {
            let mut e = g::<T>(val, 0);
            for i in 1..len {
                let x = g::<T>(val, i);
                fe.ordered(x.to_f64(), e.to_f64());
                if (idx == VFN_MAX && x > e) || (idx == VFN_MIN && x < e) {
                    e = x;
                }
            }
            s(val, 0, e);
        }
        VFN_SORT => {
            let dir = g::<T>(val, inc);
            fe.ordered(dir.to_f64(), 0.0);
            sort_slice::<T>(val, len, dir >= T::from_i(0), fe);
        }
        VFN_MEDIAN => {
            sort_slice::<T>(val, len, true, fe);
            let mut idx = libm::floor(len as f64 * 0.5) as usize;
            let mut tmp = g::<T>(val, idx).to_f64();
            if len > 2 && len.is_multiple_of(2) {
                idx -= 1;
                tmp += g::<T>(val, idx).to_f64();
                tmp *= 0.5;
            }
            s(val, 0, T::from_f64(tmp));
        }
        VFN_DOT => {
            let mut d = T::from_i(0);
            for i in 0..len {
                d = d + g::<T>(val, i) * g::<T>(val, inc + i);
            }
            s(val, 0, d);
        }
        VFN_INDEX => {
            let b = g::<T>(val, inc);
            let mut r = T::from_i(-1);
            for i in 0..len {
                if g::<T>(val, i).to_f64() == b.to_f64() {
                    r = T::from_i(i as i32);
                    break;
                }
            }
            s(val, 0, r);
        }
        VFN_MAXMIN => {
            for i in 0..len {
                let new = g::<T>(val, 2 * inc + i);
                let (mx, mn) = (g::<T>(val, i), g::<T>(val, inc + i));
                fe.ordered(new.to_f64(), mx.to_f64());
                fe.ordered(new.to_f64(), mn.to_f64());
                if new > mx {
                    s(val, i, new);
                }
                if new < mn {
                    s(val, inc + i, new);
                }
            }
        }
        VFN_SUMNUM => {
            for i in 0..len {
                let new = g::<T>(val, 2 * inc + i);
                let sum = g::<T>(val, i) + new;
                s(val, i, sum);
                let num = g::<T>(val, inc + i) + T::from_i(1);
                s(val, inc + i, num);
            }
        }
        VFN_CONCAT => {
            let newlen = dim.get(2).copied().unwrap_or(0) as usize;
            let max = g::<T>(val, inc).to_f64() as i32;
            let (mut i, mut j) = (dim[0] as usize, 0usize);
            while j < newlen && (i as i32) < max {
                let x = g::<T>(val, 2 * inc + j);
                s(val, i, x);
                i += 1;
                j += 1;
            }
            dim[0] = i as u8;
        }
        VFN_REVERSE => {
            let (mut i, mut j) = (0i32, len as i32 - 1);
            while i < j {
                let tmp = g::<T>(val, i as usize);
                let other = g::<T>(val, j as usize);
                s(val, i as usize, other);
                s(val, j as usize, tmp);
                i += 1;
                j -= 1;
            }
        }
        VFN_DIFF | VFN_DIFF2 => {
            for i in 0..len {
                let r = g::<T>(val, inc + i) - g::<T>(val, i);
                s(val, i, r);
            }
        }
        VFN_EDGE => {
            for i in 0..len {
                let new = g::<T>(val, 2 * inc + i);
                let mem = g::<T>(val, inc + i);
                s(
                    val,
                    i,
                    T::from_i((!new.is_zero()) as i32 - (!mem.is_zero()) as i32),
                );
                s(val, inc + i, new);
            }
        }
        VFN_SCHMITT => {
            for i in 0..len {
                let (mem, new, low, high) = (
                    g::<T>(val, i),
                    g::<T>(val, inc + i),
                    g::<T>(val, 2 * inc + i),
                    g::<T>(val, 3 * inc + i),
                );
                let r = if !mem.is_zero() {
                    fe.ordered(new.to_f64(), low.to_f64());
                    new > low
                } else {
                    fe.ordered(new.to_f64(), high.to_f64());
                    new >= high
                };
                s(val, i, T::from_i(r as i32));
            }
        }
        _ => return false,
    }
    true
}

fn vfn_float<T: Float>(idx: Vfn, val: &mut [EVal], dim: &mut [u8], inc: usize, fe: &mut Fe) {
    let len = dim.first().copied().unwrap_or(0) as usize;
    match idx {
        VFN_MEAN => {
            vfn_num::<T>(VFN_SUM, val, dim, inc, fe);
            let r = g::<T>(val, 0).div(T::from_i(len as i32));
            s(val, 0, r);
        }
        VFN_CENTER => {
            let (mut mx, mut mn) = (g::<T>(val, 0), g::<T>(val, 0));
            for i in 0..len {
                let x = g::<T>(val, i);
                fe.ordered(x.to_f64(), mx.to_f64());
                if x > mx {
                    mx = x;
                }
                if x < mn {
                    mn = x;
                }
            }
            s(val, 0, T::from_f64((mx + mn).to_f64() * 0.5));
        }
        VFN_NORM => {
            let mut t = T::from_i(0);
            for i in 0..len {
                t = t + g::<T>(val, i).pow2();
            }
            s(val, 0, t.sqrt());
        }
        VFN_ANGLE => {
            let theta =
                g::<T>(val, inc + 1).atan2(g::<T>(val, inc)) - g::<T>(val, 1).atan2(g::<T>(val, 0));
            let pi = core::f64::consts::PI;
            fe.ordered(theta.to_f64(), pi);
            let mut th = theta.to_f64();
            if th > pi {
                th -= 2.0 * pi;
            } else if th < -pi {
                th += 2.0 * pi;
            }
            // the C code stores into the narrower type after double arithmetic
            if th != theta.to_f64() {
                s(val, 0, T::from_f64(th));
            } else {
                s(val, 0, theta);
            }
        }
        VFN_EMA => {
            for i in 0..len {
                let (ema, new, w) = (
                    g::<T>(val, i),
                    g::<T>(val, inc + i),
                    g::<T>(val, 2 * inc + i),
                );
                s(val, i, ema + (new - ema) * w.abs());
            }
        }
        VFN_EMD => {
            for i in 0..len {
                let (emd, ema, new, w) = (
                    g::<T>(val, i),
                    g::<T>(val, inc + i),
                    g::<T>(val, 2 * inc + i),
                    g::<T>(val, 3 * inc + i),
                );
                let diff = new - ema;
                let w = w.abs();
                s(val, i, emd + (diff.abs() - emd) * w);
                s(val, inc + i, ema + diff * w);
            }
        }
        QFN_CONJ => {
            for i in 1..4 {
                let x = g::<T>(val, i) * T::from_i(-1);
                s(val, i, x);
            }
        }
        QFN_INV => {
            let mag = T::from_f64(qmag::<T>(val, 0));
            if mag.is_zero() {
                return;
            }
            let mut mm = T::from_f64(1.0 / mag.to_f64());
            let x = g::<T>(val, 0) * mm;
            s(val, 0, x);
            mm = mm * T::from_i(-1);
            for i in 1..4 {
                let x = g::<T>(val, i) * mm;
                s(val, i, x);
            }
        }
        QFN_MUL => {
            let l = |i| g::<T>(val, i);
            let r = |i| g::<T>(val, inc + i);
            let ww = (l(3) + l(1)) * (r(1) + r(2));
            let yy = (l(0) - l(2)) * (r(0) + r(3));
            let zz = (l(0) + l(2)) * (r(0) - r(3));
            let xx = ww + yy + zz;
            let qq = T::from_f64(0.5 * (xx + (l(3) - l(1)) * (r(1) - r(2))).to_f64());
            let w = qq - ww + (l(3) - l(2)) * (r(2) - r(3));
            let x = qq - xx + (l(1) + l(0)) * (r(1) + r(0));
            let y = qq - yy + (l(0) - l(1)) * (r(2) + r(3));
            let z = qq - zz + (l(3) + l(2)) * (r(0) - r(1));
            s(val, 0, w);
            s(val, 1, x);
            s(val, 2, y);
            s(val, 3, z);
        }
        QFN_SLERP => {
            let w = g::<T>(val, 2 * inc);
            let dotf = |val: &[EVal]| {
                g::<T>(val, 0) * g::<T>(val, inc)
                    + g::<T>(val, 1) * g::<T>(val, inc + 1)
                    + g::<T>(val, 2) * g::<T>(val, inc + 2)
                    + g::<T>(val, 3) * g::<T>(val, inc + 3)
            };
            let mut dot = dotf(val);
            fe.ordered(dot.to_f64(), 0.0);
            if dot < T::from_i(0) {
                for i in 0..4 {
                    let x = T::from_f64(-g::<T>(val, inc + i).to_f64());
                    s(val, inc + i, x);
                }
                dot = dotf(val);
            }
            if dot.to_f64() > 0.9995 {
                for i in 0..4 {
                    let x = g::<T>(val, i) + (g::<T>(val, inc + i) - g::<T>(val, i)) * w;
                    s(val, i, x);
                }
                let mut mm = T::from_f64(qmag::<T>(val, 0));
                if mm.is_zero() {
                    return;
                }
                mm = T::from_f64(1.0 / mm.to_f64());
                for i in 0..4 {
                    let x = g::<T>(val, i) * mm;
                    s(val, i, x);
                }
                return;
            } else if dot.to_f64() > 1.0 {
                dot = T::from_i(1);
            } else if dot.to_f64() < -1.0 {
                dot = T::from_i(-1);
            }
            let theta0 = dot.acos();
            let theta = theta0 * w;
            let mut o = [T::from_i(0); 4];
            for (i, oi) in o.iter_mut().enumerate() {
                *oi = g::<T>(val, inc + i) - g::<T>(val, i) * dot;
            }
            let invmag = T::from_f64(
                1.0 / (o[0] * o[0] + o[1] * o[1] + o[2] * o[2] + o[3] * o[3])
                    .sqrt()
                    .to_f64(),
            );
            for oi in o.iter_mut() {
                *oi = *oi * invmag;
            }
            let (c, sn) = (theta.cos(), theta.sin());
            for (i, oi) in o.iter().enumerate() {
                let x = g::<T>(val, i) * c + *oi * sn;
                s(val, i, x);
            }
        }
        _ => {
            vfn_num::<T>(idx, val, dim, inc, fe);
        }
    }
}

fn qmag<T: Num>(q: &[EVal], o: usize) -> f64 {
    let (a, b, c, d) = (
        g::<T>(q, o),
        g::<T>(q, o + 1),
        g::<T>(q, o + 2),
        g::<T>(q, o + 3),
    );
    m::sqrt((a * a + b * b + c * c + d * d).to_f64())
}

/// Run a vector function on the evaluation stack, as `vfn_tbl[idx].fn_*`:
/// `val` starts at the first argument, arguments are `inc` slots apart and
/// `dim` holds their lengths.
pub fn call_vfn(idx: Vfn, ty: Type, val: &mut [EVal], dim: &mut [u8], inc: usize, fe: &mut Fe) {
    let n = (dim.first().copied().unwrap_or(0) as usize).max(1);
    let before: alloc::vec::Vec<f64> = (0..n.min(val.len())).map(|i| val[i].get(ty)).collect();
    match ty {
        INT32 => {
            vfn_num::<Wrapping<i32>>(idx, val, dim, inc, fe);
        }
        FLT => vfn_float::<f32>(idx, val, dim, inc, fe),
        _ => vfn_float::<f64>(idx, val, dim, inc, fe),
    }
    if ty != INT32
        && !before.iter().any(|x| x.is_nan())
        && val.first().is_some_and(|v| v.get(ty).is_nan())
    {
        fe.invalid();
    }
}

// ---------------------------------------------------------------------------
// Reduce functions

pub type Rfn = i32;
pub const RFN_UNKNOWN: Rfn = -1;
pub const RFN_ALL: Rfn = 0;
pub const RFN_ANY: Rfn = 1;
pub const RFN_CENTER: Rfn = 2;
pub const RFN_MAX: Rfn = 3;
pub const RFN_MEAN: Rfn = 4;
pub const RFN_MIN: Rfn = 5;
pub const RFN_SUM: Rfn = 6;
pub const RFN_PRODUCT: Rfn = 7;
pub const RFN_CONCAT: Rfn = 8;
pub const RFN_COUNT: Rfn = 9;
pub const RFN_SIZE: Rfn = 10;
pub const RFN_NEWEST: Rfn = 11;
pub const RFN_REDUCE: Rfn = 12;
pub const RFN_HISTORY: Rfn = 13;
pub const RFN_INSTANCE: Rfn = 14;
pub const RFN_SIGNAL: Rfn = 15;
pub const RFN_VECTOR: Rfn = 16;
pub const N_RFN: usize = 17;

pub struct RfnInfo {
    pub name: &'static str,
    pub arity: u8,
    pub op: Op,
    pub vfn: Vfn,
}

pub static RFN_TBL: [RfnInfo; N_RFN] = [
    RfnInfo {
        name: "all",
        arity: 2,
        op: OP_LOGICAL_AND,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "any",
        arity: 2,
        op: OP_LOGICAL_OR,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "center",
        arity: 0,
        op: OP_UNKNOWN,
        vfn: VFN_MAXMIN,
    },
    RfnInfo {
        name: "max",
        arity: 2,
        op: OP_UNKNOWN,
        vfn: VFN_MAX,
    },
    RfnInfo {
        name: "mean",
        arity: 3,
        op: OP_UNKNOWN,
        vfn: VFN_SUMNUM,
    },
    RfnInfo {
        name: "min",
        arity: 2,
        op: OP_UNKNOWN,
        vfn: VFN_MIN,
    },
    RfnInfo {
        name: "sum",
        arity: 2,
        op: OP_ADD,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "product",
        arity: 2,
        op: OP_MULTIPLY,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "concat",
        arity: 3,
        op: OP_UNKNOWN,
        vfn: VFN_CONCAT,
    },
    RfnInfo {
        name: "count",
        arity: 0,
        op: OP_ADD,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "size",
        arity: 0,
        op: OP_UNKNOWN,
        vfn: VFN_MAXMIN,
    },
    RfnInfo {
        name: "newest",
        arity: 0,
        op: OP_UNKNOWN,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "reduce",
        arity: 1,
        op: OP_UNKNOWN,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "history",
        arity: 1,
        op: OP_UNKNOWN,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "instance",
        arity: 0,
        op: OP_UNKNOWN,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "signal",
        arity: 0,
        op: OP_UNKNOWN,
        vfn: VFN_UNKNOWN,
    },
    RfnInfo {
        name: "vector",
        arity: 0,
        op: OP_UNKNOWN,
        vfn: VFN_UNKNOWN,
    },
];

pub const RT_UNKNOWN: u8 = 0x00;
pub const RT_HISTORY: u8 = 0x01;
pub const RT_INSTANCE: u8 = 0x02;
pub const RT_SIGNAL: u8 = 0x04;
pub const RT_VECTOR: u8 = 0x08;
pub const REDUCE_TYPE_MASK: u8 = 0x0F;

pub fn reduce_type_from_fn_idx(f: i32) -> u8 {
    match f {
        RFN_HISTORY => RT_HISTORY,
        RFN_INSTANCE => RT_INSTANCE,
        RFN_SIGNAL => RT_SIGNAL,
        RFN_VECTOR => RT_VECTOR,
        _ => RT_UNKNOWN,
    }
}

// ---------------------------------------------------------------------------
// Lookups

fn eq_lc(a: &[u8], b: &str) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.bytes())
            .all(|(x, y)| x.eq_ignore_ascii_case(&y))
}

/// Shared lookup logic (`FN_LOOKUP` in C): the name must match
/// (case-insensitively) and be followed by an open parenthesis, allowing
/// spaces; reduce prefixes after `history` must be followed by a dot.
fn lookup(
    names: impl Iterator<Item = &'static str>,
    s: &[u8],
    start: usize,
    len: usize,
    close: bool,
) -> i32 {
    for (i, name) in names.enumerate() {
        if eq_lc(&s[start..start + len], name) {
            let mut j = start + name.len();
            if close && i as i32 > RFN_HISTORY {
                return if s.get(j) == Some(&b'.') {
                    i as i32
                } else {
                    -1
                };
            }
            while s.get(j) == Some(&b' ') {
                j += 1;
            }
            return if s.get(j) == Some(&b'(') {
                i as i32
            } else {
                -1
            };
        }
    }
    -1
}

pub fn fn_lookup(s: &[u8], start: usize, len: usize) -> Fn {
    lookup(FN_TBL.iter().map(|f| f.name), s, start, len, false)
}

pub fn vfn_lookup(s: &[u8], start: usize, len: usize) -> Vfn {
    lookup(VFN_TBL.iter().map(|f| f.name), s, start, len, false)
}

pub fn rfn_lookup(s: &[u8], start: usize, len: usize) -> Rfn {
    lookup(RFN_TBL.iter().map(|f| f.name), s, start, len, true)
}
