//! Expressions arrive from the network, so no input may crash the engine.
//! This test throws random token soup and random signal shapes at the
//! parser and evaluator and only checks that nothing panics or hangs.
//!
//! `FUZZ_SEED=<n>` picks another sequence; `FUZZ_TRACE=<file>` writes each
//! expression to the file before trying it, to find one that hangs.

use oxmapper_core::expr::{Expr, Signature, Time, Type};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const ATOMS: &[&str] = &[
    "x",
    "y",
    "x$0",
    "x$1",
    "x$$",
    "_x",
    "a",
    "b",
    "i",
    "t_x",
    "t_y",
    "pi",
    "e",
    "0",
    "1",
    "2",
    "-1",
    "0.5",
    "1e3",
    "100",
    "2147483647",
    "[1,2,3]",
    "[x,1]",
    "alive",
    "muted",
    "#x",
    "now",
    "t_now",
];
const POSTFIX: &[&str] = &[
    "",
    "",
    "",
    "[0]",
    "[1:2]",
    "[-1]",
    "[0.5]",
    "{-1}",
    "{-2}",
    "{-1.5}",
    "{-n,3}",
    "'",
    "++",
    "--",
    ".sum()",
    ".mean()",
    ".max()",
    ".min()",
    ".norm()",
    ".sort(1)",
    ".rev()",
    ".length()",
    ".diff()",
    ".ema(0.5)",
    ".edge()",
    ".index(1)",
    ".history(3).mean()",
    ".history(2).reduce(p,q->p+q)",
    ".vector.sum()",
    ".vector.reduce(p,q->p*q)",
    ".signal.sum()",
    ".signal.reduce(p,q=1->p+q)",
    ".instance.mean()",
    ".instance.count()",
    ".vector.concat(4)",
    ".signal.newest()",
];
const BINOPS: &[&str] = &[
    "+", "-", "*", "/", "%", "<", ">", "<=", ">=", "==", "!=", "&&", "||", "&", "|", "^", "<<",
    ">>", "??",
];
const FUNCS: &[&str] = &[
    "sin", "cos", "abs", "sqrt", "log", "pow", "max", "min", "atan2", "hypot", "floor", "round",
    "sign", "midiToHz", "uniform", "normal", "ema", "emd", "schmitt", "dot", "angle", "qmult",
    "qslerp", "diff", "edge", "periodic", "delay",
];

fn expr(r: &mut Rng, depth: usize) -> String {
    if depth == 0 || r.below(3) == 0 {
        return format!("{}{}", r.pick(ATOMS), r.pick(POSTFIX));
    }
    match r.below(6) {
        0 => format!(
            "{}{}{}",
            expr(r, depth - 1),
            r.pick(BINOPS),
            expr(r, depth - 1)
        ),
        1 => format!("({}){}", expr(r, depth - 1), r.pick(POSTFIX)),
        2 => format!(
            "{}?{}:{}",
            expr(r, depth - 1),
            expr(r, depth - 1),
            expr(r, depth - 1)
        ),
        3 => {
            let n = 1 + r.below(3);
            let args: Vec<String> = (0..n).map(|_| expr(r, depth - 1)).collect();
            format!("{}({})", r.pick(FUNCS), args.join(","))
        }
        4 => format!("-{}", expr(r, depth - 1)),
        _ => format!("!{}", expr(r, depth - 1)),
    }
}

fn program(r: &mut Rng) -> String {
    let mut parts = Vec::new();
    for _ in 0..r.below(3) {
        let lhs = r.pick(&[
            "a",
            "b",
            "i",
            "n",
            "y{-1}",
            "t_y{-1}",
            "muted",
            "alive",
            "a[1]",
            "[y[0],y[1]]",
        ]);
        let op = r.pick(&["=", "=", "+=", "-=", "*=", "|="]);
        parts.push(format!("{lhs}{op}{}", expr(r, 3)));
    }
    let lhs = r.pick(&["y", "y", "y", "y[0]", "y[1:2]", "[y[0],y[2]]"]);
    parts.push(format!("{lhs}={}", expr(r, 4)));
    let mut s = parts.join(";");
    // sometimes damage the text
    if r.below(4) == 0 && !s.is_empty() {
        let pos = r.below(s.len());
        let junk = r.pick(&[
            "(", ")", "[", "]", "{", "}", ",", ";", ":", "?", "$", "#", "=", ".", "->", " ", "",
        ]);
        if s.is_char_boundary(pos) {
            s.insert_str(pos, junk);
        }
    }
    if r.below(5) == 0 {
        let cut = r.below(s.len() + 1);
        s.truncate(cut);
    }
    s
}

fn signature(r: &mut Rng) -> Signature {
    let ty = [Type::Int32, Type::Float, Type::Double][r.below(3)];
    Signature {
        ty,
        len: 1 + r.below(4),
    }
}

#[test]
fn random_expressions_never_panic() {
    let seed = std::env::var("FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x5EED_1234_ABCD_0001u64);
    let mut r = Rng(seed | 1);
    let values = [
        0.0,
        1.0,
        -1.0,
        0.5,
        3.0,
        -7.25,
        1e30,
        -1e30,
        f64::NAN,
        f64::INFINITY,
        2147483647.0,
    ];
    let mut accepted = 0;
    let iterations = if cfg!(debug_assertions) {
        20_000
    } else {
        200_000
    };
    for _ in 0..iterations {
        let text = program(&mut r);
        let sources: Vec<Signature> = (0..1 + r.below(3)).map(|_| signature(&mut r)).collect();
        let dst = signature(&mut r);
        if let Ok(path) = std::env::var("FUZZ_TRACE") {
            std::fs::write(&path, format!("{text}\t{sources:?}\t{dst:?}\n")).unwrap();
        }
        let Ok(mut e) = Expr::new(&text, &sources, dst) else {
            continue;
        };
        accepted += 1;
        for k in 0..6u32 {
            let t = Time::new(3_900_000_000, k << 28);
            for (j, s) in sources.iter().enumerate() {
                let v: Vec<f64> = (0..s.len).map(|_| values[r.below(values.len())]).collect();
                e.set_input(j, &v, t);
            }
            e.evaluate(t);
            let _ = e.output();
        }
    }
    assert!(
        accepted > iterations / 50,
        "only {accepted} expressions parsed"
    );
}
