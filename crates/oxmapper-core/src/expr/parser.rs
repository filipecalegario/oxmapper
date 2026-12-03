//! The parser, ported from `expr_parser.h`: Dijkstra's shunting-yard
//! algorithm producing the RPN token stack, with libmapper's type and vector
//! length rules applied as tokens move to the output stack.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::eval::{ExprCore, MANAGES_INST, REDUCES_INST};
use super::func::*;
use super::lexer::{ch, expr_lex};
use super::stack::{ESTACK_APPEND, ESTACK_PREPEND, ESTACK_TOP, EStack, lit_as_f64};
use super::token::*;
use super::value::{DBL, FLT, INT32, Type};

const STACK_SIZE: usize = 64;
const MPR_MAX_VECTOR_LEN: i32 = 128;

const OBJECT_TOKENS: u32 = TOK_VAR
    | TOK_LITERAL
    | TOK_FN
    | TOK_VFN
    | TOK_NEGATE
    | TOK_OPEN_PAREN
    | TOK_OPEN_SQUARE
    | TOK_OP_UNARY
    | TOK_TT
    | TOK_HASH;
const JOIN_TOKENS: u32 = TOK_OP
    | TOK_OP_UNARY
    | TOK_CLOSE_PAREN
    | TOK_CLOSE_SQUARE
    | TOK_CLOSE_CURLY
    | TOK_COMMA
    | TOK_COLON
    | TOK_SEMICOLON
    | TOK_FN_DOT;

struct TempVar {
    in_name: Vec<u8>,
    accum_name: Vec<u8>,
    loop_start_pos: u8,
}

/// `strncmp(name, s, strlen(s)) == 0` for a NUL terminated `name`.
fn strncmp_eq(name: &[u8], s: &[u8]) -> bool {
    name.len() >= s.len() && &name[..s.len()] == s
}

/// `_get_var_str_and_len`: the variable name ending at `last`, without a
/// leading mute underscore. Returns (start, len).
fn var_name_at(s: &[u8], last: i64) -> (usize, usize) {
    let mut idx = last;
    let mut c = ch(s, idx);
    while idx >= 0 && c != 0 && (c.is_ascii_alphanumeric() || c == b'_') {
        idx -= 1;
        if idx >= 0 {
            c = ch(s, idx);
        }
    }
    if ch(s, idx + 1) == b'_' {
        idx += 1;
    }
    ((idx + 1) as usize, (last - idx).max(0) as usize)
}

fn var_find_by_name(vars: &[Var], num_var: i32, name: &[u8]) -> i32 {
    for (i, v) in vars.iter().enumerate().take(num_var as usize) {
        if v.name.as_deref().map(|n| n.as_bytes()) == Some(name) {
            return i as i32;
        }
    }
    -1
}

macro_rules! fail {
    ($msg:expr) => {
        return Err($msg)
    };
}

macro_rules! fail_if {
    ($cond:expr, $msg:expr) => {
        if $cond {
            return Err($msg);
        }
    };
}

/// `push_vfn_token`: push a vector function, with assignment and load tokens
/// for its memory variables.
fn push_vfn_token(
    op: &mut EStack,
    out: &mut EStack,
    tok: &mut Tok,
    vars: &mut [Var],
    num_var: &mut i32,
    mv: i32,
) {
    let idx = tok.fn_idx();
    let memory = VFN_TBL[idx as usize].memory as i32;
    let mut nv = *num_var;
    *num_var += memory;
    let mut newtok = Tok::default();
    for i in 0..memory {
        newtok.toktype = TOK_ASSIGN;
        if i == 0 && idx != VFN_DIFF && idx != VFN_DIFF2 {
            newtok.toktype |= ASSIGN_KEEP_ARG;
        }
        newtok.set_var_idx(nv);
        newtok.datatype = tok.datatype;
        if let Some(v) = vars.get_mut(nv as usize) {
            v.datatype = tok.datatype;
            v.name = None;
            v.flags = VAR_ASSIGNED;
        }
        newtok.casttype = 0;
        newtok.vec_len = 1;
        newtok.flags = 0;
        newtok.set_var_vec_idx(0);
        newtok.set_var_offset(0);
        op.push(newtok.clone());
        nv += 1;
    }
    if memory > 1 {
        newtok.toktype = TOK_SP_ADD;
        newtok.set_lit_i(memory - 1);
        op.push(newtok.clone());
    } else if idx == VFN_DIFF || idx == VFN_DIFF2 {
        newtok.toktype = TOK_SP_ADD;
        newtok.set_lit_i(1);
        op.push(newtok.clone());
    }
    if VFN_TBL[idx as usize].len != 0 {
        tok.vec_len = VFN_TBL[idx as usize].len;
        tok.flags |= VEC_LEN_LOCKED;
    } else {
        tok.vec_len = 1;
    }
    op.push(tok.clone());

    // temporarily move the first argument to the operator stack so the
    // memory loads go below it
    for _ in 0..mv {
        if let Some(t) = out.pop() {
            op.push(t);
        }
    }
    nv -= memory;
    for i in 0..memory {
        newtok.toktype = TOK_VAR;
        newtok.set_var_idx(nv + i);
        newtok.flags = 0;
        out.push(newtok.clone());
    }
    for _ in 0..mv {
        if let Some(t) = op.pop() {
            out.push(t);
        }
    }
}

/// Move `n` tokens from the top of `from` to `to`.
fn move_tokens(from: &mut EStack, to: &mut EStack, n: i32) -> Result<(), &'static str> {
    for _ in 0..n {
        let t = from.pop().ok_or("stack underflow")?;
        fail_if!(to.push(t).is_none(), "stack size exceeded");
    }
    Ok(())
}

/// `expr_parser_build_stack` followed by the setup in `mpr_expr_new_from_str`.
/// On success the stack and variables are stored in `expr`.
pub fn build_stack(
    expr: &mut ExprCore,
    s: &[u8],
    src_types: &[Type],
    src_lens: &[u32],
    dst_types: &[Type],
    dst_lens: &[u32],
) -> Result<(), &'static str> {
    let num_src = src_types.len();
    let mut out = EStack::new(STACK_SIZE);
    let mut op = EStack::new(STACK_SIZE);
    let mut vars: Vec<Var> = vec![Var::default(); N_USER_VARS as usize];
    let mut lex_idx: usize = 0;
    let mut allow_toktype: u32;
    let mut assigning: bool;
    let mut is_const = true;
    let mut out_assigned: i32 = 0;
    let mut vectorizing = false;
    let mut lambda_allowed = false;
    let mut reduce_types: u8 = 0;
    let mut decorating_var = false;
    let mut vec_len_ctx: u8 = 0;
    let mut temp_vars: Vec<TempVar> = Vec::new();
    let mut num_var: i32 = 0;
    let mut tok = Tok::default();
    let mut type_hi: Type = INT32;
    let mut type_lo: Type = DBL;

    macro_rules! next_token {
        ($t:expr) => {{
            $t.toktype = TOK_UNKNOWN;
            let idx = expr_lex(s, lex_idx, &mut $t);
            fail_if!(idx == 0, "lexer error");
            lex_idx = idx;
        }};
    }

    macro_rules! check {
        ($stk:expr, $opt:expr) => {
            $stk.check_type(&mut vars, $opt)
        };
    }

    // ADD_TO_VECTOR
    macro_rules! add_to_vector {
        () => {{
            let top_tt = out.top().map(|t| t.toktype).unwrap_or(0);
            let opi = op.n() - 1;
            let mut done = false;
            if top_tt == TOK_LOOP_END {
                let l = out.t(out.n() - 2).vec_len;
                let t = op.tm(opi);
                t.vec_len = t.vec_len.wrapping_add(l);
                let a = t.fn_arity() + 1;
                t.set_fn_arity(a);
                done = true;
            } else if top_tt == TOK_LITERAL && op.t(opi).fn_arity() != 0 && out.squash() {
                let t = op.tm(opi);
                t.vec_len = t.vec_len.wrapping_add(1);
                done = true;
            }
            if !done {
                let l = out.top().map(|t| t.vec_len).unwrap_or(0);
                let t = op.tm(opi);
                t.vec_len = t.vec_len.wrapping_add(l);
                let a = t.fn_arity() + 1;
                t.set_fn_arity(a);
            }
        }};
    }

    while ch(s, lex_idx as i64) == b' ' {
        lex_idx += 1;
    }
    fail_if!(ch(s, lex_idx as i64) == 0, "no expression found");

    assigning = true;
    allow_toktype = TOK_VAR | TOK_TT | TOK_OPEN_SQUARE | TOK_OP_UNARY;

    for &t in src_types {
        if t < type_hi {
            type_hi = t;
        }
        if t > type_lo {
            type_lo = t;
        }
    }
    for &t in dst_types {
        if t < type_hi {
            type_hi = t;
        }
        if t > type_lo {
            type_lo = t;
        }
    }
    for &l in src_lens {
        if l as u8 > out.vec_len {
            out.vec_len = l as u8;
        }
    }

    // `again` is set when `tok` already holds the next token to process.
    let mut again = false;
    loop {
        if !again {
            if ch(s, lex_idx as i64) == 0 {
                fail_if!(
                    allow_toktype & TOK_LITERAL != 0 || out_assigned == 0,
                    "expression has no output assignment"
                );
                if tok.toktype == TOK_SEMICOLON {
                    break;
                }
                tok.toktype = TOK_SEMICOLON;
            } else {
                decorating_var = matches!(
                    tok.toktype,
                    TOK_VAR | TOK_CLOSE_PAREN | TOK_CLOSE_CURLY | TOK_CLOSE_SQUARE
                );
                next_token!(tok);
            }
        }
        again = false;

        if tok.toktype == TOK_LAMBDA {
            fail_if!(!lambda_allowed, "illegal token sequence");
        } else if tok.toktype & allow_toktype == 0
            && !(allow_toktype & TOK_OP != 0 && tok.toktype == TOK_VFN && tok.fn_idx() == VFN_DIFF)
        {
            fail!("illegal token sequence");
        }

        let mut tt = tok.toktype & TOKEN_MASK;

        // TOK_OP_UNARY falls through to TOK_OP, which may fall through to
        // TOK_VFN_DOT and then TOK_RFN, as in the C switch.
        if tt == TOK_OP_UNARY {
            fail_if!(
                op.n() == 0
                    && tok.op_idx() != OP_LOGICAL_NOT
                    && tok.op_idx() != OP_INCREMENT_PRE
                    && tok.op_idx() != OP_DECREMENT_PRE,
                "illegal unary operator at expr start"
            );
            tok.toktype = TOK_OP;
            tt = TOK_OP;
        }

        if tt == TOK_OP {
            if tok.op_idx() == OP_PRIME {
                let top = out.top().cloned();
                match top {
                    Some(t)
                        if (t.toktype == TOK_VAR || t.toktype == TOK_TT)
                            && t.var_idx() >= VAR_X_NEWEST =>
                    {
                        // simple derivative: x - x{-1}
                        tok.set_int32(-1);
                        out.push(tok.clone());
                        tok = t.clone();
                        tok.flags |= VAR_HIST_IDX;
                        out.push(tok.clone());
                        tok.set_op(OP_SUBTRACT);
                        out.push(tok.clone());
                        expr.update_mlen(t.var_idx(), 1);
                        continue;
                    }
                    _ => {
                        tok.toktype = TOK_VFN;
                        tok.set_fn_idx(VFN_DIFF2);
                        tt = TOK_VFN_DOT;
                    }
                }
            } else if tok.op_idx() == OP_INCREMENT_PRE || tok.op_idx() == OP_DECREMENT_PRE {
                if decorating_var {
                    let i = tok.op_idx() + 2;
                    tok.set_op_idx(i);
                    op.push(tok.clone());
                    allow_toktype = JOIN_TOKENS;
                } else {
                    fail_if!(
                        op.top().is_some_and(|t| t.toktype == TOK_OP),
                        "illegal syntax for prefix increment/decrement operator"
                    );
                    op.push(tok.clone());
                    allow_toktype = TOK_VAR;
                }
                continue;
            } else {
                while let Some(op_top) = op.top() {
                    if op_top.toktype != TOK_OP
                        || OP_TBL[op_top.op_idx() as usize].precedence
                            < OP_TBL[tok.op_idx() as usize].precedence
                    {
                        break;
                    }
                    let t = op.pop().unwrap();
                    out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
                if op_is_int_only(tok.op_idx()) {
                    fail_if!(
                        out.top().is_none_or(|t| t.datatype != INT32),
                        "operator requires integer left argument"
                    );
                    tok.flags |= TYPE_LOCKED;
                }
                op.push(tok.clone());
                allow_toktype = OBJECT_TOKENS & !TOK_OP;
                if OP_TBL[tok.op_idx() as usize].arity <= 1 {
                    allow_toktype &= !TOK_NEGATE;
                }
                continue;
            }
        }

        if tt == TOK_VFN_DOT {
            let op_top_rfn = op
                .top()
                .is_some_and(|t| t.toktype == TOK_RFN && t.fn_idx() >= RFN_HISTORY);
            if !op_top_rfn {
                if tok.fn_idx() != VFN_DIFF2 {
                    let mut newtok = Tok::default();
                    next_token!(newtok);
                    fail_if!(newtok.toktype != TOK_OPEN_PAREN, "missing open parenthesis");
                }
                let fi = tok.fn_idx() as usize;
                let memory = VFN_TBL[fi].memory as i32;
                if memory != 0 {
                    fail_if!(
                        num_var + memory >= N_USER_VARS,
                        "Maximum number of variables exceeded"
                    );
                    is_const = false;
                }
                tok.toktype = TOK_VFN;
                let first_ty = out.top().map(|t| t.datatype).unwrap_or(INT32);
                tok.datatype = first_ty;
                if tok.datatype == INT32 && !VFN_TBL[fi].int {
                    tok.datatype = FLT;
                }
                tok.set_fn_arity(VFN_TBL[fi].arity as i32);
                tok.vec_len = 1;
                let sslen = if out.n() > 0 {
                    out.substack_len(ESTACK_TOP)
                } else {
                    0
                };
                push_vfn_token(&mut op, &mut out, &mut tok, &mut vars, &mut num_var, sslen);

                tok.toktype = TOK_OPEN_PAREN;
                tok.set_fn_arity(VFN_TBL[fi].arity as i32);
                op.push(tok.clone());

                if VFN_TBL[fi].arity as i32 - VFN_TBL[fi].memory as i32 > 1 {
                    allow_toktype = OBJECT_TOKENS;
                    continue;
                }
                allow_toktype = TOK_CLOSE_PAREN;
                if fi as i32 == VFN_DIFF2 {
                    // prime notation has no parentheses, so fake one
                    tok.toktype = TOK_CLOSE_PAREN;
                } else {
                    next_token!(tok);
                    if tok.toktype != TOK_CLOSE_PAREN {
                        let ti = op.n() - 2;
                        let fidx = op.t(ti).fn_idx();
                        if fidx == VFN_MAX || fidx == VFN_MIN {
                            // overloaded: x.max(y) is max(x, y)
                            let t = op.tm(ti);
                            t.toktype = TOK_FN;
                            t.set_fn_idx(if fidx == VFN_MAX { FN_MAX } else { FN_MIN });
                            t.set_fn_arity(2);
                            let top = op.n() - 1;
                            op.tm(top).set_fn_arity(2);
                            allow_toktype = OBJECT_TOKENS;
                        } else {
                            fail!("missing close parenthesis");
                        }
                    }
                }
                again = true;
                continue;
            }
            tt = TOK_RFN;
        }

        match tt {
            TOK_LITERAL => {
                out.push(tok.clone());
                allow_toktype = JOIN_TOKENS;
            }
            TOK_VAR | TOK_TT => {
                let (vstart, vlen) = var_name_at(s, lex_idx as i64 - 1);
                let varname: Vec<u8> = s[vstart..vstart + vlen].to_vec();
                let mut found_in = None;
                let mut found_accum = None;
                for (k, tv) in temp_vars.iter().enumerate().rev() {
                    if strncmp_eq(&tv.in_name, &varname) {
                        found_in = Some(k);
                        break;
                    } else if strncmp_eq(&tv.accum_name, &varname) {
                        found_accum = Some(k);
                        break;
                    }
                }
                if let Some(k) = found_in {
                    let mut offset: i32 = -1;
                    fail_if!(
                        temp_vars[k].loop_start_pos == 0,
                        "local input variable used before lambda token"
                    );
                    let mut i = temp_vars[k].loop_start_pos as i32 + 1;
                    while i < out.n() {
                        if out.t(i).toktype <= TOK_MOVE {
                            offset += 1 - out.t(i).arity();
                        }
                        i += 1;
                    }
                    tok.toktype = TOK_COPY_FROM;
                    tok.set_cache_offset(offset);
                    let i = out.n() - 1 - offset;
                    fail_if!(i < 0, "compilation error");
                    tok.vec_len = if reduce_types & RT_VECTOR != 0 {
                        1
                    } else {
                        out.t(i).vec_len
                    };
                    let src = out.t(i);
                    tok.datatype = if src.casttype != 0 {
                        src.casttype
                    } else {
                        src.datatype
                    };
                    tok.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                    is_const = false;
                    out.push(tok.clone());
                    allow_toktype = TOK_VFN_DOT
                        | TOK_RFN
                        | TOK_OP
                        | TOK_CLOSE_PAREN
                        | TOK_CLOSE_SQUARE
                        | TOK_CLOSE_CURLY
                        | TOK_COLON;
                    if reduce_types & RT_VECTOR == 0 {
                        allow_toktype |= TOK_OPEN_SQUARE;
                    }
                    if reduce_types & RT_HISTORY == 0 {
                        allow_toktype |= TOK_OPEN_CURLY;
                    }
                    if reduce_types & RT_INSTANCE == 0 {
                        allow_toktype |= TOK_HASH;
                    }
                    continue;
                }
                if let Some(k) = found_accum {
                    fail_if!(
                        temp_vars[k].loop_start_pos == 0,
                        "local input variable used before lambda token"
                    );
                    let mut pos = temp_vars[k].loop_start_pos as i32;
                    let mut stack_offset: i32 = 0;
                    while pos < out.n() {
                        let t = out.t(pos);
                        if t.toktype == TOK_SP_ADD {
                            stack_offset += t.lit_i();
                        } else if t.toktype == TOK_LOOP_START && t.flags & RT_INSTANCE != 0 {
                            stack_offset += 1;
                        } else if t.toktype == TOK_LOOP_END && t.flags & RT_INSTANCE != 0 {
                            stack_offset -= 1;
                        } else if t.toktype < TOK_LAMBDA {
                            stack_offset += 1 - t.arity();
                        }
                        pos += 1;
                    }
                    let Some(pi) = out.peek(ESTACK_TOP - stack_offset) else {
                        fail!("compilation error")
                    };
                    tok = out.t(pi).clone();
                    tok.toktype = TOK_COPY_FROM;
                    tok.set_cache_offset(stack_offset);
                    out.push(tok.clone());
                    allow_toktype = TOK_VFN_DOT
                        | TOK_RFN
                        | TOK_OP
                        | TOK_CLOSE_PAREN
                        | TOK_CLOSE_SQUARE
                        | TOK_CLOSE_CURLY
                        | TOK_COLON;
                    continue;
                }

                let vi = tok.var_idx();
                if vi == VAR_X_NEWEST {
                    tok.datatype = type_lo;
                    tok.casttype = type_hi;
                    tok.vec_len = out.vec_len;
                    tok.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                    is_const = false;
                } else if vi >= VAR_X {
                    let slot = (vi - VAR_X) as usize;
                    fail_if!(slot >= num_src, "input slot index out of range");
                    tok.datatype = src_types[slot];
                    tok.vec_len = src_lens[slot] as u8;
                    tok.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                    is_const = false;
                } else if vi == VAR_Y {
                    tok.datatype = dst_types[0];
                    tok.vec_len = dst_lens[0] as u8;
                    tok.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                } else if vi == VAR_NOW || vi == VAR_NEXT {
                    tok.datatype = DBL;
                    tok.vec_len = 1;
                    tok.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                } else {
                    let name: &[u8] = if tok.toktype == TOK_TT && varname.len() >= 2 {
                        &varname[2..]
                    } else {
                        &varname
                    };
                    let i = var_find_by_name(&vars, num_var, name);
                    if i >= 0 {
                        tok.set_var_idx(i);
                        tok.datatype = vars[i as usize].datatype;
                        tok.vec_len = vars[i as usize].vec_len;
                        if tok.vec_len != 0 {
                            tok.flags |= VEC_LEN_LOCKED;
                        }
                    } else {
                        fail_if!(
                            num_var >= N_USER_VARS,
                            "maximum number of variables exceeded"
                        );
                        let nv = num_var as usize;
                        vars[nv] = Var {
                            name: Some(String::from_utf8_lossy(name).into_owned()),
                            datatype: type_hi,
                            vec_len: 0,
                            flags: 0,
                        };
                        tok.set_var_idx(num_var);
                        if tok.toktype == TOK_VAR {
                            let in_vec_idx = op
                                .live()
                                .iter()
                                .rev()
                                .any(|t| t.toktype == TOK_FN && t.fn_idx() == FN_VEC_IDX);
                            if in_vec_idx {
                                tok.datatype = INT32;
                                vars[nv].datatype = INT32;
                            } else {
                                tok.datatype = type_hi;
                            }
                        } else {
                            tok.datatype = DBL;
                        }
                        let n = vars[nv].name.clone().unwrap_or_default();
                        if n == "alive" || n == "muted" {
                            vars[nv].vec_len = 1;
                            tok.vec_len = 1;
                            vars[nv].datatype = INT32;
                            tok.datatype = INT32;
                            tok.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                            vars[nv].flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                            if n.starts_with('a') {
                                is_const = false;
                            }
                        } else {
                            tok.vec_len = 0;
                        }
                        num_var += 1;
                    }
                    if !assigning {
                        is_const = false;
                    }
                }
                vec_len_ctx = tok.vec_len;
                tok.set_var_vec_idx(0);
                if tok.toktype == TOK_TT {
                    tok.datatype = DBL;
                    tok.vec_len = 1;
                    tok.flags |= VEC_LEN_LOCKED;
                }
                out.push(tok.clone());

                allow_toktype = TOK_OPEN_SQUARE | TOK_OPEN_CURLY | TOK_HASH | TOK_RFN;
                if tok.var_idx() == VAR_X {
                    allow_toktype |= TOK_DOLLAR;
                }
                if assigning {
                    allow_toktype |= TOK_ASSIGN | TOK_ASSIGN_TT;
                }
                if tok.toktype == TOK_VAR {
                    allow_toktype |= TOK_VFN_DOT;
                }
                if tok.var_idx() != VAR_Y || out_assigned > 1 {
                    allow_toktype |= JOIN_TOKENS;
                }
            }
            TOK_FN | TOK_FN_DOT => {
                let dot = tok.toktype == TOK_FN_DOT;
                let fi = tok.fn_idx();
                let info = &FN_TBL[fi as usize];
                tok.datatype = if info.int {
                    INT32
                } else if info.flt {
                    FLT
                } else {
                    DBL
                };
                tok.set_fn_arity(info.arity as i32);
                tok.toktype = TOK_FN;
                op.push(tok.clone());

                let mut newtok = Tok::default();
                next_token!(newtok);
                fail_if!(newtok.toktype != TOK_OPEN_PAREN, "missing open parenthesis");
                newtok.set_fn_arity(if dot && info.arity > 1 { 2 } else { 1 });
                newtok.set_fn_idx(fi);
                op.push(newtok);

                match info.arity as i32 - dot as i32 {
                    -1 => fail!("dot function syntax requires arity > 0"),
                    0 => allow_toktype = TOK_CLOSE_PAREN,
                    _ => allow_toktype = OBJECT_TOKENS,
                }
                if fi >= FN_DEL_IDX {
                    is_const = false;
                }
            }
            TOK_VFN => {
                let fi = tok.fn_idx() as usize;
                let memory = VFN_TBL[fi].memory as i32;
                if memory != 0 {
                    fail_if!(
                        num_var + memory >= N_USER_VARS,
                        "maximum number of variables exceeded"
                    );
                    is_const = false;
                }
                tok.toktype = TOK_VFN;
                tok.datatype = type_hi;
                tok.set_fn_arity(VFN_TBL[fi].arity as i32);
                push_vfn_token(&mut op, &mut out, &mut tok, &mut vars, &mut num_var, 0);
                allow_toktype = TOK_OPEN_PAREN;
            }
            TOK_RFN => {
                let rfn_prefix = tok.fn_idx();
                if rfn_prefix >= RFN_HISTORY {
                    let rt = reduce_type_from_fn_idx(rfn_prefix);
                    fail_if!(
                        out.top().is_some_and(|t| t.toktype == TOK_LOOP_END),
                        "reduce functions may be nested but not chained"
                    );
                    fail_if!(
                        op.reduce_types() & rt != 0,
                        "nested reduce functions of the same type"
                    );
                    tok.set_fn_arity(RFN_TBL[rfn_prefix as usize].arity as i32);
                    tok.datatype = INT32;
                    op.push(tok.clone());
                    allow_toktype = TOK_RFN | TOK_VFN_DOT;
                    let sslen = out.substack_len(ESTACK_TOP);
                    match rt {
                        RT_HISTORY => {
                            let (mut y_ref, mut x_ref) = (false, false);
                            let mut len = sslen;
                            next_token!(tok);
                            fail_if!(tok.toktype != TOK_OPEN_PAREN, "missing open parenthesis");
                            next_token!(tok);
                            fail_if!(
                                tok.toktype != TOK_LITERAL || tok.datatype != INT32,
                                "'history' must be followed by integer argument"
                            );
                            let lit_val = tok.lit_i().wrapping_abs();
                            let mut i = 0;
                            while i < len {
                                let mut idx = out.n() - 1 - i;
                                while out.t(idx).toktype == TOK_COPY_FROM {
                                    // a non-positive offset would loop forever (it does in C)
                                    fail_if!(out.t(idx).cache_offset() < 0, "compilation error");
                                    idx -= out.t(idx).cache_offset() + 1;
                                    fail_if!(idx < 0, "compilation error");
                                }
                                let t = out.t(idx);
                                len += t.arity();
                                i += 1;
                                if t.toktype != TOK_VAR && t.toktype != TOK_TT {
                                    continue;
                                }
                                if t.var_idx() == VAR_Y {
                                    y_ref = true;
                                    break;
                                } else if t.var_idx() >= VAR_X_NEWEST {
                                    x_ref = true;
                                }
                            }
                            let top = op.n() - 1;
                            if y_ref && x_ref {
                                fail!("mixed history reduce is ambiguous");
                            } else if y_ref {
                                op.tm(top).set_reduce_start(lit_val);
                                op.tm(top).set_reduce_stop(1);
                            } else if x_ref {
                                op.tm(top).set_reduce_start(lit_val - 1);
                                op.tm(top).set_reduce_stop(0);
                            } else {
                                fail!("history reduce requires reference to 'x' or 'y'");
                            }
                            let rs = op.t(top).reduce_start();
                            for i in 0..sslen {
                                let t = out.t(out.n() - 1 - i);
                                if t.toktype != TOK_VAR {
                                    continue;
                                }
                                let vi = t.var_idx();
                                expr.update_mlen(vi, rs as u32);
                            }
                            next_token!(tok);
                            fail_if!(tok.toktype != TOK_CLOSE_PAREN, "missing close parenthesis");
                        }
                        RT_INSTANCE => {
                            let mut v_ref = false;
                            let mut len = sslen;
                            let mut i = 0;
                            while i < len {
                                let mut idx = out.n() - 1 - i;
                                while out.t(idx).toktype == TOK_COPY_FROM {
                                    // a non-positive offset would loop forever (it does in C)
                                    fail_if!(out.t(idx).cache_offset() < 0, "compilation error");
                                    idx -= out.t(idx).cache_offset() + 1;
                                    fail_if!(idx <= 0, "compilation error");
                                }
                                let t = out.t(idx);
                                len += t.arity();
                                i += 1;
                                if t.toktype != TOK_VAR && t.toktype != TOK_TT {
                                    continue;
                                }
                                if t.var_idx() >= VAR_Y {
                                    v_ref = true;
                                    break;
                                }
                            }
                            fail_if!(!v_ref, "instance reduce requires reference to 'x' or 'y'");
                        }
                        RT_SIGNAL => {
                            let mut x_ref = false;
                            for i in 0..sslen {
                                let idx = out.n() - 1 - i;
                                let ovl = out.vec_len;
                                let t = out.tm(idx);
                                if t.toktype != TOK_VAR && t.toktype != TOK_TT {
                                    continue;
                                }
                                if t.var_idx() == VAR_X {
                                    x_ref = true;
                                    if t.toktype == TOK_VAR {
                                        t.vec_len = ovl;
                                    }
                                }
                            }
                            fail_if!(!x_ref, "signal reduce requires reference to input 'x'");
                            if type_hi != type_lo {
                                let top = out.n() - 1;
                                if out.t(top).toktype == TOK_VAR {
                                    out.tm(top).datatype = type_hi;
                                }
                                for i in (0..sslen).rev() {
                                    let idx = out.n() - 1 - i;
                                    let t = out.tm(idx);
                                    if t.toktype != TOK_VAR || t.var_idx() < VAR_Y {
                                        continue;
                                    }
                                    t.datatype = type_lo;
                                    t.casttype = type_hi;
                                    fail_if!(check!(out, true).is_none(), "type check error");
                                }
                                fail_if!(check!(out, false).is_none(), "type check error");
                            }
                        }
                        RT_VECTOR => {
                            let mut vec_len: u8 = 0;
                            for i in 0..sslen {
                                let idx = out.n() - 1 - i;
                                let t = out.tm(idx);
                                if t.toktype != TOK_VAR && t.toktype != TOK_COPY_FROM {
                                    continue;
                                }
                                if t.vec_len > vec_len {
                                    vec_len = t.vec_len;
                                }
                                t.vec_len = 1;
                                t.flags |= VEC_LEN_LOCKED;
                            }
                            let top = op.n() - 1;
                            let use_var_len = RT_SIGNAL & op.reduce_types() != 0;
                            let t = op.tm(top);
                            t.set_reduce_start(0);
                            t.set_reduce_stop(vec_len as i32);
                            if use_var_len {
                                t.flags |= USE_VAR_LEN;
                            }
                        }
                        _ => fail!("unhandled reduce function identifier"),
                    }
                    continue;
                }

                let mut newtok = Tok::default();
                next_token!(newtok);
                fail_if!(newtok.toktype != TOK_OPEN_PAREN, "missing open parenthesis");
                let Some(op_top) = op.top().cloned() else {
                    fail!("missing reduce function prefix")
                };
                let mut newtok = op_top.clone();
                let rt = reduce_type_from_fn_idx(op_top.fn_idx());
                fail_if!(rt == RT_UNKNOWN, "missing reduce function prefix");
                newtok.flags |= rt;
                op.pop();
                let rfn = tok.fn_idx();
                if rfn == RFN_COUNT {
                    let mut idx = out.n() - 1;
                    fail_if!(rt != RT_INSTANCE, "count() requires 'instance' prefix");
                    while out.t(idx).toktype == TOK_COPY_FROM {
                        // a non-positive offset would loop forever (it does in C)
                        fail_if!(out.t(idx).cache_offset() < 0, "compilation error");
                        idx -= out.t(idx).cache_offset() + 1;
                        fail_if!(idx <= 0, "compilation error");
                    }
                    if out.t(idx).toktype == TOK_VAR {
                        if idx != out.n() - 1 {
                            out.cpy_tok(ESTACK_TOP, idx);
                        }
                        let top = out.n() - 1;
                        out.tm(top).toktype = TOK_VAR_NUM_INST;
                        out.tm(top).datatype = INT32;
                        allow_toktype = JOIN_TOKENS;
                        let mut nt = Tok::default();
                        next_token!(nt);
                        fail_if!(nt.toktype != TOK_CLOSE_PAREN, "missing close parenthesis");
                        continue;
                    }
                } else if rfn == RFN_NEWEST {
                    fail_if!(rt != RT_SIGNAL, "newest() requires 'signal' prefix");
                    let ovl = out.vec_len;
                    let top = out.n() - 1;
                    let t = out.tm(top);
                    t.set_var_idx(VAR_X_NEWEST);
                    if t.flags & TYPE_LOCKED == 0 {
                        t.datatype = type_lo;
                    }
                    if t.datatype != type_hi {
                        t.casttype = type_hi;
                    }
                    if t.flags & VEC_LEN_LOCKED == 0 {
                        t.vec_len = ovl;
                    }
                    t.flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                    is_const = false;
                    allow_toktype = JOIN_TOKENS;
                    let mut nt = Tok::default();
                    next_token!(nt);
                    fail_if!(nt.toktype != TOK_CLOSE_PAREN, "missing close parenthesis");
                    continue;
                }

                let mut sslen = out.substack_len(ESTACK_TOP);
                let three = matches!(rfn, RFN_MEAN | RFN_CENTER | RFN_SIZE);
                let pre = if three { 3 } else { 2 };
                fail_if!(out.n() as usize + pre > STACK_SIZE, "stack size exceeded");

                let mut idx = out.n() - 1;
                while out.t(idx).toktype == TOK_COPY_FROM {
                    // a non-positive offset would loop forever (it does in C)
                    fail_if!(out.t(idx).cache_offset() < 0, "compilation error");
                    idx -= out.t(idx).cache_offset() + 1;
                    fail_if!(idx <= 0 || idx >= out.n(), "compilation error");
                }

                if rfn == RFN_REDUCE {
                    reduce_types |= newtok.flags & REDUCE_TYPE_MASK;
                    newtok.toktype = TOK_REDUCING;
                    op.push(newtok.clone());
                    tok.toktype = TOK_OPEN_PAREN;
                    tok.set_fn_arity(0);
                    op.push(tok.clone());
                }

                if out.top().is_some_and(|t| t.toktype == TOK_COPY_FROM)
                    && out.t(idx).toktype != TOK_VAR
                {
                    sslen = out.substack_len(idx);
                    fail_if!(
                        out.n() as usize + sslen as usize + pre > STACK_SIZE,
                        "stack size exceeded"
                    );
                    for i in 0..sslen {
                        let t = out.t(idx - i).clone();
                        op.push(t);
                    }
                    out.pop();
                } else {
                    let mut ar = if three { 2 } else { 1 };
                    if rt == RT_INSTANCE {
                        ar += 1;
                    }
                    for _ in 0..sslen {
                        let mut t = out.pop().ok_or("stack underflow")?;
                        if t.toktype == TOK_COPY_FROM {
                            let c = t.cache_offset() + ar;
                            t.set_cache_offset(c);
                        }
                        op.push(t);
                    }
                }

                tok = newtok.clone();
                tok.toktype = TOK_LOOP_START;
                if rfn == RFN_REDUCE {
                    op.push(tok.clone());
                } else {
                    out.push(tok.clone());
                }

                if rfn == RFN_REDUCE {
                    fail_if!(
                        num_var >= N_USER_VARS,
                        "maximum number of variables exceeded"
                    );
                    next_token!(tok);
                    fail_if!(
                        tok.toktype != TOK_VAR,
                        "'reduce()' requires variable arguments"
                    );
                    let (st, l) = var_name_at(s, lex_idx as i64 - 1);
                    let in_name = s[st..st + l].to_vec();
                    next_token!(tok);
                    fail_if!(tok.toktype != TOK_COMMA, "missing comma");
                    next_token!(tok);
                    fail_if!(
                        tok.toktype != TOK_VAR,
                        "'reduce()' requires variable arguments"
                    );
                    let (st, l) = var_name_at(s, lex_idx as i64 - 1);
                    let accum_name = s[st..st + l].to_vec();
                    temp_vars.push(TempVar {
                        in_name,
                        accum_name,
                        loop_start_pos: 0,
                    });

                    next_token!(tok);
                    if tok.toktype & TOKEN_MASK == TOK_ASSIGN {
                        lambda_allowed = true;
                    } else if tok.toktype == TOK_LAMBDA {
                        tok.set_int32(0);
                        tok.vec_len = 1;
                        out.push(tok.clone());
                        sslen += 1;
                        for _ in 0..sslen {
                            let t = op.pop().ok_or("stack underflow")?;
                            let Some(pos) = out.push(t) else {
                                fail!("stack size exceeded")
                            };
                            if out.t(pos).toktype == TOK_LOOP_START {
                                temp_vars.last_mut().unwrap().loop_start_pos = (out.n() - 1) as u8;
                            }
                        }
                    } else {
                        fail!("'reduce()' missing lambda operator '->'");
                    }
                    allow_toktype = OBJECT_TOKENS;
                    continue;
                } else if rfn == RFN_CONCAT {
                    let t_top = op.top().cloned().ok_or("compilation error")?;
                    let mut nt = Tok::default();
                    next_token!(nt);
                    fail_if!(
                        nt.toktype != TOK_LITERAL || nt.datatype != INT32,
                        "concat() requires an integer argument"
                    );
                    fail_if!(
                        nt.lit_i() <= 1 || nt.lit_i() > 64,
                        "concat() max size must be between 2 and 64"
                    );
                    out.update_vec_len(nt.lit_i() as u8);
                    tok.vec_len = 0;
                    tok.datatype = if t_top.casttype != 0 {
                        t_top.casttype
                    } else {
                        t_top.datatype
                    };
                    for i in 0..sslen {
                        if let Some(pi) = op.peek(ESTACK_TOP - i)
                            && op.t(pi).toktype == TOK_VAR
                        {
                            op.tm(pi).vec_len = 0;
                        }
                    }
                    out.push_int(0, 0, VEC_LEN_LOCKED);
                    out.push_int(nt.lit_i(), 1, 0);
                    tok.flags |= VEC_LEN_LOCKED;
                }

                match rfn {
                    RFN_CENTER | RFN_MAX | RFN_SIZE => {
                        tok.toktype = TOK_LITERAL;
                        tok.flags = CONST_MINVAL;
                        out.push(tok.clone());
                        if rfn != RFN_MAX {
                            tok.toktype = TOK_LITERAL;
                            tok.flags = CONST_MAXVAL;
                            out.push(tok.clone());
                        }
                    }
                    RFN_MIN => {
                        tok.toktype = TOK_LITERAL;
                        tok.flags = CONST_MAXVAL;
                        out.push(tok.clone());
                    }
                    RFN_ALL | RFN_ANY | RFN_COUNT | RFN_MEAN | RFN_SUM | RFN_PRODUCT => {
                        out.push_int((rfn == RFN_ALL || rfn == RFN_PRODUCT) as i32, 1, 0);
                        if rfn == RFN_COUNT || rfn == RFN_MEAN {
                            out.push_int((rfn == RFN_COUNT) as i32, 1, 0);
                        }
                    }
                    _ => {}
                }

                for _ in 0..sslen {
                    let t = op.pop().ok_or("stack underflow")?;
                    out.push(t);
                }
                fail_if!(op.n() == 0, "no tokens remaining on operator stack");

                if RFN_TBL[rfn as usize].op != OP_UNKNOWN {
                    tok.set_op(RFN_TBL[rfn as usize].op);
                    out.push(tok.clone());
                    fail_if!(check!(out, false).is_none(), "type check error");
                }
                if RFN_TBL[rfn as usize].vfn != VFN_UNKNOWN {
                    let vfn = RFN_TBL[rfn as usize].vfn;
                    tok.toktype = TOK_VFN;
                    tok.set_fn_idx(vfn);
                    if vfn == VFN_MAX || vfn == VFN_MIN {
                        tok.toktype = TOK_FN;
                        let f = if vfn == VFN_MAX { FN_MAX } else { FN_MIN };
                        tok.set_fn_idx(f);
                        tok.set_fn_arity(FN_TBL[f as usize].arity as i32);
                    } else {
                        tok.set_fn_arity(VFN_TBL[vfn as usize].arity as i32);
                    }
                    let top = out.top().cloned().ok_or("compilation error")?;
                    tok.datatype = top.datatype;
                    tok.vec_len = top.vec_len;
                    out.push(tok.clone());
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
                let top = out.top().cloned().ok_or("compilation error")?;
                newtok.datatype = top.datatype;
                newtok.vec_len = top.vec_len;

                let wide = matches!(rfn, RFN_CENTER | RFN_MEAN | RFN_SIZE | RFN_CONCAT);
                if wide {
                    tok.toktype = TOK_SP_ADD;
                    tok.set_lit_i(1);
                    out.push(tok.clone());
                }

                tok = newtok.clone();
                tok.toktype = TOK_LOOP_END;
                if wide {
                    tok.set_branch_offset(2 + sslen);
                    tok.set_cache_offset(2);
                } else {
                    tok.set_branch_offset(1 + sslen);
                    tok.set_cache_offset(1);
                }
                out.push(tok.clone());

                if rfn == RFN_CENTER {
                    tok.set_op(OP_ADD);
                    op.push(tok.clone());
                    let t = op.pop().unwrap();
                    out.push(t);
                    tok.set_flt(0.5);
                    tok.flags &= !CONST_SPECIAL;
                    out.push(tok.clone());
                    tok.set_op(OP_MULTIPLY);
                    out.push(tok.clone());
                    fail_if!(check!(out, false).is_none(), "type check error");
                } else if rfn == RFN_MEAN {
                    tok.set_op(OP_DIVIDE);
                    out.push(tok.clone());
                    fail_if!(check!(out, false).is_none(), "type check error");
                } else if rfn == RFN_SIZE {
                    tok.set_op(OP_SUBTRACT);
                    out.push(tok.clone());
                    fail_if!(check!(out, false).is_none(), "type check error");
                } else if rfn == RFN_CONCAT {
                    tok.toktype = TOK_SP_ADD;
                    tok.set_lit_i(-1);
                    out.push(tok.clone());
                }
                next_token!(tok);
                fail_if!(tok.toktype != TOK_CLOSE_PAREN, "missing close parenthesis");
                allow_toktype = JOIN_TOKENS;
                if rfn == RFN_CONCAT {
                    allow_toktype |= TOK_VFN_DOT;
                }
            }
            TOK_LAMBDA => {
                while op.top().is_some_and(|t| t.toktype != TOK_OPEN_PAREN) {
                    let t = op.pop().unwrap();
                    out.push(t);
                    let Some(ot) = check!(out, true) else {
                        fail!("type check error")
                    };
                    if out.t(ot).toktype == TOK_LOOP_START
                        && let Some(tv) = temp_vars.last_mut()
                    {
                        tv.loop_start_pos = (out.n() - 1) as u8;
                    }
                }
                fail_if!(op.n() == 0, "unmatched parentheses");
                lambda_allowed = false;
                allow_toktype = OBJECT_TOKENS;
            }
            TOK_OPEN_PAREN => {
                let t = op.top();
                let mut arity = 1;
                if let Some(t) = t
                    && t.toktype == TOK_VFN
                {
                    arity += VFN_TBL[t.fn_idx() as usize].memory as i32;
                }
                let fi = match t {
                    Some(t) if t.toktype == TOK_FN || t.toktype == TOK_VFN => t.fn_idx(),
                    _ => FN_UNKNOWN,
                };
                tok.set_fn_arity(arity);
                tok.set_fn_idx(fi);
                op.push(tok.clone());
                allow_toktype = OBJECT_TOKENS;
            }
            TOK_CLOSE_CURLY | TOK_CLOSE_PAREN | TOK_CLOSE_SQUARE => {
                while let Some(op_top) = op.top() {
                    if op_top.toktype == TOK_OPEN_PAREN || op_top.toktype == TOK_VECTORIZE {
                        break;
                    }
                    let t = op.pop().unwrap();
                    out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
                fail_if!(
                    op.n() == 0,
                    "unmatched parentheses, brackets, or misplaced comma"
                );

                if op.top().unwrap().toktype == TOK_VECTORIZE {
                    let top = op.n() - 1;
                    op.tm(top).flags |= VEC_LEN_LOCKED;
                    add_to_vector!();
                    out.lock_vec_len();
                    if op.t(top).fn_arity() > 1 {
                        let t = op.pop().unwrap();
                        out.push(t);
                        fail_if!(check!(out, true).is_none(), "type check error");
                    } else {
                        op.pop();
                    }
                    vectorizing = false;
                    allow_toktype = TOK_OP
                        | TOK_CLOSE_PAREN
                        | TOK_CLOSE_CURLY
                        | TOK_COMMA
                        | TOK_COLON
                        | TOK_SEMICOLON
                        | TOK_VFN_DOT;
                    if assigning {
                        allow_toktype |= TOK_ASSIGN | TOK_ASSIGN_TT;
                    }
                    continue;
                }

                let arity = op.top().unwrap().fn_arity();
                op.pop();

                allow_toktype = JOIN_TOKENS | TOK_VFN_DOT | TOK_RFN;
                if assigning {
                    allow_toktype |= TOK_ASSIGN | TOK_ASSIGN_TT;
                }
                if op.n() == 0 {
                    continue;
                }

                let op_top = op.top().unwrap().clone();
                if op_top.toktype == TOK_FN {
                    let fidx = op_top.fn_idx();
                    if fidx == FN_SIG_IDX {
                        let ti = out.n() - 1;
                        let (top, top_m1) = (out.t(ti).clone(), out.t(ti - 1).clone());
                        fail_if!(
                            top.toktype != TOK_VAR || top.var_idx() != VAR_X,
                            "signal index used on incompatible token"
                        );
                        fail_if!(top.flags & VAR_SIG_IDX != 0, "signal index already set");
                        if top_m1.toktype == TOK_LITERAL {
                            fail_if!(top_m1.datatype != INT32, "signal index must be an integer");
                            let n = num_src as i32;
                            let mut sig_idx = top_m1.lit_i().wrapping_rem(n);
                            if sig_idx < 0 {
                                sig_idx += n;
                            }
                            out.tm(ti).set_var_idx(sig_idx + VAR_X);
                            out.cpy_tok(ESTACK_TOP - 1, ESTACK_TOP);
                            out.pop();
                        } else {
                            out.tm(ti).flags |= VAR_SIG_IDX;
                            if top_m1.datatype != INT32 {
                                out.tm(ti - 1).casttype = INT32;
                            }
                            if type_hi != type_lo {
                                out.tm(ti).datatype = type_lo;
                                out.tm(ti).casttype = type_hi;
                            }
                        }
                        op.pop();
                        // the C code keeps reading the old top slot
                        let top = out.tokens[ti as usize].clone();
                        if top.flags & VAR_VEC_IDX == 0 && top.var_vec_idx() == 0 {
                            allow_toktype |= TOK_OPEN_SQUARE;
                        }
                        if top.flags & VAR_HIST_IDX == 0 {
                            allow_toktype |= TOK_OPEN_CURLY;
                        }
                        if top.flags & VAR_INST_IDX == 0 {
                            allow_toktype |= TOK_HASH;
                        }
                    } else if fidx == FN_DEL_IDX {
                        let mut buffer_size: i32 = 0;
                        let mut t = out.top().cloned().ok_or("delay on non-variable token")?;
                        let mut skip_rest = false;
                        match arity {
                            1 | 2 => {
                                if arity == 2 {
                                    fail_if!(t.toktype != TOK_LITERAL, "non-constant max history");
                                    buffer_size = lit_as_f64(&t) as i32;
                                    fail_if!(
                                        buffer_size < 0,
                                        "negative history buffer size detected"
                                    );
                                    out.pop();
                                    t = out.top().cloned().ok_or("delay on non-variable token")?;
                                    buffer_size = -buffer_size;
                                }
                                fail_if!(
                                    t.toktype != TOK_VAR && t.toktype != TOK_TT,
                                    "delay on non-variable token"
                                );
                                let ti = out.n() - 2;
                                fail_if!(ti < 0, "delay on non-variable token");
                                let tm1 = out.t(ti).clone();
                                if buffer_size == 0 {
                                    fail_if!(
                                        tm1.toktype != TOK_LITERAL,
                                        "variable history indices must include maximum value"
                                    );
                                    buffer_size = -(libm::ceil(lit_as_f64(&tm1)) as i32);
                                    fail_if!(
                                        !(0..=MAX_HIST_SIZE).contains(&buffer_size),
                                        "illegal history index"
                                    );
                                }
                                if buffer_size == 0 {
                                    // remove zero delay
                                    out.cpy_tok(ESTACK_TOP - 1, ESTACK_TOP);
                                    out.pop();
                                    op.pop();
                                    skip_rest = true;
                                }
                                if !skip_rest {
                                    let top = out.n() - 1;
                                    let vi = out.t(top).var_idx();
                                    expr.update_mlen(vi, buffer_size as u32);
                                    out.tm(top).flags |= VAR_HIST_IDX;
                                    if assigning {
                                        out.tm(top - 1).flags |= TYPE_LOCKED | VEC_LEN_LOCKED;
                                    }
                                    op.pop();
                                }
                            }
                            _ => fail!("illegal arity for variable delay"),
                        }
                        let t = out.top().cloned().ok_or("compilation error")?;
                        if t.flags & VAR_SIG_IDX == 0 && t.var_idx() == VAR_X {
                            allow_toktype |= TOK_DOLLAR;
                        }
                        if t.flags & VAR_VEC_IDX == 0 && t.var_vec_idx() == 0 {
                            allow_toktype |= TOK_OPEN_SQUARE;
                        }
                        if t.flags & VAR_INST_IDX == 0 {
                            allow_toktype |= TOK_HASH;
                        }
                    } else if fidx == FN_VEC_IDX {
                        let mut ti = out.n() - 1;
                        fail_if!(arity != 1, "vector index arity != 1");
                        fail_if!(
                            out.t(ti).toktype != TOK_VAR,
                            "missing variable for vector indexing"
                        );
                        out.tm(ti).flags |= VAR_VEC_IDX;
                        op.pop();
                        let top_m1 = out.t(ti - 1).clone();
                        let top = out.t(ti).clone();
                        if top_m1.toktype == TOK_LITERAL && top.toktype == TOK_VAR {
                            let vi = top.var_idx();
                            let user_len = if (0..N_USER_VARS).contains(&vi) {
                                vars[vi as usize].vec_len
                            } else {
                                0
                            };
                            if vi == VAR_Y || vi >= VAR_X || user_len != 0 {
                                if top_m1.datatype == INT32 {
                                    let vec_len = if vi == VAR_Y {
                                        dst_lens[0] as i32
                                    } else if vi >= VAR_X {
                                        src_lens[(vi - VAR_X) as usize] as i32
                                    } else {
                                        user_len as i32
                                    };
                                    let mut vec_idx = top_m1.lit_i().wrapping_rem(vec_len.max(1));
                                    if vec_idx < 0 {
                                        vec_idx += vec_len;
                                    }
                                    let t = out.tm(ti);
                                    t.set_var_vec_idx(vec_idx);
                                    t.flags &= !VAR_VEC_IDX;
                                    out.cpy_tok(ESTACK_TOP - 1, ESTACK_TOP);
                                    out.pop();
                                    ti -= 1;
                                }
                            } else if vi != VAR_X_NEWEST && (0..N_USER_VARS).contains(&vi) {
                                let vec_len = vars[vi as usize].vec_len as i32;
                                let vec_idx = match top_m1.datatype {
                                    INT32 => top_m1.lit_i(),
                                    FLT => libm::ceilf(top_m1.lit_f()) as i32,
                                    _ => libm::ceil(top_m1.lit_d()) as i32,
                                };
                                fail_if!(
                                    vec_idx + 1 > MPR_MAX_VECTOR_LEN,
                                    "vector index exceeds maximum vector length"
                                );
                                if vec_idx >= vec_len {
                                    vars[vi as usize].vec_len = (vec_idx + 1) as u8;
                                }
                            }
                        }
                        let t = out.tm(ti);
                        t.vec_len = 1;
                        t.flags |= VEC_LEN_LOCKED;
                        let t = t.clone();
                        if t.flags & VAR_SIG_IDX == 0 && t.var_idx() == VAR_X {
                            allow_toktype |= TOK_DOLLAR;
                        }
                        if t.flags & VAR_HIST_IDX == 0 {
                            allow_toktype |= TOK_OPEN_CURLY;
                        }
                        if t.flags & VAR_INST_IDX == 0 {
                            allow_toktype |= TOK_HASH;
                        }
                        // as in C, this branch skips the KEEP_ARG check below
                        continue;
                    } else if fidx == FN_INST_IDX {
                        let ti = out.n() - 1;
                        fail_if!(
                            out.t(ti).toktype != TOK_VAR,
                            "instance index used on incompatible token"
                        );
                        out.tm(ti).flags |= VAR_INST_IDX;
                        op.pop();
                        let t = out.t(ti).clone();
                        if t.flags & VAR_SIG_IDX == 0 && t.var_idx() == VAR_X {
                            allow_toktype |= TOK_DOLLAR;
                        }
                        if t.flags & VAR_HIST_IDX == 0 {
                            allow_toktype |= TOK_OPEN_CURLY;
                        }
                        if t.flags & VAR_VEC_IDX == 0 {
                            allow_toktype |= TOK_OPEN_SQUARE;
                        }
                    } else if fidx == FN_PERIODIC {
                        let mut nt = Tok::new(TOK_TT);
                        nt.set_var_idx(VAR_NOW);
                        nt.datatype = DBL;
                        nt.vec_len = 1;
                        nt.flags = TYPE_LOCKED;
                        out.push(nt);
                        let mut t = op.pop().unwrap();
                        t.set_fn_arity(3);
                        out.push(t);
                    } else {
                        if arity != FN_TBL[fidx as usize].arity as i32 {
                            fail_if!(arity != 1, "function arity mismatch");
                            let top = op.n() - 1;
                            if fidx == FN_MIN {
                                op.tm(top).toktype = TOK_VFN;
                                op.tm(top).set_fn_idx(VFN_MIN);
                            } else if fidx == FN_MAX {
                                op.tm(top).toktype = TOK_VFN;
                                op.tm(top).set_fn_idx(VFN_MAX);
                            } else {
                                fail!("function arity mismatch");
                            }
                        }
                        let t = op.pop().unwrap();
                        out.push(t);
                        fail_if!(check!(out, true).is_none(), "type check error");
                    }
                } else if op_top.toktype == TOK_VFN {
                    let t = op.pop().unwrap();
                    fail_if!(
                        arity != VFN_TBL[t.fn_idx() as usize].arity as i32,
                        "vector function arity mismatch"
                    );
                    let memory = VFN_TBL[t.fn_idx() as usize].memory as i32;
                    out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                    if memory != 0 {
                        let ti = out.n() - 1;
                        if op.top().is_some_and(|t| t.toktype == TOK_SP_ADD) {
                            let t = op.pop().unwrap();
                            out.push(t);
                        }
                        for _ in 0..memory {
                            let mut tmp = op
                                .pop()
                                .ok_or("vector function missing memory assignment tokens")?;
                            fail_if!(
                                tmp.toktype & TOK_ASSIGN == 0,
                                "vector function missing memory assignment tokens"
                            );
                            let (dt, vl) = (out.t(ti).datatype, out.t(ti).vec_len);
                            tmp.datatype = dt;
                            tmp.vec_len = vl;
                            let tvi = tmp.var_idx();
                            out.push(tmp);
                            if let Some(v) = vars.get_mut(tvi as usize) {
                                v.datatype = dt;
                                v.vec_len = vl;
                            }
                            let mut j = out.n() - 2;
                            while j >= 0 {
                                let t2 = out.tm(j);
                                if t2.toktype == TOK_VAR && t2.var_idx() == tvi {
                                    t2.datatype = dt;
                                    t2.vec_len = vl;
                                }
                                j -= 1;
                            }
                        }
                    }
                } else if op_top.toktype == TOK_REDUCING {
                    let vc = temp_vars.pop().ok_or("compilation error")?;
                    let cache_pos = vc.loop_start_pos as i32;
                    let t = out.t(cache_pos).clone();
                    fail_if!(t.toktype != TOK_LOOP_START, "compilation error");
                    tok.toktype = TOK_MOVE;
                    tok.set_cache_offset(if t.flags & RT_INSTANCE != 0 { 3 } else { 2 });
                    tok.datatype = if t.casttype != 0 {
                        t.casttype
                    } else {
                        t.datatype
                    };
                    out.push(tok.clone());
                    let t = op.pop().unwrap();
                    tok.toktype = TOK_LOOP_END;
                    tok.flags |= t.flags;
                    tok.set_branch_offset(out.n() - 1 - cache_pos);
                    tok.set_cache_offset(-1);
                    tok.set_reduce_start(t.reduce_start());
                    tok.set_reduce_stop(t.reduce_stop());
                    out.push(tok.clone());
                    reduce_types &= !(tok.flags & REDUCE_TYPE_MASK);
                }
                if op.top().is_some_and(|t| {
                    t.toktype & TOK_ASSIGN != 0 && t.toktype & ASSIGN_KEEP_ARG != 0
                }) {
                    let t = op.pop().unwrap();
                    out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
            }
            TOK_COMMA => {
                while op
                    .top()
                    .is_some_and(|t| t.toktype != TOK_OPEN_PAREN && t.toktype != TOK_VECTORIZE)
                {
                    let t = op.pop().unwrap();
                    out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
                fail_if!(op.n() == 0, "no tokens on operator stack");
                if op.top().unwrap().toktype == TOK_VECTORIZE {
                    add_to_vector!();
                } else {
                    let top = op.n() - 1;
                    fail_if!(op.t(top).fn_idx() == FN_UNKNOWN, "misplaced comma");
                    let a = op.t(top).fn_arity() + 1;
                    op.tm(top).set_fn_arity(a);
                }
                allow_toktype = OBJECT_TOKENS;
            }
            TOK_COLON => {
                while op.top().is_some_and(|t| {
                    !(t.toktype == TOK_OP && t.op_idx() == OP_IF)
                        && !(t.toktype == TOK_FN && t.fn_idx() == FN_VEC_IDX)
                }) {
                    let t = op.pop().unwrap();
                    out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
                fail_if!(op.n() == 0, "unmatched colon");
                if op.top().unwrap().toktype == TOK_FN {
                    // index range A:B
                    op.pop();
                    out.pop();
                    fail_if!(
                        out.top().is_none_or(|t| t.toktype != TOK_VAR),
                        "variable not found for colon indexing"
                    );
                    let v = out.pop().unwrap();
                    op.push(v);
                    let left = out
                        .top()
                        .cloned()
                        .ok_or("non-integer left vector index used with colon")?;
                    fail_if!(
                        left.toktype != TOK_LITERAL || left.datatype != INT32,
                        "non-integer left vector index used with colon"
                    );
                    let top = op.n() - 1;
                    op.tm(top).set_var_vec_idx(left.lit_i());
                    out.pop();
                    let v = op.pop().unwrap();
                    out.push(v);
                    let Some(ot) = check!(out, true) else {
                        fail!("type check error")
                    };
                    next_token!(tok);
                    fail_if!(
                        tok.toktype != TOK_LITERAL || tok.datatype != INT32,
                        "non-integer right vector index used with colon"
                    );
                    let vidx = out.t(ot).var_vec_idx();
                    let mut l = tok.lit_i() - vidx + 1;
                    if tok.lit_i() < vidx {
                        l += vec_len_ctx as i32;
                    }
                    let t = out.tm(ot);
                    t.vec_len = l as u8;
                    t.flags |= VEC_LEN_LOCKED;
                    next_token!(tok);
                    fail_if!(tok.toktype != TOK_CLOSE_SQUARE, "unmatched bracket");
                    allow_toktype = JOIN_TOKENS | TOK_VFN_DOT | TOK_RFN;
                    if assigning {
                        allow_toktype |= TOK_ASSIGN | TOK_ASSIGN_TT;
                    }
                    continue;
                }
                let top = op.n() - 1;
                op.tm(top).set_op_idx(OP_IF_THEN_ELSE);
                op.tm(top).set_op_arity(3);
                allow_toktype = OBJECT_TOKENS;
            }
            TOK_SEMICOLON => {
                let mut out_top = if out.n() > 0 { Some(out.n() - 1) } else { None };
                while op.top().is_some_and(|t| t.toktype < TOK_ASSIGN) {
                    fail_if!(
                        op.top().unwrap().toktype == TOK_OPEN_PAREN,
                        "unmatched parentheses or misplaced comma"
                    );
                    let t = op.pop().unwrap();
                    out_top = out.push(t);
                    fail_if!(check!(out, true).is_none(), "type check error");
                }
                if let Some(op_top) = op.top().cloned() {
                    let vi = op_top.var_idx();
                    if (0..N_USER_VARS).contains(&vi) {
                        let v = vi as usize;
                        let mut temp = out.n() - 1;
                        let num_idx = num_var_idxs(op_top.flags);
                        let mut i = 0;
                        while i < num_idx && temp > 0 {
                            temp -= out.substack_len(temp);
                            i += 1;
                        }
                        let t = out.t(temp.max(0)).clone();
                        if vars[v].flags & VEC_LEN_LOCKED == 0 && vars[v].vec_len < t.vec_len {
                            vars[v].vec_len = t.vec_len;
                        }
                        if vars[v].flags & TYPE_LOCKED == 0 && vars[v].datatype > t.datatype {
                            vars[v].datatype = t.datatype;
                            let mut i = out.n();
                            while i > 0 {
                                i -= 1;
                                let t2 = out.t(i).clone();
                                if t2.toktype == TOK_VAR && t2.var_idx() == vi && t2.casttype == 0 {
                                    let dt = vars[v].datatype;
                                    let t2m = out.tm(i);
                                    t2m.casttype = t2m.datatype;
                                    t2m.datatype = dt;
                                } else if t2.toktype & TOK_ASSIGN != 0 && t2.var_idx() == vi {
                                    let n = out.n();
                                    out.tm(i).datatype = vars[v].datatype;
                                    out.truncate(i + 1);
                                    let ok = check!(out, true).is_some();
                                    out.truncate(n);
                                    fail_if!(!ok, "type check error");
                                }
                            }
                        }
                        let top = op.n() - 1;
                        if op_top.flags & VAR_VEC_IDX == 0 && op_top.var_vec_idx() == 0 {
                            op.tm(top).vec_len = vars[v].vec_len;
                        }
                        op.tm(top).datatype = vars[v].datatype;
                    }
                    while let Some(ot) = op.top().cloned() {
                        fail_if!(
                            ot.toktype == TOK_OPEN_PAREN,
                            "unmatched parentheses or misplaced comma"
                        );
                        fail_if!(
                            op.n() == 1 && ot.toktype < TOK_ASSIGN,
                            "missing assignment token"
                        );
                        let t = op.pop().unwrap();
                        out.push(t);
                        if ot.toktype & ASSIGN_KEEP_ARG != 0 {
                            fail_if!(
                                !out.check_assign_type_and_len(&mut vars),
                                "assignment type check error"
                            );
                        }
                        if !is_const && ot.toktype & ASSIGN_CONSTANT != 0 {
                            let top = out.n() - 1;
                            out.tm(top).toktype &= !ASSIGN_CONSTANT;
                        }
                    }
                    let top = out.n() - 1;
                    out.tm(top).flags |= CLEAR_STACK;
                    fail_if!(
                        !out.check_assign_type_and_len(&mut vars),
                        "assignment type check error"
                    );
                } else {
                    let Some(oti) = out_top else {
                        fail!("unmatched parentheses or misplaced comma")
                    };
                    let ot = out.t(oti.min(out.n() - 1)).clone();
                    if ot.toktype == TOK_OP
                        && (OP_INCREMENT_PRE..=OP_DECREMENT_POST).contains(&ot.op_idx())
                    {
                        let substack_len = out.substack_len(ESTACK_TOP);
                        if substack_len == out.n() {
                            out.tm(oti).flags |= TYPE_LOCKED | CLEAR_STACK;
                        } else {
                            let t = out.t(out.n() - 1 - substack_len).clone();
                            match t.toktype & TOKEN_MASK {
                                TOK_OP => {
                                    fail_if!(
                                        t.op_idx() < OP_INCREMENT_PRE
                                            || t.op_idx() > OP_DECREMENT_POST,
                                        "misplaced increment or decrement operator"
                                    );
                                }
                                TOK_ASSIGN | TOK_ASSIGN_TT => {
                                    out.tm(oti).flags |= TYPE_LOCKED | CLEAR_STACK
                                }
                                _ => fail!("unmatched parentheses or misplaced comma"),
                            }
                        }
                    } else {
                        fail!("unmatched parentheses or misplaced comma");
                    }
                }
                out.new_subexpr();
                assigning = true;
                is_const = true;
                allow_toktype = TOK_VAR | TOK_TT;
            }
            TOK_DOLLAR => {
                let ot = out
                    .top()
                    .cloned()
                    .ok_or("signal index on non-variable type")?;
                fail_if!(ot.toktype != TOK_VAR, "signal index on non-variable type");
                fail_if!(
                    ot.var_idx() != VAR_X || ot.flags & VAR_SIG_IDX != 0,
                    "signal index on non-input type or index already set"
                );
                next_token!(tok);
                fail_if!(
                    tok.toktype != TOK_OPEN_PAREN,
                    "signal index token must be followed by an integer or use parentheses"
                );
                tok.toktype = TOK_FN;
                tok.set_fn_idx(FN_SIG_IDX);
                tok.set_fn_arity(1);
                op.push(tok.clone());
                tok.toktype = TOK_OPEN_PAREN;
                op.push(tok.clone());
                let v = out.pop().unwrap();
                op.push(v);
                allow_toktype = OBJECT_TOKENS;
            }
            TOK_OPEN_SQUARE => {
                if decorating_var {
                    fail_if!(
                        out.top().is_none_or(|t| t.toktype != TOK_VAR),
                        "vector index on non-variable type"
                    );
                    tok.toktype = TOK_FN;
                    tok.set_fn_idx(FN_VEC_IDX);
                    tok.set_fn_arity(1);
                    op.push(tok.clone());
                    tok.toktype = TOK_OPEN_PAREN;
                    op.push(tok.clone());
                    let v = out.pop().unwrap();
                    let mut t_flags = v.flags;
                    fail_if!(op.push(v).is_none(), "stack size exceeded");
                    if t_flags & VAR_SIG_IDX != 0 {
                        let n = out.substack_len(ESTACK_TOP);
                        for _ in 0..n {
                            let t = out.pop().ok_or("stack underflow")?;
                            t_flags = t.flags;
                            fail_if!(op.push(t).is_none(), "stack size exceeded");
                        }
                    }
                    if t_flags & VAR_HIST_IDX != 0 {
                        let n = out.substack_len(ESTACK_TOP);
                        move_tokens(&mut out, &mut op, n)?;
                    }
                    allow_toktype = OBJECT_TOKENS;
                } else {
                    fail_if!(vectorizing, "nested (multidimensional) vectors not allowed");
                    tok.toktype = TOK_VECTORIZE;
                    tok.vec_len = 0;
                    tok.set_fn_arity(0);
                    op.push(tok.clone());
                    vectorizing = true;
                    allow_toktype = OBJECT_TOKENS & !TOK_OPEN_SQUARE;
                }
            }
            TOK_OPEN_CURLY => {
                let ot = out
                    .top()
                    .cloned()
                    .ok_or("history index on non-variable type")?;
                fail_if!(
                    ot.toktype != TOK_VAR && ot.toktype != TOK_TT,
                    "history index on non-variable type"
                );
                let flags = ot.flags;
                tok.toktype = TOK_FN;
                tok.set_fn_idx(FN_DEL_IDX);
                tok.set_fn_arity(1);
                op.push(tok.clone());
                tok.toktype = TOK_OPEN_PAREN;
                op.push(tok.clone());
                let v = out.pop().unwrap();
                op.push(v);
                if flags & VAR_SIG_IDX != 0 {
                    let n = out.substack_len(ESTACK_TOP);
                    move_tokens(&mut out, &mut op, n)?;
                }
                allow_toktype = OBJECT_TOKENS;
            }
            TOK_HASH => {
                let ot = out.top().cloned();
                if let Some(tv) = ot.filter(|t| t.toktype == TOK_VAR || t.toktype == TOK_TT) {
                    next_token!(tok);
                    if tok.toktype == TOK_OPEN_PAREN {
                        tok.toktype = TOK_FN;
                        tok.set_fn_idx(FN_INST_IDX);
                        tok.set_fn_arity(1);
                        op.push(tok.clone());
                    } else {
                        fail_if!(
                            tok.toktype != TOK_LITERAL && tok.toktype != TOK_VAR,
                            "illegal instance index"
                        );
                    }
                    op.push(Tok::new(TOK_OPEN_PAREN));
                    let v = out.pop().unwrap();
                    fail_if!(op.push(v).is_none(), "stack size exceeded");
                    for flag in [VAR_SIG_IDX, VAR_HIST_IDX, VAR_VEC_IDX] {
                        if tv.flags & flag != 0 {
                            let n = out.substack_len(ESTACK_TOP);
                            move_tokens(&mut out, &mut op, n)?;
                        }
                    }
                    // as in C: an opened parenthesis turned `tok` into a function
                    // token above, so this test never matches
                    if tok.toktype == TOK_OPEN_PAREN {
                        allow_toktype = OBJECT_TOKENS;
                    } else {
                        out.push(tok.clone());
                        while let Some(tp) = op.pop() {
                            if tp.toktype == TOK_OPEN_PAREN {
                                break;
                            }
                            out.push(tp);
                            let Some(ot) = check!(out, true) else {
                                fail!("type check error")
                            };
                            if out.t(ot).toktype == TOK_LOOP_START
                                && let Some(tv) = temp_vars.last_mut()
                            {
                                tv.loop_start_pos = (out.n() - 1) as u8;
                            }
                        }
                        let tv = out.top().cloned();
                        fail_if!(
                            tv.as_ref()
                                .is_none_or(|t| t.toktype != TOK_VAR && t.toktype != TOK_TT),
                            "missing variable token"
                        );
                        let top = out.n() - 1;
                        out.tm(top).flags |= VAR_INST_IDX;
                        let tv = out.t(top).clone();
                        allow_toktype = JOIN_TOKENS;
                        if tv.flags & VAR_SIG_IDX == 0 && tv.var_idx() == VAR_X {
                            allow_toktype |= TOK_DOLLAR;
                        }
                        if tv.flags & VAR_HIST_IDX == 0 {
                            allow_toktype |= TOK_OPEN_CURLY;
                        }
                        if tv.flags & VAR_VEC_IDX == 0 {
                            allow_toktype |= TOK_OPEN_SQUARE;
                        }
                        if assigning {
                            allow_toktype |= TOK_ASSIGN | TOK_ASSIGN_TT;
                        }
                    }
                } else {
                    next_token!(tok);
                    fail_if!(
                        tok.toktype != TOK_VAR && tok.toktype != TOK_TT,
                        "misplaced instance index query"
                    );
                    tok.toktype = TOK_VAR_INST_IDX;
                    out.push(tok.clone());
                    allow_toktype = JOIN_TOKENS | TOK_DOLLAR;
                }
            }
            TOK_NEGATE => {
                tok.set_int32(-1);
                out.push(tok.clone());
                tok.set_op(OP_MULTIPLY);
                op.push(tok.clone());
                allow_toktype = OBJECT_TOKENS & !TOK_NEGATE;
            }
            TOK_ASSIGN => {
                fail_if!(!assigning, "misplaced assignment operator");
                fail_if!(
                    op.n() > 0 || out.n() == 0,
                    "malformed expression left of assignment"
                );
                let oti = out.n() - 1;
                let ot = out.t(oti).clone();
                if ot.toktype == TOK_VAR {
                    let var = ot.var_idx();
                    fail_if!(var >= VAR_X_NEWEST, "cannot assign to input variable 'x'");
                    if ot.flags & VAR_HIST_IDX != 0 {
                        let mut idx = 1;
                        if ot.flags & VAR_SIG_IDX != 0 {
                            idx += out.substack_len(ESTACK_TOP - 1);
                        }
                        let ti = out.n() - 1 - idx;
                        if out.t(ti).datatype != INT32 {
                            out.tm(ti).casttype = INT32;
                        }
                        if var != VAR_Y
                            && let Some(v) = vars.get_mut(var as usize)
                        {
                            v.flags |= VAR_ASSIGNED;
                        }
                    } else if var == VAR_Y {
                        out_assigned += 1;
                    } else if let Some(v) = vars.get_mut(var as usize) {
                        v.flags |= VAR_ASSIGNED;
                    }
                    let i = out.substack_len(ESTACK_TOP);
                    let t = out.tm(oti);
                    t.toktype = TOK_ASSIGN;
                    if tok.toktype & ASSIGN_COMPOUND != 0 {
                        t.toktype |= ASSIGN_COMPOUND;
                        t.set_var_op_idx(tok.var_op_idx());
                    }
                    if is_const {
                        t.toktype |= ASSIGN_CONSTANT;
                    }
                    t.set_var_offset(0);
                    move_tokens(&mut out, &mut op, i)?;
                } else if ot.toktype == TOK_TT {
                    fail_if!(
                        ot.var_idx() > VAR_Y,
                        "cannot assign timetag on input variable"
                    );
                    fail_if!(
                        ot.var_idx() == VAR_Y && ot.flags & VAR_HIST_IDX == 0,
                        "only past samples of output timetag are writable"
                    );
                    let i = out.substack_len(ESTACK_TOP);
                    let t = out.tm(oti);
                    t.toktype = TOK_ASSIGN_TT;
                    t.set_var_offset(0);
                    if tok.toktype & ASSIGN_COMPOUND != 0 {
                        t.toktype |= ASSIGN_COMPOUND;
                        t.set_var_op_idx(tok.var_op_idx());
                    }
                    t.datatype = DBL;
                    move_tokens(&mut out, &mut op, i)?;
                } else if ot.toktype == TOK_VECTORIZE {
                    let arity = ot.fn_arity();
                    out.pop();
                    let ot = out
                        .top()
                        .cloned()
                        .ok_or("non-variable token left of assignment")?;
                    fail_if!(
                        ot.toktype != TOK_VAR,
                        "non-variable token left of assignment"
                    );
                    let var = ot.var_idx();
                    fail_if!(var >= VAR_X_NEWEST, "cannot assign to input variable 'x'");
                    if ot.flags & VAR_HIST_IDX == 0 {
                        if var == VAR_Y {
                            out_assigned += 1;
                        } else if let Some(v) = vars.get_mut(var as usize) {
                            v.flags |= VAR_ASSIGNED;
                        }
                    }
                    for _ in 0..arity {
                        let oti = out.n() - 1;
                        let ot = out.t(oti).clone();
                        fail_if!(
                            ot.toktype != TOK_VAR,
                            "non-variable token left of assignment"
                        );
                        fail_if!(
                            ot.var_idx() != var,
                            "cannot mix variables in vector assignment"
                        );
                        let j = out.substack_len(ESTACK_TOP);
                        let t = out.tm(oti);
                        t.toktype = TOK_ASSIGN;
                        if tok.toktype & ASSIGN_COMPOUND != 0 {
                            t.toktype |= ASSIGN_COMPOUND;
                            t.set_var_op_idx(tok.var_op_idx());
                        }
                        if is_const {
                            t.toktype |= ASSIGN_CONSTANT;
                        }
                        move_tokens(&mut out, &mut op, j)?;
                    }
                    let mut i = 0;
                    let mut j = op.n() - 1;
                    while j >= 0 {
                        let t = op.tm(j);
                        if t.toktype & TOK_ASSIGN != 0 {
                            t.set_var_offset(i);
                            i += t.vec_len as i32;
                        }
                        j -= 1;
                    }
                } else {
                    fail!("malformed expression left of assignment");
                }
                assigning = false;
                allow_toktype = OBJECT_TOKENS;
            }
            _ => fail!("unknown token type"),
        }
    }

    fail_if!(op.n() > 0, "unmerged tokens on operator stack");

    // decide whether user variables are instanced
    {
        let mut changed = true;
        let mut instanced: u8 = 0;
        while changed {
            changed = false;
            for i in 0..out.n() {
                let t = out.t(i);
                match t.toktype & TOKEN_MASK {
                    TOK_VAR_INST_IDX => instanced = VAR_INSTANCED,
                    TOK_VAR | TOK_TT => {
                        let vi = t.var_idx();
                        if vi >= VAR_NOW
                            || (vi >= 0
                                && vars
                                    .get(vi as usize)
                                    .is_some_and(|v| v.flags & VAR_INSTANCED != 0))
                        {
                            instanced = VAR_INSTANCED;
                        }
                    }
                    TOK_ASSIGN => {
                        let vi = t.var_idx();
                        if (0..N_USER_VARS).contains(&vi)
                            && instanced > (vars[vi as usize].flags & VAR_INSTANCED)
                        {
                            vars[vi as usize].flags |= VAR_INSTANCED;
                            changed = true;
                            instanced = 0;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // expand compound assignments: `a += b` becomes `a = a + b`
    let mut i: i32 = 0;
    while i < out.n() {
        let t = out.t(i).clone();
        if t.toktype & TOK_ASSIGN != 0 && t.toktype & ASSIGN_COMPOUND != 0 {
            let mut assign_len = 1;
            let mut var_substack_len = 1;
            if op_is_int_only(t.var_op_idx()) {
                let a = out.t(i - 1);
                fail_if!(
                    t.datatype != INT32 || a.datatype != INT32,
                    "augmented assignment operator requires integer argument"
                );
            }
            for _ in 0..num_var_idxs(t.flags) {
                var_substack_len += 1 + out.substack_len(i - var_substack_len);
                fail_if!(
                    var_substack_len >= i,
                    "error calculating variable subexpression length"
                );
            }
            while i + 1 < out.n() && out.t(i + 1).toktype & TOK_ASSIGN != 0 {
                assign_len += 1;
                var_substack_len += 1;
                i += 1;
            }
            let arg_substack_len = out.substack_len(i - var_substack_len);

            let mut newtok = Tok::default();
            newtok.toktype = TOK_OP;
            newtok.set_op_idx(t.var_op_idx());
            newtok.set_op_arity(2);
            newtok.datatype = t.datatype;
            newtok.casttype = 0;
            newtok.vec_len = t.vec_len;
            newtok.flags = 0;

            let mut j = i;
            while j >= 0 && out.t(j).toktype & TOK_ASSIGN != 0 {
                out.tm(j).toktype &= !(ASSIGN_COMPOUND | ASSIGN_CONSTANT);
                j -= 1;
            }
            out.insert(
                i - var_substack_len + 1,
                core::slice::from_ref(&newtok),
                ESTACK_PREPEND,
            );
            let from = (i - var_substack_len + 2) as usize;
            let copy: Vec<Tok> = out.tokens[from..from + var_substack_len as usize].to_vec();
            out.insert(
                i - var_substack_len - arg_substack_len + 1,
                &copy,
                ESTACK_PREPEND,
            );
            for j in 0..var_substack_len {
                let a = out.tm(i - arg_substack_len - j);
                match a.toktype & TOKEN_MASK {
                    TOK_ASSIGN => a.toktype = TOK_VAR,
                    TOK_ASSIGN_TT => a.toktype = TOK_TT,
                    _ => {}
                }
            }
            if assign_len > 1 {
                newtok.toktype = TOK_VECTORIZE;
                newtok.set_fn_arity(assign_len);
                out.insert(
                    i - arg_substack_len + 1,
                    core::slice::from_ref(&newtok),
                    ESTACK_APPEND,
                );
            }
            // as in C, the scan restarts at index 1
            i = 1;
            continue;
        }
        i += 1;
    }

    // expand increment and decrement operators
    let mut i: i32 = 0;
    while i < out.n() {
        let t = out.t(i).clone();
        if t.toktype == TOK_OP && (OP_INCREMENT_PRE..=OP_DECREMENT_POST).contains(&t.op_idx()) {
            let inc = t.op_idx() == OP_INCREMENT_PRE || t.op_idx() == OP_INCREMENT_POST;
            let pre = t.op_idx() == OP_INCREMENT_PRE || t.op_idx() == OP_DECREMENT_PRE;
            let var_idx = i - 1;
            let flags = t.flags;
            fail_if!(var_idx < 0, "misplaced increment or decrement operator");
            let vartok = out.t(var_idx).clone();
            fail_if!(
                vartok.toktype != TOK_VAR,
                "misplaced increment or decrement operator"
            );
            fail_if!(
                vartok.var_idx() >= VAR_X_NEWEST,
                "cannot assign to variable 'x'"
            );
            fail_if!(
                vartok.flags & VAR_HIST_IDX != 0,
                "cannot assign to historical value"
            );
            let substack_len = out.substack_len(var_idx);

            let mut newtok = Tok::default();
            newtok.datatype = t.datatype;
            newtok.casttype = 0;
            newtok.vec_len = t.vec_len;
            newtok.flags = 0;

            {
                let tm = out.tm(i);
                tm.toktype = TOK_LITERAL;
                tm.vec_len = 1;
                tm.flags = VEC_LEN_LOCKED;
                match tm.datatype {
                    INT32 => tm.set_lit_i(1),
                    FLT => tm.set_lit_f(1.0),
                    DBL => tm.set_lit_d(1.0),
                    _ => {}
                }
            }

            let var_copy = |out: &EStack| -> Vec<Tok> {
                let from = (var_idx - substack_len + 1) as usize;
                out.tokens[from..from + substack_len as usize].to_vec()
            };

            if !pre {
                let mut top = out.n() - 1;
                let mut copy_tokens = true;
                while top > 0 {
                    top -= out.substack_len(top);
                    if top == i {
                        copy_tokens = false;
                        break;
                    }
                    if top < i {
                        break;
                    }
                }
                if copy_tokens {
                    let c = var_copy(&out);
                    out.insert(i, &c, ESTACK_APPEND);
                    i += substack_len;
                }
            }

            newtok.toktype = TOK_OP;
            newtok.set_op_idx(if inc { OP_ADD } else { OP_SUBTRACT });
            newtok.set_op_arity(2);
            newtok.vec_len = 1;
            i += 1;
            out.insert(i, core::slice::from_ref(&newtok), ESTACK_APPEND);

            i += 1;
            let c = var_copy(&out);
            let Some(ti) = out.insert(i, &c, ESTACK_APPEND) else {
                fail!("stack size exceeded")
            };
            fail_if!(out.t(ti).toktype != TOK_VAR, "error");
            let tm = out.tm(ti);
            tm.toktype = TOK_ASSIGN;
            tm.set_var_offset(0);
            if pre {
                tm.toktype |= ASSIGN_KEEP_ARG;
            }
            tm.flags |= flags;
            let vi = tm.var_idx();
            if (0..VAR_Y).contains(&vi)
                && let Some(v) = vars.get_mut(vi as usize)
            {
                v.flags |= VAR_ASSIGNED;
            }
            i = 1;
            continue;
        }
        i += 1;
    }

    for t in out.live() {
        match t.toktype & TOKEN_MASK {
            TOK_VAR | TOK_ASSIGN => {
                fail_if!(
                    t.var_idx() == VAR_NOW || t.var_idx() == VAR_NEXT,
                    "illegal variable index"
                );
            }
            TOK_TT => {
                fail_if!(
                    t.var_idx() == VAR_NOW && num_var_idxs(t.flags) != 0,
                    "'now' timestamp does not accept indices"
                );
            }
            TOK_ASSIGN_TT => {
                fail_if!(t.var_idx() == VAR_NOW, "cannot assign to 'now' timestamp");
            }
            _ => {}
        }
    }

    for v in vars.iter().take(num_var as usize) {
        fail_if!(
            v.flags & VAR_ASSIGNED == 0,
            "user-defined variable not assigned"
        );
    }

    fail_if!(
        !out.check_assign_type_and_len(&mut vars),
        "assignment type check error"
    );
    fail_if!(
        !out.replace_special_constants(),
        "error replacing special constants"
    );
    out.sort();
    expr.src_req = out.update_eval_flags(num_src);

    // mpr_expr_cpy_stack_and_vars
    out.tokens.truncate(out.num as usize);
    vars.truncate(num_var as usize);
    for (i, v) in vars.iter().enumerate() {
        match v.name.as_deref() {
            Some("alive") => expr.inst_ctl = i as i32,
            Some("muted") => expr.mute_ctl = i as i32,
            _ => {}
        }
    }
    let max_len = out.live().iter().map(|t| t.vec_len).max().unwrap_or(0);
    out.update_vec_len(max_len);
    expr.stack = out;
    expr.vars = vars;
    expr.flags |= super::eval::OWN_STACK;
    if expr.stack.reduces_inst() {
        expr.flags |= REDUCES_INST;
    }
    if expr.inst_ctl >= 0 {
        expr.flags |= MANAGES_INST;
    }
    Ok(())
}
