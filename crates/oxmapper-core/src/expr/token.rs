//! Expression tokens, ported from `expr_token.h`, `expr_variable.h` and
//! `expr_constant.h`.
//!
//! The C token is a union of structs that share a generic header and overlay
//! different fields on the same bytes; the parser relies on that overlay in a
//! few places (for example a reduce token's `arity` byte is later read as
//! `reduce_start`). [`Tok`] therefore keeps the 8 payload bytes as raw bytes
//! with accessors at the same offsets as the C structs.

use alloc::vec::Vec;

use super::func::{FN_TBL, OP_TBL, RFN_TBL, RT_INSTANCE, VFN_TBL};
use super::value::{DBL, EVal, FLT, INT32, Type};

// Token types (`enum etoken_type`).
pub const TOK_UNKNOWN: u32 = 0x0000_0000;
pub const TOK_LITERAL: u32 = 0x0000_0001;
pub const TOK_VLITERAL: u32 = 0x0000_0002;
pub const TOK_NEGATE: u32 = 0x0000_0004;
pub const TOK_FN: u32 = 0x0000_0008;
pub const TOK_FN_DOT: u32 = 0x0000_0010;
pub const TOK_VFN: u32 = 0x0000_0020;
pub const TOK_VFN_DOT: u32 = 0x0000_0040;
pub const TOK_RFN: u32 = 0x0000_0080;
pub const TOK_OPEN_PAREN: u32 = 0x0000_0100;
pub const TOK_OPEN_SQUARE: u32 = 0x0000_0200;
pub const TOK_OPEN_CURLY: u32 = 0x0000_0400;
pub const TOK_CLOSE_PAREN: u32 = 0x0000_0800;
pub const TOK_CLOSE_SQUARE: u32 = 0x0000_1000;
pub const TOK_CLOSE_CURLY: u32 = 0x0000_2000;
pub const TOK_VAR: u32 = 0x0000_4000;
pub const TOK_VAR_NUM_INST: u32 = 0x0000_4001;
pub const TOK_VAR_INST_IDX: u32 = 0x0000_4002;
pub const TOK_DOLLAR: u32 = 0x0000_8000;
pub const TOK_HASH: u32 = 0x0001_0000;
pub const TOK_OP: u32 = 0x0002_0000;
pub const TOK_OP_UNARY: u32 = 0x0004_0000;
pub const TOK_COMMA: u32 = 0x0008_0000;
pub const TOK_COLON: u32 = 0x0010_0000;
pub const TOK_SEMICOLON: u32 = 0x0020_0000;
pub const TOK_VECTORIZE: u32 = 0x0040_0000;
pub const TOK_TT: u32 = 0x0080_0000;
pub const TOK_ASSIGN: u32 = 0x0100_0000;
pub const TOK_ASSIGN_TT: u32 = 0x0100_0001;
pub const TOK_COPY_FROM: u32 = 0x0200_0000;
pub const TOK_MOVE: u32 = 0x0200_0001;
pub const TOK_LAMBDA: u32 = 0x0200_0002;
pub const TOK_LOOP_START: u32 = 0x0200_0003;
pub const TOK_LOOP_END: u32 = 0x0200_0004;
pub const TOK_SP_ADD: u32 = 0x0200_0005;
pub const TOK_REDUCING: u32 = 0x0200_0006;
pub const TOK_COND_EVAL: u32 = 0x0200_0007;
pub const TOK_END: u32 = 0x0400_0000;

pub const ASSIGN_KEEP_ARG: u32 = 0x2000_0000;
pub const ASSIGN_CONSTANT: u32 = 0x4000_0000;
pub const ASSIGN_COMPOUND: u32 = 0x8000_0000;
pub const TOKEN_MASK: u32 = 0x0FFF_FFFF;

// Token flags (`gen.flags`).
pub const CLEAR_STACK: u8 = 0x10;
pub const TYPE_LOCKED: u8 = 0x20;
pub const VAR_MUTED: u8 = 0x40;
pub const USE_VAR_LEN: u8 = 0x40;
pub const VEC_LEN_LOCKED: u8 = 0x80;

pub const VAR_SIG_IDX: u8 = 0x01;
pub const VAR_HIST_IDX: u8 = 0x02;
pub const VAR_VEC_IDX: u8 = 0x04;
pub const VAR_INST_IDX: u8 = 0x08;
pub const VAR_IDXS: u8 = VAR_HIST_IDX | VAR_VEC_IDX | VAR_SIG_IDX | VAR_INST_IDX;

const VAR_IDX_NUMS: [u8; 16] = [0, 1, 1, 2, 1, 2, 2, 3, 1, 2, 2, 3, 2, 3, 3, 4];
#[inline]
pub fn num_var_idxs(flags: u8) -> i32 {
    VAR_IDX_NUMS[(flags & VAR_IDXS) as usize] as i32
}

// Special constants (`lit.flags`, sharing bits with the token flags).
pub const CONST_MINVAL: u8 = 0x01;
pub const CONST_MAXVAL: u8 = 0x02;
pub const CONST_PI: u8 = 0x03;
pub const CONST_E: u8 = 0x04;
pub const CONST_SPECIAL: u8 = 0x07;

pub fn const_lookup(s: &[u8]) -> u8 {
    match s {
        b"pi" => CONST_PI,
        b"e" => CONST_E,
        _ => 0,
    }
}

// Variable indices.
pub const MAX_HIST_SIZE: i32 = 100;
pub const N_USER_VARS: i32 = 16;
pub const VAR_UNKNOWN: i32 = -1;
pub const VAR_NOW: i32 = N_USER_VARS;
pub const VAR_NEXT: i32 = N_USER_VARS + 1;
pub const VAR_Y: i32 = N_USER_VARS + 2;
pub const VAR_X_NEWEST: i32 = N_USER_VARS + 3;
pub const VAR_X: i32 = N_USER_VARS + 4;

// User variable flags.
pub const VAR_ASSIGNED: u8 = 0x01;
pub const VAR_INSTANCED: u8 = 0x02;
pub const VAR_SET_EXTERN: u8 = 0x08;

/// A user-defined (or function memory) variable.
#[derive(Clone, Debug, Default)]
pub struct Var {
    pub name: Option<alloc::string::String>,
    pub datatype: Type,
    pub vec_len: u8,
    pub flags: u8,
}

/// A blank token, returned for reads outside the stack (the C code would read
/// whatever memory is there).
pub static NULL_TOK: Tok = Tok {
    toktype: 0,
    datatype: 0,
    casttype: 0,
    vec_len: 0,
    flags: 0,
    p: [0; 8],
    vlit: Vec::new(),
};

/// One token. See the module documentation for the payload layout.
#[derive(Clone, Debug, Default)]
pub struct Tok {
    pub toktype: u32,
    pub datatype: Type,
    pub casttype: Type,
    pub vec_len: u8,
    pub flags: u8,
    p: [u8; 8],
    /// Elements of a `TOK_VLITERAL` (the C `val.ip/fp/dp` pointer).
    pub vlit: Vec<EVal>,
}

macro_rules! byte_field {
    ($get:ident, $set:ident, $off:expr, i8) => {
        #[inline]
        pub fn $get(&self) -> i32 {
            self.p[$off] as i8 as i32
        }
        #[inline]
        pub fn $set(&mut self, v: i32) {
            self.p[$off] = v as i8 as u8;
        }
    };
    ($get:ident, $set:ident, $off:expr, u8) => {
        #[inline]
        pub fn $get(&self) -> i32 {
            self.p[$off] as i32
        }
        #[inline]
        pub fn $set(&mut self, v: i32) {
            self.p[$off] = v as u8;
        }
    };
}

impl Tok {
    pub fn new(toktype: u32) -> Self {
        Tok {
            toktype,
            ..Default::default()
        }
    }

    // literal: val (8 bytes at 0)
    #[inline]
    pub fn lit(&self) -> EVal {
        EVal(u64::from_le_bytes(self.p))
    }
    #[inline]
    pub fn set_lit(&mut self, v: EVal) {
        self.p = v.0.to_le_bytes();
    }
    pub fn lit_i(&self) -> i32 {
        self.lit().i()
    }
    pub fn lit_f(&self) -> f32 {
        self.lit().f()
    }
    pub fn lit_d(&self) -> f64 {
        self.lit().d()
    }
    pub fn set_lit_i(&mut self, v: i32) {
        let mut e = self.lit();
        e.set_i(v);
        self.set_lit(e);
    }
    pub fn set_lit_f(&mut self, v: f32) {
        let mut e = self.lit();
        e.set_f(v);
        self.set_lit(e);
    }
    pub fn set_lit_d(&mut self, v: f64) {
        self.set_lit(EVal::from_d(v));
    }

    // operator: idx (int, bytes 0..4), arity (byte 4)
    #[inline]
    pub fn op_idx(&self) -> i32 {
        i32::from_le_bytes([self.p[0], self.p[1], self.p[2], self.p[3]])
    }
    #[inline]
    pub fn set_op_idx(&mut self, v: i32) {
        self.p[..4].copy_from_slice(&v.to_le_bytes());
    }
    byte_field!(op_arity, set_op_arity, 4, u8);

    // variable: idx (i8 @0), offset (u8 @1), vec_idx (u8 @2), op_idx (int @4)
    byte_field!(var_idx, set_var_idx, 0, i8);
    byte_field!(var_offset, set_var_offset, 1, u8);
    byte_field!(var_vec_idx, set_var_vec_idx, 2, u8);
    #[inline]
    pub fn var_op_idx(&self) -> i32 {
        i32::from_le_bytes([self.p[4], self.p[5], self.p[6], self.p[7]])
    }
    #[inline]
    pub fn set_var_op_idx(&mut self, v: i32) {
        self.p[4..].copy_from_slice(&v.to_le_bytes());
    }

    // function: idx (i8 @0), arity (u8 @1)
    byte_field!(fn_idx, set_fn_idx, 0, i8);
    byte_field!(fn_arity, set_fn_arity, 1, u8);

    // control: cache_offset (i8 @0), reduce_start (@1), reduce_stop (@2), branch_offset (@3)
    byte_field!(cache_offset, set_cache_offset, 0, i8);
    byte_field!(reduce_start, set_reduce_start, 1, u8);
    byte_field!(reduce_stop, set_reduce_stop, 2, u8);
    byte_field!(branch_offset, set_branch_offset, 3, u8);

    // conditional: jump_offset (i8 @0), eval_flags (@1)
    byte_field!(jump_offset, set_jump_offset, 0, i8);
    byte_field!(eval_flags, set_eval_flags, 1, u8);

    pub fn is_0(&self) -> bool {
        match self.datatype {
            INT32 => self.lit_i() == 0,
            FLT => self.lit_f() == 0.0,
            DBL => self.lit_d() == 0.0,
            _ => false,
        }
    }

    pub fn is_1(&self) -> bool {
        match self.datatype {
            INT32 => self.lit_i() == 1,
            FLT => self.lit_f() == 1.0,
            DBL => self.lit_d() == 1.0,
            _ => false,
        }
    }

    pub fn arity(&self) -> i32 {
        match self.toktype & TOKEN_MASK {
            TOK_ASSIGN | TOK_ASSIGN_TT => 1 + num_var_idxs(self.flags),
            TOK_VAR | TOK_TT => num_var_idxs(self.flags),
            TOK_OP => OP_TBL[self.op_idx() as usize].arity as i32,
            TOK_FN => FN_TBL[self.fn_idx() as usize].arity as i32,
            TOK_RFN => RFN_TBL[self.fn_idx() as usize].arity as i32,
            TOK_VFN => VFN_TBL[self.fn_idx() as usize].arity as i32,
            TOK_VECTORIZE => self.fn_arity(),
            TOK_MOVE => self.cache_offset() + 1,
            TOK_LOOP_START => (self.flags & RT_INSTANCE != 0) as i32,
            TOK_LOOP_END => 1,
            _ => 0,
        }
    }

    pub fn set_op(&mut self, op: i32) {
        self.toktype = TOK_OP;
        self.set_op_idx(op);
        self.set_op_arity(OP_TBL[op as usize].arity as i32);
    }

    pub fn set_int32(&mut self, v: i32) {
        self.toktype = TOK_LITERAL;
        self.datatype = INT32;
        self.set_lit_i(v);
    }

    pub fn set_flt(&mut self, v: f32) {
        self.toktype = TOK_LITERAL;
        self.datatype = FLT;
        self.set_lit_f(v);
    }

    pub fn set_dbl(&mut self, v: f64) {
        self.toktype = TOK_LITERAL;
        self.datatype = DBL;
        self.set_lit_d(v);
    }

    /// `etoken_cmp_datatype`: the wider of this token's (cast) type and `ty`.
    pub fn cmp_datatype(&self, ty: Type) -> Type {
        let t2 = if self.casttype != 0 {
            self.casttype
        } else {
            self.datatype
        };
        if self.toktype >= TOK_LOOP_START {
            return ty;
        }
        if ty < t2 { ty } else { t2 }
    }

    /// Literal element `i` (scalar literals repeat).
    pub fn lit_elem(&self, i: usize) -> EVal {
        if self.toktype == TOK_VLITERAL {
            self.vlit[i]
        } else {
            self.lit()
        }
    }

    /// `etoken_squash`: append scalar literal `r` to literal `self`, making a
    /// vector literal. Returns false if not possible.
    pub fn squash(&mut self, r: &Tok) -> bool {
        if self.flags & VEC_LEN_LOCKED != 0 {
            return false;
        }
        if self.toktype != TOK_LITERAL && self.toktype != TOK_VLITERAL {
            return false;
        }
        let ty = self.cmp_datatype(r.datatype);
        let n = if self.toktype == TOK_LITERAL {
            1
        } else {
            self.vec_len as usize
        };
        let mut out = Vec::with_capacity(n + 1);
        for i in 0..n {
            out.push(convert(self.lit_elem(i), self.datatype, ty));
        }
        out.push(convert(r.lit(), r.datatype, ty));
        self.toktype = TOK_VLITERAL;
        self.vec_len = out.len() as u8;
        self.vlit = out;
        self.datatype = ty;
        true
    }

    /// Replace `pi`, `e` and the min/max markers by values of the token's
    /// type. Returns false if the type cannot hold them.
    pub fn replace_special_constants(&mut self) -> bool {
        if self.toktype != TOK_LITERAL || self.flags & CONST_SPECIAL == 0 {
            return true;
        }
        match self.flags & CONST_SPECIAL {
            CONST_MAXVAL => match self.datatype {
                INT32 => self.set_lit_i(i32::MAX),
                FLT => self.set_lit_f(f32::MAX),
                DBL => self.set_lit_d(f64::MAX),
                _ => return false,
            },
            CONST_MINVAL => match self.datatype {
                INT32 => self.set_lit_i(i32::MIN),
                FLT => self.set_lit_f(-f32::MAX),
                DBL => self.set_lit_d(-f64::MAX),
                _ => return false,
            },
            CONST_PI => match self.datatype {
                FLT => self.set_lit_f(core::f32::consts::PI),
                DBL => self.set_lit_d(core::f64::consts::PI),
                _ => return false,
            },
            CONST_E => match self.datatype {
                FLT => self.set_lit_f(core::f32::consts::E),
                DBL => self.set_lit_d(core::f64::consts::E),
                _ => return false,
            },
            _ => return true,
        }
        self.flags &= !CONST_SPECIAL;
        true
    }
}

/// Convert one slot between types with C cast semantics.
pub fn convert(v: EVal, from: Type, to: Type) -> EVal {
    if from == to {
        return v;
    }
    match (from, to) {
        (INT32, FLT) => EVal::from_f(v.i() as f32),
        (INT32, DBL) => EVal::from_d(v.i() as f64),
        (FLT, INT32) => EVal::from_i(v.f() as i32),
        (FLT, DBL) => EVal::from_d(v.f() as f64),
        (DBL, INT32) => EVal::from_i(v.d() as i32),
        (DBL, FLT) => EVal::from_f(v.d() as f32),
        _ => v,
    }
}
