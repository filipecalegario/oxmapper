// Headless check of the browser stack: loads the same WebAssembly module the
// web UI uses, talks to a running oxmapper-gateway over WebSocket, and prints
// what the graph sees. Optionally requests a map.
//
// Usage: node interop/web_graph_check.mjs [seconds] [src dst [expr]]
// Needs Node 22+ (global WebSocket) and web/pkg built with web/build.sh.

import { readFile } from "node:fs/promises";
import init, { WebGraph } from "../web/pkg/oxmapper_wasm.js";

const [secs = "4", src, dst, expr] = process.argv.slice(2);
await init({ module_or_path: await readFile(new URL("../web/pkg/oxmapper_wasm_bg.wasm", import.meta.url)) });

const ws = new WebSocket(process.env.GATEWAY ?? "ws://127.0.0.1:8970/ws");
ws.binaryType = "arraybuffer";
let graph;
const pump = () => {
  let f;
  while ((f = graph.next_frame())) ws.send(f);
};
ws.onopen = () => {
  graph = new WebGraph(Date.now());
  pump();
};
ws.onmessage = (e) => {
  if (typeof e.data === "string") return console.log("gateway:", e.data);
  graph.receive(new Uint8Array(e.data), Date.now());
  pump();
};
const timer = setInterval(() => graph && (graph.tick(Date.now()), pump()), 50);
if (src && dst) {
  setTimeout(() => {
    graph.map(src, dst, expr);
    pump();
    console.log(`map requested ${src} -> ${dst}`);
  }, 2000);
}
setTimeout(() => {
  clearInterval(timer);
  const s = JSON.parse(graph.snapshot());
  for (const d of s.devices) console.log("DEVICE", d.name, d.host, d.props.lib_version);
  for (const x of s.signals) console.log("  SIGNAL", x.full, x.direction, x.props.type, x.props.min, x.props.max);
  for (const m of s.maps) console.log("  MAP", m.src, "->", m.dst, m.expr);
  ws.close();
  process.exit(0);
}, Number(secs) * 1000);
