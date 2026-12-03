//! A local device: name allocation, bus presence and subscriptions.
//!
//! This follows libmapper 2.6 (`src/device.c` and `src/network.c`):
//!
//! 1. The device picks `<prefix>.<ordinal>` and multicasts `/name/probe <name> <random_id>`.
//! 2. Peers holding or probing the same name answer with `/name/registered`,
//!    possibly suggesting a free ordinal. Collisions make the device hop to
//!    another ordinal and probe again.
//! 3. After a quiet second the name is locked: the device multicasts
//!    `/name/registered <name>` and starts announcing itself with `/sync`.
//! 4. Observers (webmapper, `mpr_graph`) send `/<name>/subscribe`; the device
//!    replies to the sender with `/device` and one `/signal` per signal, and
//!    keeps pinging subscribers with `/sync` until the lease expires.
//!
//! Maps, links and signal data live in [`crate::map`].

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::id::{Rng, id_from_name};
use crate::map::{Link, Map, RemoteSignal, Role};
use crate::osc::{self, Arg, Message, Packet, TimeTag};
use crate::{Channel, Endpoint, Micros, SansIo, Transmit};

/// Value reported in the `@lib_version` property.
pub const LIB_VERSION: &str = concat!("oxmapper-", env!("CARGO_PKG_VERSION"));

/// Number of ordinals after our own that we track for hinting peers.
const HINTS: usize = 8;

/// Subscription flags, same bit values as libmapper's `mpr_type`.
pub mod flags {
    pub const DEVICE: u32 = 0x01;
    pub const SIG_IN: u32 = 0x02;
    pub const SIG_OUT: u32 = 0x04;
    pub const SIGNALS: u32 = 0x06;
    pub const MAP_IN: u32 = 0x08;
    pub const MAP_OUT: u32 = 0x10;
    pub const MAPS: u32 = 0x18;
    pub const ALL: u32 = 0x1F;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalType {
    Int32,
    Float,
    Double,
}

impl SignalType {
    pub(crate) fn expr_type(self) -> crate::expr::Type {
        match self {
            SignalType::Int32 => crate::expr::Type::Int32,
            SignalType::Float => crate::expr::Type::Float,
            SignalType::Double => crate::expr::Type::Double,
        }
    }

    pub(crate) fn tag(self) -> char {
        match self {
            SignalType::Int32 => 'i',
            SignalType::Float => 'f',
            SignalType::Double => 'd',
        }
    }

    pub(crate) fn arg(self, v: f64) -> Arg {
        match self {
            SignalType::Int32 => Arg::Int(v as i32),
            SignalType::Float => Arg::Float(v as f32),
            SignalType::Double => Arg::Double(v),
        }
    }

    pub(crate) fn from_tag(c: char) -> Option<SignalType> {
        match c {
            'i' => Some(SignalType::Int32),
            'f' => Some(SignalType::Float),
            'd' => Some(SignalType::Double),
            _ => None,
        }
    }
}

/// Something that happened on the network that the application may care about.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A local signal received a value from the network.
    Value { signal: String, value: Vec<f64> },
    /// A map involving one of our signals became active.
    MapActivated {
        id: u64,
        src: String,
        dst: String,
        expr: Option<String>,
    },
    /// A map involving one of our signals was removed.
    MapRemoved { id: u64, src: String, dst: String },
    /// A requested map could not be honoured (e.g. unsupported expression).
    MapRejected {
        src: String,
        dst: String,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    pub name: String,
    pub direction: Direction,
    pub ty: SignalType,
    pub length: i32,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub unit: Option<String>,
}

impl Signal {
    pub fn new(name: impl Into<String>, direction: Direction, ty: SignalType) -> Self {
        Signal {
            name: name.into(),
            direction,
            ty,
            length: 1,
            min: None,
            max: None,
            unit: None,
        }
    }

    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self
    }

    pub fn length(mut self, length: i32) -> Self {
        self.length = length;
        self
    }

    pub fn unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = Some(unit.into());
        self
    }
}

/// State of one ordinal slot near our own, mirroring the `hints` array in C
/// (`0` free, `-1` taken, otherwise the time it was suggested to a peer).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hint {
    Free,
    Taken,
    Suggested(f64),
}

/// Distributed allocation of the ordinal, as `mpr_allocated_t` in C.
#[derive(Clone, Debug)]
struct Allocator {
    val: u32,
    collision_count: u32,
    count_time: f64,
    hints: [Hint; HINTS],
    locked: bool,
    /// Set once we hear our own probe, meaning multicast actually works.
    online: bool,
}

enum CollisionCheck {
    Wait,
    Reprobe,
    Lock,
}

#[derive(Clone, Debug)]
pub(crate) struct Subscriber {
    pub(crate) endpoint: Endpoint,
    pub(crate) flags: u32,
    lease_expires: f64,
}

/// Static configuration for a [`Device`].
#[derive(Clone, Debug)]
pub struct Config {
    /// Name prefix; the network appends `.<ordinal>`.
    pub prefix: String,
    /// UDP port where this device receives signal data.
    pub port: u16,
    /// Random non-negative number used to break ties during name allocation.
    /// It must come from a real entropy source so that devices started at the
    /// same moment do not collide forever.
    pub random_id: i32,
}

pub struct Device {
    prefix: String,
    pub(crate) name: String,
    pub(crate) id: u64,
    port: u16,
    random_id: i32,
    pub(crate) version: i32,
    pub(crate) signals: Vec<Signal>,
    /// Current value of each signal, same order as `signals`.
    pub(crate) values: Vec<Option<Vec<f64>>>,
    alloc: Allocator,
    registered: bool,
    force_ping: bool,
    next_bus_ping: f64,
    next_sub_ping: f64,
    pub(crate) subscribers: Vec<Subscriber>,
    pub(crate) rng: Rng,
    pub(crate) now: Micros,
    outbox: VecDeque<Transmit>,
    pub(crate) events: VecDeque<Event>,
    /// Source of unique ids for maps and slots, like the C graph's resource counter.
    pub(crate) counter: u32,
    pub(crate) maps: Vec<Map>,
    pub(crate) links: Vec<Link>,
    /// What we know about remote signals, by full name (`dev.1/sig`).
    pub(crate) remote_signals: BTreeMap<String, RemoteSignal>,
}

pub(crate) fn secs(us: Micros) -> f64 {
    us as f64 / 1e6
}

fn micros(s: f64) -> Micros {
    (s * 1e6) as Micros
}

/// Split `<prefix>.<ordinal>` into its parts.
fn split_name(name: &str) -> Option<(&str, u32)> {
    let (prefix, ord) = name.rsplit_once('.')?;
    Some((prefix, ord.parse().ok()?))
}

impl Device {
    /// Create a device and queue its first name probe.
    pub fn new(config: Config, now: Micros) -> Self {
        let random_id = config.random_id & i32::MAX;
        let mut dev = Device {
            name: String::new(),
            id: 0,
            prefix: config.prefix,
            port: config.port,
            random_id,
            version: 0,
            signals: Vec::new(),
            values: Vec::new(),
            alloc: Allocator {
                val: 1,
                collision_count: 0,
                count_time: secs(now),
                hints: [Hint::Free; HINTS],
                locked: false,
                online: false,
            },
            registered: false,
            force_ping: false,
            next_bus_ping: 0.0,
            next_sub_ping: 0.0,
            subscribers: Vec::new(),
            rng: Rng::new(random_id as u32 ^ (now as u32)),
            now,
            outbox: VecDeque::new(),
            events: VecDeque::new(),
            counter: 0x1000,
            maps: Vec::new(),
            links: Vec::new(),
            remote_signals: BTreeMap::new(),
        };
        dev.probe_name(1);
        dev
    }

    /// Full name, `<prefix>.<ordinal>`. Only final once [`Self::is_registered`].
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn is_registered(&self) -> bool {
        self.registered
    }

    pub fn signals(&self) -> &[Signal] {
        &self.signals
    }

    pub fn add_signal(&mut self, sig: Signal) {
        self.signals.push(sig);
        self.values.push(None);
        self.version += 1;
    }

    pub(crate) fn signal_index(&self, name: &str) -> Option<usize> {
        self.signals.iter().position(|s| s.name == name)
    }

    /// Current value of a local signal, if it has one.
    pub fn value(&self, signal: &str) -> Option<&[f64]> {
        self.values[self.signal_index(signal)?].as_deref()
    }

    /// Next event for the application, if any.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    pub(crate) fn next_resource_id(&mut self) -> u32 {
        self.counter += 1;
        self.counter
    }

    /// Announce that this device is leaving. Call before dropping it, then
    /// flush [`SansIo::poll_transmit`].
    pub fn logout(&mut self) {
        if self.registered {
            let msg = Message::new("/logout").arg(self.name.as_str());
            self.send(Endpoint::Bus, vec![msg]);
        }
    }

    // -----------------------------------------------------------------------
    // Output helpers

    /// Queue admin messages, bundled, as C does.
    pub(crate) fn send(&mut self, to: Endpoint, msgs: Vec<Message>) {
        self.send_on(Channel::Admin, to, msgs);
    }

    pub(crate) fn send_on(&mut self, channel: Channel, to: Endpoint, msgs: Vec<Message>) {
        if msgs.is_empty() {
            return;
        }
        let packet = Packet::Bundle {
            time: TimeTag::from_unix_micros(self.now),
            content: msgs.into_iter().map(Packet::Message).collect(),
        };
        self.outbox.push_back(Transmit {
            channel,
            to,
            payload: osc::encode(&packet),
        });
    }

    /// Send to every subscriber interested in any of `wanted` flags.
    pub(crate) fn send_to_subscribers(&mut self, wanted: u32, msgs: Vec<Message>) {
        let targets: Vec<Endpoint> = self
            .subscribers
            .iter()
            .filter(|s| s.flags & wanted != 0)
            .map(|s| s.endpoint.clone())
            .collect();
        for to in targets {
            self.send(to, msgs.clone());
        }
    }

    fn sync_msg(&self) -> Message {
        Message::new("/sync")
            .arg(self.name.as_str())
            .arg(self.version)
    }

    pub(crate) fn device_msg(&self) -> Message {
        let ins = self
            .signals
            .iter()
            .filter(|s| s.direction == Direction::Input)
            .count();
        let outs = self.signals.len() - ins;
        let maps_in = self
            .maps
            .iter()
            .filter(|m| m.active && m.role == Role::Dst)
            .count() as i32;
        let maps_out = self
            .maps
            .iter()
            .filter(|m| m.active && m.role == Role::Src)
            .count() as i32;
        // Same property order as libmapper, which keeps its tables sorted.
        Message::new("/device")
            .arg(self.name.as_str())
            .arg("@id")
            .arg(Arg::Long(self.id as i64))
            .arg("@lib_version")
            .arg(LIB_VERSION)
            .arg("@linked")
            .arg("none")
            .arg("@num_maps_in")
            .arg(maps_in)
            .arg("@num_maps_out")
            .arg(maps_out)
            .arg("@num_sigs_in")
            .arg(ins as i32)
            .arg("@num_sigs_out")
            .arg(outs as i32)
            .arg("@ordinal")
            .arg(self.alloc.val as i32)
            .arg("@port")
            .arg(self.port as i32)
            .arg("@version")
            .arg(self.version)
    }

    pub(crate) fn signal_msg(&self, idx: usize) -> Message {
        let s = &self.signals[idx];
        let active = |r: Role| {
            self.maps
                .iter()
                .filter(|m| m.active && m.local_sig == idx && m.role == r)
                .count() as i32
        };
        let mut m = Message::new("/signal")
            .arg(format!("{}/{}", self.name, s.name))
            .arg("@direction")
            .arg(match s.direction {
                Direction::Input => "input",
                Direction::Output => "output",
            })
            .arg("@ephemeral")
            .arg(false)
            .arg("@id")
            .arg(Arg::Long((self.id | (idx as u64 + 1)) as i64))
            .arg("@jitter")
            .arg(Arg::Float(0.0))
            .arg("@length")
            .arg(s.length);
        if let Some(max) = s.max {
            m.push("@max");
            (0..s.length).for_each(|_| m.push(s.ty.arg(max)));
        }
        if let Some(min) = s.min {
            m.push("@min");
            (0..s.length).for_each(|_| m.push(s.ty.arg(min)));
        }
        m = m
            .arg("@name")
            .arg(s.name.as_str())
            .arg("@num_inst")
            .arg(1)
            .arg("@num_maps_in")
            .arg(active(Role::Dst))
            .arg("@num_maps_out")
            .arg(active(Role::Src))
            .arg("@period")
            .arg(Arg::Float(-1.0))
            .arg("@steal")
            .arg("none")
            .arg("@type")
            .arg(Arg::Char(s.ty.tag()));
        if let Some(unit) = &s.unit {
            m = m.arg("@unit").arg(unit.as_str());
        }
        m.arg("@use_inst").arg(false).arg("@version").arg(0)
    }

    // -----------------------------------------------------------------------
    // Name allocation

    fn probe_name(&mut self, start_ordinal: u32) {
        if start_ordinal > 0 {
            self.alloc.val = start_ordinal;
        }
        self.alloc.collision_count = 0;
        self.alloc.count_time = secs(self.now);
        self.alloc.hints = [Hint::Free; HINTS];
        self.name = format!("{}.{}", self.prefix, self.alloc.val);
        self.id = id_from_name(&self.name);
        let msg = Message::new("/name/probe")
            .arg(self.name.as_str())
            .arg(self.random_id);
        self.send(Endpoint::Bus, vec![msg]);
    }

    fn check_collisions(&mut self) -> CollisionCheck {
        let collisions = self.alloc.collision_count;
        let jump = 1 + self.rng.below(collisions);
        let a = &mut self.alloc;
        if a.locked {
            return CollisionCheck::Wait;
        }
        let now = secs(self.now);
        let elapsed = now - a.count_time;
        if !a.online {
            if elapsed >= 5.0 {
                a.count_time = now;
                return CollisionCheck::Reprobe;
            }
            CollisionCheck::Wait
        } else if elapsed >= 1.0 && a.collision_count < 2 {
            a.locked = true;
            CollisionCheck::Lock
        } else if elapsed >= 0.25 && a.collision_count > 1 {
            let free = a
                .hints
                .iter()
                .position(|h| *h == Hint::Free)
                .unwrap_or(HINTS) as u32;
            a.val += free + jump;
            CollisionCheck::Reprobe
        } else {
            CollisionCheck::Wait
        }
    }

    fn check_registration(&mut self) {
        if self.registered {
            return;
        }
        match self.check_collisions() {
            CollisionCheck::Wait => {}
            CollisionCheck::Reprobe => self.probe_name(0),
            CollisionCheck::Lock => {
                self.registered = true;
                self.name = format!("{}.{}", self.prefix, self.alloc.val);
                self.id = id_from_name(&self.name);
                let msg = Message::new("/name/registered").arg(self.name.as_str());
                self.send(Endpoint::Bus, vec![msg]);
                self.force_ping = true;
            }
        }
    }

    /// `/name/probe <name> <temp_id>`
    fn on_name_probe(&mut self, name: &str, temp_id: i32) {
        if id_from_name(name) != self.id {
            return;
        }
        let now = secs(self.now);
        if self.alloc.locked || temp_id > self.random_id {
            let free = self.alloc.hints.iter().position(|h| match *h {
                Hint::Free => true,
                Hint::Suggested(t) => now - t > 2.0,
                Hint::Taken => false,
            });
            let i = free.unwrap_or(HINTS);
            if i < HINTS {
                self.alloc.hints[i] = Hint::Suggested(now);
            }
            let hint = (self.alloc.val + i as u32 + 1) as i32;
            let msg = Message::new("/name/registered")
                .arg(name)
                .arg(temp_id)
                .arg(hint);
            self.send(Endpoint::Bus, vec![msg]);
        } else {
            self.alloc.collision_count += 1;
            self.alloc.count_time = now;
            if temp_id == self.random_id {
                self.alloc.online = true;
            }
        }
    }

    /// `/name/registered <name> [<temp_id> <hint>]`
    fn on_name_registered(&mut self, name: &str, temp_id: i32, hint: i32) {
        let now = secs(self.now);
        if self.alloc.locked {
            let Some((prefix, ordinal)) = split_name(name) else {
                return;
            };
            if prefix != self.prefix {
                return;
            }
            let val = self.alloc.val as i64;
            let slot = |o: i64| -> Option<usize> {
                let diff = o - val - 1;
                (0..HINTS as i64).contains(&diff).then_some(diff as usize)
            };
            if let Some(i) = slot(ordinal as i64) {
                self.alloc.hints[i] = Hint::Taken;
            }
            if hint != 0
                && let Some(i) = slot(hint as i64)
            {
                self.alloc.hints[i] = Hint::Suggested(now);
            }
        } else if id_from_name(name) == self.id {
            if temp_id < self.random_id {
                self.alloc.collision_count += 1;
                self.alloc.count_time = now;
            } else if temp_id == self.random_id && hint > 0 && hint as u32 != self.alloc.val {
                self.probe_name(hint as u32);
            }
        }
    }

    /// `/logout <name>`: a peer left, so its ordinal may be free again.
    fn on_logout(&mut self, name: &str) {
        self.forget_device(name);
        if !self.alloc.locked {
            return;
        }
        let Some((prefix, ordinal)) = split_name(name) else {
            return;
        };
        if prefix == self.prefix {
            let diff = ordinal as i64 - self.alloc.val as i64 - 1;
            if (0..HINTS as i64).contains(&diff) {
                self.alloc.hints[diff as usize] = Hint::Free;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Subscriptions

    /// `/<name>/subscribe <what>... [@lease <s>] [@version <v>] [@protocol <p>]`
    fn on_subscribe(&mut self, from: Endpoint, args: &[Arg]) {
        let mut flags = 0;
        let mut lease: Option<f64> = None;
        let mut i = 0;
        while i < args.len() {
            let Some(s) = args[i].as_str() else { break };
            match s {
                "all" => flags = flags::ALL,
                "device" => flags |= flags::DEVICE,
                "signals" => flags |= flags::SIGNALS,
                "inputs" => flags |= flags::SIG_IN,
                "outputs" => flags |= flags::SIG_OUT,
                "maps" => flags |= flags::MAPS,
                "maps_in" => flags |= flags::MAP_IN,
                "maps_out" => flags |= flags::MAP_OUT,
                "@lease" => {
                    i += 1;
                    lease = args
                        .get(i)
                        .and_then(Arg::as_f64)
                        .map(|l| (l.max(0.0) as i64) as f64);
                }
                // Version and protocol are parsed by C but only matter once
                // incremental updates and TCP are implemented.
                "@version" | "@protocol" => i += 1,
                _ => {}
            }
            i += 1;
        }
        if flags == 0 {
            return;
        }
        let now = secs(self.now);
        let existing = self.subscribers.iter().position(|s| s.endpoint == from);
        match (existing, lease) {
            (Some(idx), Some(l)) if l <= 0.0 => {
                self.subscribers.remove(idx);
            }
            (Some(idx), l) => {
                let sub = &mut self.subscribers[idx];
                sub.flags |= flags;
                if let Some(l) = l {
                    sub.lease_expires = now + l;
                }
            }
            (None, Some(l)) if l > 0.0 => {
                self.subscribers.push(Subscriber {
                    endpoint: from.clone(),
                    flags,
                    lease_expires: now + l,
                });
            }
            _ => {}
        }

        // Bring the subscriber up to date, even for a zero lease (one-shot query).
        let mut msgs = vec![self.device_msg()];
        if flags & flags::SIGNALS != 0 {
            for (idx, s) in self.signals.iter().enumerate() {
                let wanted = match s.direction {
                    Direction::Input => flags & flags::SIG_IN != 0,
                    Direction::Output => flags & flags::SIG_OUT != 0,
                };
                if wanted {
                    msgs.push(self.signal_msg(idx));
                }
            }
        }
        for m in &self.maps {
            let wanted = match m.role {
                Role::Dst => flags & flags::MAP_IN != 0,
                Role::Src => flags & flags::MAP_OUT != 0,
            };
            if m.active && wanted {
                msgs.push(self.map_msg(m, "/mapped"));
            }
        }
        self.send(from, msgs);
    }

    // -----------------------------------------------------------------------
    // Periodic work

    fn housekeeping(&mut self) {
        self.check_registration();
        if !self.registered {
            return;
        }
        let now = secs(self.now);
        self.map_housekeeping(now);

        if now >= self.next_sub_ping {
            self.next_sub_ping = now + 2.0;
            self.subscribers.retain(|s| s.lease_expires > now);
            let targets: Vec<Endpoint> = self
                .subscribers
                .iter()
                .filter(|s| s.flags & flags::DEVICE != 0)
                .map(|s| s.endpoint.clone())
                .collect();
            for to in targets {
                let msg = self.sync_msg();
                self.send(to, vec![msg]);
            }
        }

        if self.force_ping || now >= self.next_bus_ping {
            self.force_ping = false;
            self.next_bus_ping = now + 5.0 + self.rng.below(4) as f64;
            let msg = self.sync_msg();
            self.send(Endpoint::Bus, vec![msg]);
        }
    }

    fn handle_message(&mut self, from: &Endpoint, m: &Message) {
        let a = &m.args;
        if self.registered {
            match m.addr.as_str() {
                "/device" => return self.on_device(from, a),
                "/signal" => return self.on_signal(a),
                "/map" => return self.on_map(a),
                "/mapTo" => return self.on_map_to(a),
                "/mapped" => return self.on_mapped(a),
                "/map/modify" => return self.on_map_modify(a),
                "/unmap" => return self.on_unmap(a),
                "/ping" => return self.on_ping(a),
                _ => {}
            }
        }
        match m.addr.as_str() {
            "/name/probe" => {
                if let (Some(name), Some(temp_id)) = (
                    a.first().and_then(Arg::as_str),
                    a.get(1).and_then(Arg::as_int),
                ) {
                    self.on_name_probe(name, temp_id);
                }
            }
            "/name/registered" => {
                if let Some(name) = a.first().and_then(Arg::as_str) {
                    let temp_id = a.get(1).and_then(Arg::as_int).unwrap_or(-1);
                    let hint = a.get(2).and_then(Arg::as_int).unwrap_or(0);
                    self.on_name_registered(name, temp_id, hint);
                }
            }
            "/logout" => {
                if let Some(name) = a.first().and_then(Arg::as_str) {
                    self.on_logout(name);
                }
            }
            "/who" => {
                if self.registered {
                    self.force_ping = true;
                    self.housekeeping();
                }
            }
            addr => {
                if self.registered
                    && let Some(rest) = addr.strip_prefix('/')
                    && let Some(rest) = rest.strip_prefix(self.name.as_str())
                    && rest == "/subscribe"
                {
                    self.on_subscribe(from.clone(), a);
                }
            }
        }
    }
}

impl SansIo for Device {
    fn handle_packet(&mut self, channel: Channel, from: Endpoint, data: &[u8], now: Micros) {
        self.now = self.now.max(now);
        let Ok(packet) = osc::decode(data) else {
            return;
        };
        let mut msgs = Vec::new();
        packet.for_each_message(&mut |m| msgs.push(m.clone()));
        for m in &msgs {
            match channel {
                Channel::Admin => self.handle_message(&from, m),
                Channel::Data => self.on_data(m),
            }
        }
    }

    fn handle_timeout(&mut self, now: Micros) {
        self.now = self.now.max(now);
        self.housekeeping();
    }

    fn poll_transmit(&mut self) -> Option<Transmit> {
        self.outbox.pop_front()
    }

    fn poll_timeout(&self) -> Option<Micros> {
        if !self.registered {
            // Allocation decisions happen at 0.25 s granularity.
            return Some(self.now + 50_000);
        }
        // Links and staged maps need attention at sub-second granularity.
        let next = self
            .next_bus_ping
            .min(self.next_sub_ping)
            .min(secs(self.now) + 0.1);
        Some(micros(next).max(self.now))
    }
}
