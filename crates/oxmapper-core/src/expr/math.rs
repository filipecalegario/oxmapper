//! Math functions for the expression engine.
//!
//! With the `std` feature they call the platform's C library (through
//! Rust's `std`), which is what libmapper uses, so results match it bit for
//! bit on the same platform. Without it (microcontrollers) they come from the
//! pure Rust `libm` crate, which may differ in the last bit for some
//! transcendental functions.

macro_rules! unary {
    ($($name:ident, $libm:ident, $std:ident, $t:ty;)*) => {$(
        #[inline]
        pub fn $name(x: $t) -> $t {
            #[cfg(feature = "std")]
            { <$t>::$std(x) }
            #[cfg(not(feature = "std"))]
            { libm::$libm(x) }
        }
    )*};
}

macro_rules! binary {
    ($($name:ident, $libm:ident, $std:ident, $t:ty;)*) => {$(
        #[inline]
        pub fn $name(x: $t, y: $t) -> $t {
            #[cfg(feature = "std")]
            { <$t>::$std(x, y) }
            #[cfg(not(feature = "std"))]
            { libm::$libm(x, y) }
        }
    )*};
}

unary! {
    acosf, acosf, acos, f32;      acos, acos, acos, f64;
    acoshf, acoshf, acosh, f32;   acosh, acosh, acosh, f64;
    asinf, asinf, asin, f32;      asin, asin, asin, f64;
    asinhf, asinhf, asinh, f32;   asinh, asinh, asinh, f64;
    atanf, atanf, atan, f32;      atan, atan, atan, f64;
    atanhf, atanhf, atanh, f32;   atanh, atanh, atanh, f64;
    cbrtf, cbrtf, cbrt, f32;      cbrt, cbrt, cbrt, f64;
    ceilf, ceilf, ceil, f32;      ceil, ceil, ceil, f64;
    cosf, cosf, cos, f32;         cos, cos, cos, f64;
    coshf, coshf, cosh, f32;      cosh, cosh, cosh, f64;
    expf, expf, exp, f32;         exp, exp, exp, f64;
    exp2f, exp2f, exp2, f32;      exp2, exp2, exp2, f64;
    floorf, floorf, floor, f32;   floor, floor, floor, f64;
    logf, logf, ln, f32;          log, log, ln, f64;
    log10f, log10f, log10, f32;   log10, log10, log10, f64;
    log2f, log2f, log2, f32;      log2, log2, log2, f64;
    roundf, roundf, round, f32;   round, round, round, f64;
    sinf, sinf, sin, f32;         sin, sin, sin, f64;
    sinhf, sinhf, sinh, f32;      sinh, sinh, sinh, f64;
    sqrtf, sqrtf, sqrt, f32;      sqrt, sqrt, sqrt, f64;
    tanf, tanf, tan, f32;         tan, tan, tan, f64;
    tanh, tanh, tanh, f64;
    truncf, truncf, trunc, f32;   trunc, trunc, trunc, f64;
}

binary! {
    atan2f, atan2f, atan2, f32;   atan2, atan2, atan2, f64;
    hypotf, hypotf, hypot, f32;   hypot, hypot, hypot, f64;
    powf, powf, powf, f32;        pow, pow, powf, f64;
}

#[inline]
pub fn fabsf(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7FFF_FFFF)
}

#[inline]
pub fn fabs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & 0x7FFF_FFFF_FFFF_FFFF)
}

#[inline]
pub fn fmodf(x: f32, y: f32) -> f32 {
    x % y
}

#[inline]
pub fn fmod(x: f64, y: f64) -> f64 {
    x % y
}

/// `modf`: returns (fractional part, integral part).
#[inline]
pub fn modf(x: f64) -> (f64, f64) {
    let int = trunc(x);
    let frac = if x.is_infinite() {
        0.0f64.copysign(x)
    } else {
        (x - int).copysign(x)
    };
    (frac, int)
}

pub fn logbf(x: f32) -> f32 {
    if x == 0.0 {
        f32::NEG_INFINITY
    } else if x.is_infinite() {
        f32::INFINITY
    } else if x.is_nan() {
        x
    } else {
        libm::ilogbf(x) as f32
    }
}

pub fn logb(x: f64) -> f64 {
    if x == 0.0 {
        f64::NEG_INFINITY
    } else if x.is_infinite() {
        f64::INFINITY
    } else if x.is_nan() {
        x
    } else {
        libm::ilogb(x) as f64
    }
}
