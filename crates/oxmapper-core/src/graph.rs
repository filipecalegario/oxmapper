//! A graph: an observer that mirrors the devices, signals and maps on the
//! network and can create, modify and remove maps. This is the role webmapper
//! (through libmapper's `mpr_graph`) plays.
//!
//! Protocol, as seen from libmapper 2.6:
//! - `/who` on the bus makes every device answer with `/sync <name> <version>`,
//!   and devices also send `/sync` periodically.
//! - For each device it learns about, the graph sends
//!   `/<name>/subscribe all @lease 60 @version -1` on the bus. The device then
//!   sends `/device`, `/signal` and `/mapped` to the graph's admin port, and
//!   keeps it updated (`/mapped`, `/unmapped`, `/signal/removed`) until the
//!   lease expires. The graph renews leases before they run out.
//! - `/logout <name>` removes a device; a device that stops sending `/sync`
//!   is dropped after a timeout.
//! - Edits go on the bus: `/map`, `/map/modify` and `/unmap`.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::device::secs;
use crate::osc::{self, Arg, Message, Packet, TimeTag};
use crate::{Channel, Endpoint, Micros, SansIo, Transmit};

/// Subscription lease requested from devices, in seconds.
const LEASE: i32 = 60;
/// Renew a subscription when less than this many seconds remain.
const RENEW_MARGIN: f64 = 20.0;
/// Drop a device that has not been heard from for this many seconds.
const DEVICE_TIMEOUT: f64 = 30.0;

/// Properties as `@key -> values`, keys without the leading `@`.
pub type Props = BTreeMap<String, Vec<Arg>>;

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceRecord {
    pub name: String,
    /// IPv4 address the device's messages come from, once known.
    pub host: Option<[u8; 4]>,
    pub props: Props,
    last_seen: f64,
    lease_until: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SignalRecord {
    pub device: String,
    pub name: String,
    pub props: Props,
}

impl SignalRecord {
    /// `device/name`
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.device, self.name)
    }

    /// `"input"` or `"output"`, if known.
    pub fn direction(&self) -> Option<&str> {
        self.props.get("direction")?.first()?.as_str()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MapRecord {
    pub id: Option<u64>,
    /// Full source signal name.
    pub src: String,
    /// Full destination signal name.
    pub dst: String,
    pub props: Props,
}

impl MapRecord {
    pub fn expr(&self) -> Option<&str> {
        self.props.get("expr")?.first()?.as_str()
    }
}

/// Parse trailing `@key value...` pairs.
fn parse_props(args: &[Arg]) -> Props {
    let mut props = Props::new();
    let mut i = 0;
    while i < args.len() {
        let Some(key) = args[i].as_str().and_then(|k| k.strip_prefix('@')) else {
            i += 1;
            continue;
        };
        let start = i + 1;
        let mut end = start;
        while end < args.len() && !args[end].as_str().is_some_and(|k| k.starts_with('@')) {
            end += 1;
        }
        props.insert(key.into(), args[start..end].to_vec());
        i = end;
    }
    props
}

/// Names of a map message: `src -> dst` or `dst <- src`, then the properties.
fn parse_map(args: &[Arg]) -> Option<(String, String, Props)> {
    let s = |i: usize| args.get(i).and_then(Arg::as_str);
    let (src, dst) = match s(1)? {
        "->" => (s(0)?, s(2)?),
        "<-" => (s(2)?, s(0)?),
        _ => return None,
    };
    let strip = |n: &str| String::from(n.strip_prefix('/').unwrap_or(n));
    Some((strip(src), strip(dst), parse_props(&args[3..])))
}

fn map_id(props: &Props) -> Option<u64> {
    match props.get("id")?.first()? {
        Arg::Long(v) => Some(*v as u64),
        _ => None,
    }
}

pub struct Graph {
    devices: BTreeMap<String, DeviceRecord>,
    signals: BTreeMap<String, SignalRecord>,
    maps: Vec<MapRecord>,
    revision: u64,
    now: Micros,
    next_who: f64,
    outbox: VecDeque<Transmit>,
}

impl Graph {
    pub fn new(now: Micros) -> Self {
        let mut g = Graph {
            devices: BTreeMap::new(),
            signals: BTreeMap::new(),
            maps: Vec::new(),
            revision: 0,
            now,
            next_who: 0.0,
            outbox: VecDeque::new(),
        };
        g.who();
        g
    }

    /// Increases whenever anything in the graph changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn devices(&self) -> impl Iterator<Item = &DeviceRecord> {
        self.devices.values()
    }

    pub fn signals(&self) -> impl Iterator<Item = &SignalRecord> {
        self.signals.values()
    }

    pub fn maps(&self) -> impl Iterator<Item = &MapRecord> {
        self.maps.iter()
    }

    fn send(&mut self, msg: Message) {
        let packet = Packet::Bundle {
            time: TimeTag::from_unix_micros(self.now),
            content: vec![Packet::Message(msg)],
        };
        self.outbox.push_back(Transmit {
            channel: Channel::Admin,
            to: Endpoint::Bus,
            payload: osc::encode(&packet),
        });
    }

    fn changed(&mut self) {
        self.revision += 1;
    }

    /// Ask every device on the bus to announce itself.
    pub fn who(&mut self) {
        self.next_who = secs(self.now) + 60.0;
        self.send(Message::new("/who"));
    }

    fn subscribe(&mut self, name: &str) {
        let now = secs(self.now);
        if let Some(d) = self.devices.get_mut(name) {
            d.lease_until = now + LEASE as f64;
        }
        let msg = Message::new(format!("/{name}/subscribe"))
            .arg("all")
            .arg("@lease")
            .arg(LEASE)
            .arg("@version")
            .arg(-1);
        self.send(msg);
    }

    fn map_names(src: &str, dst: &str, cmd: &str) -> Message {
        Message::new(cmd).arg(src).arg("->").arg(dst)
    }

    /// Request a map from `src` to `dst` (full signal names). With no
    /// expression the devices use libmapper's default linear scaling.
    pub fn map(&mut self, src: &str, dst: &str, expr: Option<&str>) {
        let mut msg = Self::map_names(src, dst, "/map");
        if let Some(e) = expr {
            msg = msg.arg("@expr").arg(e);
        }
        self.send(msg);
    }

    /// Change the expression of an existing map.
    pub fn set_expression(&mut self, src: &str, dst: &str, expr: &str) {
        let mut msg = Self::map_names(src, dst, "/map/modify");
        if let Some(id) = self.find_map(None, src, dst).and_then(|i| self.maps[i].id) {
            msg = msg.arg("@id").arg(Arg::Long(id as i64));
        }
        self.send(msg.arg("@expr").arg(expr));
    }

    /// Mute or unmute an existing map.
    pub fn set_muted(&mut self, src: &str, dst: &str, muted: bool) {
        let mut msg = Self::map_names(src, dst, "/map/modify");
        if let Some(id) = self.find_map(None, src, dst).and_then(|i| self.maps[i].id) {
            msg = msg.arg("@id").arg(Arg::Long(id as i64));
        }
        self.send(msg.arg("@muted").arg(muted));
    }

    /// Remove a map.
    pub fn unmap(&mut self, src: &str, dst: &str) {
        let mut msg = Self::map_names(src, dst, "/unmap");
        if let Some(id) = self.find_map(None, src, dst).and_then(|i| self.maps[i].id) {
            msg = msg.arg("@id").arg(Arg::Long(id as i64));
        }
        self.send(msg);
    }

    fn find_map(&self, id: Option<u64>, src: &str, dst: &str) -> Option<usize> {
        if let Some(id) = id
            && let Some(i) = self.maps.iter().position(|m| m.id == Some(id))
        {
            return Some(i);
        }
        self.maps.iter().position(|m| m.src == src && m.dst == dst)
    }

    fn touch_device(&mut self, name: &str, from: &Endpoint) -> bool {
        let now = secs(self.now);
        let host = match from {
            Endpoint::Peer { addr, .. } => Some(*addr),
            Endpoint::Bus => None,
        };
        match self.devices.get_mut(name) {
            Some(d) => {
                d.last_seen = now;
                false
            }
            None => {
                let rec = DeviceRecord {
                    name: name.into(),
                    host,
                    props: Props::new(),
                    last_seen: now,
                    lease_until: 0.0,
                };
                self.devices.insert(name.into(), rec);
                self.changed();
                true
            }
        }
    }

    fn remove_device(&mut self, name: &str) {
        if self.devices.remove(name).is_none() {
            return;
        }
        let prefix = format!("{name}/");
        self.signals.retain(|k, _| !k.starts_with(&prefix));
        self.maps
            .retain(|m| !m.src.starts_with(&prefix) && !m.dst.starts_with(&prefix));
        self.changed();
    }

    fn handle_message(&mut self, from: &Endpoint, m: &Message) {
        let a = &m.args;
        let first = a.first().and_then(Arg::as_str);
        match m.addr.as_str() {
            "/sync" => {
                if let Some(name) = first
                    && self.touch_device(name, from)
                {
                    self.subscribe(name);
                }
            }
            "/device" => {
                let Some(name) = first else { return };
                self.touch_device(name, from);
                let props = parse_props(&a[1..]);
                let d = self.devices.get_mut(name).expect("just touched");
                if let Endpoint::Peer { addr, .. } = from {
                    d.host = Some(*addr);
                }
                if d.props != props {
                    d.props = props;
                    self.changed();
                }
            }
            "/signal" => {
                let Some(full) = first else { return };
                let full = full.strip_prefix('/').unwrap_or(full);
                let Some((dev, name)) = full.split_once('/') else {
                    return;
                };
                let rec = SignalRecord {
                    device: dev.into(),
                    name: name.into(),
                    props: parse_props(&a[1..]),
                };
                if self.signals.get(full) != Some(&rec) {
                    self.signals.insert(full.into(), rec);
                    self.changed();
                }
            }
            "/signal/removed" => {
                if let Some(full) = first
                    && self
                        .signals
                        .remove(full.strip_prefix('/').unwrap_or(full))
                        .is_some()
                {
                    self.changed();
                }
            }
            "/mapped" => {
                let Some((src, dst, props)) = parse_map(a) else {
                    return;
                };
                let id = map_id(&props);
                let rec = MapRecord {
                    id,
                    src,
                    dst,
                    props,
                };
                match self.find_map(id, &rec.src, &rec.dst) {
                    Some(i) => {
                        // Both ends report the map; keep the most informative copy.
                        let mut merged = self.maps[i].props.clone();
                        merged.extend(rec.props.clone());
                        let new = MapRecord {
                            id: id.or(self.maps[i].id),
                            props: merged,
                            ..rec
                        };
                        if self.maps[i] != new {
                            self.maps[i] = new;
                            self.changed();
                        }
                    }
                    None => {
                        self.maps.push(rec);
                        self.changed();
                    }
                }
            }
            "/unmapped" => {
                let Some((src, dst, props)) = parse_map(a) else {
                    return;
                };
                if let Some(i) = self.find_map(map_id(&props), &src, &dst) {
                    self.maps.remove(i);
                    self.changed();
                }
            }
            "/logout" => {
                if let Some(name) = first {
                    self.remove_device(name);
                }
            }
            _ => {}
        }
    }
}

impl SansIo for Graph {
    fn handle_packet(&mut self, channel: Channel, from: Endpoint, data: &[u8], now: Micros) {
        self.now = self.now.max(now);
        if channel != Channel::Admin {
            return;
        }
        let Ok(packet) = osc::decode(data) else {
            return;
        };
        let mut msgs = Vec::new();
        packet.for_each_message(&mut |m| msgs.push(m.clone()));
        for m in &msgs {
            self.handle_message(&from, m);
        }
    }

    fn handle_timeout(&mut self, now: Micros) {
        self.now = self.now.max(now);
        let t = secs(self.now);
        let stale: Vec<String> = self
            .devices
            .values()
            .filter(|d| t - d.last_seen > DEVICE_TIMEOUT)
            .map(|d| d.name.clone())
            .collect();
        for name in stale {
            self.remove_device(&name);
        }
        let renew: Vec<String> = self
            .devices
            .values()
            .filter(|d| d.lease_until - t < RENEW_MARGIN)
            .map(|d| d.name.clone())
            .collect();
        for name in renew {
            self.subscribe(&name);
        }
        if t >= self.next_who {
            self.who();
        }
    }

    fn poll_transmit(&mut self) -> Option<Transmit> {
        self.outbox.pop_front()
    }

    fn poll_timeout(&self) -> Option<Micros> {
        Some(self.now + 500_000)
    }
}
