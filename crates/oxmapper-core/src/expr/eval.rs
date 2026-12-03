//! The stack evaluator, ported from `expr_evaluator.h` (`mpr_expr_eval`).
//!
//! It deliberately keeps the C behaviour, including a few quirks that change
//! results (they are marked "as in C" below), so that maps evaluate the same
//! on oxmapper and libmapper devices.

use alloc::vec;
use alloc::vec::Vec;

use super::func::*;
use super::stack::EStack;
use super::token::*;
use super::value::{DBL, EVal, FLT, INT32, Time, Type, Value};

pub const EXPR_RELEASE_BEFORE_UPDATE: i32 = 0x02;
pub const EXPR_RELEASE_AFTER_UPDATE: i32 = 0x04;
pub const EXPR_MUTED_UPDATE: i32 = 0x08;
pub const EXPR_UPDATE: i32 = 0x10;
pub const EXPR_EVAL_DONE: i32 = 0x20;

pub const OWN_STACK: u8 = 0x01;
pub const MANAGES_INST: u8 = 0x02;
pub const REDUCES_INST: u8 = 0x04;

/// xorshift64* generator for `uniform()` and `normal()`.
#[derive(Clone, Debug)]
pub struct XorShift(pub u64);

impl Random for XorShift {
    fn next_unit(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The evaluation buffer (`struct _ebuffer`): one slot of `vlen` values per
/// stack position, plus its type, length and time.
#[derive(Clone, Debug, Default)]
struct Buffer {
    vals: Vec<EVal>,
    times: Vec<Time>,
    types: Vec<Type>,
    lens: Vec<u8>,
}

impl Buffer {
    fn ensure(&mut self, slots: usize, vlen: usize) {
        // generous slack: the C code can write past a slot when vectors are
        // longer than the stack's vector length
        let slots = slots + 4;
        if self.types.len() < slots {
            self.types.resize(slots, 0);
            self.lens.resize(slots, 0);
            self.times.resize(slots, Time::ZERO);
        }
        let n = slots * vlen.max(1) + 4 * 128;
        if self.vals.len() < n {
            self.vals.resize(n, EVal::default());
        }
    }
    #[inline]
    fn v(&self, i: i32) -> EVal {
        if i >= 0 {
            self.vals.get(i as usize).copied().unwrap_or_default()
        } else {
            EVal::default()
        }
    }
    #[inline]
    fn vm(&mut self, i: i32) -> Option<&mut EVal> {
        if i >= 0 {
            self.vals.get_mut(i as usize)
        } else {
            None
        }
    }
    #[inline]
    fn set(&mut self, i: i32, v: EVal) {
        if let Some(s) = self.vm(i) {
            *s = v;
        }
    }
    #[inline]
    fn ty(&self, dp: i32) -> Type {
        if dp >= 0 {
            self.types.get(dp as usize).copied().unwrap_or(0)
        } else {
            0
        }
    }
    #[inline]
    fn set_ty(&mut self, dp: i32, t: Type) {
        if dp >= 0 && (dp as usize) < self.types.len() {
            self.types[dp as usize] = t;
        }
    }
    #[inline]
    fn len(&self, dp: i32) -> u8 {
        if dp >= 0 {
            self.lens.get(dp as usize).copied().unwrap_or(0)
        } else {
            0
        }
    }
    #[inline]
    fn set_len(&mut self, dp: i32, l: u8) {
        if dp >= 0 && (dp as usize) < self.lens.len() {
            self.lens[dp as usize] = l;
        }
    }
    #[inline]
    fn time(&self, dp: i32) -> Time {
        if dp >= 0 {
            self.times.get(dp as usize).copied().unwrap_or_default()
        } else {
            Time::ZERO
        }
    }
    #[inline]
    fn set_time(&mut self, dp: i32, t: Time) {
        if dp >= 0 && (dp as usize) < self.times.len() {
            self.times[dp as usize] = t;
        }
    }
    /// Store a value of type `ty`, writing only the bytes that type occupies.
    #[inline]
    fn put(&mut self, i: i32, ty: Type, v: EVal) {
        if let Some(s) = self.vm(i) {
            match ty {
                INT32 => s.set_i(v.i()),
                FLT => s.set_f(v.f()),
                _ => s.set_d(v.d()),
            }
        }
    }
    fn copy(&mut self, dst: i32, src: i32, n: i32) {
        for k in 0..n.max(0) {
            let v = self.v(src + k);
            self.set(dst + k, v);
        }
    }
}

/// A compiled expression (`struct _mpr_expr`).
#[derive(Clone, Debug)]
pub struct ExprCore {
    pub stack: EStack,
    pub vars: Vec<Var>,
    pub src_mlen: Vec<u16>,
    pub max_src_mlen: u16,
    pub dst_mlen: u16,
    pub inst_ctl: i32,
    pub mute_ctl: i32,
    pub num_src: usize,
    pub flags: u8,
    pub src_req: u8,
    buf: Buffer,
    pub rng: XorShift,
}

impl ExprCore {
    pub fn new(num_src: usize, stack: EStack) -> Self {
        ExprCore {
            stack,
            vars: Vec::new(),
            src_mlen: vec![1; num_src],
            max_src_mlen: 1,
            dst_mlen: 1,
            inst_ctl: -1,
            mute_ctl: -1,
            num_src,
            flags: 0,
            src_req: 0,
            buf: Buffer::default(),
            rng: XorShift(0x9E37_79B9_7F4A_7C15),
        }
    }

    /// `mpr_expr_update_mlen`: make sure enough history is kept.
    /// The C code passes negative sizes through an unsigned parameter and
    /// stores the result in 16 bits; the same wrapping is kept here.
    pub fn update_mlen(&mut self, idx: i32, mlen: u32) {
        let mlen = mlen.wrapping_add(1);
        let bigger = |m: u16| mlen > m as u32;
        if idx == VAR_Y {
            if bigger(self.dst_mlen) {
                self.dst_mlen = mlen as u16;
            }
        } else if idx >= VAR_X {
            let i = (idx - VAR_X) as usize;
            if i < self.src_mlen.len() && bigger(self.src_mlen[i]) {
                self.src_mlen[i] = mlen as u16;
            }
            if bigger(self.max_src_mlen) {
                self.max_src_mlen = mlen as u16;
            }
        } else if idx == VAR_X_NEWEST {
            for m in self.src_mlen.iter_mut() {
                if bigger(*m) {
                    *m = mlen as u16;
                }
            }
            if bigger(self.max_src_mlen) {
                self.max_src_mlen = mlen as u16;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Src {
    In(usize),
    Var(usize),
    Out,
    Next,
}

struct Io<'a> {
    v_in: Option<&'a [Value]>,
    v_vars: Option<&'a mut [Value]>,
    v_out: Option<&'a mut Value>,
    v_next: Option<&'a mut Value>,
}

impl Io<'_> {
    fn get(&self, s: Src) -> Option<&Value> {
        match s {
            Src::In(i) => self.v_in.and_then(|v| v.get(i)),
            Src::Var(i) => self.v_vars.as_deref().and_then(|v| v.get(i)),
            Src::Out => self.v_out.as_deref(),
            Src::Next => self.v_next.as_deref(),
        }
    }
    fn get_mut(&mut self, s: Src) -> Option<&mut Value> {
        match s {
            Src::In(_) => None,
            Src::Var(i) => self.v_vars.as_deref_mut().and_then(|v| v.get_mut(i)),
            Src::Out => self.v_out.as_deref_mut(),
            Src::Next => self.v_next.as_deref_mut(),
        }
    }
}

fn newest_val_idx(v_in: &[Value], num: usize, inst: usize) -> usize {
    let mut newest_idx = 0;
    let mut newest = v_in[0].time(inst, 0);
    for (i, v) in v_in.iter().enumerate().take(num).skip(1) {
        let t = v.time(inst, 0);
        if newest.compare(t) < 0 {
            newest_idx = i;
            newest = t;
        }
    }
    newest_idx
}

/// Interpolate between two vector elements as the C `COPY_TYPED` macro does,
/// with the arithmetic done in the element's type.
#[inline]
fn lerp(ty: Type, a: EVal, b: EVal, w: f32, iw: f32) -> EVal {
    match ty {
        INT32 => {
            let t = (a.i() as f32 * w) as i32;
            EVal::from_i((t as f32 + b.i() as f32 * iw) as i32)
        }
        FLT => EVal::from_f(a.f() * w + b.f() * iw),
        _ => EVal::from_d(a.d() * w as f64 + b.d() * iw as f64),
    }
}

/// `x * hwt + y * ihwt` in the element's type.
#[inline]
fn mix(ty: Type, x: EVal, y: EVal, hwt: f32, ihwt: f32) -> EVal {
    match ty {
        INT32 => EVal::from_i((x.i() as f32 * hwt + y.i() as f32 * ihwt) as i32),
        FLT => EVal::from_f(x.f() * hwt + y.f() * ihwt),
        _ => EVal::from_d(x.d() * hwt as f64 + y.d() * ihwt as f64),
    }
}

/// Binary or unary operator on one element pair, in type `ty`.
fn op_elem(op: Op, ty: Type, a: EVal, b: EVal, fe: &mut Fe) -> Option<EVal> {
    Some(match ty {
        INT32 => {
            let (x, y) = (a.i(), b.i());
            EVal::from_i(match op {
                OP_ADD => x.wrapping_add(y),
                OP_SUBTRACT => x.wrapping_sub(y),
                OP_MULTIPLY => x.wrapping_mul(y),
                OP_IS_EQUAL => (x == y) as i32,
                OP_IS_NOT_EQUAL => (x != y) as i32,
                OP_IS_LESS_THAN => (x < y) as i32,
                OP_IS_LESS_THAN_OR_EQUAL => (x <= y) as i32,
                OP_IS_GREATER_THAN => (x > y) as i32,
                OP_IS_GREATER_THAN_OR_EQUAL => (x >= y) as i32,
                OP_LOGICAL_AND => (x != 0 && y != 0) as i32,
                OP_LOGICAL_OR => (x != 0 || y != 0) as i32,
                OP_LOGICAL_NOT => (x == 0) as i32,
                // integer modulo by zero leaves the dividend (arm64 behaviour)
                OP_MODULO => {
                    if y == 0 {
                        x
                    } else {
                        x.wrapping_rem(y)
                    }
                }
                OP_LEFT_BIT_SHIFT => x.wrapping_shl(y as u32),
                OP_RIGHT_BIT_SHIFT => x.wrapping_shr(y as u32),
                OP_BITWISE_AND => x & y,
                OP_BITWISE_OR => x | y,
                OP_BITWISE_XOR => x ^ y,
                _ => return None,
            })
        }
        FLT => {
            let (x, y) = (a.f(), b.f());
            let r = match op {
                OP_ADD => x + y,
                OP_SUBTRACT => x - y,
                OP_MULTIPLY => x * y,
                OP_DIVIDE => {
                    if y == 0.0 && x != 0.0 && !x.is_nan() && x.is_finite() {
                        fe.divbyzero();
                    }
                    x / y
                }
                OP_MODULO => super::math::fmodf(x, y),
                OP_IS_EQUAL => (x == y) as i32 as f32,
                OP_IS_NOT_EQUAL => (x != y) as i32 as f32,
                OP_IS_LESS_THAN
                | OP_IS_LESS_THAN_OR_EQUAL
                | OP_IS_GREATER_THAN
                | OP_IS_GREATER_THAN_OR_EQUAL => {
                    fe.ordered(x as f64, y as f64);
                    (match op {
                        OP_IS_LESS_THAN => x < y,
                        OP_IS_LESS_THAN_OR_EQUAL => x <= y,
                        OP_IS_GREATER_THAN => x > y,
                        _ => x >= y,
                    }) as i32 as f32
                }
                OP_LOGICAL_AND => (x != 0.0 && y != 0.0) as i32 as f32,
                OP_LOGICAL_OR => (x != 0.0 || y != 0.0) as i32 as f32,
                OP_LOGICAL_NOT => (x == 0.0) as i32 as f32,
                _ => return None,
            };
            fe.check_nan(r as f64, &[x as f64, y as f64]);
            EVal::from_f(r)
        }
        _ => {
            let (x, y) = (a.d(), b.d());
            let r = match op {
                OP_ADD => x + y,
                OP_SUBTRACT => x - y,
                OP_MULTIPLY => x * y,
                OP_DIVIDE => {
                    if y == 0.0 && x != 0.0 && x.is_finite() {
                        fe.divbyzero();
                    }
                    x / y
                }
                OP_MODULO => super::math::fmod(x, y),
                OP_IS_EQUAL => (x == y) as i32 as f64,
                OP_IS_NOT_EQUAL => (x != y) as i32 as f64,
                OP_IS_LESS_THAN
                | OP_IS_LESS_THAN_OR_EQUAL
                | OP_IS_GREATER_THAN
                | OP_IS_GREATER_THAN_OR_EQUAL => {
                    fe.ordered(x, y);
                    (match op {
                        OP_IS_LESS_THAN => x < y,
                        OP_IS_LESS_THAN_OR_EQUAL => x <= y,
                        OP_IS_GREATER_THAN => x > y,
                        _ => x >= y,
                    }) as i32 as f64
                }
                OP_LOGICAL_AND => (x != 0.0 && y != 0.0) as i32 as f64,
                OP_LOGICAL_OR => (x != 0.0 || y != 0.0) as i32 as f64,
                OP_LOGICAL_NOT => (x == 0.0) as i32 as f64,
                _ => return None,
            };
            fe.check_nan(r, &[x, y]);
            EVal::from_d(r)
        }
    })
}

fn truthy(ty: Type, v: EVal) -> bool {
    match ty {
        INT32 => v.i() != 0,
        FLT => v.f() != 0.0,
        _ => v.d() != 0.0,
    }
}

enum Flow {
    Next,
    Repeat,
    SkipWithError,
    Skip,
    Bail,
    Error,
}

/// Evaluate an expression (`mpr_expr_eval`). Returns 0 on error, otherwise a
/// bit set of `EXPR_*` flags, with bit 0 always set.
pub fn eval(
    expr: &mut ExprCore,
    v_in: Option<&[Value]>,
    v_vars: Option<&mut [Value]>,
    v_out: Option<&mut Value>,
    time: Option<Time>,
    v_next: Option<&mut Value>,
    inst_idx: usize,
) -> i32 {
    let mut io = Io {
        v_in,
        v_vars,
        v_out,
        v_next,
    };
    let mut inst_idx = inst_idx;
    let end = expr.stack.n() as usize;
    let init = expr.stack.init_offset as usize;
    let vlen = expr.stack.vec_len as i32;
    let mut dp: i32 = -1;
    let mut sp: i32 = -vlen;
    let mut status = 1 | EXPR_EVAL_DONE;
    let mut alive = true;
    let mut muted = false;
    let mut found_null = false;
    let mut reducing_inst: u8 = 0;
    let (mut hist_offset, mut sig_offset, mut vec_offset): (u8, u8, u8) = (0, 0, 0);
    let mut x: Option<usize> = None;
    let mut then = Time::ZERO;
    let mut src_updated: u8 = 0;
    let num_src = expr.num_src;

    let slots = expr.stack.eval_buffer_size().max(0) as usize + expr.stack.n() as usize;
    expr.buf.ensure(slots, vlen as usize);

    let mut tok = 0usize;
    if io.v_out.is_some() {
        if expr.stack.initialized {
            tok = init;
        } else {
            expr.stack.initialized = true;
        }
    }

    if let Some(vars) = io.v_vars.as_deref() {
        if expr.inst_ctl >= 0
            && (expr.inst_ctl as usize) < expr.vars.len()
            && let Some(v) = vars
                .get(expr.inst_ctl as usize)
                .and_then(|v| v.get(inst_idx, 0))
        {
            alive = v[0].i() != 0;
        }
        if expr.mute_ctl >= 0
            && (expr.mute_ctl as usize) < expr.vars.len()
            && let Some(v) = vars
                .get(expr.mute_ctl as usize)
                .and_then(|v| v.get(inst_idx, 0))
        {
            muted = v[0].i() != 0;
        }
    }

    if let Some(out) = io.v_out.as_deref_mut() {
        then = out.time(inst_idx, 0);
        out.cpy_next(inst_idx, time.unwrap_or(Time::NOW));
    }

    if let Some(v_in) = io.v_in {
        let mut xi = 0;
        for i in 1..num_src.min(v_in.len()) {
            if v_in[i].num_inst() > v_in[xi].num_inst() {
                xi = i;
            }
        }
        if !v_in.is_empty() {
            x = Some(xi);
        }
    }

    let tokens: Vec<Tok> = expr.stack.live().to_vec();
    let b = &mut expr.buf;
    let rng = &mut expr.rng;

    macro_rules! set_sp {
        ($v:expr) => {{
            dp = $v;
            sp = dp * vlen;
        }};
    }

    // a bound on work per evaluation, against pathological loops
    let mut budget: u32 = 1 << 20;
    'outer: while tok < end {
        budget = budget.saturating_sub(1);
        if budget == 0 {
            return 0;
        }
        let t = &tokens[tok];
        let mut fe = Fe::default();

        let flow: Flow = 'tok: {
            match t.toktype & TOKEN_MASK {
                TOK_COND_EVAL => {
                    if let (Some(v_in), Some(_)) = (io.v_in, io.v_out.as_deref()) {
                        for (i, v) in v_in.iter().enumerate().take(num_src) {
                            if v.updated_since(inst_idx, then) {
                                src_updated |= 1 << i;
                            }
                        }
                    }
                    let next_t = io.v_next.as_deref().map(|v| v.time(inst_idx, 0));
                    if let (Some(nt), Some(now)) = (next_t, time)
                        && (t.eval_flags() as u8 & src_updated) == 0
                        && nt.diff(now) > 0.001
                    {
                        tok = (tok as i64 + t.jump_offset() as i64).max(0) as usize;
                    }
                    Flow::Next
                }
                TOK_LITERAL | TOK_VLITERAL => {
                    set_sp!(dp + 1);
                    b.set_ty(dp, t.datatype);
                    b.set_len(dp, t.vec_len);
                    match t.datatype {
                        INT32 | FLT | DBL => {
                            for k in 0..t.vec_len as i32 {
                                let v = if t.toktype == TOK_LITERAL {
                                    t.lit()
                                } else if t.vlit.is_empty() {
                                    EVal::default()
                                } else {
                                    t.vlit[k as usize % t.vlit.len()]
                                };
                                b.put(sp + k, t.datatype, v);
                            }
                        }
                        _ => break 'tok Flow::Error,
                    }
                    b.set_time(dp, Time::ZERO);
                    Flow::Next
                }
                TOK_VAR | TOK_TT => {
                    let mut hidx: i32 = -(hist_offset as i32);
                    let mut vidx: i32;
                    let mut idxp = dp;
                    let mut hwt: f32 = 0.0;
                    let mut vwt: f32 = 0.0;
                    let vi = t.var_idx();
                    let src: Src;

                    if vi == VAR_Y {
                        if io.v_out.is_none() {
                            break 'tok Flow::Bail;
                        }
                        src = Src::Out;
                    } else if vi == VAR_NOW {
                        let Some(now) = time else {
                            break 'tok Flow::Bail;
                        };
                        set_sp!(idxp + 1);
                        let t_d = now.as_dbl();
                        for k in 0..t.vec_len as i32 {
                            b.set(sp + k, EVal::from_d(t_d));
                        }
                        b.set_ty(dp, DBL);
                        b.set_len(dp, t.vec_len);
                        b.set_time(dp, now);
                        break 'tok Flow::Next;
                    } else if vi == VAR_NEXT {
                        if io.v_next.is_none() {
                            break 'tok Flow::Bail;
                        }
                        src = Src::Next;
                    } else if vi >= VAR_X_NEWEST {
                        let Some(v_in) = io.v_in else {
                            break 'tok Flow::Bail;
                        };
                        if vi == VAR_X_NEWEST {
                            src = Src::In(newest_val_idx(v_in, num_src, inst_idx));
                        } else if t.flags & VAR_SIG_IDX == 0 {
                            src = Src::In((vi - VAR_X + sig_offset as i32) as usize);
                        } else if b.ty(idxp) == INT32 {
                            let n = num_src as i32;
                            let mut sidx = if n != 0 {
                                b.v(sp).i().wrapping_rem(n)
                            } else {
                                0
                            };
                            if sidx < 0 {
                                sidx += n;
                            }
                            src = Src::In(sidx as usize);
                            idxp -= 1;
                        } else {
                            break 'tok Flow::Error;
                        }
                        if reducing_inst == 0 {
                            status &= !EXPR_EVAL_DONE;
                        }
                    } else if vi >= 0 && (vi as usize) < expr.vars.len() {
                        if io.v_vars.is_none() {
                            break 'tok Flow::Bail;
                        }
                        src = Src::Var(vi as usize);
                    } else {
                        break 'tok Flow::Error;
                    }
                    let Some(v) = io.get(src) else {
                        break 'tok Flow::Error;
                    };

                    if v.num_samps(inst_idx) == 0 {
                        if vi >= VAR_X_NEWEST
                            && (expr.src_req as u32 & (1u32 << (vi - VAR_X_NEWEST).min(31))) == 0
                        {
                            found_null = true;
                        } else {
                            return 0;
                        }
                    }

                    if t.flags & VAR_HIST_IDX != 0 {
                        let i = idxp * vlen;
                        match b.ty(idxp) {
                            INT32 => hidx = b.v(i).i(),
                            FLT => {
                                let (fr, int) = super::math::modf(b.v(i).f() as f64);
                                hwt = (-fr) as f32;
                                hidx = int as i32;
                            }
                            DBL => {
                                let (fr, int) = super::math::modf(b.v(i).d());
                                hwt = (-fr) as f32;
                                hidx = int as i32;
                            }
                            _ => break 'tok Flow::Error,
                        }
                        idxp -= 1;
                    }
                    if t.flags & VAR_VEC_IDX != 0 {
                        let i = idxp * vlen;
                        match b.ty(idxp) {
                            INT32 => vidx = b.v(i).i(),
                            FLT => {
                                let (fr, int) = super::math::modf(b.v(i).f() as f64);
                                vwt = fr as f32;
                                vidx = int as i32;
                            }
                            DBL => {
                                let (fr, int) = super::math::modf(b.v(i).d());
                                vwt = fr as f32;
                                vidx = int as i32;
                            }
                            _ => break 'tok Flow::Error,
                        }
                        if vwt < 0.0 {
                            vidx -= 1;
                            vwt *= -1.0;
                        } else if vwt != 0.0 {
                            vwt = 1.0 - vwt;
                        }
                        idxp -= 1;
                    } else {
                        vidx = t.var_vec_idx() + vec_offset as i32;
                    }

                    set_sp!(idxp + 1);
                    let mut tm = v.time(inst_idx, hidx);
                    if tm == Time::ZERO {
                        tm = v.start(inst_idx);
                    }
                    if hwt != 0.0 {
                        let mut then2 = v.time(inst_idx, hidx.wrapping_sub(1));
                        if then2 == Time::ZERO {
                            then2 = v.start(inst_idx);
                        }
                        tm.add_dbl(tm.diff(then2) * -(hwt as f64));
                    }
                    b.set_time(dp, tm);

                    if t.toktype == TOK_VAR {
                        let vty = v.ty();
                        let vl = v.vlen() as i32;
                        let len = if t.vec_len != 0 {
                            t.vec_len
                        } else {
                            v.vlen() as u8
                        };
                        b.set_ty(dp, vty);
                        b.set_len(dp, len);
                        let wrap = |i: i32| {
                            let mut k = i.wrapping_add(vidx) % vl;
                            if k < 0 {
                                k += vl;
                            }
                            k as usize
                        };
                        if let Some(a) = v.get(inst_idx, hidx) {
                            if vwt != 0.0 {
                                let ivwt = 1.0 - vwt;
                                for i in 0..len as i32 {
                                    let k = wrap(i);
                                    let r = lerp(vty, a[k], a[(k + 1) % vl as usize], vwt, ivwt);
                                    b.put(sp + i, vty, r);
                                }
                            } else {
                                for i in 0..len as i32 {
                                    b.put(sp + i, vty, a[wrap(i)]);
                                }
                            }
                            if hwt != 0.0 {
                                let ihwt = 1.0 - hwt;
                                if let Some(a) = v.get(inst_idx, hidx.wrapping_sub(1)) {
                                    if vwt != 0.0 {
                                        let ivwt = 1.0 - vwt;
                                        for i in 0..len as i32 {
                                            let k = wrap(i);
                                            let tmp = lerp(
                                                vty,
                                                a[k],
                                                a[(k + 1) % vl as usize],
                                                vwt,
                                                ivwt,
                                            );
                                            let r = mix(vty, b.v(sp + i), tmp, hwt, ihwt);
                                            b.put(sp + i, vty, r);
                                        }
                                    } else {
                                        // as in C: this branch indexes the stack from 0, not sp
                                        for i in 0..len as i32 {
                                            let r = mix(vty, b.v(i), a[wrap(i)], hwt, 1.0 - hwt);
                                            b.put(i, vty, r);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let t_d = b.time(dp).as_dbl();
                        for k in 0..t.vec_len as i32 {
                            b.set(sp + k, EVal::from_d(t_d));
                        }
                        b.set_ty(dp, DBL);
                        b.set_len(dp, t.vec_len);
                    }
                    Flow::Next
                }
                TOK_VAR_NUM_INST => {
                    set_sp!(dp + 1);
                    b.set_ty(dp, INT32);
                    b.set_len(dp, t.vec_len);
                    let vi = t.var_idx();
                    let n = if vi == VAR_Y {
                        let Some(o) = io.v_out.as_deref() else {
                            break 'tok Flow::Bail;
                        };
                        o.num_active_inst()
                    } else if vi >= VAR_X_NEWEST {
                        let Some(v_in) = io.v_in else {
                            break 'tok Flow::Bail;
                        };
                        if vi == VAR_X_NEWEST {
                            v_in[newest_val_idx(v_in, num_src, inst_idx)].num_active_inst()
                        } else {
                            v_in.get((vi - VAR_X) as usize)
                                .map(|v| v.num_active_inst())
                                .unwrap_or(0)
                        }
                    } else if vi >= 0 && (vi as usize) < expr.vars.len() {
                        let Some(vars) = io.v_vars.as_deref() else {
                            break 'tok Flow::Bail;
                        };
                        vars[vi as usize].num_active_inst()
                    } else {
                        break 'tok Flow::Error;
                    };
                    for k in 0..(t.vec_len as i32).max(1) {
                        b.put(sp + k, INT32, EVal::from_i(n as i32));
                    }
                    b.set_time(dp, time.unwrap_or(Time::ZERO));
                    Flow::Next
                }
                TOK_VAR_INST_IDX => {
                    set_sp!(dp + 1);
                    b.set_ty(dp, INT32);
                    b.set_len(dp, t.vec_len);
                    for k in 0..t.vec_len as i32 {
                        b.put(sp + k, INT32, EVal::from_i(inst_idx as i32));
                    }
                    b.set_time(dp, Time::ZERO);
                    Flow::Next
                }
                TOK_OP => {
                    let arity = t.op_arity();
                    set_sp!(dp + 1 - arity);
                    let mut max_len = b.len(dp);
                    for i in 1..arity {
                        max_len = max_len.max(b.len(dp + i));
                        if b.time(dp).compare(b.time(dp + i)) < 0 {
                            let tt = b.time(dp + i);
                            b.set_time(dp, tt);
                        }
                    }
                    // as in C: only the first operand is extended
                    let mut diff = max_len as i32 - b.len(dp) as i32;
                    while diff > 0 {
                        let l = b.len(dp) as i32;
                        if l == 0 {
                            break;
                        }
                        let min_diff = l.min(diff);
                        b.copy(sp + l, sp, min_diff);
                        b.set_len(dp, (l + min_diff) as u8);
                        diff -= min_diff;
                    }
                    let rlen = (b.len(dp + arity - 1) as i32).max(1);
                    let ty = b.ty(dp);
                    let op = t.op_idx();
                    let n = b.len(dp) as i32;
                    match op {
                        OP_IF_ELSE => {
                            for i in 0..n {
                                if !truthy(ty, b.v(sp + i)) {
                                    let v = b.v(sp + vlen + i % rlen);
                                    b.put(sp + i, ty, v);
                                }
                            }
                        }
                        OP_IF_THEN_ELSE => {
                            // as in C: both branches use the else-branch length
                            let l2 = (b.len(dp + 2) as i32).max(1);
                            for i in 0..n {
                                let v = if truthy(ty, b.v(sp + i)) {
                                    b.v(sp + vlen + i % rlen)
                                } else {
                                    b.v(sp + 2 * vlen + i % l2)
                                };
                                b.put(sp + i, ty, v);
                            }
                        }
                        OP_NULL_COALESCE => {
                            if found_null {
                                for i in 0..n {
                                    let v = b.v(sp + vlen + i % rlen);
                                    b.put(sp + i, ty, v);
                                }
                                found_null = false;
                            }
                        }
                        OP_DIVIDE if ty == INT32 => {
                            let mut j = 0;
                            for i in 0..max_len as i32 {
                                let d = b.v(sp + vlen + j).i();
                                if d == 0 {
                                    break 'tok Flow::SkipWithError;
                                }
                                let r = b.v(sp + i).i().wrapping_div(d);
                                b.put(sp + i, INT32, EVal::from_i(r));
                                j = (j + 1) % rlen;
                            }
                        }
                        OP_LOGICAL_NOT => {
                            for i in 0..n {
                                let Some(r) =
                                    op_elem(op, ty, b.v(sp + i), EVal::default(), &mut fe)
                                else {
                                    break 'tok Flow::Error;
                                };
                                b.put(sp + i, ty, r);
                            }
                        }
                        _ => {
                            if ty != INT32 && ty != FLT && ty != DBL {
                                break 'tok Flow::Error;
                            }
                            let cnt = if op == OP_MODULO && ty != INT32 {
                                max_len as i32
                            } else {
                                n
                            };
                            for i in 0..cnt {
                                let Some(r) = op_elem(
                                    op,
                                    ty,
                                    b.v(sp + i),
                                    b.v(sp + vlen + i % rlen),
                                    &mut fe,
                                ) else {
                                    break 'tok Flow::Error;
                                };
                                b.put(sp + i, ty, r);
                            }
                        }
                    }
                    b.set_ty(dp, t.datatype);
                    if fe.any() {
                        break 'tok Flow::SkipWithError;
                    }
                    Flow::Next
                }
                TOK_FN => {
                    let arity = t.fn_arity();
                    set_sp!(dp + 1 - arity);
                    let mut max_len = b.len(dp);
                    for i in 1..arity {
                        max_len = max_len.max(b.len(dp + i));
                        if b.time(dp).compare(b.time(dp + i)) < 0 {
                            let tt = b.time(dp + i);
                            b.set_time(dp, tt);
                        }
                    }
                    let mut diff = max_len as i32 - b.len(dp) as i32;
                    while diff > 0 {
                        let l = b.len(dp) as i32;
                        if l == 0 {
                            break;
                        }
                        let min_diff = l.min(diff);
                        b.copy(sp + l, sp, min_diff);
                        b.set_len(dp, (l + min_diff) as u8);
                        diff -= min_diff;
                    }
                    let llen = b.len(dp) as i32;
                    b.set_ty(dp, t.datatype);
                    let ty = t.datatype;
                    let f = &FN_TBL[t.fn_idx() as usize];
                    let has = match ty {
                        INT32 => f.int,
                        FLT => f.flt,
                        DBL => f.dbl,
                        _ => false,
                    };
                    if !has || arity > 4 {
                        break 'tok Flow::Error;
                    }
                    let lens: Vec<i32> =
                        (0..arity).map(|k| (b.len(dp + k) as i32).max(1)).collect();
                    for i in 0..llen {
                        let mut args = [EVal::default(); 4];
                        args[0] = b.v(sp + i);
                        for k in 1..arity {
                            args[k as usize] = b.v(sp + k * vlen + i % lens[k as usize]);
                        }
                        let r =
                            call_fn(t.fn_idx(), ty, &args[..arity.max(1) as usize], rng, &mut fe);
                        b.put(sp + i, ty, r);
                    }
                    if fe.any() {
                        break 'tok Flow::SkipWithError;
                    }
                    Flow::Next
                }
                TOK_VFN => {
                    let arity = t.fn_arity();
                    set_sp!(dp + 1 - arity);
                    for i in 1..arity {
                        if b.time(dp).compare(b.time(dp + i)) < 0 {
                            let tt = b.time(dp + i);
                            b.set_time(dp, tt);
                        }
                    }
                    let idx = t.fn_idx();
                    if idx != VFN_CONCAT && (arity > 1 || idx == VFN_DOT) {
                        let mut max_len = t.vec_len;
                        for i in 0..arity {
                            max_len = max_len.max(b.len(dp + i));
                        }
                        for i in 0..arity {
                            loop {
                                let l = b.len(dp + i);
                                if l >= max_len || l == 0 {
                                    break;
                                }
                                let d = (max_len - l).min(l);
                                b.copy(sp + l as i32, sp, d as i32);
                                b.set_len(dp + i, l + d);
                            }
                            sp += vlen;
                        }
                        sp = dp * vlen;
                    }
                    b.set_ty(dp, t.datatype);
                    let ty = t.datatype;
                    if (ty == INT32 && !VFN_TBL[idx as usize].int)
                        || !(ty == INT32 || ty == FLT || ty == DBL)
                    {
                        // the C code calls a null function pointer here
                        break 'tok Flow::Error;
                    }
                    if sp < 0
                        || dp < 0
                        || sp as usize >= b.vals.len()
                        || dp as usize >= b.lens.len()
                    {
                        break 'tok Flow::Error;
                    }
                    {
                        let (spu, dpu) = (sp as usize, dp as usize);
                        let (vals, lens) = (&mut b.vals[spu..], &mut b.lens[dpu..]);
                        call_vfn(idx, ty, vals, lens, vlen as usize, &mut fe);
                    }
                    if VFN_TBL[idx as usize].reduce {
                        let v0 = b.v(sp);
                        for k in 1..t.vec_len as i32 {
                            if let Some(s) = b.vm(sp + k) {
                                s.set_d(v0.d());
                            }
                        }
                        b.set_len(dp, t.vec_len);
                    }
                    if fe.any() {
                        break 'tok Flow::SkipWithError;
                    }
                    Flow::Next
                }
                TOK_LOOP_START => {
                    match t.flags & REDUCE_TYPE_MASK {
                        RT_HISTORY => hist_offset = t.reduce_start() as u8,
                        RT_INSTANCE => {
                            set_sp!(dp + 1);
                            b.put(sp, INT32, EVal::from_i(inst_idx as i32));
                            reducing_inst = reducing_inst.wrapping_add(1);
                            if let (Some(xi), Some(v_in)) = (x, io.v_in) {
                                let xv = &v_in[xi];
                                let first = (0..xv.num_inst())
                                    .find(|&i| xv.num_samps(i) >= expr.max_src_mlen as usize);
                                match first {
                                    Some(i) => inst_idx = i,
                                    None => {
                                        if alive {
                                            status |= if status & EXPR_UPDATE != 0 {
                                                EXPR_RELEASE_AFTER_UPDATE
                                            } else {
                                                EXPR_RELEASE_BEFORE_UPDATE
                                            };
                                        }
                                        break 'tok Flow::Skip;
                                    }
                                }
                            }
                        }
                        RT_SIGNAL => {}
                        RT_VECTOR => vec_offset = t.reduce_start() as u8,
                        _ => break 'tok Flow::Error,
                    }
                    Flow::Next
                }
                TOK_SP_ADD => {
                    set_sp!(dp + t.lit_i());
                    Flow::Next
                }
                TOK_LOOP_END => {
                    match t.flags & REDUCE_TYPE_MASK {
                        RT_HISTORY => {
                            if hist_offset as i32 > t.reduce_stop() {
                                hist_offset -= 1;
                                let Some(to) = tok.checked_sub(t.branch_offset() as usize) else {
                                    break 'tok Flow::Error;
                                };
                                tok = to;
                                break 'tok Flow::Repeat;
                            }
                            hist_offset = 0;
                        }
                        RT_INSTANCE => {
                            let mut next = None;
                            if let (Some(xi), Some(v_in)) = (x, io.v_in) {
                                let xv = &v_in[xi];
                                next = (inst_idx + 1..xv.num_inst())
                                    .find(|&i| xv.num_samps(i) >= expr.max_src_mlen as usize);
                            }
                            if let Some(i) = next {
                                inst_idx = i;
                                let Some(to) = tok.checked_sub(t.branch_offset() as usize) else {
                                    break 'tok Flow::Error;
                                };
                                tok = to;
                                break 'tok Flow::Repeat;
                            }
                            let co = t.cache_offset();
                            let cached = b.v(sp - co * vlen).i();
                            if let (Some(xi), Some(v_in)) = (x, io.v_in)
                                && (cached < 0 || cached as usize >= v_in[xi].num_inst())
                            {
                                break 'tok Flow::Error;
                            }
                            inst_idx = cached.max(0) as usize;
                            if co > 0 {
                                for dpt in (dp - co)..dp {
                                    let spt = dpt * vlen;
                                    b.copy(spt, spt + vlen, vlen);
                                    let (l, ty) = (b.len(dpt + 1), b.ty(dpt + 1));
                                    b.set_len(dpt, l);
                                    b.set_ty(dpt, ty);
                                }
                                set_sp!(dp - 1);
                            }
                            reducing_inst = reducing_inst.wrapping_sub(1);
                        }
                        RT_SIGNAL => {
                            sig_offset += 1;
                            if (sig_offset as usize) < num_src {
                                let Some(to) = tok.checked_sub(t.branch_offset() as usize) else {
                                    break 'tok Flow::Error;
                                };
                                tok = to;
                                break 'tok Flow::Repeat;
                            }
                            sig_offset = 0;
                        }
                        RT_VECTOR => {
                            let Some(v_in) = io.v_in else {
                                break 'tok Flow::Bail;
                            };
                            vec_offset = vec_offset.wrapping_add(1);
                            if t.flags & USE_VAR_LEN != 0 {
                                let l =
                                    v_in.get(sig_offset as usize).map(|v| v.vlen()).unwrap_or(0);
                                if (vec_offset as usize) < l {
                                    let Some(to) = tok.checked_sub(t.branch_offset() as usize)
                                    else {
                                        break 'tok Flow::Error;
                                    };
                                    tok = to;
                                    break 'tok Flow::Repeat;
                                }
                                vec_offset = 0;
                            } else if (vec_offset as i32) < t.reduce_stop() {
                                let Some(to) = tok.checked_sub(t.branch_offset() as usize) else {
                                    break 'tok Flow::Error;
                                };
                                tok = to;
                                break 'tok Flow::Repeat;
                            } else {
                                vec_offset = 0;
                            }
                        }
                        _ => break 'tok Flow::Error,
                    }
                    Flow::Next
                }
                TOK_COPY_FROM => {
                    let dp_from = dp - t.cache_offset();
                    let sp_from = dp_from * vlen;
                    set_sp!(dp + 1);
                    b.set_ty(dp, t.datatype);
                    b.set_len(dp, t.vec_len);
                    if b.len(dp) < b.len(dp_from) {
                        b.copy(sp, sp_from + vec_offset as i32, t.vec_len as i32);
                    } else {
                        b.copy(sp, sp_from, t.vec_len as i32);
                    }
                    let tt = b.time(dp_from);
                    b.set_time(dp, tt);
                    Flow::Next
                }
                TOK_MOVE => {
                    let (dp_from, sp_from) = (dp, sp);
                    set_sp!(dp - t.cache_offset());
                    b.copy(sp, sp_from, vlen);
                    let (ty, l) = (b.ty(dp_from), b.len(dp_from));
                    b.set_ty(dp, ty);
                    b.set_len(dp, l);
                    Flow::Next
                }
                TOK_VECTORIZE => {
                    let arity = t.fn_arity();
                    set_sp!(dp + 1 - arity);
                    let mut j = b.len(dp) as i32;
                    for i in 1..arity {
                        let l = b.len(dp + i) as i32;
                        b.copy(sp + j, sp + i * vlen, l);
                        j += l;
                        if b.time(dp).compare(b.time(dp + i)) < 0 {
                            let tt = b.time(dp + i);
                            b.set_time(dp, tt);
                        }
                    }
                    b.set_ty(dp, t.datatype);
                    b.set_len(dp, j as u8);
                    Flow::Next
                }
                TOK_ASSIGN => {
                    let mut hidx = (t.flags & VAR_HIST_IDX) as i32;
                    let mut vidx = (t.flags & VAR_VEC_IDX) as i32;
                    let num_flags = num_var_idxs(t.flags);
                    if num_flags != 0 {
                        set_sp!(dp - num_flags);
                    }
                    let mut idxp = dp + 1;
                    let vi = t.var_idx();
                    let src;
                    'assign: {
                        if vi == VAR_Y {
                            if !alive {
                                break 'assign;
                            }
                            status |= if muted {
                                EXPR_MUTED_UPDATE
                            } else {
                                EXPR_UPDATE
                            };
                            if io.v_out.is_none() {
                                break 'tok Flow::Bail;
                            }
                            src = Src::Out;
                        } else if vi >= 0 && (vi as usize) < expr.vars.len() {
                            if expr.vars[vi as usize].flags & VAR_SET_EXTERN != 0 {
                                break 'assign;
                            }
                            if io.v_vars.is_none() {
                                break 'tok Flow::Bail;
                            }
                            src = Src::Var(vi as usize);
                        } else {
                            break 'tok Flow::Error;
                        }
                        if vidx != 0 {
                            let iv = b.v(sp + vlen);
                            vidx = match b.ty(idxp) {
                                INT32 => iv.i(),
                                FLT => iv.f() as i32,
                                DBL => iv.d() as i32,
                                _ => break 'tok Flow::Error,
                            };
                            idxp += 1;
                        } else {
                            vidx = t.var_vec_idx();
                        }
                        let out_mlen = io.v_out.as_deref().map(|o| o.mlen() as i32).unwrap_or(1);
                        let Some(v) = io.get_mut(src) else {
                            break 'tok Flow::Error;
                        };
                        let vl = v.vlen() as i32;
                        // same result as the C loop `while (vidx < 0) vidx += vlen;`, in O(1)
                        vidx = vidx.rem_euclid(vl);
                        if hidx != 0 {
                            if b.ty(idxp) != INT32 {
                                break 'tok Flow::Error;
                            }
                            hidx = b.v(idxp * vlen).i();
                            // as in C: `hidx < -mlen` compares as unsigned
                            if hidx > 0 || (hidx as u32) < (out_mlen as u32).wrapping_neg() {
                                break 'tok Flow::Error;
                            }
                            if vi != VAR_Y {
                                hidx = 0;
                            }
                        }
                        let tm = b.time(dp);
                        match time {
                            Some(now) if tm == Time::ZERO => v.set_time(inst_idx, hidx, now),
                            _ => v.set_time(inst_idx, hidx, tm),
                        }
                        let vty = v.ty();
                        let n = t.vec_len as i32;
                        let lens_dp = b.len(dp) as i32;
                        let mut j = t.var_offset();
                        if let Some(a) = v.get_mut(inst_idx, hidx) {
                            for i in vidx..n + vidx {
                                if j >= lens_dp {
                                    j = 0;
                                }
                                if let Some(dst) = a.get_mut(i as usize) {
                                    let s = b.v(sp + j);
                                    match vty {
                                        INT32 => dst.set_i(s.i()),
                                        FLT => dst.set_f(s.f()),
                                        _ => dst.set_d(s.d()),
                                    }
                                }
                                j += 1;
                            }
                        } else {
                            break 'tok Flow::Error;
                        }
                        let v0 = b.v(sp).i();
                        if vi == expr.inst_ctl {
                            if alive && v0 == 0 {
                                status |= if status & EXPR_UPDATE != 0 {
                                    EXPR_RELEASE_AFTER_UPDATE
                                } else {
                                    EXPR_RELEASE_BEFORE_UPDATE
                                };
                            }
                            alive = v0 != 0;
                        } else if vi == expr.mute_ctl {
                            muted = v0 != 0;
                        } else if VAR_Y >= vi && hidx == 0 {
                            v.set_known(inst_idx, vidx as usize, n as usize);
                        }
                    }
                    if t.flags & CLEAR_STACK != 0 {
                        dp = -1;
                    } else if dp != 0 && t.toktype & ASSIGN_KEEP_ARG == 0 {
                        dp -= 1;
                    }
                    sp = dp * vlen;
                    Flow::Next
                }
                TOK_ASSIGN_TT => {
                    let mut vidx = 0i32;
                    let mut hidx = (t.flags & VAR_HIST_IDX) as i32;
                    let vi = t.var_idx();
                    let src = if vi == VAR_Y {
                        if t.flags & VAR_HIST_IDX == 0 {
                            break 'tok Flow::Bail;
                        }
                        Src::Out
                    } else if vi == VAR_NEXT {
                        Src::Next
                    } else if vi >= 0 && (vi as usize) < expr.vars.len() {
                        if io.v_vars.is_none() {
                            break 'tok Flow::Bail;
                        }
                        Src::Var(vi as usize)
                    } else {
                        break 'tok Flow::Error;
                    };
                    if hidx != 0 {
                        hidx = b.v(sp).i();
                        set_sp!(dp - 1);
                    }
                    if vi == VAR_NEXT && b.len(dp) > 1 {
                        for i in 1..b.len(dp) as i32 {
                            if b.v(sp + i).d() < b.v(sp + i - 1).d() {
                                vidx = i;
                            }
                        }
                    }
                    let tt = Time::from_dbl(b.v(sp + vidx).d());
                    let Some(v) = io.get_mut(src) else {
                        break 'tok Flow::Bail;
                    };
                    v.set_time(inst_idx, hidx, tt);
                    if t.flags & CLEAR_STACK != 0 {
                        dp = -1;
                        sp = dp * vlen;
                    } else {
                        set_sp!(dp - 1);
                    }
                    Flow::Next
                }
                _ => Flow::Error,
            }
        };

        match flow {
            Flow::Next => {
                if t.casttype != 0 && dp >= 0 {
                    let from = b.ty(dp);
                    let to = t.casttype;
                    if from != to
                        && matches!(from, INT32 | FLT | DBL)
                        && matches!(to, INT32 | FLT | DBL)
                    {
                        for k in 0..b.len(dp) as i32 {
                            let v = convert(b.v(sp + k), from, to);
                            b.put(sp + k, to, v);
                        }
                    }
                    b.set_ty(dp, to);
                }
                tok += 1;
            }
            Flow::Repeat => {}
            Flow::Bail => {
                if tok < init {
                    status &= !EXPR_EVAL_DONE;
                }
                return status;
            }
            Flow::Error => return 0,
            Flow::SkipWithError | Flow::Skip => {
                if matches!(flow, Flow::SkipWithError) && expr.stack.num_subexpr == 0 {
                    return 0;
                }
                // skip to after this assignment
                loop {
                    if tok >= end {
                        break;
                    }
                    tok += 1;
                    if tok >= end || tokens[tok].toktype & TOK_ASSIGN != 0 {
                        break;
                    }
                }
                while tok < end && tokens[tok].toktype & TOK_ASSIGN != 0 {
                    if tokens[tok].flags & CLEAR_STACK != 0 {
                        dp = -1;
                        sp = dp * vlen;
                    }
                    tok += 1;
                }
                if tok >= end {
                    return status;
                }
                continue 'outer;
            }
        }
    }

    let Some(out) = io.v_out.as_deref_mut() else {
        if tok < init {
            status &= !EXPR_EVAL_DONE;
        }
        return status;
    };

    if time.is_none() {
        // internal evaluation while parsing: copy the result to the output
        let ty = out.ty();
        let n = out.vlen();
        let vals: Vec<EVal> = (0..n as i32).map(|k| b.v(sp + k)).collect();
        if let Some(dst) = out.get_mut(inst_idx, 0) {
            for (d, s) in dst.iter_mut().zip(vals) {
                match ty {
                    INT32 => d.set_i(s.i()),
                    FLT => d.set_f(s.f()),
                    _ => d.set_d(s.d()),
                }
            }
        }
    } else if status & (EXPR_UPDATE | EXPR_MUTED_UPDATE) == 0 {
        out.decr_idx(inst_idx);
    }
    status
}
