//! The lexer, ported from `expr_lexer.h`.

use super::func::*;
use super::token::*;
use super::value::FLT;

/// The byte at `i`, or 0 past the end (C strings are NUL terminated).
#[inline]
pub fn ch(s: &[u8], i: i64) -> u8 {
    if i < 0 {
        0
    } else {
        s.get(i as usize).copied().unwrap_or(0)
    }
}

#[inline]
fn isalpha(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

#[inline]
fn isdigit(c: u8) -> bool {
    c.is_ascii_digit()
}

/// `atoi`: leading digits as a C `long`, then truncated to `int`.
fn atoi(s: &[u8], i: usize) -> i32 {
    let mut v: i64 = 0;
    let mut k = i;
    while k < s.len() && isdigit(s[k]) {
        v = v.saturating_mul(10).saturating_add((s[k] - b'0') as i64);
        k += 1;
    }
    v as i32
}

/// `atof`: the longest prefix that parses as a decimal floating point number.
fn atof(s: &[u8], i: usize) -> f64 {
    let rest = &s[i.min(s.len())..];
    let mut end = 0;
    let mut seen_digit = false;
    let mut seen_dot = false;
    let mut k = 0;
    if k < rest.len() && (rest[k] == b'+' || rest[k] == b'-') {
        k += 1;
    }
    while k < rest.len() {
        let c = rest[k];
        if isdigit(c) {
            seen_digit = true;
            k += 1;
            end = k;
        } else if c == b'.' && !seen_dot {
            seen_dot = true;
            k += 1;
            if seen_digit {
                end = k;
            }
        } else {
            break;
        }
    }
    if seen_digit && k < rest.len() && (rest[k] == b'e' || rest[k] == b'E') {
        let mut e = k + 1;
        if e < rest.len() && (rest[e] == b'+' || rest[e] == b'-') {
            e += 1;
        }
        if e < rest.len() && isdigit(rest[e]) {
            while e < rest.len() && isdigit(rest[e]) {
                e += 1;
            }
            end = e;
        }
    }
    core::str::from_utf8(&rest[..end])
        .ok()
        .and_then(|t| t.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn op_lookup(tok: &mut Tok, s: &[u8], i: usize) -> usize {
    for (idx, info) in OP_TBL.iter().enumerate().take(OP_IF_THEN_ELSE as usize) {
        let name = info.name.as_bytes();
        if s.len() >= i + name.len() && &s[i..i + name.len()] == name {
            if info.assignment && ch(s, (i + name.len()) as i64) == b'=' {
                tok.toktype = TOK_ASSIGN | ASSIGN_COMPOUND;
                tok.set_var_op_idx(idx as i32);
                return name.len() + 1;
            }
            tok.toktype = if info.arity > 1 { TOK_OP } else { TOK_OP_UNARY };
            tok.set_op_idx(idx as i32);
            tok.set_op_arity(info.arity as i32);
            return name.len();
        }
    }
    0
}

/// Classify an identifier as a variable. Returns how many extra characters
/// (after the identifier) belong to the token, for `x$$` and `x$N`.
fn var_lookup(tok: &mut Tok, s: &[u8], start: usize, len: usize) -> usize {
    let mut p = start;
    let mut len = len as i64;
    if ch(s, p as i64) == b'_' {
        tok.flags |= VAR_MUTED;
        p += 1;
        len -= 1;
    }
    if ch(s, p as i64) != b't' || ch(s, p as i64 + 1) != b'_' {
        tok.toktype = TOK_VAR;
    } else if len > 2 {
        tok.toktype = TOK_TT;
        p += 2;
        len -= 2;
    }
    if len == 3 && s.get(p..p + 3) == Some(b"now") {
        tok.set_var_idx(VAR_NOW);
        tok.toktype = TOK_TT;
        return 0;
    }
    if len == 4 && s.get(p..p + 4) == Some(b"next") {
        tok.set_var_idx(VAR_NEXT);
        tok.toktype = TOK_TT;
        return 0;
    }
    tok.set_var_idx(VAR_UNKNOWN);
    if len != 1 {
        return 0;
    }
    let c = ch(s, p as i64);
    if c == b'y' {
        tok.set_var_idx(VAR_Y);
    } else if c == b'x' {
        if ch(s, p as i64 + 1) == b'$' {
            if ch(s, p as i64 + 2) == b'$' {
                tok.set_var_idx(VAR_X_NEWEST);
                return 2;
            } else if isdigit(ch(s, p as i64 + 2)) {
                // as in C, only one digit is consumed although atoi reads them all
                tok.set_var_idx(VAR_X + atoi(s, p + 2));
                return 2;
            }
        }
        tok.set_var_idx(VAR_X);
    }
    0
}

fn classify_ident(tok: &mut Tok, s: &[u8], i: usize, idx: usize) -> usize {
    let len = idx - i;
    let f = fn_lookup(s, i, len);
    if f != FN_UNKNOWN {
        tok.toktype = TOK_FN;
        tok.set_fn_idx(f);
        return idx;
    }
    let v = vfn_lookup(s, i, len);
    if v != VFN_UNKNOWN {
        tok.toktype = TOK_VFN;
        tok.set_fn_idx(v);
        return idx;
    }
    let c = const_lookup(&s[i..idx]);
    if c != 0 {
        tok.flags = c;
        tok.toktype = TOK_LITERAL;
        tok.datatype = FLT;
        return idx;
    }
    idx + var_lookup(tok, s, i, len)
}

/// Lex one token starting at `idx`. Returns the index after it, or 0 on error.
pub fn expr_lex(s: &[u8], idx: usize, tok: &mut Tok) -> usize {
    let mut idx = idx;
    let mut c = ch(s, idx as i64);
    let mut integer_found = false;
    let mut n: i32 = 0;
    tok.datatype = super::value::INT32;
    tok.casttype = 0;
    tok.vec_len = 1;
    tok.set_var_vec_idx(0);
    tok.flags = 0;

    if c == 0 {
        tok.toktype = TOK_END;
        return idx;
    }

    loop {
        let mut i = idx;
        if isdigit(c) {
            loop {
                idx += 1;
                c = ch(s, idx as i64);
                if !isdigit(c) {
                    break;
                }
            }
            n = atoi(s, i);
            integer_found = true;
            if c != b'.' && c != b'e' {
                tok.set_int32(n);
                return idx;
            }
        }

        let fall_to_e = match c {
            b'.' => {
                idx += 1;
                c = ch(s, idx as i64);
                if !isdigit(c) && (c != b'e' || (c != 0 && isalpha(ch(s, idx as i64 + 1)))) {
                    if integer_found {
                        tok.set_flt(n as f32);
                        return idx;
                    }
                    while c != 0 && (isalpha(c) || isdigit(c)) {
                        idx += 1;
                        c = ch(s, idx as i64);
                    }
                    i += 1;
                    let len = idx - i;
                    let v = vfn_lookup(s, i, len);
                    if v != VFN_UNKNOWN {
                        tok.toktype = TOK_VFN_DOT;
                        tok.set_fn_idx(v);
                        return idx;
                    }
                    let r = rfn_lookup(s, i, len);
                    if r != RFN_UNKNOWN {
                        tok.toktype = TOK_RFN;
                        tok.set_fn_idx(r);
                        return idx;
                    }
                    let f = fn_lookup(s, i, len);
                    if f != FN_UNKNOWN {
                        tok.toktype = TOK_FN_DOT;
                        tok.set_fn_idx(f);
                        return idx;
                    }
                    return 0;
                }
                loop {
                    idx += 1;
                    c = ch(s, idx as i64);
                    if !isdigit(c) {
                        break;
                    }
                }
                if c != b'e' {
                    tok.set_flt(atof(s, i) as f32);
                    return idx;
                }
                true
            }
            b'e' => true,
            b'-' => {
                idx += 1;
                match ch(s, idx as i64) {
                    b'>' => {
                        tok.toktype = TOK_LAMBDA;
                        return idx + 1;
                    }
                    b'-' => {
                        tok.toktype = TOK_OP_UNARY;
                        tok.set_op_idx(OP_DECREMENT_PRE);
                        return idx + 1;
                    }
                    b'=' => {
                        tok.toktype = TOK_ASSIGN | ASSIGN_COMPOUND;
                        tok.set_var_op_idx(OP_SUBTRACT);
                        return idx + 1;
                    }
                    _ => {}
                }
                let mut k = idx as i64 - 2;
                while k > 0 && matches!(ch(s, k), b' ' | b'\t' | b'\r' | b'\n' | 0) {
                    k -= 1;
                }
                let p = ch(s, k);
                if k >= 0 && (isalpha(p) || isdigit(p) || matches!(p, b')' | b']' | b'}' | b'$')) {
                    tok.set_op(OP_SUBTRACT);
                } else {
                    tok.toktype = TOK_NEGATE;
                }
                return idx;
            }
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'$' | b'#' | b',' | b':' | b';' => {
                tok.toktype = match c {
                    b'(' => TOK_OPEN_PAREN,
                    b')' => TOK_CLOSE_PAREN,
                    b'[' => TOK_OPEN_SQUARE,
                    b']' => TOK_CLOSE_SQUARE,
                    b'{' => TOK_OPEN_CURLY,
                    b'}' => TOK_CLOSE_CURLY,
                    b'$' => TOK_DOLLAR,
                    b'#' => TOK_HASH,
                    b',' => TOK_COMMA,
                    b':' => TOK_COLON,
                    _ => TOK_SEMICOLON,
                };
                return idx + 1;
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                idx += 1;
                c = ch(s, idx as i64);
                continue;
            }
            _ => {
                if c != b'_' && !isalpha(c) {
                    let len = op_lookup(tok, s, i);
                    if len != 0 {
                        return idx + len;
                    } else if c == b'=' {
                        tok.toktype = TOK_ASSIGN;
                        return idx + 1;
                    }
                    return 0;
                }
                while c != 0 && (isalpha(c) || isdigit(c) || c == b'_') {
                    idx += 1;
                    c = ch(s, idx as i64);
                }
                return classify_ident(tok, s, i, idx);
            }
        };

        if fall_to_e {
            if !integer_found {
                while c != 0 && (isalpha(c) || isdigit(c) || c == b'_') {
                    idx += 1;
                    c = ch(s, idx as i64);
                }
                return classify_ident(tok, s, i, idx);
            }
            idx += 1;
            c = ch(s, idx as i64);
            if c != b'-' && c != b'+' && !isdigit(c) {
                return 0;
            }
            if c == b'-' || c == b'+' {
                idx += 1;
                c = ch(s, idx as i64);
            }
            while c != 0 && isdigit(c) {
                idx += 1;
                c = ch(s, idx as i64);
            }
            tok.set_dbl(atof(s, i));
            return idx;
        }
    }
}
