//! Differential tests of the expression engine against libmapper's C engine.
//!
//! `interop/expr/cases/*.tsv` lists expressions with their signal types and
//! input values; `interop/expr/expected/*.jsonl` holds what the C engine
//! produced for them (recorded with `interop/expr/oracle.c`). This test runs
//! the same evaluation loop and compares parse results, status bits, output
//! values and output timetags step by step.

use std::path::PathBuf;

use oxmapper_core::expr::{Expr, Signature, Time, Type};
use serde_json::Value as Json;

const BASE_SEC: u32 = 3_900_000_000;

fn time_at(k: usize) -> Time {
    Time::new(BASE_SEC + (k / 4) as u32, ((k % 4) as u32) << 30)
}

fn parse_type(c: u8) -> Type {
    match c {
        b'i' => Type::Int32,
        b'f' => Type::Float,
        _ => Type::Double,
    }
}

fn parse_sig(s: &str) -> Signature {
    Signature {
        ty: parse_type(s.as_bytes()[0]),
        len: s[1..].parse().unwrap(),
    }
}

struct Case {
    name: String,
    expr: String,
    sources: Vec<Signature>,
    dst: Signature,
    iterations: usize,
    sets: Vec<Vec<Vec<f64>>>,
}

fn parse_case(line: &str) -> Case {
    let f: Vec<&str> = line.split('\t').collect();
    let sources: Vec<Signature> = f[2].split(',').map(parse_sig).collect();
    let sets = f[5]
        .split(';')
        .map(|set| {
            let parts: Vec<&str> = set.split('|').collect();
            (0..sources.len())
                .map(|i| {
                    let vals: Vec<f64> = parts
                        .get(i)
                        .unwrap_or(&"0")
                        .split(',')
                        .map(|v| v.parse().unwrap())
                        .collect();
                    // the oracle repeats the last value to fill the vector
                    (0..sources[i].len)
                        .map(|j| *vals.get(j).or(vals.last()).unwrap())
                        .collect()
                })
                .collect()
        })
        .collect();
    Case {
        name: f[0].into(),
        expr: f[1].into(),
        sources,
        dst: parse_sig(f[3]),
        iterations: f[4].parse().unwrap(),
        sets,
    }
}

fn expected_num(v: &Json) -> Option<f64> {
    match v {
        Json::Null => None,
        Json::String(s) => Some(match s.as_str() {
            "nan" => f64::NAN,
            "inf" => f64::INFINITY,
            _ => f64::NEG_INFINITY,
        }),
        n => n.as_f64(),
    }
}

/// Distance in units in the last place, after rounding both to the type.
fn ulps(ty: Type, a: f64, b: f64) -> u64 {
    let key32 = |x: f32| {
        let b = x.to_bits() as i64;
        if b < 0x8000_0000 { b } else { 0x8000_0000 - b }
    };
    let key64 = |x: f64| {
        let b = x.to_bits() as i128;
        if b < 1 << 63 { b } else { (1 << 63) - b }
    };
    match ty {
        Type::Float => key32(a as f32).abs_diff(key32(b as f32)),
        _ => key64(a).abs_diff(key64(b)).min(u64::MAX as u128) as u64,
    }
}

/// With the `std` feature the engine uses the same C math library as
/// libmapper and results must be identical. Without it (the pure Rust `libm`
/// used on microcontrollers) transcendental functions may differ slightly.
const MAX_ULPS: u64 = if cfg!(feature = "std") { 0 } else { 4 };

// MAX_ULPS is 0 with the std feature
#[allow(clippy::absurd_extreme_comparisons)]
fn same(ty: Type, a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => match ty {
            Type::Int32 => a as i32 == b as i32,
            _ => (a.is_nan() && b.is_nan()) || ulps(ty, a, b) <= MAX_ULPS,
        },
        _ => false,
    }
}

/// Run one case and describe the first difference, if any.
fn check(case: &Case, expected: &Json) -> Result<(), String> {
    let parsed = expected["parsed"].as_bool().unwrap();
    let expr = Expr::new(&case.expr, &case.sources, case.dst);
    let mut e = match (parsed, expr) {
        (false, Err(_)) => return Ok(()),
        (false, Ok(_)) => return Err("C rejects it, we accept it".into()),
        (true, Err(err)) => return Err(format!("C accepts it, we reject it: {err}")),
        (true, Ok(e)) => e,
    };
    let random = case.expr.contains("uniform") || case.expr.contains("normal");
    let steps = expected["steps"].as_array().unwrap();
    for (k, step) in steps.iter().enumerate().take(case.iterations) {
        let mut t = time_at(k);
        for (j, vals) in case.sets[k % case.sets.len()].iter().enumerate() {
            e.set_input(j, vals, t);
            t.frac += 1;
        }
        let status = e.evaluate(t);
        let want_status = step["status"].as_i64().unwrap() as i32;
        if status != want_status {
            return Err(format!("step {k}: status {status}, C {want_status}"));
        }
        if random {
            continue;
        }
        let got = e.output();
        match (&step["value"], &got) {
            (Json::Null, None) => {}
            (Json::Array(want), Some(got)) => {
                for (i, w) in want.iter().enumerate() {
                    if !same(case.dst.ty, got.get(i).copied().flatten(), expected_num(w)) {
                        return Err(format!("step {k}: value {got:?}, C {want:?}"));
                    }
                }
                let tt = e.output_value().time(0, 0);
                let want_t = step["time"].as_array().unwrap();
                let want_t = (
                    want_t[0].as_u64().unwrap() as u32,
                    want_t[1].as_u64().unwrap() as u32,
                );
                if (tt.sec, tt.frac) != want_t {
                    return Err(format!(
                        "step {k}: time {}.{}, C {}.{}",
                        tt.sec, tt.frac, want_t.0, want_t.1
                    ));
                }
            }
            (w, g) => return Err(format!("step {k}: value {g:?}, C {w}")),
        }
    }
    Ok(())
}

fn run_suite(name: &str) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../interop/expr");
    let cases = std::fs::read_to_string(dir.join(format!("cases/{name}.tsv"))).unwrap();
    let expected = std::fs::read_to_string(dir.join(format!("expected/{name}.jsonl"))).unwrap();
    let cases: Vec<Case> = cases
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(parse_case)
        .collect();
    let expected: Vec<Json> = expected
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        cases.len(),
        expected.len(),
        "cases and recorded results are out of step"
    );

    let mut failures = Vec::new();
    for (case, exp) in cases.iter().zip(&expected) {
        assert_eq!(exp["name"].as_str().unwrap(), case.name);
        if let Err(msg) = check(case, exp) {
            failures.push(format!("{} `{}`: {msg}", case.name, case.expr));
        }
    }
    if !failures.is_empty() {
        panic!(
            "{} of {} cases differ from libmapper:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        );
    }
}

#[test]
fn testparser_cases_match_libmapper() {
    run_suite("testparser");
}

#[test]
fn extra_cases_match_libmapper() {
    run_suite("extra");
}
