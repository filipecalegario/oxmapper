"""Generate cases/extra.tsv: expressions beyond libmapper's own test suite.

The cases favour breadth: every function in every type, operators with
mixed types, edge values (zero, negative, NaN, infinity, large integers),
history, vectors, user variables, reductions, convergent maps and syntax
errors. Results are recorded from the C engine by oracle.c.

Usage: python3 gen_cases.py > cases/extra.tsv
"""

ITER = 8

# Input pools per type; each case cycles through 4 sets.
POOLS = {
    "i": [[3, -7, 12, 0], [-2147483647, 5, -1, 1], [0, 0, 0, 0], [100, -100, 7, 2]],
    "f": [[0.5, -1.25, 3.0, 0.0], [2.0, -0.0, 1e30, -7.5], [0.0, 0.0, 0.0, 0.0], [10.0, 0.125, -3.0, 440.0]],
    "d": [[0.1, -2.5, 4.25, 1.0], [1e300, -0.75, 3.0, -1.0], [0.0, 0.0, 0.0, 0.0], [69.0, 0.001, -6.0, 2.0]],
}
SPECIAL = {
    "f": [["nan", 1.0, "inf", "-inf"], [0.0, "-inf", 2.0, "nan"]],
    "d": [["nan", 1.0, "inf", "-inf"], [0.0, "-inf", 2.0, "nan"]],
}

cases = []


def sets_for(srcs, special=False):
    out = []
    for k in range(4):
        parts = []
        for j, (t, n) in enumerate(srcs):
            pool = POOLS[t]
            if special and t in SPECIAL:
                vals = SPECIAL[t][k % 2]
            else:
                vals = pool[(k + j) % 4]
            parts.append(",".join(str(vals[(i + j) % 4]) for i in range(n)))
        out.append("|".join(parts))
    return ";".join(out)


def add(expr, srcs="f1", dst="f1", special=False, it=ITER):
    src_list = [(s[0], int(s[1:])) for s in srcs.split(",")]
    name = f"extra-{len(cases) + 1:03d}"
    cases.append("\t".join([name, expr, srcs, dst, str(it), sets_for(src_list, special)]))


TYPES = ["i1", "f1", "d1"]

# --- operators, precedence and typing
for s in TYPES:
    for d in TYPES:
        add("y=x*2+1", s, d)
        add("y=x/2", s, d)
        add("y=x%3", s, d)
        add("y=-x", s, d)
        add("y=(x>1)+(x<=0)*2+(x==0)*4+(x!=3)*8", s, d)
        add("y=x&&1||0", s, d)
        add("y=!x", s, d)
        add("y=x?1:2", s, d)
        add("y=x?:7", s, d)
for e in [
    "y=1+2*3-4/2", "y=(1+2)*3", "y=10-4-3", "y=2*3%4", "y=1<2==1", "y=1|2^3&4", "y=7>>1<<2",
    "y=1?2:3?4:5", "y=0?2:3?4:5", "y=x>0?x<5?1:2:3", "y=-x*-2", "y=--x", "y=x- -x", "y=x--x",
    "y=1/2+x", "y=x+1/2", "y=x*(1/2)", "y=1/2*x", "y=x*1/2", "y=2.5+1/2", "y=1e3+x", "y=.5*x",
    "y=2.*x", "y=x*1e-3", "y=pi*x", "y=e*x", "y=x*0", "y=0*x", "y=x*1", "y=x+0", "y=0-x", "y=x/1",
    "y=x||1", "y=1||x", "y=x&&0", "y=x^0", "y=x|0", "y=x&0", "y=x<<0",
    "y=x ?? 3", "y=x??1+2", "y=!x+1", "y=!x*2", "y=!!x",
]:
    for s in ["i1", "f1"]:
        add(e, s, s)
for d in TYPES:
    add("y=2147483647+x", "i1", d)
    add("y=x*65536*65536", "i1", d)
    add("y=x/0.0", "f1", d)
    add("y=x%0", "i1", d)
    add("y=1/x", "i1", d)
    add("y=1/x", "f1", d)
    add("y=x/x", "f1", d)
    add("y=x<<33", "i1", d)
    add("y=x>>40", "i1", d)
    add("y=-x>>1", "i1", d)

# --- edge values: NaN, infinity
for e in ["y=x+1", "y=x*0", "y=x>0", "y=x==x", "y=x!=x", "y=x-x", "y=x/x", "y=sqrt(x)", "y=x?1:2",
          "y=max(x,0)", "y=sign(x)", "y=x%2", "y=abs(x)", "y=log(x)", "y=x{-1}"]:
    for s in ["f1", "d1"]:
        add(e, s, s, special=True)

# --- scalar functions in every type
FUNCS1 = ["abs", "acos", "acosh", "asin", "asinh", "atan", "atanh", "cbrt", "ceil", "cos", "cosh",
          "exp", "exp2", "floor", "hzToMidi", "log", "log10", "log2", "logb", "midiToHz", "round",
          "sign", "sin", "sinh", "sqrt", "tan", "tanh", "trunc"]
FUNCS2 = ["atan2", "hypot", "max", "min", "pow"]
for fn in FUNCS1:
    for s in TYPES:
        add(f"y={fn}(x)", s, "d1" if s == "d1" else "f1")
    add(f"y={fn}(x)", "f3", "f3")
    add(f"y=x.{fn}()", "d1", "d1")
for fn in FUNCS2:
    for s in TYPES:
        add(f"y={fn}(x,2)", s, s)
        add(f"y={fn}(2,x)", s, s)
    add(f"y={fn}(x,[1,2,3])", "f3", "f3")
    add(f"y=(x).{fn}(0.5)", "d1", "d1")
add("y=MAX(x,1)+Sin(x)", "f1", "f1")
add("y=max(x)", "f3", "f1")
add("y=x.max(2)", "f3", "f3")
add("y=periodic(1,0)", "f1", "d1")

# --- vectors
for e, s, d in [
    ("y=x", "f3", "f2"), ("y=x", "f2", "f3"), ("y=x[0]", "f3", "f1"), ("y=x[-1]", "f3", "f1"),
    ("y=x[4]", "f3", "f1"), ("y=x[0.5]", "f3", "f1"), ("y=x[-0.5]", "f3", "f1"), ("y=x[2.25]", "f3", "f1"),
    ("y=x[1:2]", "f3", "f2"), ("y=x[2:1]", "f3", "f2"), ("y=x[0:2]*2", "i3", "i3"),
    ("y=[x[2],x[1],x[0]]", "f3", "f3"), ("y=[1,2,3]+x", "f3", "f3"), ("y=[1,2]+x", "f3", "f3"),
    ("y=x+[1,2]", "f3", "f3"), ("y=[1,2.5,3]", "i1", "f3"), ("y=[x,x*2]", "f1", "f2"),
    ("y=[x,x]", "f2", "f4"), ("y[1]=x", "f1", "f3"), ("y[2]=x[0];y[0]=x[1]", "f2", "f3"),
    ("y[0:1]=x", "f2", "f3"), ("[y[0],y[2]]=[x,x*2]", "f1", "f3"), ("y=x*[1,0.5,0.25]", "i3", "f3"),
    ("y=x.length()", "f3", "i1"), ("y=x.sum()", "f3", "f1"), ("y=x.mean()", "i3", "f1"),
    ("y=x.product()", "f3", "f1"), ("y=x.max()", "i3", "i1"), ("y=x.min()", "d3", "d1"),
    ("y=x.center()", "f3", "f1"), ("y=x.norm()", "f3", "f1"), ("y=x.any()", "f3", "i1"),
    ("y=x.all()", "f3", "i1"), ("y=x.median()", "f3", "f1"), ("y=x.median()", "f2", "f1"),
    ("y=x.sort(1)", "f3", "f3"), ("y=x.sort(-1)", "i3", "i3"), ("y=x.rev()", "f3", "f3"),
    ("y=x.index(3)", "f3", "i1"), ("y=dot(x,[1,2,3])", "f3", "f1"), ("y=angle(x,[1,0])", "f2", "f1"),
    ("y=x.diff()", "f2", "f2"), ("y=diff(x)", "i1", "i1"), ("y=x'", "f2", "f2"), ("y=(x*2)'", "f1", "f1"),
    ("y=x.edge()", "f1", "i1"), ("y=edge(x>1)", "f2", "i2"), ("y=ema(x,0.5)", "f2", "f2"),
    ("y=x.ema(0.25)", "d1", "d1"), ("y=emd(x,0.5)", "f1", "f1"), ("y=schmitt(x,0.5,2)", "f1", "f1"),
    ("y=schmitt(x,[0,1],[1,2])", "i2", "i2"), ("y=qconj(x)", "f4", "f4"), ("y=qinv(x)", "f4", "f4"),
    ("y=qmult(x,[0,1,0,0])", "d4", "d4"), ("y=qslerp(x,[1,0,0,0],0.25)", "f4", "f4"),
    ("y=x.vector.sum()", "f3", "f1"), ("y=x.vector.reduce(a,b->a*b)", "i3", "i1"),
    ("y=x.vector.reduce(a,b=1->a*b)", "i3", "i1"), ("y=(x*2).vector.max()", "f3", "f1"),
    ("y=x.vector.concat(3)", "f3", "f3"),
]:
    add(e, s, d)

# --- history
for e, s, d in [
    ("y=x{-1}", "f1", "f1"), ("y=x{-2}+x{-1}", "i1", "i1"), ("y=x{-1.5}", "f1", "f1"),
    ("y=1+x{-1.5}", "f1", "f1"), ("y=x{-0.25}", "d1", "d1"), ("y=y{-1}+x", "f1", "f1"),
    ("y=y{-1}*0.9+x*0.1", "f1", "f1"), ("y=y{-2}+1", "i1", "i1"), ("y=y{-1}+x;y{-1}=10", "i1", "i1"),
    ("y=y{-1}+1;y{-1}=x", "f1", "f1"), ("y=x-x{-1}", "f2", "f2"), ("y=x{-1}[1]", "f2", "f1"),
    ("y=x{-n,4};n=n+1", "i1", "i1"), ("y=x.history(3).sum()", "f1", "f1"),
    ("y=x.history(3).mean()", "i1", "f1"), ("y=x.history(2).max()", "f2", "f2"),
    ("y=y.history(2).sum()+x", "i1", "i1"), ("y=x.history(3).concat(3)", "f1", "f3"),
    ("y=x.history(4).reduce(a,b->a+b)", "f1", "f1"), ("y=t_x-t_x{-1}", "f1", "d1"),
    ("y=t_y{-1}", "f1", "d1"), ("y=t_x", "i1", "d1"), ("y=t_x;t_y{-1}=1", "f1", "d1"),
]:
    add(e, s, d)

# --- user variables
for e, s, d in [
    ("a=x*2;y=a+1", "f1", "f1"), ("a=a+1;y=a", "f1", "f1"), ("a=a+x;y=a", "i1", "i1"),
    ("a{-1}=5;a=a+1;y=a", "i1", "i1"), ("c=0.5;y=x*c", "i1", "f1"), ("c=[1,2];y=x*c", "f2", "f2"),
    ("v=[0,0,0];v[1]=x;y=v", "f1", "f3"), ("v[2]=x;y=v", "f1", "f3"), ("i=i+1;y=[1,2,3][i]", "f1", "f1"),
    ("i=(i+1)%3;p=[10,20,30];y=p[i]", "i1", "i1"), ("m=x>0;y=m?x:-x", "f1", "f1"),
    ("muted=x<1;y=x", "f1", "f1"), ("alive=x>1;y=x", "f1", "f1"), ("y=x;muted=x<1", "f1", "f1"),
    ("count{-1}=0;count=count+1;alive=count%2;y=count", "i1", "i1"),
    ("a=1;b=a+1;c=b*2;y=c+x", "i1", "i1"), ("ema=ema*0.5+x*0.5;y=ema", "f1", "f1"),
    ("a+=x;y=a", "f1", "f1"), ("a-=1;a*=2;y=a", "i1", "i1"), ("y=x;y+=1", "f1", "f1"),
    ("y=x;y*=2;y-=1", "i1", "i1"), ("y=x;y<<=1", "i1", "i1"), ("y=x;y|=1", "i1", "i1"),
    ("a++;y=a", "i1", "i1"), ("y=a++", "i1", "i1"), ("y=++a", "i1", "i1"), ("y=a--+x", "f1", "f1"),
    ("a=x;y=a.sum()", "f3", "f1"), ("a=[1,2,3];a=a.sort(-1);y=a", "f1", "f3"),
    ("t=t_x;y=t_x-t", "f1", "d1"),
]:
    add(e, s, d)

# --- convergent maps
for e, s, d in [
    ("y=x$0+x$1", "f1,f1", "f1"), ("y=x$0+x$1", "i1,d1", "f1"), ("y=x$1-x$0", "f2,i2", "f2"),
    ("y=x$$", "f1,i1", "f1"), ("y=x.signal.sum()", "f1,f1", "f1"), ("y=x.signal.mean()", "i2,f2", "f2"),
    ("y=x.signal.max()", "f1,d1,i1", "d1"), ("y=x.signal.reduce(a,b->a+b)", "f2,f2", "f2"),
    ("y=x.signal.concat(4)", "f2,f2", "f4"), ("y=x$0*_x$1", "f1,f1", "f1"), ("y=x$(1)", "f1,f1", "f1"),
    ("y=x$(x$0>0)", "f1,f1", "f1"), ("y=x$2", "f1,f1,f1", "f1"), ("y=x.signal.newest()", "f1,f1", "f1"),
    ("y=x$0+x$1[1]", "f1,f3", "f1"), ("y=t_x$1-t_x$0", "f1,f1", "d1"),
]:
    add(e, s, d)

# --- instances (a single instance)
for e, s, d in [
    ("y=x.instance.mean()", "f1", "f1"), ("y=x.instance.count()", "f1", "i1"), ("y=#x", "f1", "i1"),
    ("y=x.instance.sum()+x", "i1", "i1"), ("y=x.instance.reduce(a,b->a+b)", "f2", "f2"),
]:
    add(e, s, d)

# --- the linear expression libmapper generates for new maps
for s, d in [("f1", "f1"), ("i1", "f1"), ("f1", "i1"), ("f3", "f3"), ("d1", "i1")]:
    add("sMin=0;sMax=1;dMin=20;dMax=2000;sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;"
        "b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;", s, d)
    add("sMin=-1.5;sMax=10;dMin=0;dMax=127;sRange=sMax-sMin;m=(dMax-dMin)/sRange;b=dMin;"
        "b=(dMin*sMax-dMax*sMin)/sRange;y=m*x+b;", s, d)

# --- syntax and semantics that must be rejected (or are quirky)
for e in [
    "y=x ", " y=x", "y = x", "y=x;", "y=x;;", "y=(x", "y=x)", "y=[x", "y=x]", "y={x}", "y=x{",
    "y=x{-1", "x=1;y=x", "y=x;x=1", "y=sin", "y=sin()", "y=sin(x,1)", "y=pow(x)", "y=x.foo()",
    "y=foo(x)", "y=x$12", "y=x$", "y=1E3", "y=x**2", "y=x^2.0", "y=x=1", "z=x", "y=y", "y=x,1",
    "y=x?1", "y=x:1", "y=x?1:", "y=@x", "y=x#", "y=t_", "y=now", "y=t_now", "y=x{1}", "y=x{-1,0}",
    "y=x[1:0.5]", "y=x.history(-2).sum()", "y=x.vector.reduce(a->a)", "y=x.instance.count",
    "a=1", "y=a", "y=x;a=b", "y=_x", "y=x+_x", "y=x;muted=1", "y=x.signal.sum()",
]:
    add(e, "f2", "f2")

print("\n".join(cases))
