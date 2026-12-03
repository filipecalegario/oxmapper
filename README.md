# oxmapper

A Rust reimplementation of [libmapper](https://github.com/libmapper/libmapper) that is wire compatible with the original C library. This is not a binding: if you want to call the C library from Rust, use `libmapper-rs`.

## Goals

1. Create and edit mappings directly in the browser, without an intermediate Python server.
2. Run devices on embedded targets such as ESP32, Bela and similar boards.
3. Interoperate with the existing ecosystem (webmapper, Max/Pd, Python, C devices).

## Architecture

The heart of the project is a `no_std` + `alloc`, sans-IO core. It holds the data model, the OSC codec, the protocol state machine and, later, the expression engine, but it never opens a socket or reads a clock. Each platform provides a thin runtime that feeds the core with incoming packets and the current time, and sends whatever the core produces.

| Crate | Role | Target |
| --- | --- | --- |
| `oxmapper-core` | Data model, OSC, protocol, expressions. No I/O. | any (`no_std`) |
| `oxmapper` | Runtime with UDP multicast and TCP | desktop, Linux, Bela |
| `oxmapper-gateway` | Bridge between the multicast bus and WebSocket | desktop or a server on the local network |
| `oxmapper-wasm` | Graph and mapping editor support in the browser | `wasm32-unknown-unknown` |
| `oxmapper-esp` (planned) | ESP32 runtime | `esp-idf-svc` (std) first, `embassy` later |

### Browser

Browsers cannot speak UDP, let alone multicast. So `oxmapper-wasm` runs the same core inside the page and talks to `oxmapper-gateway` over WebSocket; the gateway only relays OSC packets between the WebSocket and the network. All protocol logic lives in the browser, and the gateway stays small enough to run on a Raspberry Pi or on the user's laptop.

### Bela

Bela runs Linux, so it uses the regular `oxmapper` crate. The constraint is the audio thread, which must never block or allocate: the API for updating and reading signals from that thread will use lock-free queues, keeping networking and protocol handling on an auxiliary thread.

### ESP32

The shortest path is `esp-idf-svc`, which provides `std` and sockets with multicast support, so most of the desktop runtime can be reused. A `no_std` version on top of `embassy-net` can come later if memory or power consumption require it.

## Interoperability

Every libmapper message is plain OSC over UDP or TCP. The `interop/` folder uses the official libmapper (through its Python package, which bundles the C library) as an oracle: it captures the real traffic and will run oxmapper devices against C devices.

## Status and roadmap

1. OSC codec, name allocation (`/name/probe`, `/name/registered`) and announcement (`/sync`, `/device`). Goal: an oxmapper device shows up in webmapper. **Done:** a C `mpr_graph` discovers oxmapper devices and their signals, and Rust and C devices share name allocation correctly (see `interop/`).
2. Signals and direct or linear maps between an oxmapper device and a C device. **Done:** maps requested by a C graph work in both directions (Rust to C, C to Rust, Rust to Rust), with libmapper's default linear expression or simple expressions like `y=x*10+1`, processing at the source or the destination, live expression changes (`/map/modify`), unmapping, and link pings that keep maps alive. The handshake is documented in `docs/protocol-maps.md`. Limits for now: one-to-one maps only, no instances, and only linear arithmetic expressions (anything else is rejected rather than miscomputed until phase 4).
3. WebSocket gateway and a first graph view in the browser.
4. Expression engine, using the cases in libmapper's `test/testparser.c` as differential tests.
5. Instances, convergent maps and switching the map processing location.
6. ESP32 runtime.

## Trying it

```sh
cargo test
cargo run -p oxmapper --example instrument -- mydevice 60 --ramp
```

While the example runs, the device should appear in webmapper or any other libmapper tool on the same network; map its `out` signal to any input and you should see a ramp. Set `OXMAPPER_TRACE=1` to print every admin message the device sends and receives.

The device uses the network interface libmapper itself would choose (the last active IPv4 interface, skipping VPN tunnels), so Rust and C devices on the same machine meet on the same network. Use `Options::interface` to pick another one.

## License

LGPL-2.1-or-later, the same license as libmapper, since the code is written with the original implementation as reference.
