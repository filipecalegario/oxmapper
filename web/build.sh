#!/bin/sh
# Build the WebAssembly module used by the web UI into web/pkg.
# Requires: rustup target add wasm32-unknown-unknown
#           cargo install wasm-bindgen-cli --version 0.2.130
set -e
cd "$(dirname "$0")/.."
cargo build -p oxmapper-wasm --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir web/pkg \
  target/wasm32-unknown-unknown/release/oxmapper_wasm.wasm
echo "built web/pkg"
