# Interoperability harness

These scripts use the official libmapper (the `libmapper` Python package bundles the C library) as an oracle for oxmapper. Run them with [uv](https://docs.astral.sh/uv/) from this folder; `uv run` installs the dependencies on first use.

| Script | What it does |
| --- | --- |
| `sniff.py [seconds]` | Joins the multicast bus and prints every OSC message, bundles included. |
| `c_device.py [seconds] [name] [--ramp]` | Runs a C device with one output and one input signal; prints every value received, and with `--ramp` sends a value every 100 ms. |
| `c_graph.py [seconds]` | Runs a C observer (`mpr.Graph`, as webmapper does) and prints the devices and signals it discovers. |
| `subscribe_probe.py <device> [seconds]` | Subscribes to a device with raw OSC and prints its unicast replies. |
| `web_graph_check.mjs [seconds] [src dst [expr]]` | Loads the browser's WebAssembly graph in Node, connects to a running gateway and prints what it sees; optionally requests a map. |
| `c_map.py <src> <dst> [seconds] [expr] [--modify=S:EXPR] [--unmap-after=S]` | Asks the network for a map, as webmapper does, optionally editing its expression or releasing it later. |

## Checks done so far

Build the Rust instrument first: `cargo build -p oxmapper --examples`. It has the same signals as `c_device.py` and accepts the same `--ramp` flag.

```sh
I=../target/debug/examples/instrument

# Discovery: a C observer lists the Rust device and its signals.
$I oxdev 10 &
uv run python c_graph.py 4

# Name allocation between Rust and C devices sharing a prefix (expect shared.1 and shared.2).
$I shared 7 &
sleep 1.5; uv run python c_device.py 4 shared

# C source to Rust destination: the C side evaluates the expression.
uv run python c_device.py 10 csrc --ramp &
$I rdst 10 &
sleep 2.5; uv run python c_map.py csrc.1/out rdst.1/in 3 "y=x*10+1"

# Rust source to C destination: the Rust side evaluates it. Then edit the
# expression and finally unmap, all from the C graph.
$I rsrc 40 --ramp &
uv run python c_device.py 40 cdst &
sleep 2.5; uv run python c_map.py rsrc.1/out cdst.1/in 34 "y=x" --modify=2:y=x*1000 --unmap-after=30
```

Expressions that only the full engine handles, processed on the Rust side in both directions:

```sh
# C source, Rust destination: libmapper moves processing to the destination
# because the expression reads y{-1}.
uv run python c_device.py 14 cdev --ramp &
$I rdev 14 &
sleep 3; uv run python c_map.py cdev.1/out rdev.1/in 4 "y=y{-1}*0.5+x"

# Rust source, C destination: functions, a ternary and a vector reduction.
$I rsrc 12 --ramp &
uv run python c_device.py 12 cdst &
sleep 3; uv run python c_map.py rsrc.1/out cdst.1/in 4 "y=x>0.5?round(sin(x*3.14159)*100):-[1,2].sum()"
```

The expression engine has its own differential tests against the C engine, described in `expr/README.md`.

On a machine with several network interfaces the sniffer listens on all of them, while devices use the one libmapper picks (the last active IPv4 interface).

## Captures

The `captures/` folder keeps reference traffic recorded with libmapper 2.6.1: startup of a C device, a C graph discovering it, the unicast reply to a subscription, and the same graph discovering an oxmapper device.
