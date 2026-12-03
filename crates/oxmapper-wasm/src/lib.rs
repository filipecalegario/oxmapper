//! WebAssembly bindings for oxmapper.
//!
//! [`WebGraph`] runs the sans-IO [`Graph`] inside the page. The page moves
//! bytes between it and `oxmapper-gateway` over a WebSocket:
//!
//! ```js
//! const graph = new WebGraph(Date.now());
//! ws.onmessage = (e) => graph.receive(new Uint8Array(e.data), Date.now());
//! setInterval(() => {
//!   graph.tick(Date.now());
//!   let f;
//!   while ((f = graph.next_frame())) ws.send(f);
//! }, 50);
//! ```
//!
//! The state is read with [`WebGraph::snapshot`] (JSON), and edits are made
//! with [`WebGraph::map`], [`WebGraph::set_expression`] and [`WebGraph::unmap`].

use oxmapper_core::graph::Props;
use oxmapper_core::osc::Arg;
use oxmapper_core::{Graph, Micros, SansIo, frame};
use serde_json::{Map, Value, json};
use wasm_bindgen::prelude::*;

fn micros(now_ms: f64) -> Micros {
    (now_ms * 1000.0) as Micros
}

fn arg_json(a: &Arg) -> Value {
    match a {
        Arg::Int(i) => json!(i),
        // 64-bit ids do not fit in a JS number; keep them exact as strings.
        Arg::Long(i) => json!((*i as u64).to_string()),
        Arg::Float(f) => json!(f),
        Arg::Double(d) => json!(d),
        Arg::Str(s) | Arg::Symbol(s) => json!(s),
        Arg::Char(c) => json!(c.to_string()),
        Arg::True => json!(true),
        Arg::False => json!(false),
        Arg::Nil | Arg::Infinitum => Value::Null,
        Arg::Time(t) => json!(t.0.to_string()),
        Arg::Blob(b) => json!(b.len()),
    }
}

fn values_json(v: &[Arg]) -> Value {
    match v {
        [one] => arg_json(one),
        many => Value::Array(many.iter().map(arg_json).collect()),
    }
}

fn props_json(p: &Props) -> Value {
    Value::Object(
        p.iter()
            .map(|(k, v)| (k.clone(), values_json(v)))
            .collect::<Map<_, _>>(),
    )
}

#[wasm_bindgen]
pub struct WebGraph {
    graph: Graph,
}

#[wasm_bindgen]
impl WebGraph {
    #[wasm_bindgen(constructor)]
    pub fn new(now_ms: f64) -> WebGraph {
        WebGraph {
            graph: Graph::new(micros(now_ms)),
        }
    }

    /// Feed a binary WebSocket message received from the gateway.
    pub fn receive(&mut self, frame: &[u8], now_ms: f64) {
        if let Some((channel, from, payload)) = frame::decode_incoming(frame) {
            self.graph
                .handle_packet(channel, from, payload, micros(now_ms));
        }
    }

    /// Run timers (lease renewal, timeouts). Call a few times per second.
    pub fn tick(&mut self, now_ms: f64) {
        self.graph.handle_timeout(micros(now_ms));
    }

    /// Next frame to send to the gateway, if any.
    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        self.graph
            .poll_transmit()
            .map(|t| frame::encode_outgoing(&t))
    }

    /// Increases whenever the graph changes; cheap way to know when to redraw.
    pub fn revision(&self) -> f64 {
        self.graph.revision() as f64
    }

    /// The whole graph as JSON: `{devices, signals, maps}`.
    pub fn snapshot(&self) -> String {
        let devices: Vec<Value> = self
            .graph
            .devices()
            .map(|d| {
                json!({
                    "name": d.name,
                    "host": d.host.map(|h| format!("{}.{}.{}.{}", h[0], h[1], h[2], h[3])),
                    "props": props_json(&d.props),
                })
            })
            .collect();
        let signals: Vec<Value> = self
            .graph
            .signals()
            .map(|s| {
                json!({
                    "device": s.device,
                    "name": s.name,
                    "full": s.full_name(),
                    "direction": s.direction(),
                    "props": props_json(&s.props),
                })
            })
            .collect();
        let maps: Vec<Value> = self
            .graph
            .maps()
            .map(|m| {
                json!({
                    "id": m.id.map(|i| i.to_string()),
                    "src": m.src,
                    "dst": m.dst,
                    "expr": m.expr(),
                    "props": props_json(&m.props),
                })
            })
            .collect();
        json!({ "devices": devices, "signals": signals, "maps": maps }).to_string()
    }

    /// Ask every device to announce itself again.
    pub fn refresh(&mut self) {
        self.graph.who();
    }

    /// Request a map. Pass `undefined` for libmapper's default linear scaling.
    pub fn map(&mut self, src: &str, dst: &str, expr: Option<String>) {
        self.graph.map(src, dst, expr.as_deref());
    }

    pub fn set_expression(&mut self, src: &str, dst: &str, expr: &str) {
        self.graph.set_expression(src, dst, expr);
    }

    pub fn set_muted(&mut self, src: &str, dst: &str, muted: bool) {
        self.graph.set_muted(src, dst, muted);
    }

    pub fn unmap(&mut self, src: &str, dst: &str) {
        self.graph.unmap(src, dst);
    }
}
