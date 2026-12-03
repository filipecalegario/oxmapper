# Expression engine differential tests

oxmapper's expression engine (`crates/oxmapper-core/src/expr`) is a port of libmapper's. These files check it against the C engine itself.

| File | What it is |
| --- | --- |
| `oracle.c` | Runs expressions through libmapper's C engine and prints, for every evaluation, the status bits, the output value and its timetag, as one JSON object per case. The evaluation loop mirrors `parse_and_eval()` in libmapper's `test/testparser.c`, with fixed inputs and timetags. |
| `build.sh [libmapper-src]` | Builds `build/oracle` from a libmapper source checkout (default `../../../libmapper`). Only the expression engine is compiled, so any liblo version works. |
| `extract_cases.py` | Extracts every expression and signal setup from libmapper's `test/testparser.c` into `cases/testparser.tsv`, with reproducible input values. |
| `gen_cases.py` | Generates `cases/extra.tsv`: every function in every type, mixed-type operators, edge values (zero, NaN, infinity, large integers), vectors, history, user variables, reductions, convergent maps and syntax errors. |
| `cases/*.tsv` | The cases: name, expression, source types and lengths, destination, number of evaluations and input values. The format is described at the top of `oracle.c`. |
| `expected/*.jsonl` | What the C engine produced for each case. |

The Rust test `crates/oxmapper-core/tests/expr_oracle.rs` replays every case and compares parse result, status, output values and timetags step by step. It does not need a C compiler; only regenerating `expected/` does:

```sh
interop/expr/build.sh
python3 interop/expr/extract_cases.py ../libmapper/test/testparser.c > interop/expr/cases/testparser.tsv
python3 interop/expr/gen_cases.py > interop/expr/cases/extra.tsv
for s in testparser extra; do interop/expr/build/oracle < interop/expr/cases/$s.tsv > interop/expr/expected/$s.jsonl; done
cargo test -p oxmapper-core --features std --test expr_oracle
```

The recorded results come from libmapper at commit `a9f2417` built with clang on arm64 (macOS).

## What "the same" means

With the `std` feature, which the desktop runtime enables, the engine calls the platform's C math library like libmapper does, and all 781 cases match bit for bit. Without it (microcontrollers) math comes from the pure Rust `libm` crate, and a few transcendental functions (`tan`, `sinh`, `acos` and the like) may differ in the last bit; the test then allows 4 units in the last place.

A few platform details matter at that level of precision, and the oracle pins them down:

* **FMA contraction.** By default clang fuses `a*b + c` into one fused multiply-add on arm64, so libmapper's own results differ in the last bit between compilers and CPUs. The oracle is built with `-ffp-contract=off`, which gives plain IEEE 754 arithmetic, as Rust does.
* **Floating point exceptions.** libmapper discards an assignment when an operation raises the "invalid" or "divide by zero" flag. Rust cannot read the FPU flags portably, so the engine derives them from operands and results. Compilers emit quiet comparisons, so comparing with NaN never raises a flag in practice, and the engine follows that. glibc also sets `errno` on overflow, which libmapper checks too; on macOS it does not, and the engine follows macOS.
* **Integer edge cases.** Integer overflow wraps and `x % 0` returns `x`, which is what libmapper does on arm64.

## Differences on purpose

The port keeps libmapper's behaviour, quirks included (`product()` always returns 0, for example), so that a map computes the same on a C and a Rust device. It departs only where the C code would crash or hang: malformed expressions that make the C parser read outside its stack are rejected, and some nested reductions, such as `y=(x.history(3).mean()).history(2).reduce(p,q->p+q)`, make libmapper loop forever while oxmapper rejects or evaluates them. Evaluation is also capped at about a million steps, so no expression can freeze a device.
