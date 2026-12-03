"""Extract the expressions and signal setups from libmapper's test/testparser.c.

Writes one oracle case per expression (see oracle.c for the line format) to stdout. Source values
come from a fixed pool instead of testparser's random inputs, so the recorded results are
reproducible.

Usage: python3 extract_cases.py path/to/libmapper/test/testparser.c > cases/testparser.tsv
"""

import re
import sys

TYPES = {"MPR_INT32": "i", "MPR_FLT": "f", "MPR_DBL": "d"}
CONSTS = {"MAX_DST_ARRAY_LEN": 6, "MAX_SRC_ARRAY_LEN": 3}


def num(s):
    return CONSTS.get(s) or int(s)

INT_POOL = [3, -7, 12, 0, 5, -2, 9, 1, -11, 4, 6, -3]
FLT_POOL = [1.5, -0.25, 3.75, 0.0, 2.5, -1.125, 0.5, 7.0, -3.5, 0.75, 1.0, -2.0]
DBL_POOL = [0.1, -2.5, 4.25, 1.0, -0.375, 3.0, 0.0, 6.5, -1.75, 2.25, -4.0, 0.625]

NUM_SETS = 4
ITERATIONS = 8


def c_string_at(src, pos):
    """Parse consecutive C string literals starting at src[pos] (just after the open paren)."""
    out = []
    i = pos
    while True:
        while i < len(src) and src[i] in " \t\r\n":
            i += 1
        if src.startswith("/*", i):
            i = src.index("*/", i) + 2
            continue
        if i >= len(src) or src[i] != '"':
            break
        i += 1
        s = []
        while src[i] != '"':
            if src[i] == "\\":
                s.append(src[i + 1])
                i += 2
            else:
                s.append(src[i])
                i += 1
        out.append("".join(s))
        i += 1
    return "".join(out)


def values_for(kind, length, set_idx, src_idx):
    pool = {"i": INT_POOL, "f": FLT_POOL, "d": DBL_POOL}[kind]
    start = (set_idx * 5 + src_idx * 3) % len(pool)
    return ",".join(str(pool[(start + j) % len(pool)]) for j in range(length))


def main(path):
    src = open(path).read()
    body = src[src.index("int run_tests()"):]
    types = ["i", "f", "d"]
    lens = [2, 3, 2]
    setup = None
    expr = None
    count = 0
    token = re.compile(
        r"set_expr_str\(|setup_test_multisource\(([^;]*)\);|setup_test\(([^;]*)\);"
        r"|types\[(\d)\]\s*=\s*(MPR_\w+);|lens\[(\d)\]\s*=\s*(\d+);|parse_and_eval\("
    )
    for m in token.finditer(body):
        text = m.group(0)
        if text.startswith("set_expr_str("):
            expr = c_string_at(body, m.end())
        elif text.startswith("setup_test_multisource"):
            args = [a.strip() for a in m.group(1).split(",")]
            n = num(args[0])
            setup = ([(types[i], lens[i]) for i in range(n)], TYPES[args[3]], num(args[4]))
        elif text.startswith("setup_test("):
            args = [a.strip() for a in m.group(2).split(",")]
            setup = ([(TYPES[args[0]], num(args[1]))], TYPES[args[2]], num(args[3]))
        elif m.group(3) is not None:
            types[int(m.group(3))] = TYPES[m.group(4)]
        elif m.group(5) is not None:
            lens[int(m.group(5))] = int(m.group(6))
        elif text.startswith("parse_and_eval("):
            if expr is None or setup is None:
                continue
            count += 1
            srcs, dst_type, dst_len = setup
            sets = []
            for s in range(NUM_SETS):
                sets.append("|".join(values_for(k, n, s, i) for i, (k, n) in enumerate(srcs)))
            fields = [
                f"testparser-{count:03d}",
                expr,
                ",".join(f"{k}{n}" for k, n in srcs),
                f"{dst_type}{dst_len}",
                str(ITERATIONS),
                ";".join(sets),
            ]
            print("\t".join(fields))


if __name__ == "__main__":
    main(sys.argv[1])
