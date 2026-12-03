//! A deliberately small subset of the libmapper expression language.
//!
//! This is a stopgap until the full expression engine (roadmap phase 4). It
//! supports what simple maps need: statements separated by `;`, each an
//! assignment `name = expr`, with numbers, variables, `x`, parentheses, unary
//! minus and `+ - * /`. The final value of `y` is the output. That covers
//! `y=x`, `y=x*10+1` and the linear default that libmapper generates:
//!
//! `sMin=0;sMax=1;dMin=0;dMax=100;sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;`
//!
//! Vectors are handled element by element: `x` is bound to one element of the
//! input at a time. Anything else (functions, history like `y{-1}`, vector
//! indexing, instances) is rejected with [`ExprError::Unsupported`], so the
//! caller can refuse the map instead of computing wrong values.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprError {
    Unsupported(String),
    Syntax(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Num(f64),
    Var(usize),
    Neg(Box<Node>),
    Bin(u8, Box<Node>, Box<Node>),
}

/// A compiled expression.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    /// Variable names; index 0 is always `x` and index 1 is always `y`.
    vars: Vec<String>,
    stmts: Vec<(usize, Node)>,
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    vars: Vec<String>,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.get(self.pos).copied()
    }

    fn ident(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.s.len() && (self.s[self.pos].is_ascii_alphanumeric() || self.s[self.pos] == b'_') {
            if self.pos == start && self.s[self.pos].is_ascii_digit() {
                break;
            }
            self.pos += 1;
        }
        (self.pos > start).then(|| String::from_utf8_lossy(&self.s[start..self.pos]).into_owned())
    }

    fn var_index(&mut self, name: String) -> usize {
        match self.vars.iter().position(|v| *v == name) {
            Some(i) => i,
            None => {
                self.vars.push(name);
                self.vars.len() - 1
            }
        }
    }

    fn number(&mut self) -> Result<f64, ExprError> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.s.len() && (self.s[self.pos].is_ascii_digit() || self.s[self.pos] == b'.') {
            self.pos += 1;
        }
        if self.pos < self.s.len() && (self.s[self.pos] == b'e' || self.s[self.pos] == b'E') {
            self.pos += 1;
            if self.pos < self.s.len() && (self.s[self.pos] == b'+' || self.s[self.pos] == b'-') {
                self.pos += 1;
            }
            while self.pos < self.s.len() && self.s[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let text = core::str::from_utf8(&self.s[start..self.pos]).unwrap_or("");
        text.parse().map_err(|_| ExprError::Syntax(format!("bad number '{text}'")))
    }

    fn atom(&mut self) -> Result<Node, ExprError> {
        match self.peek() {
            Some(b'(') => {
                self.pos += 1;
                let n = self.sum()?;
                if self.peek() != Some(b')') {
                    return Err(ExprError::Syntax("expected ')'".into()));
                }
                self.pos += 1;
                Ok(n)
            }
            Some(b'-') => {
                self.pos += 1;
                Ok(Node::Neg(Box::new(self.atom()?)))
            }
            Some(b'+') => {
                self.pos += 1;
                self.atom()
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => Ok(Node::Num(self.number()?)),
            Some(c) if c.is_ascii_alphabetic() || c == b'_' => {
                let name = self.ident().unwrap_or_default();
                match self.peek() {
                    Some(b'(') => Err(ExprError::Unsupported(format!("function '{name}'"))),
                    Some(b'{') => Err(ExprError::Unsupported("history (x{-n})".into())),
                    Some(b'[') => Err(ExprError::Unsupported("vector indexing".into())),
                    Some(b'.') => Err(ExprError::Unsupported("instance or vector reduction".into())),
                    _ => Ok(Node::Var(self.var_index(name))),
                }
            }
            Some(c) => Err(ExprError::Unsupported(format!("'{}'", c as char))),
            None => Err(ExprError::Syntax("unexpected end".into())),
        }
    }

    fn product(&mut self) -> Result<Node, ExprError> {
        let mut n = self.atom()?;
        while let Some(op @ (b'*' | b'/')) = self.peek() {
            self.pos += 1;
            n = Node::Bin(op, Box::new(n), Box::new(self.atom()?));
        }
        if matches!(self.peek(), Some(b'%' | b'^')) {
            return Err(ExprError::Unsupported("operator".into()));
        }
        Ok(n)
    }

    fn sum(&mut self) -> Result<Node, ExprError> {
        let mut n = self.product()?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.pos += 1;
            n = Node::Bin(op, Box::new(n), Box::new(self.product()?));
        }
        Ok(n)
    }
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr, ExprError> {
        let mut p = Parser { s: src.as_bytes(), pos: 0, vars: alloc::vec!["x".into(), "y".into()] };
        let mut stmts = Vec::new();
        loop {
            match p.peek() {
                None => break,
                Some(b';') => {
                    p.pos += 1;
                    continue;
                }
                _ => {}
            }
            let name = p.ident().ok_or_else(|| ExprError::Syntax("expected assignment".into()))?;
            if p.peek() != Some(b'=') {
                return Err(ExprError::Unsupported(format!("statement starting with '{name}'")));
            }
            p.pos += 1;
            if name == "x" {
                return Err(ExprError::Unsupported("assigning to x".into()));
            }
            let target = p.var_index(name);
            let value = p.sum()?;
            stmts.push((target, value));
            match p.peek() {
                None | Some(b';') => {}
                Some(c) => return Err(ExprError::Unsupported(format!("'{}'", c as char))),
            }
        }
        if !stmts.iter().any(|(t, _)| *t == 1) {
            return Err(ExprError::Syntax("no assignment to y".into()));
        }
        Ok(Expr { vars: p.vars, stmts })
    }

    fn eval_node(n: &Node, env: &[f64]) -> f64 {
        match n {
            Node::Num(v) => *v,
            Node::Var(i) => env[*i],
            Node::Neg(a) => -Self::eval_node(a, env),
            Node::Bin(op, a, b) => {
                let (a, b) = (Self::eval_node(a, env), Self::eval_node(b, env));
                match op {
                    b'+' => a + b,
                    b'-' => a - b,
                    b'*' => a * b,
                    _ => a / b,
                }
            }
        }
    }

    /// Evaluate element by element. Returns one output per input element.
    pub fn eval(&self, x: &[f64]) -> Vec<f64> {
        let mut env = alloc::vec![0.0; self.vars.len()];
        x.iter()
            .map(|&xi| {
                env.iter_mut().for_each(|v| *v = 0.0);
                env[0] = xi;
                for (target, node) in &self.stmts {
                    env[*target] = Self::eval_node(node, &env);
                }
                env[1]
            })
            .collect()
    }
}

/// Format a number the way libmapper's default-expression generator does
/// (`%g`, trailing zeros trimmed) for the values typically found in ranges.
fn fmt_num(v: f64) -> String {
    if v == (v as i64) as f64 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v}") }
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

    #[test]
    fn linear() {
        let e = Expr::parse("y=x*10+1").unwrap();
        assert_eq!(e.eval(&[0.3, 1.0]), vec![4.0, 11.0]);
        assert_eq!(Expr::parse("y = -(x - 2) / 4").unwrap().eval(&[6.0]), vec![-1.0]);
    }

    #[test]
    fn libmapper_default() {
        let src = default_expression(Some((0.0, 1.0)), Some((20.0, 2000.0)));
        assert_eq!(
            src,
            "sMin=0;sMax=1;dMin=20;dMax=2000;sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;"
        );
        let e = Expr::parse(&src).unwrap();
        assert_eq!(e.eval(&[0.0, 0.5, 1.0]), vec![20.0, 1010.0, 2000.0]);
        assert_eq!(default_expression(None, Some((0.0, 1.0))), "y=x");
    }

    #[test]
    fn rejects_what_it_cannot_do() {
        for src in ["y=sin(x)", "y=y{-1}+x", "y=x[0]", "y=x.mean()", "y=x%2", "y=x>0", "x=1;y=x"] {
            assert!(matches!(Expr::parse(src), Err(ExprError::Unsupported(_))), "{src}");
        }
        assert!(Expr::parse("y=").is_err());
        assert!(Expr::parse("z=x").is_err());
    }
}
