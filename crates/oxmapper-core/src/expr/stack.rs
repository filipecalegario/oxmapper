//! The token stack and its type checking, ported from `expr_stack.h`.
//!
//! Counters use the same unsigned 8-bit arithmetic as the C code, wrapping
//! included, because the stack walks depend on it.

use alloc::vec;
use alloc::vec::Vec;

use super::eval::{ExprCore, eval};
use super::func::*;
use super::token::*;
use super::value::{DBL, EVal, FLT, INT32, Time, Type, Value};

pub const ESTACK_TOP: i32 = -1;
pub const ESTACK_PREPEND: i32 = 0;
pub const ESTACK_APPEND: i32 = 1;

#[derive(Clone, Debug, Default)]
pub struct EStack {
    /// Backing store. Only the first `num` tokens are live; like the C array,
    /// slots past `num` keep stale tokens that a later count restore revives.
    pub tokens: Vec<Tok>,
    pub num: i32,
    pub size: usize,
    pub subexpr_starts: Vec<u8>,
    pub subexpr_lens: Vec<u8>,
    pub init_offset: u8,
    pub num_subexpr: u8,
    pub vec_len: u8,
    pub initialized: bool,
    scratch: Tok,
}

impl EStack {
    pub fn new(size: usize) -> Self {
        EStack {
            size,
            subexpr_starts: vec![0],
            subexpr_lens: vec![0],
            ..Default::default()
        }
    }

    #[inline]
    pub fn n(&self) -> i32 {
        self.num
    }

    /// The live tokens.
    #[inline]
    pub fn live(&self) -> &[Tok] {
        &self.tokens[..self.num as usize]
    }

    /// Token at `i`. Out of range reads give a blank token and writes go to a
    /// scratch token, so malformed expressions cannot crash the parser.
    #[inline]
    pub fn t(&self, i: i32) -> &Tok {
        if i >= 0 {
            self.tokens.get(i as usize).unwrap_or(&NULL_TOK)
        } else {
            &NULL_TOK
        }
    }

    #[inline]
    pub fn tm(&mut self, i: i32) -> &mut Tok {
        if i >= 0 && (i as usize) < self.tokens.len() {
            &mut self.tokens[i as usize]
        } else {
            self.scratch = Tok::default();
            &mut self.scratch
        }
    }

    /// Index of a token, counting from the top for negative values.
    pub fn peek(&self, mut idx: i32) -> Option<i32> {
        let n = self.n();
        if n == 0 {
            return None;
        }
        while idx < 0 {
            idx += n;
        }
        (idx < n).then_some(idx)
    }

    pub fn top(&self) -> Option<&Tok> {
        self.live().last()
    }

    pub fn push(&mut self, tok: Tok) -> Option<i32> {
        if self.num as usize >= self.size {
            return None;
        }
        let at = self.num as usize;
        if at < self.tokens.len() {
            self.tokens[at] = tok;
        } else {
            self.tokens.push(tok);
        }
        self.num += 1;
        Some(self.num - 1)
    }

    pub fn push_int(&mut self, val: i32, vec_len: u8, flags: u8) {
        let mut tok = Tok::default();
        tok.set_int32(val);
        tok.casttype = 0;
        tok.vec_len = vec_len;
        tok.flags = flags;
        self.push(tok);
    }

    pub fn pop(&mut self) -> Option<Tok> {
        if self.num == 0 {
            return None;
        }
        self.num -= 1;
        Some(self.tokens[self.num as usize].clone())
    }

    /// Set the live token count (`stk->num_tokens = n`).
    pub fn truncate(&mut self, n: i32) {
        self.num = n.max(0);
    }

    /// Drop stale slots, before operations that shift tokens.
    fn compact(&mut self) {
        self.tokens.truncate(self.num as usize);
    }

    pub fn new_subexpr(&mut self) {
        self.num_subexpr += 1;
        let ns = self.num_subexpr as usize;
        self.subexpr_starts.resize(ns + 1, 0);
        self.subexpr_starts[ns] = self.num as u8;
        self.subexpr_lens.resize(ns, 0);
        if ns > 1 {
            let last = ns - 1;
            self.subexpr_lens[last] = (self.num as u8).wrapping_sub(self.subexpr_starts[last]);
        } else {
            self.subexpr_lens[0] = self.num as u8;
        }
    }

    fn get_subexpr(&self, mut token_idx: i32, affinity: i32) -> usize {
        let mut i = 0;
        while i < self.num_subexpr as usize {
            token_idx -= self.subexpr_lens[i] as i32;
            if token_idx < affinity {
                break;
            }
            i += 1;
        }
        i
    }

    pub fn replace_special_constants(&mut self) -> bool {
        let n = self.num as usize;
        self.tokens[..n]
            .iter_mut()
            .rev()
            .all(|t| t.replace_special_constants())
    }

    /// `estack_get_substack_len`: number of tokens of the subexpression that
    /// ends at `end_idx`.
    pub fn substack_len(&self, end_idx: i32) -> i32 {
        let end_idx = if end_idx < 0 {
            end_idx + self.n()
        } else {
            end_idx
        };
        let mut idx = end_idx;
        let mut arity = 0;
        loop {
            if (self.t(idx).toktype & TOKEN_MASK) < TOK_LOOP_START {
                arity -= 1;
            }
            arity += self.t(idx).arity();
            idx -= 1;
            if !(arity >= 0 && idx >= 0) {
                break;
            }
        }
        end_idx - idx
    }

    pub fn reduce_types(&self) -> u8 {
        self.live()
            .iter()
            .filter(|t| t.toktype == TOK_REDUCING)
            .fold(0, |f, t| f | t.flags)
    }

    pub fn cpy_tok(&mut self, dst: i32, src: i32) {
        let src = if src < 0 { src + self.n() } else { src };
        let dst = if dst < 0 { dst + self.n() } else { dst };
        self.tokens[dst as usize] = self.tokens[src as usize].clone();
    }

    /// Insert tokens at `idx`, keeping the subexpression bookkeeping. Returns
    /// the index of the last inserted token.
    pub fn insert(&mut self, idx: i32, src: &[Tok], affinity: i32) -> Option<i32> {
        if src.is_empty() || self.num as usize + src.len() > self.size {
            return None;
        }
        self.compact();
        let idx = if idx < 0 { idx + self.n() } else { idx };
        let at = idx as usize;
        for (k, t) in src.iter().enumerate() {
            self.tokens.insert(at + k, t.clone());
        }
        self.num += src.len() as i32;
        let num = src.len() as u8;
        let mut i = self.get_subexpr(idx, affinity);
        if i < self.subexpr_lens.len() {
            self.subexpr_lens[i] += num;
        }
        i += 1;
        while i < self.num_subexpr as usize {
            self.subexpr_starts[i] += num;
            i += 1;
        }
        Some(idx + src.len() as i32 - 1)
    }

    pub fn squash(&mut self) -> bool {
        let n = self.num as usize;
        let r = self.tokens[n - 1].clone();
        if self.tokens[n - 2].squash(&r) {
            self.num -= 1;
            true
        } else {
            false
        }
    }

    pub fn update_vec_len(&mut self, vec_len: u8) {
        if vec_len > self.vec_len {
            self.vec_len = vec_len;
        }
    }

    pub fn lock_vec_len(&mut self) {
        let mut arity: i32 = 1;
        let mut idx = self.n() - 1;
        while idx >= 0 && {
            let a = arity;
            arity -= 1;
            a != 0
        } {
            let tok = self.tm(idx);
            tok.flags |= VEC_LEN_LOCKED;
            match tok.toktype {
                TOK_OP => arity += OP_TBL[tok.op_idx() as usize].arity as i32,
                TOK_FN | TOK_VECTORIZE => arity += tok.fn_arity(),
                _ => {}
            }
            idx -= 1;
        }
    }

    // -----------------------------------------------------------------------
    // Type checking

    fn promote_tokens(&mut self, mut idx: i32, ty: Type, vec_len: u8) -> bool {
        let mut modified = false;
        if self.t(idx).datatype == ty && self.t(idx).casttype == INT32 {
            return false;
        }
        while self.t(idx).toktype == TOK_COPY_FROM {
            let mut offset = self.t(idx).cache_offset() + 1;
            if offset <= 0 || idx == 0 {
                // no progress possible: the C code loops forever here
                break;
            }
            {
                let t = self.tm(idx);
                t.datatype = ty;
                if t.flags & VEC_LEN_LOCKED == 0 && t.vec_len < vec_len {
                    t.vec_len = vec_len;
                }
            }
            while offset > 0 && idx > 0 {
                idx -= 1;
                let t = self.t(idx);
                if t.toktype == TOK_LOOP_START || t.toktype == TOK_SP_ADD {
                    offset -= t.arity();
                } else if t.toktype == TOK_LOOP_END {
                    offset += t.arity();
                } else if t.toktype <= TOK_MOVE {
                    offset += t.arity() - 1;
                }
            }
        }
        let tok = self.tm(idx);

        if tok.toktype > TOK_MOVE && ty != tok.datatype {
            if tok.toktype != TOK_LOOP_END {
                tok.datatype = ty;
                modified = true;
            } else if tok.casttype != ty {
                tok.casttype = ty;
                modified = true;
            }
            return modified;
        }

        tok.casttype = 0;
        if tok.flags & VEC_LEN_LOCKED == 0 && tok.vec_len < vec_len {
            tok.vec_len = vec_len;
            modified = true;
        }
        if tok.datatype == ty {
            return modified;
        }

        if tok.toktype >= TOK_ASSIGN {
            if tok.var_idx() < N_USER_VARS {
                tok.casttype = ty;
                modified = true;
            }
        } else if tok.toktype == TOK_LITERAL || tok.toktype == TOK_VLITERAL {
            if tok.flags & TYPE_LOCKED == 0 {
                let from = tok.datatype;
                let widen = matches!((from, ty), (INT32, FLT) | (INT32, DBL) | (FLT, DBL));
                if widen {
                    if tok.toktype == TOK_LITERAL {
                        let v = convert(tok.lit(), from, ty);
                        match ty {
                            FLT => tok.set_lit_f(v.f()),
                            _ => tok.set_lit_d(v.d()),
                        }
                    } else {
                        for e in tok.vlit.iter_mut() {
                            *e = convert(*e, from, ty);
                        }
                    }
                    tok.datatype = ty;
                } else if !(from == INT32) {
                    // narrowing a float or double constant happens at run time
                    tok.casttype = ty;
                }
                modified = true;
            }
        } else if tok.toktype == TOK_VAR
            || tok.toktype == TOK_VAR_NUM_INST
            || tok.toktype == TOK_RFN
        {
            tok.casttype = ty;
            modified = true;
        } else {
            if tok.flags & TYPE_LOCKED == 0 && (tok.datatype == INT32 || ty == DBL) {
                tok.datatype = ty;
            } else {
                tok.casttype = ty;
            }
            modified = true;
        }
        modified
    }

    /// Evaluate the top `num` tokens, which only use constants, and replace
    /// them by a literal. Returns false on evaluation error.
    fn precompute(&mut self, num: i32) -> bool {
        let top = self.n() - 1;
        let ty = self.t(top).datatype;
        let mut vec_len = self.t(top).vec_len;
        let top_is_reduce_vfn =
            self.t(top).toktype == TOK_VFN && VFN_TBL[self.t(top).fn_idx() as usize].reduce;

        if !self.replace_special_constants() {
            return false;
        }

        self.init_offset = (self.n() - num) as u8;
        self.initialized = true;
        self.vec_len = vec_len;

        let stack = core::mem::take(self);
        let mut expr = ExprCore::new(0, stack);
        let mut val = Value::new(vec_len as usize, ty, 1, 1);
        val.incr_idx(0, Time::NOW);
        let status = eval(&mut expr, None, None, Some(&mut val), None, None, 0);
        *self = expr.stack;

        let ok = status & 1 != 0;
        if ok {
            if top_is_reduce_vfn {
                vec_len = 1;
            }
            let at = self.init_offset as i32;
            let vals: Vec<EVal> = val.get(0, 0).map(|s| s.to_vec()).unwrap_or_default();
            let tok = self.tm(at);
            if vec_len > 1 {
                tok.toktype = TOK_VLITERAL;
                tok.vlit = vals.iter().take(vec_len as usize).copied().collect();
            } else {
                tok.toktype = TOK_LITERAL;
                let v0 = vals.first().copied().unwrap_or_default();
                match ty {
                    INT32 => tok.set_lit_i(v0.i()),
                    FLT => tok.set_lit_f(v0.f()),
                    _ => tok.set_lit_d(v0.d()),
                }
            }
            tok.flags &= !CONST_SPECIAL;
            tok.datatype = ty;
            tok.vec_len = vec_len;
            self.truncate(at + 1);
        }
        self.init_offset = 0;
        self.initialized = false;
        ok
    }

    /// `estack_check_type`: check and promote the types of the operands of the
    /// token at the top, optimizing and constant folding where possible.
    /// Returns the index of the resulting top token, or `None` on error.
    pub fn check_type(&mut self, vars: &mut [Var], mut enable_optimize: bool) -> Option<i32> {
        let sp = self.n() - 1;
        let mut can_precompute = true;
        let mut optimize = NONE;
        let mut ty = self.t(sp).datatype;
        let mut vec_len = self.t(sp).vec_len;
        let arity: i32;

        match self.t(sp).toktype & TOKEN_MASK {
            TOK_OP => {
                if self.t(sp).op_idx() == OP_IF {
                    return None;
                }
                if self.t(sp).flags & TYPE_LOCKED != 0
                    && self.t(sp).datatype != self.t(sp - 1).datatype
                {
                    return None;
                }
                arity = OP_TBL[self.t(sp).op_idx() as usize].arity as i32;
            }
            TOK_FN => {
                arity = self.t(sp).fn_arity();
                if self.t(sp).fn_idx() >= FN_DEL_IDX {
                    can_precompute = false;
                }
            }
            TOK_VFN => {
                if self.t(sp).fn_idx() == VFN_CONCAT || self.t(sp).fn_idx() == VFN_LENGTH {
                    return Some(sp);
                }
                arity = self.t(sp).fn_arity();
            }
            TOK_VECTORIZE => {
                arity = self.t(sp).fn_arity();
                can_precompute = false;
            }
            TOK_ASSIGN | TOK_ASSIGN_TT => {
                arity = num_var_idxs(self.t(sp).flags) + 1;
                can_precompute = false;
            }
            TOK_COPY_FROM | TOK_MOVE => arity = 1,
            _ => return Some(sp),
        }

        if arity != 0 {
            let mut tskip: u8;
            let mut vskip: u8 = 0;
            let mut depth: u8 = arity as u8;
            let mut operand: i32 = 0;
            let mut vec_reduce: u8 = 0;
            let mut i = sp;

            loop {
                i -= 1;
                if i < 0 {
                    break;
                }
                let tt = self.t(i).toktype;
                if tt >= TOK_LOOP_START {
                    can_precompute = false;
                    enable_optimize = false;
                    if tt == TOK_LOOP_END {
                        i -= self.t(i).branch_offset() - self.t(i).cache_offset();
                    }
                    continue;
                }
                if tt == TOK_FN {
                    if self.t(i).fn_arity() != 0 {
                        can_precompute = false;
                    }
                } else if tt > TOK_VLITERAL {
                    can_precompute = false;
                }

                if vskip == 0 {
                    let sp_tok = self.t(sp);
                    if enable_optimize
                        && tt == TOK_LITERAL
                        && sp_tok.toktype == TOK_OP
                        && depth <= OP_TBL[sp_tok.op_idx() as usize].arity
                    {
                        let opt = OP_TBL[sp_tok.op_idx() as usize].optimize_const_ops;
                        // the C code shifts an int, so shifts past 16 bits give 0
                        let nibble = |sh: i32| {
                            if (0..32).contains(&sh) {
                                ((opt as u32) >> sh) as u16 & 0xF
                            } else {
                                0
                            }
                        };
                        if self.t(i).is_0() {
                            optimize = nibble((depth as i32 - 1) * 4);
                        } else if self.t(i).is_1() {
                            optimize = nibble((depth as i32 + 1) * 4);
                        }
                        if optimize == GET_OPER {
                            if i == sp - 1 {
                                self.truncate(self.n() - 2);
                                return Some(sp - 2);
                            } else {
                                operand = sp - 1;
                            }
                        }
                    }
                    let mut j = i;
                    loop {
                        ty = self.t(j).cmp_datatype(ty);
                        if self.t(j).vec_len > vec_len {
                            vec_len = self.t(j).vec_len;
                        }
                        let j_before = j;
                        if self.t(j).toktype == TOK_COPY_FROM {
                            let mut offset: u8 = (self.t(j).cache_offset() + 1) as u8;
                            let mut vr: u8 = 0;
                            while offset > 0 && j > 0 {
                                j -= 1;
                                let t = self.t(j);
                                if t.toktype == TOK_SP_ADD {
                                    offset = offset.wrapping_sub(t.lit_i() as u8);
                                } else if t.toktype == TOK_LOOP_START {
                                    if t.flags & RT_INSTANCE != 0 {
                                        offset = offset.wrapping_sub(1);
                                    } else if t.flags & RT_VECTOR != 0 {
                                        vr = vr.wrapping_add(1);
                                    }
                                } else if t.toktype == TOK_LOOP_END {
                                    if t.flags & RT_INSTANCE != 0 {
                                        offset = offset.wrapping_add(1);
                                    } else if t.flags & RT_VECTOR != 0 {
                                        vr = vr.wrapping_sub(1);
                                    }
                                } else if t.toktype <= TOK_MOVE {
                                    offset = offset.wrapping_add((t.arity() - 1) as u8);
                                }
                                ty = t.cmp_datatype(ty);
                                if vr == 0 && t.vec_len > vec_len {
                                    vec_len = t.vec_len;
                                }
                            }
                        }
                        if self.t(j).toktype != TOK_COPY_FROM || j == j_before {
                            break;
                        }
                    }
                    depth = depth.wrapping_sub(1);
                    if depth == 0 {
                        break;
                    }
                } else {
                    vskip = vskip.wrapping_sub(1);
                }

                vskip = vskip.wrapping_add(self.t(i).arity() as u8);
                let t = self.t(i);
                if t.toktype == TOK_VFN
                    && matches!(t.fn_idx(), VFN_MAXMIN | VFN_SUMNUM | VFN_CONCAT | VFN_EMD)
                {
                    vskip = vskip.wrapping_sub(1);
                }
            }

            if depth != 0 {
                return None;
            }

            if enable_optimize && !can_precompute {
                match optimize {
                    BAD_EXPR => return None,
                    GET_ZERO | GET_ONE => {
                        let mut a: i32 = 0;
                        loop {
                            a += self.t(i.max(0)).arity();
                            if a == 0 || i < 0 {
                                break;
                            }
                            a -= 1;
                            i -= 1;
                        }
                        let t = self.tm(i);
                        t.set_int32(if optimize == GET_ZERO { 0 } else { 1 });
                        t.flags &= !(VEC_LEN_LOCKED | TYPE_LOCKED);
                        t.casttype = 0;
                        self.truncate(i + 1);
                        return Some(i);
                    }
                    GET_OPER => {
                        while i < operand {
                            self.tokens[i as usize] = self.tokens[i as usize + 1].clone();
                            i += 1;
                        }
                        self.truncate(i + 1);
                        return Some(i);
                    }
                    _ => {}
                }
            }

            // walk down the stack again, promoting types, this time also
            // touching sub-arguments
            i = sp;
            tskip = 0;
            match self.t(sp).toktype & TOKEN_MASK {
                TOK_VECTORIZE => {
                    vskip = self.t(sp).fn_arity() as u8;
                    depth = 0;
                }
                TOK_VAR => {
                    tskip = num_var_idxs(self.t(sp).flags) as u8;
                    vskip = tskip;
                    depth = 0;
                }
                TOK_ASSIGN if self.t(sp).toktype & ASSIGN_KEEP_ARG != 0 => {
                    vskip = 1;
                    depth = 0;
                }
                _ => {
                    vskip = 0;
                    depth = arity as u8;
                }
            }
            self.promote_tokens(i, ty, vec_len);
            loop {
                i -= 1;
                if i < 0 {
                    break;
                }
                let mut j = i;
                let tt = self.t(i).toktype;
                if tt == TOK_LOOP_END && self.t(i).flags & RT_VECTOR != 0 {
                    vec_reduce = 1;
                } else if tt == TOK_LOOP_START && self.t(i).flags & RT_VECTOR != 0 {
                    vec_reduce = 0;
                }
                if tt >= TOK_LOOP_START {
                    continue;
                }
                loop {
                    if vskip == 0 {
                        self.promote_tokens(j, ty, if vec_reduce != 0 { 0 } else { vec_len });
                        depth = depth.wrapping_sub(1);
                        if vec_reduce == 0 && self.t(j).flags & VEC_LEN_LOCKED == 0 {
                            self.tm(j).vec_len = vec_len;
                            let t = self.t(j);
                            if t.toktype == TOK_VAR && t.var_idx() < N_USER_VARS && t.var_idx() >= 0
                            {
                                let vi = t.var_idx() as usize;
                                if let Some(v) = vars.get_mut(vi) {
                                    v.vec_len = vec_len;
                                }
                            }
                        }
                    } else if tskip == 0 {
                        self.promote_tokens(j, ty, 0);
                    }
                    let j_before = j;
                    if self.t(j).toktype == TOK_COPY_FROM {
                        let mut offset = self.t(j).cache_offset() + 1;
                        while offset > 0 && j > 0 {
                            j -= 1;
                            let t = self.t(j);
                            if t.toktype == TOK_SP_ADD {
                                offset -= t.lit_i();
                            } else if t.toktype == TOK_LOOP_START && t.flags & RT_INSTANCE != 0 {
                                offset -= 1;
                            } else if t.toktype == TOK_LOOP_END && t.flags & RT_INSTANCE != 0 {
                                offset += 1;
                            } else if t.toktype <= TOK_MOVE {
                                offset += t.arity() - 1;
                            }
                            self.promote_tokens(j, ty, 0);
                        }
                    }
                    if self.t(j).toktype != TOK_COPY_FROM || j == j_before {
                        break;
                    }
                }

                let t = self.t(i);
                if t.toktype == TOK_VAR {
                    let var_idxs = num_var_idxs(t.flags) as u8;
                    if var_idxs != 0 {
                        tskip = tskip.wrapping_add(var_idxs + 1);
                        vskip = vskip.wrapping_add(var_idxs + 1);
                    }
                } else if t.toktype & TOK_ASSIGN != 0 {
                    let mut a = t.arity() + 1;
                    if t.toktype & ASSIGN_KEEP_ARG != 0 {
                        a += 1;
                    }
                    vskip = vskip.wrapping_add(a as u8);
                    if tskip > 0 {
                        tskip = tskip.wrapping_add(a as u8);
                    }
                } else if t.toktype == TOK_VECTORIZE || t.toktype == TOK_VFN {
                    let a = t.arity() + 1;
                    vskip = vskip.wrapping_add(a as u8);
                    if tskip > 0 {
                        tskip = tskip.wrapping_add(a as u8);
                    }
                } else if tskip > 0 {
                    let a = t.arity();
                    tskip = tskip.wrapping_add(a as u8);
                    vskip = vskip.wrapping_add(a as u8);
                } else if vskip > 0 {
                    vskip = vskip.wrapping_add(t.arity() as u8);
                } else {
                    depth = depth.wrapping_add(t.arity() as u8);
                }
                tskip = tskip.saturating_sub(1);
                vskip = vskip.saturating_sub(1);
                if depth == 0 && vskip == 0 {
                    break;
                }
            }
        }

        let top = self.t(sp);
        if top.flags & VEC_LEN_LOCKED == 0
            && (top.toktype != TOK_VFN
                || matches!(
                    top.fn_idx(),
                    VFN_REVERSE | VFN_SORT | VFN_EMA | VFN_EMD | VFN_SCHMITT
                ))
        {
            self.tm(sp).vec_len = vec_len;
        }

        if enable_optimize && can_precompute && !self.precompute(arity + 1) {
            return None;
        }
        Some(self.n() - 1)
    }

    /// `estack_check_assign_type_and_len`.
    pub fn check_assign_type_and_len(&mut self, vars: &mut [Var]) -> bool {
        let sp = self.n() - 1;
        let mut i = sp;
        let var = self.t(sp).var_idx();
        let mut vec_len: u8 = 0;

        while i >= 0 && self.t(i).toktype & TOK_ASSIGN != 0 && self.t(i).var_idx() == var {
            let num_var_idx = num_var_idxs(self.t(i).flags);
            i -= 1;
            for j in 0..num_var_idx {
                i -= self.substack_len(i - j);
            }
        }

        let mut j = i;
        while j < sp && self.t(j).toktype & TOK_ASSIGN == 0 {
            j += 1;
        }
        let mut expr_len = sp - j;
        expr_len += self.substack_len(j);
        if expr_len > sp + 1 {
            return false;
        }

        j -= 1;
        while j > sp - expr_len {
            let tj = self.t(j);
            if tj.toktype == TOK_FN && tj.fn_idx() == FN_UNIFORM {
                vec_len = self.t(sp).vec_len;
            }
            if self.t(sp).toktype & ASSIGN_CONSTANT != 0 && tj.toktype == TOK_VAR {
                if tj.var_idx() == self.t(sp).var_idx() {
                    self.tm(sp).toktype &= !ASSIGN_CONSTANT;
                } else {
                    let mut k = j - 1;
                    while k >= 0 {
                        let tk = self.t(k);
                        if tk.toktype & TOK_ASSIGN != 0
                            && tk.toktype & ASSIGN_CONSTANT == 0
                            && tk.var_idx() == self.t(sp).var_idx()
                        {
                            self.tm(sp).toktype &= !ASSIGN_CONSTANT;
                            break;
                        }
                        k -= 1;
                    }
                }
            }
            j -= 1;
        }

        let dt = self.t(sp).datatype;
        self.promote_tokens(i, dt, vec_len);

        // check the expression on its own: temporarily set the stack top to i,
        // then restore the old count as the C code does
        let tmp = self.num;
        self.num = i + 1;
        let ok = self.check_type(vars, true).is_some();
        if ok {
            self.promote_tokens(i, dt, 0);
        }
        self.num = tmp;
        if !ok {
            return false;
        }

        if self.t(sp).var_idx() < N_USER_VARS {
            let mut reducing = 1;
            let mut skipping = false;
            for k in 0..expr_len {
                let t = self.t(sp - k);
                match t.toktype {
                    TOK_LOOP_START => skipping = false,
                    TOK_LOOP_END => {
                        skipping = true;
                        reducing *= 2;
                    }
                    TOK_VAR if !skipping && t.var_idx() >= VAR_X_NEWEST => {
                        reducing = 0;
                    }
                    _ => {}
                }
            }
            let vi = self.t(sp).var_idx();
            if reducing > 1
                && vi >= 0
                && let Some(v) = vars.get_mut(vi as usize)
                && v.flags & VAR_INSTANCED != 0
            {
                v.flags &= !VAR_INSTANCED;
            }
        }
        true
    }

    // -----------------------------------------------------------------------
    // Finishing the stack

    pub fn eval_buffer_size(&self) -> i32 {
        let mut sp: i32 = 0;
        let mut len: i32 = 0;
        for tok in self.live() {
            match tok.toktype & TOKEN_MASK {
                TOK_LITERAL | TOK_VAR | TOK_TT | TOK_COPY_FROM | TOK_OP | TOK_FN | TOK_VFN
                | TOK_VECTORIZE | TOK_MOVE => {
                    sp += 1;
                    sp -= tok.arity();
                }
                TOK_ASSIGN | TOK_ASSIGN_TT => {
                    sp -= tok.arity();
                    if tok.toktype & ASSIGN_KEEP_ARG != 0 {
                        sp += 1;
                    }
                    sp += tok.arity();
                }
                TOK_LOOP_START | TOK_SP_ADD => sp += tok.arity(),
                TOK_LOOP_END => sp -= tok.arity(),
                TOK_END => break,
                _ => return -1,
            }
            if sp > len {
                len = sp;
            }
        }
        len
    }

    fn move_subexpr(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let from_idx = self.subexpr_starts[from] as usize;
        let to_idx = self.subexpr_starts[to] as usize;
        let num = self.subexpr_lens[from] as usize;
        self.compact();
        let moved: Vec<Tok> = self.tokens.drain(from_idx..from_idx + num).collect();
        if from > to {
            for (k, t) in moved.into_iter().enumerate() {
                self.tokens.insert(to_idx + k, t);
            }
            let mut i = from;
            while i > to {
                self.subexpr_starts[i] = self.subexpr_starts[i - 1] + num as u8;
                self.subexpr_lens[i] = self.subexpr_lens[i - 1];
                i -= 1;
            }
            self.subexpr_starts[to] = to_idx as u8;
            self.subexpr_lens[to] = num as u8;
        } else {
            let end = to_idx + self.subexpr_lens[to] as usize - num;
            for (k, t) in moved.into_iter().enumerate() {
                self.tokens.insert(end + k, t);
            }
            for i in from..to {
                self.subexpr_starts[i] = self.subexpr_starts[i + 1] - num as u8;
                self.subexpr_lens[i] = self.subexpr_lens[i + 1];
            }
            self.subexpr_starts[to] = to_idx as u8;
            self.subexpr_lens[to] = num as u8;
        }
    }

    /// Move initialization subexpressions and constant assignments to the
    /// start, so they run only on the first evaluation (`estack_sort`).
    pub fn sort(&mut self) -> usize {
        let ns = self.num_subexpr as usize;
        let mut mv = vec![false; ns];
        self.compact();
        let n = self.tokens.len();
        for (i, m) in mv.iter_mut().enumerate() {
            let start = self.subexpr_starts[i] as usize;
            let end = start + self.subexpr_lens[i] as usize;
            let mut var_referenced = false;
            *m = true;
            for j in start..end.min(n) {
                let t = &self.tokens[j];
                let tt = t.toktype & TOKEN_MASK;
                if tt == TOK_VAR || tt == TOK_TT {
                    if t.var_idx() >= N_USER_VARS {
                        var_referenced = true;
                    } else {
                        let mut assigned = false;
                        for t2 in &self.tokens {
                            if t2.toktype & TOK_ASSIGN != 0
                                && t2.var_idx() == t.var_idx()
                                && t2.flags & VAR_HIST_IDX == 0
                            {
                                if assigned || t2.toktype & ASSIGN_CONSTANT == 0 {
                                    var_referenced = true;
                                    break;
                                }
                                assigned = true;
                            }
                        }
                    }
                } else if tt == TOK_ASSIGN || tt == TOK_ASSIGN_TT {
                    if (var_referenced || t.var_idx() >= N_USER_VARS) && t.flags & VAR_HIST_IDX == 0
                    {
                        *m = false;
                        break;
                    }
                    if t.var_idx() < N_USER_VARS {
                        let mut breaking = false;
                        let mut assigned = false;
                        for t2 in &self.tokens {
                            if t2.toktype & TOK_ASSIGN != 0 && t2.var_idx() == t.var_idx() {
                                if t.flags & VAR_HIST_IDX == 0 && assigned {
                                    *m = false;
                                    breaking = true;
                                    break;
                                }
                                assigned = true;
                            }
                        }
                        if breaking {
                            break;
                        }
                    }
                    var_referenced = false;
                }
            }
        }

        let mut init_offset = 0usize;
        if mv.iter().any(|m| *m) {
            let mut initializing = true;
            for (i, m) in mv.iter().enumerate() {
                if *m {
                    if !initializing {
                        self.move_subexpr(i, init_offset);
                    }
                    init_offset += 1;
                } else {
                    initializing = false;
                }
            }
        }
        self.init_offset = self
            .subexpr_starts
            .get(init_offset)
            .copied()
            .unwrap_or(n as u8);
        init_offset
    }

    fn find_req_src(&self, first: i32, last: i32) -> u8 {
        let mut src_req: u32 = 0;
        let mut i = last;
        while i >= first {
            let t = self.t(i);
            match t.toktype {
                TOK_VAR | TOK_VAR_NUM_INST | TOK_TT => {
                    if t.var_idx() >= VAR_X_NEWEST {
                        src_req |= 1u32.wrapping_shl((t.var_idx() - VAR_X_NEWEST) as u32);
                    }
                }
                TOK_OP if t.op_idx() == OP_NULL_COALESCE => {
                    i -= 1;
                    let j = self.substack_len(i);
                    src_req |= self.find_req_src(i - j + 1, i) as u32;
                    i -= j + self.substack_len(i - j);
                }
                _ => {}
            }
            i -= 1;
        }
        if src_req & !0x1 != 0 {
            src_req &= !0x1;
        }
        src_req as u8
    }

    /// Insert conditional evaluation tokens so subexpressions that do not
    /// depend on the updated source can be skipped (`estack_update_eval_flags`).
    pub fn update_eval_flags(&mut self, num_inputs: usize) -> u8 {
        let src_req = self.find_req_src(0, self.n() - 1);
        if self.num_subexpr == 1 {
            return src_req;
        }
        self.compact();
        if num_inputs == 1
            && !self
                .tokens
                .iter()
                .any(|t| t.toktype == TOK_ASSIGN_TT && t.var_idx() == VAR_NEXT)
        {
            return src_req;
        }
        // (the C code tests the flags of the first token here, not token i)
        let first_flags = self.tokens.first().map(|t| t.flags).unwrap_or(0);
        if !self.tokens.iter().any(|t| {
            (t.toktype & TOK_VAR != 0 || t.toktype == TOK_TT)
                && t.var_idx() >= VAR_X_NEWEST
                && first_flags & VAR_MUTED == 0
        }) {
            return src_req;
        }

        let ns = self.num_subexpr as usize;
        let mut newtoks: Vec<Tok> = (0..ns).map(|_| Tok::new(TOK_COND_EVAL)).collect();
        for i in 0..num_inputs {
            let mut subexprs: u64 = 0;
            let mut vars_implicated: u64 = 1u64 << (i as i32 + VAR_X);
            let mut updated = true;
            while updated {
                updated = false;
                for s in 0..ns {
                    let first = self.subexpr_starts[s] as i32;
                    let last = first + self.subexpr_lens[s] as i32 - 1;
                    if (subexprs >> s) & 1 != 0 {
                        continue;
                    }
                    for j in first..=last {
                        if j < self.init_offset as i32 {
                            continue;
                        }
                        let t = self.t(j);
                        let mut implicated = false;
                        match t.toktype & TOKEN_MASK {
                            TOK_VAR | TOK_VAR_NUM_INST | TOK_TT => {
                                if t.flags & VAR_MUTED == 0
                                    && (t.var_idx() == VAR_X_NEWEST
                                        || (t.var_idx() >= 0
                                            && (vars_implicated >> t.var_idx()) & 1 != 0))
                                {
                                    implicated = true;
                                }
                            }
                            TOK_LOOP_START if t.flags & REDUCE_TYPE_MASK == RT_SIGNAL => {
                                implicated = true;
                            }
                            _ => {}
                        }
                        if implicated {
                            updated = true;
                            subexprs |= 1 << s;
                            let lv = self.t(last).var_idx();
                            if lv >= 0 {
                                vars_implicated |= 1u64 << lv;
                            }
                        }
                    }
                }
            }
            for (s, nt) in newtoks.iter_mut().enumerate() {
                if (subexprs >> s) & 1 != 0 {
                    let f = nt.eval_flags() | (1 << i);
                    nt.set_eval_flags(f);
                }
            }
        }

        let mut all_inputs: u8 = 1;
        for i in 1..num_inputs {
            all_inputs |= 1 << i;
        }
        let mut last_flags = all_inputs;
        let mut last_cond: Option<i32> = None;
        let mut j = 0i32;
        for (i, nt) in newtoks.iter_mut().enumerate() {
            let flags = nt.eval_flags() as u8;
            j += self.subexpr_lens[i] as i32;
            if j <= self.init_offset as i32 {
                continue;
            }
            if flags == last_flags {
                if let Some(c) = last_cond {
                    let off = self.t(c).jump_offset() + self.subexpr_lens[i] as i32;
                    self.tm(c).set_jump_offset(off);
                }
                continue;
            }
            last_flags = flags;
            if flags == all_inputs {
                continue;
            }
            nt.set_jump_offset(self.subexpr_lens[i] as i32);
            let start = self.subexpr_starts[i] as i32;
            last_cond = self.insert(start, core::slice::from_ref(nt), ESTACK_PREPEND);
        }
        src_req
    }

    pub fn reduces_inst(&self) -> bool {
        let mut reducing = false;
        let mut input_found = false;
        for tok in self.live() {
            match tok.toktype {
                TOK_LOOP_START => {
                    if tok.flags & RT_INSTANCE != 0 {
                        reducing = true;
                    }
                }
                TOK_LOOP_END | TOK_VAR => {
                    if tok.toktype == TOK_LOOP_END && tok.flags & RT_INSTANCE != 0 {
                        reducing = false;
                    }
                    if tok.var_idx() >= VAR_X_NEWEST {
                        if !reducing {
                            return false;
                        }
                        input_found = true;
                    }
                }
                _ => {}
            }
        }
        input_found
    }
}

/// Literal value of a token of any numeric type, as a double.
pub fn lit_as_f64(t: &Tok) -> f64 {
    match t.datatype {
        INT32 => t.lit_i() as f64,
        FLT => t.lit_f() as f64,
        DBL => t.lit_d(),
        _ => 0.0,
    }
}
