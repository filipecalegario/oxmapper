# Interoperability harness

These scripts use the official libmapper (the `libmapper` Python package bundles the C library) as an oracle for oxmapper. Run them with [uv](https://docs.astral.sh/uv/) from this folder; `uv run` installs the dependencies on first use.

| Script | What it does |
| --- | --- |
| `sniff.py [seconds]` | Joins the multicast bus and prints every OSC message, bundles included. |
| `c_device.py [seconds] [name]` | Runs a C device with one output and one input signal. |
| `c_graph.py [seconds]` | Runs a C observer (`mpr.Graph`, as webmapper does) and prints the devices and signals it discovers. |
| `subscribe_probe.py <device> [seconds]` | Subscribes to a device with raw OSC and prints its unicast replies. |

## Checks done so far

Observing a Rust device from C:

```sh
cargo build -p oxmapper --example announce
../target/debug/examples/announce oxdev 10 &
uv run python c_graph.py 4
```

Name allocation between Rust and C devices sharing a prefix (each order should end with `shared.1` and `shared.2`):

```sh
../target/debug/examples/announce shared 7 &
sleep 1.5; uv run python c_device.py 4 shared
```

## Captures

The `captures/` folder keeps reference traffic recorded with libmapper 2.6.1: startup of a C device, a C graph discovering it, the unicast reply to a subscription, and the same graph discovering an oxmapper device.
