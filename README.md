# oxmapper

A Rust reimplementation of [libmapper](https://github.com/libmapper/libmapper) that is wire compatible with the original C library. This is not a binding: if you want to call the C library from Rust, use `libmapper-rs`.

## Goals

1. Create and edit mappings directly in the browser, without an intermediate Python server.
2. Run devices on embedded targets such as ESP32, Bela and similar boards.
3. Interoperate with the existing ecosystem (webmapper, Max/Pd, Python, C devices).

## Architecture

The heart of the project is a `no_std` + `alloc`, sans-IO core. It holds the data model, the OSC codec, the protocol state machine and the expression engine, but it never opens a socket or reads a clock. Each platform provides a thin runtime that feeds the core with incoming packets and the current time, and sends whatever the core produces.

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
2. Signals and direct or linear maps between an oxmapper device and a C device. **Done:** maps requested by a C graph work in both directions (Rust to C, C to Rust, Rust to Rust), with libmapper's default linear expression or simple expressions like `y=x*10+1`, processing at the source or the destination, live expression changes (`/map/modify`), unmapping, and link pings that keep maps alive. The handshake is documented in `docs/protocol-maps.md`. Limits for now: one-to-one maps only and no instances.
3. WebSocket gateway and a first graph view in the browser. **Done:** the core gained a `Graph` (the observer and editor role webmapper plays), `oxmapper-wasm` runs it in the page, and `oxmapper-gateway` relays packets and serves the UI. From the browser you can see every device and signal on the network, C and Rust alike, create maps by clicking, edit their expressions, mute them and remove them.
4. Expression engine. **Done:** the whole libmapper expression language (operators, functions, vectors and indexing, history and filters, user variables, timetags, `alive` and `muted`, reductions with `reduce()`, convergent sources) is a close port of libmapper's engine in `oxmapper-core::expr`. It is checked against the C engine itself: 781 recorded cases, all of libmapper's `test/testparser.c` plus 608 more, give the same parse result, status, values and timetags bit for bit (see `interop/expr`). A fuzz test makes sure no expression can crash or hang a device. Maps between C and Rust devices now accept any expression, processed on either side.
5. Instances, convergent maps and switching the map processing location.
6. ESP32 runtime.

## Mapping in the browser

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130
web/build.sh                          # builds web/pkg
cargo run -p oxmapper-gateway         # then open http://127.0.0.1:8970
```

Start a few devices (`cargo run -p oxmapper --example instrument -- synth 600`, a C libmapper program, Max or Pd patches) and they show up in the page. Click an output, then an input, to map them; click a connection to edit its expression, mute it or remove it.

All protocol logic runs in the page; the gateway only moves bytes between the WebSocket and the network, and gives each browser tab its own sockets. It listens on localhost by default because anyone who can reach it can act on the libmapper network; use `--bind 0.0.0.0:8970` to open it to the LAN deliberately.

## Trying it

```sh
cargo test
cargo run -p oxmapper --example instrument -- mydevice 60 --ramp
```

While the example runs, the device should appear in webmapper or any other libmapper tool on the same network; map its `out` signal to any input and you should see a ramp. Set `OXMAPPER_TRACE=1` to print every admin message the device sends and receives.

The device uses the network interface libmapper itself would choose (the last active IPv4 interface, skipping VPN tunnels), so Rust and C devices on the same machine meet on the same network. Use `Options::interface` to pick another one.

## License

LGPL-2.1-or-later, the same license as libmapper, since the code is written with the original implementation as reference.
