// oxmapper web UI: the libmapper graph runs in WebAssembly inside this page;
// the gateway only relays packets between the page and the network.

import init, { WebGraph } from "./pkg/oxmapper_wasm.js";

const $ = (id) => document.getElementById(id);
const els = {
  status: $("status"),
  sources: $("sources"),
  destinations: $("destinations"),
  wires: $("wires"),
  board: $("board"),
  empty: $("empty"),
  editor: $("editor"),
  edSrc: $("ed-src"),
  edDst: $("ed-dst"),
  edForm: $("ed-form"),
  edExpr: $("ed-expr"),
  edMuted: $("ed-muted"),
};

let graph = null;
let ws = null;
let state = { devices: [], signals: [], maps: [] };
let lastRevision = -1;
let armed = null; // full name of the output waiting for an input
let selected = null; // { src, dst } of the map being edited

// ---------------------------------------------------------------------------
// Transport

function setStatus(s) {
  els.status.dataset.state = s;
  els.status.textContent = s;
}

function pump() {
  if (!graph || !ws || ws.readyState !== WebSocket.OPEN) return;
  let f;
  while ((f = graph.next_frame())) ws.send(f);
}

function connect() {
  const url = `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`;
  ws = new WebSocket(url);
  ws.binaryType = "arraybuffer";
  setStatus("connecting");
  ws.onopen = () => {
    setStatus("online");
    graph = new WebGraph(Date.now());
    pump();
  };
  ws.onmessage = (e) => {
    if (typeof e.data === "string") return; // gateway hello
    graph.receive(new Uint8Array(e.data), Date.now());
    pump();
  };
  ws.onclose = () => {
    setStatus("offline");
    graph = null;
    setTimeout(connect, 1500);
  };
}

// ---------------------------------------------------------------------------
// Rendering

const fmt = (v) => (Array.isArray(v) ? `[${v.map(fmt).join(", ")}]` : typeof v === "number" ? +v.toFixed(3) : v);

function signalMeta(s) {
  const p = s.props;
  const parts = [];
  if (p.type) parts.push({ f: "float", i: "int", d: "double" }[p.type] ?? p.type);
  if (p.length > 1) parts.push(`×${p.length}`);
  if (p.min !== undefined && p.max !== undefined) parts.push(`${fmt(p.min)} … ${fmt(p.max)}`);
  if (p.unit && p.unit !== "unknown") parts.push(p.unit);
  return parts.join("  ");
}

function renderColumn(container, direction) {
  container.replaceChildren();
  for (const d of state.devices) {
    const sigs = state.signals.filter((s) => s.device === d.name && s.direction === direction);
    if (!sigs.length) continue;
    const card = document.createElement("article");
    card.className = "device";
    const head = document.createElement("header");
    const name = document.createElement("strong");
    name.textContent = d.name;
    const host = document.createElement("small");
    host.textContent = [d.props.lib_version, d.host].filter(Boolean).join("  ");
    head.append(name, host);
    card.append(head);
    for (const s of sigs) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "signal";
      b.dataset.full = s.full;
      b.dataset.direction = direction;
      if (armed === s.full) b.classList.add("armed");
      const label = document.createElement("span");
      label.textContent = s.name;
      const meta = document.createElement("span");
      meta.className = "meta";
      meta.textContent = signalMeta(s);
      b.append(label, meta);
      b.addEventListener("click", () => onSignalClick(s));
      card.append(b);
    }
    container.append(card);
  }
}

function anchor(full, side) {
  const el = els.board.querySelector(`.signal[data-full="${CSS.escape(full)}"][data-direction="${side === "src" ? "output" : "input"}"]`);
  if (!el) return null;
  const r = el.getBoundingClientRect();
  const b = els.board.getBoundingClientRect();
  return { x: (side === "src" ? r.right : r.left) - b.left, y: r.top + r.height / 2 - b.top };
}

function curve(a, b) {
  const dx = Math.max(40, (b.x - a.x) / 2);
  return `M ${a.x} ${a.y} C ${a.x + dx} ${a.y}, ${b.x - dx} ${b.y}, ${b.x} ${b.y}`;
}

function drawWires() {
  const svg = els.wires;
  svg.replaceChildren();
  const ns = "http://www.w3.org/2000/svg";
  for (const m of state.maps) {
    const a = anchor(m.src, "src");
    const b = anchor(m.dst, "dst");
    if (!a || !b) continue;
    const d = curve(a, b);
    const isSel = selected && selected.src === m.src && selected.dst === m.dst;
    const line = document.createElementNS(ns, "path");
    line.setAttribute("d", d);
    if (isSel) line.classList.add("selected");
    if (m.props.muted === true) line.classList.add("muted");
    const hit = document.createElementNS(ns, "path");
    hit.setAttribute("d", d);
    hit.classList.add("hit");
    const title = document.createElementNS(ns, "title");
    title.textContent = `${m.src} → ${m.dst}\n${m.expr ?? ""}`;
    hit.append(title);
    hit.addEventListener("click", (e) => {
      e.stopPropagation();
      select(m);
    });
    svg.append(line, hit);
  }
}

function render() {
  renderColumn(els.sources, "output");
  renderColumn(els.destinations, "input");
  els.empty.hidden = state.devices.length > 0;
  drawWires();
  if (selected) {
    const m = state.maps.find((x) => x.src === selected.src && x.dst === selected.dst);
    if (!m) closeEditor();
    else if (document.activeElement !== els.edExpr) fillEditor(m);
  }
}

// ---------------------------------------------------------------------------
// Interaction

function onSignalClick(s) {
  if (!graph) return;
  if (s.direction === "output") {
    armed = armed === s.full ? null : s.full;
  } else if (armed) {
    const exists = state.maps.some((m) => m.src === armed && m.dst === s.full);
    if (!exists) graph.map(armed, s.full, undefined);
    pump();
    armed = null;
  }
  render();
}

function fillEditor(m) {
  els.edSrc.textContent = m.src;
  els.edDst.textContent = m.dst;
  els.edExpr.value = m.expr ?? "";
  els.edMuted.checked = m.props.muted === true;
}

function select(m) {
  selected = { src: m.src, dst: m.dst };
  els.editor.hidden = false;
  fillEditor(m);
  drawWires();
}

function closeEditor() {
  selected = null;
  els.editor.hidden = true;
  drawWires();
}

els.edForm.addEventListener("submit", (e) => {
  e.preventDefault();
  if (!graph || !selected) return;
  graph.set_expression(selected.src, selected.dst, els.edExpr.value);
  els.edExpr.blur();
  pump();
});
els.edMuted.addEventListener("change", () => {
  if (!graph || !selected) return;
  graph.set_muted(selected.src, selected.dst, els.edMuted.checked);
  pump();
});
$("ed-unmap").addEventListener("click", () => {
  if (!graph || !selected) return;
  graph.unmap(selected.src, selected.dst);
  pump();
  closeEditor();
});
$("ed-close").addEventListener("click", closeEditor);
$("refresh").addEventListener("click", () => {
  graph?.refresh();
  pump();
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    armed = null;
    closeEditor();
    render();
  }
  const typing = document.activeElement === els.edExpr;
  if (!typing && selected && (e.key === "Delete" || e.key === "Backspace")) {
    $("ed-unmap").click();
  }
});
window.addEventListener("resize", drawWires);

// ---------------------------------------------------------------------------
// Main loop

await init();
connect();
setInterval(() => {
  if (!graph) return;
  graph.tick(Date.now());
  pump();
  const rev = graph.revision();
  if (rev !== lastRevision) {
    lastRevision = rev;
    state = JSON.parse(graph.snapshot());
    render();
  }
}, 50);
