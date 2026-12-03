//! The libmapper expression language.
//!
//! Maps transform source values into destination values with expressions
//! such as `y=x*2`, `y=y{-1}*0.9+x*0.1` or `y=x.signal.mean()`; see
//! libmapper's `doc/expression_syntax.md` for the language.
//!
//! The language is defined by libmapper's implementation, edge cases
//! included, so this module is a close port of it (`expression.c` and
//! `src/expression/*.h`): a lexer, a shunting-yard parser that builds a typed
//! RPN token stack, and a stack evaluator. Names and structure follow the C
//! code on purpose, which makes it possible to check the port line by line
//! and to keep it in step with upstream changes. The behaviour is checked
//! against the C engine itself with recorded differential tests (see
//! `interop/expr`).
//!
//! ```
//! use oxmapper_core::expr::{Expr, Signature, Time, Type};
//!
//! let float = |len| Signature { ty: Type::Float, len };
//! let mut e = Expr::new("y=y{-1}*0.5+x", &[float(1)], float(1)).unwrap();
//! let t = Time::new(1, 0);
//! assert_eq!(e.update(0, &[2.0], t), Some(vec![Some(2.0)]));
//! assert_eq!(e.update(0, &[2.0], t), Some(vec![Some(3.0)]));
//! ```

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

mod eval;
mod func;
mod lexer;
mod math;
mod parser;
mod stack;
mod token;
mod value;

pub use eval::{
    EXPR_EVAL_DONE, EXPR_MUTED_UPDATE, EXPR_RELEASE_AFTER_UPDATE, EXPR_RELEASE_BEFORE_UPDATE,
    EXPR_UPDATE,
};
pub use value::{EVal, Time, Value};

use eval::ExprCore;
use stack::EStack;

/// A numeric signal type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Int32,
    Float,
    Double,
}

impl Type {
    fn raw(self) -> value::Type {
        match self {
            Type::Int32 => value::INT32,
            Type::Float => value::FLT,
            Type::Double => value::DBL,
        }
    }
    fn from_raw(t: value::Type) -> Type {
        match t {
            value::INT32 => Type::Int32,
            value::FLT => Type::Float,
            _ => Type::Double,
        }
    }
}

/// Type and vector length of a signal taking part in an expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signature {
    pub ty: Type,
    pub len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExprError(pub String);

impl core::fmt::Display for ExprError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A user-defined variable of an expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarInfo {
    /// `None` for the hidden memory of functions such as `ema()`.
    pub name: Option<String>,
    pub ty: Type,
    pub len: usize,
}

/// A compiled expression together with the state it needs between
/// evaluations: input and output history and user variables. It handles one
/// signal instance.
#[derive(Clone, Debug)]
pub struct Expr {
    core: ExprCore,
    text: String,
    inputs: Vec<Value>,
    vars: Vec<Value>,
    out: Value,
    next: Value,
    started: bool,
}

impl Expr {
    /// Compile `text` for the given sources and destination.
    pub fn new(text: &str, sources: &[Signature], dst: Signature) -> Result<Expr, ExprError> {
        if sources.is_empty() || sources.len() > 8 {
            return Err(ExprError("expressions need 1 to 8 sources".into()));
        }
        let src_types: Vec<value::Type> = sources.iter().map(|s| s.ty.raw()).collect();
        let src_lens: Vec<u32> = sources.iter().map(|s| s.len.clamp(1, 128) as u32).collect();
        let dst_types = [dst.ty.raw()];
        let dst_lens = [dst.len.clamp(1, 128) as u32];
        let mut core = ExprCore::new(sources.len(), EStack::default());
        parser::build_stack(
            &mut core,
            text.as_bytes(),
            &src_types,
            &src_lens,
            &dst_types,
            &dst_lens,
        )
        .map_err(|e| ExprError(format!("{e} in '{text}'")))?;

        let inputs = sources
            .iter()
            .enumerate()
            .map(|(i, s)| {
                Value::new(
                    s.len.clamp(1, 128),
                    s.ty.raw(),
                    core.src_mlen[i] as usize,
                    1,
                )
            })
            .collect();
        let vars = core
            .vars
            .iter()
            .map(|v| Value::new(v.vec_len as usize, v.datatype, 1, 1))
            .collect();
        let out = Value::new(
            dst.len.clamp(1, 128),
            dst.ty.raw(),
            core.dst_mlen as usize,
            1,
        );
        let next = Value::new(
            dst.len.clamp(1, 128),
            dst.ty.raw(),
            core.dst_mlen as usize,
            1,
        );
        Ok(Expr {
            core,
            text: text.to_string(),
            inputs,
            vars,
            out,
            next,
            started: false,
        })
    }

    /// The expression text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The user-defined variables (exposed by libmapper as `var@<name>`).
    pub fn vars(&self) -> Vec<VarInfo> {
        self.core
            .vars
            .iter()
            .map(|v| VarInfo {
                name: v.name.clone(),
                ty: Type::from_raw(v.datatype),
                len: v.vec_len as usize,
            })
            .collect()
    }

    /// Whether an update of source `idx` should trigger an evaluation
    /// (`false` for sources written as `_x$N`).
    pub fn src_causes_update(&self, idx: usize) -> bool {
        let mut muted = token::VAR_MUTED;
        let mut reducing_src = false;
        for t in self.core.stack.live() {
            match t.toktype {
                token::TOK_VAR | token::TOK_TT => {
                    if reducing_src
                        || t.var_idx() == token::VAR_X_NEWEST
                        || idx as i32 + token::VAR_X == t.var_idx()
                    {
                        muted &= t.flags;
                    }
                }
                token::TOK_LOOP_START => {
                    if t.flags & func::REDUCE_TYPE_MASK == func::RT_SIGNAL {
                        reducing_src = true;
                    }
                }
                token::TOK_LOOP_END if t.flags & func::REDUCE_TYPE_MASK == func::RT_SIGNAL => {
                    reducing_src = false;
                }
                _ => {}
            }
        }
        muted == 0
    }

    /// Store a new sample for source `idx` without evaluating.
    pub fn set_input(&mut self, idx: usize, values: &[f64], time: Time) {
        if !self.started {
            self.reset(time);
        }
        if let Some(v) = self.inputs.get_mut(idx) {
            v.set_next_f64(0, values, time);
        }
    }

    /// Evaluate with the current inputs. Returns libmapper's status bits:
    /// 0 on error, otherwise bit 0 plus [`EXPR_UPDATE`] when the output was
    /// updated, [`EXPR_MUTED_UPDATE`] when it was updated silently, etc.
    pub fn evaluate(&mut self, time: Time) -> i32 {
        if !self.started {
            self.reset(time);
        }
        eval::eval(
            &mut self.core,
            Some(&self.inputs),
            Some(&mut self.vars),
            Some(&mut self.out),
            Some(time),
            Some(&mut self.next),
            0,
        )
    }

    /// Store a sample for source `idx` and evaluate, returning the new
    /// output if the expression produced one. Elements that are still
    /// unknown (a partial vector update) are `None`.
    pub fn update(&mut self, idx: usize, values: &[f64], time: Time) -> Option<Vec<Option<f64>>> {
        self.set_input(idx, values, time);
        if !self.src_causes_update(idx) {
            return None;
        }
        let status = self.evaluate(time);
        (status & EXPR_UPDATE != 0).then(|| self.output()).flatten()
    }

    /// The current output value, if any.
    pub fn output(&self) -> Option<Vec<Option<f64>>> {
        let v = self.out.get(0, 0)?;
        let known = self.out.known(0);
        let ty = self.out.ty();
        Some(
            v.iter()
                .zip(known)
                .map(|(x, k)| k.then(|| x.get(ty)))
                .collect(),
        )
    }

    /// The output history, for inspection.
    pub fn output_value(&self) -> &Value {
        &self.out
    }

    /// Restart: forget all history and run initialization again.
    pub fn reset(&mut self, time: Time) {
        self.started = true;
        self.core.stack.initialized = false;
        for v in self.inputs.iter_mut() {
            v.reset_inst(0, time);
        }
        self.out.reset_inst(0, time);
        self.next.reset_inst(0, time);
        for v in self.vars.iter_mut() {
            v.reset_inst(0, time);
            v.incr_idx(0, time);
        }
    }
}

/// Format a number the way libmapper's default-expression generator does
/// (`%g`, trailing zeros trimmed) for the values typically found in ranges.
fn fmt_num(v: f64) -> String {
    if v == (v as i64) as f64 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// The expression libmapper generates for a new map: linear scaling when both
/// ranges are known, identity otherwise.
pub fn default_expression(src: Option<(f64, f64)>, dst: Option<(f64, f64)>) -> String {
    match (src, dst) {
        (Some((s_min, s_max)), Some((d_min, d_max))) if s_max != s_min => format!(
            "sMin={};sMax={};dMin={};dMax={};sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;",
            fmt_num(s_min),
            fmt_num(s_max),
            fmt_num(d_min),
            fmt_num(d_max)
        ),
        _ => "y=x".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sig(ty: Type, len: usize) -> Signature {
        Signature { ty, len }
    }

    fn run(
        text: &str,
        src: Signature,
        dst: Signature,
        inputs: &[&[f64]],
    ) -> Vec<Option<Vec<Option<f64>>>> {
        let mut e = Expr::new(text, &[src], dst).unwrap();
        inputs
            .iter()
            .enumerate()
            .map(|(k, x)| e.update(0, x, Time::new(1000, k as u32)))
            .collect()
    }

    #[test]
    fn linear() {
        let f = sig(Type::Float, 1);
        assert_eq!(
            run("y=x*10+1", f, f, &[&[0.5]]),
            vec![Some(vec![Some(6.0)])]
        );
    }

    #[test]
    fn libmapper_default() {
        let text = default_expression(Some((0.0, 1.0)), Some((20.0, 2000.0)));
        assert_eq!(
            text,
            "sMin=0;sMax=1;dMin=20;dMax=2000;sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;"
        );
        let f = sig(Type::Float, 1);
        let out = run(&text, f, f, &[&[0.0], &[0.5], &[1.0]]);
        assert_eq!(
            out,
            vec![
                Some(vec![Some(20.0)]),
                Some(vec![Some(1010.0)]),
                Some(vec![Some(2000.0)])
            ]
        );
        assert_eq!(default_expression(None, Some((0.0, 1.0))), "y=x");
    }

    #[test]
    fn integer_arithmetic_and_history() {
        let i = sig(Type::Int32, 1);
        assert_eq!(run("y=x/2", i, i, &[&[7.0]]), vec![Some(vec![Some(3.0)])]);
        let out = run("y=y{-1}+x", i, i, &[&[1.0], &[2.0], &[3.0]]);
        assert_eq!(
            out,
            vec![
                Some(vec![Some(1.0)]),
                Some(vec![Some(3.0)]),
                Some(vec![Some(6.0)])
            ]
        );
    }

    #[test]
    fn vectors_and_functions() {
        let f3 = sig(Type::Float, 3);
        let f1 = sig(Type::Float, 1);
        assert_eq!(
            run("y=x.sum()", f3, f1, &[&[1.0, 2.0, 3.0]]),
            vec![Some(vec![Some(6.0)])]
        );
        assert_eq!(
            run("y=x[2]", f3, f1, &[&[1.0, 2.0, 3.0]]),
            vec![Some(vec![Some(3.0)])]
        );
        assert_eq!(
            run("y=max(x[0],x[1])", f3, f1, &[&[1.0, 2.0, 3.0]]),
            vec![Some(vec![Some(2.0)])]
        );
    }

    #[test]
    fn rejects_bad_expressions() {
        let f = sig(Type::Float, 1);
        for text in ["", "y", "y=", "=x", "sin(x)", "y=x/0", "y=x + undefined"] {
            assert!(Expr::new(text, &[f], f).is_err(), "{text}");
        }
    }
}
