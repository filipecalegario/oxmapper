//! Links, maps and signal data, following libmapper 2.6.
//!
//! See `docs/protocol-maps.md` for the full description of the handshake.
//! In short, for a map `a.1/out -> b.1/in` requested on the bus:
//!
//! 1. The destination B creates the map (and its id), creates a link to A and
//!    asks for A's `/device` with a one-shot `/a.1/subscribe device`.
//! 2. Once B has A's `/device` (admin address = packet source, data address =
//!    same host and `@port`), it sends `/ping`, `/signal` and `/mapTo`.
//! 3. A creates the map from `/mapTo` (adopting `@id`), links to B the same
//!    way and answers with its own `/mapTo`.
//! 4. A side is READY when it knows the remote signal's length and type and
//!    the link is connected. READY sides exchange `/mapped`; receiving
//!    `/mapped` while READY activates the map.
//! 5. The processing side (the source, unless `@process_loc dst`) evaluates
//!    the expression and sends `/<dst signal> <values>` to the peer's data
//!    port. When the destination processes, the source sends
//!    `/<dst signal> @sl <slot id> <raw values>` instead.
//!
//! Only one-to-one maps between a local and a remote signal are supported for
//! now, without instances, and only the expression subset in [`crate::expr`].

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::device::{Device, Direction, Event, SignalType, flags, secs};
use crate::expr::{self, Expr, Signature, Time};
use crate::id::id_from_name;
use crate::osc::{Arg, Message};
use crate::{Channel, Endpoint};

/// Seconds without a `/ping` from the peer before a link and its maps are dropped.
const LINK_TIMEOUT: f64 = 30.0;
/// Seconds a map may stay unfinished before it is abandoned.
const STAGED_TIMEOUT: f64 = 10.0;
/// Seconds between `/subscribe device` retries while waiting for a peer's `/device`.
const SUBSCRIBE_RETRY: f64 = 2.0;

/// Which end of the map is the local signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Src,
    Dst,
}

impl Role {
    /// The `process_loc` value that means "this device processes".
    fn loc(self) -> Loc {
        match self {
            Role::Src => Loc::Src,
            Role::Dst => Loc::Dst,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Loc {
    Src,
    Dst,
}

impl Loc {
    fn as_str(self) -> &'static str {
        match self {
            Loc::Src => "src",
            Loc::Dst => "dst",
        }
    }

    fn parse(s: &str) -> Option<Loc> {
        match s {
            "src" | "source" => Some(Loc::Src),
            "dst" | "destination" => Some(Loc::Dst),
            _ => None,
        }
    }
}

/// What we know about a signal on another device.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RemoteSignal {
    pub(crate) length: Option<i32>,
    pub(crate) ty: Option<SignalType>,
    pub(crate) min: Option<f64>,
    pub(crate) max: Option<f64>,
}

/// Connection to another device, shared by all maps with it.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    pub(crate) remote: String,
    remote_id: u64,
    /// Where admin messages go: the source of the peer's `/device`.
    admin: Option<Endpoint>,
    /// Where signal data goes: the peer's host and `@port`.
    data: Option<Endpoint>,
    last_subscribe: f64,
    ping_sent_id: i32,
    ping_rcvd_id: i32,
    /// Last time we heard a ping (starts with a grace period, as in C).
    ping_rcvd_time: f64,
    ever_pinged: bool,
    next_ping: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct Map {
    pub(crate) id: u64,
    pub(crate) role: Role,
    pub(crate) local_sig: usize,
    remote_dev: String,
    remote_sig: String,
    /// Id of the source slot, chosen by the destination.
    slot: i32,
    process_loc: Loc,
    expr_str: Option<String>,
    expr: Option<Expr>,
    muted: bool,
    version: i32,
    ready: bool,
    pub(crate) active: bool,
    created: f64,
}

impl Map {
    fn remote_full(&self) -> String {
        format!("{}/{}", self.remote_dev, self.remote_sig)
    }

    fn processes_here(&self) -> bool {
        self.process_loc == self.role.loc()
    }
}

/// Parsed `/map`, `/mapTo`, `/mapped`, `/map/modify` or `/unmap` arguments.
struct MapArgs<'a> {
    src: &'a str,
    dst: &'a str,
    props: Vec<(&'a str, &'a [Arg])>,
}

impl<'a> MapArgs<'a> {
    /// `src -> dst [@k v...]` or `dst <- src [@k v...]`, single source only.
    fn parse(args: &'a [Arg]) -> Option<MapArgs<'a>> {
        let s = |i: usize| args.get(i).and_then(Arg::as_str);
        let (src, dst) = match s(1)? {
            "->" => (s(0)?, s(2)?),
            "<-" => (s(2)?, s(0)?),
            _ => return None,
        };
        // A fourth name before the properties means a convergent map.
        if s(3).is_some_and(|x| !x.starts_with('@')) {
            return None;
        }
        let mut props = Vec::new();
        let mut i = 3;
        while i < args.len() {
            let Some(key) = s(i).filter(|k| k.starts_with('@')) else {
                i += 1;
                continue;
            };
            let start = i + 1;
            let mut end = start;
            while end < args.len() && !s(end).is_some_and(|k| k.starts_with('@')) {
                end += 1;
            }
            props.push((key, &args[start..end]));
            i = end;
        }
        Some(MapArgs { src, dst, props })
    }

    fn get(&self, key: &str) -> Option<&'a [Arg]> {
        self.props.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    fn str(&self, key: &str) -> Option<&'a str> {
        self.get(key)?.first()?.as_str()
    }

    fn int(&self, key: &str) -> Option<i32> {
        self.get(key)?.first()?.as_int()
    }

    fn id(&self) -> Option<u64> {
        match self.get("@id")?.first()? {
            Arg::Long(v) => Some(*v as u64),
            _ => None,
        }
    }

    fn expr(&self) -> Option<&'a str> {
        self.str("@expr").or_else(|| self.str("@expression"))
    }

    fn bool(&self, key: &str) -> Option<bool> {
        match self.get(key)?.first()? {
            Arg::True => Some(true),
            Arg::False => Some(false),
            Arg::Int(i) => Some(*i != 0),
            _ => None,
        }
    }
}

/// Split `dev.1/sig/name` into `("dev.1", "sig/name")`.
fn split_full(name: &str) -> Option<(&str, &str)> {
    let name = name.strip_prefix('/').unwrap_or(name);
    name.split_once('/')
}

fn first_number(args: &[Arg]) -> Option<f64> {
    args.first().and_then(Arg::as_f64)
}

impl Device {
    // -----------------------------------------------------------------------
    // Lookups

    fn link_index(&self, remote: &str) -> Option<usize> {
        self.links.iter().position(|l| l.remote == remote)
    }

    fn find_map(
        &self,
        id: Option<u64>,
        role: Role,
        local_sig: usize,
        remote: (&str, &str),
    ) -> Option<usize> {
        if let Some(id) = id
            && let Some(i) = self.maps.iter().position(|m| m.id == id)
        {
            return Some(i);
        }
        self.maps.iter().position(|m| {
            m.role == role
                && m.local_sig == local_sig
                && m.remote_dev == remote.0
                && m.remote_sig == remote.1
        })
    }

    /// Resolve which end is ours. Returns (role, local signal index, remote device, remote signal).
    fn locate<'a>(&self, a: &MapArgs<'a>) -> Option<(Role, usize, &'a str, &'a str)> {
        let (src_dev, src_sig) = split_full(a.src)?;
        let (dst_dev, dst_sig) = split_full(a.dst)?;
        if dst_dev == self.name && src_dev != self.name {
            let idx = self.signal_index(dst_sig)?;
            Some((Role::Dst, idx, src_dev, src_sig))
        } else if src_dev == self.name && dst_dev != self.name {
            let idx = self.signal_index(src_sig)?;
            Some((Role::Src, idx, dst_dev, dst_sig))
        } else {
            None
        }
    }

    fn remote_signal(&self, m: &Map) -> Option<&RemoteSignal> {
        self.remote_signals.get(&m.remote_full())
    }

    // -----------------------------------------------------------------------
    // Messages

    pub(crate) fn map_msg(&self, m: &Map, cmd: &str) -> Message {
        let local = format!("{}/{}", self.name, self.signals[m.local_sig].name);
        let arrow = match m.role {
            Role::Src => "->",
            Role::Dst => "<-",
        };
        let mut msg = Message::new(cmd)
            .arg(local)
            .arg(arrow)
            .arg(m.remote_full())
            .arg("@id")
            .arg(Arg::Long(m.id as i64));
        if cmd == "/unmap" || cmd == "/unmapped" {
            return msg.arg("@version").arg(m.version);
        }
        if let Some(e) = &m.expr_str {
            msg = msg.arg("@expr").arg(e.as_str());
        }
        msg = msg
            .arg("@muted")
            .arg(m.muted)
            .arg("@num_sigs_in")
            .arg(1)
            .arg("@process_loc")
            .arg(m.process_loc.as_str())
            .arg("@protocol")
            .arg("osc.udp")
            .arg("@use_inst")
            .arg(false)
            .arg("@version")
            .arg(m.version);
        if cmd == "/mapTo" && m.role == Role::Dst {
            msg = msg.arg("@slot").arg(m.slot);
        }
        let sig = &self.signals[m.local_sig];
        let (prefix, dir) = match m.role {
            Role::Src => ("@src", "output"),
            Role::Dst => ("@dst", "input"),
        };
        msg.arg(format!("{prefix}@length"))
            .arg(sig.length)
            .arg(format!("{prefix}@type"))
            .arg(Arg::Char(sig.ty.tag()))
            .arg(format!("{prefix}@direction"))
            .arg(dir)
            .arg(format!("{prefix}@num_inst"))
            .arg(1)
    }

    fn send_ping(&mut self, li: usize) {
        let now = secs(self.now);
        let id = self.id;
        let jitter = self.rng.below(3) as f64;
        let l = &mut self.links[li];
        let Some(to) = l.admin.clone() else { return };
        l.ping_sent_id = l.ping_sent_id.wrapping_add(1).max(0);
        let elapsed = if l.ever_pinged {
            now - l.ping_rcvd_time
        } else {
            0.0
        };
        l.next_ping = now + 5.0 + jitter;
        let msg = Message::new("/ping")
            .arg(Arg::Long(id as i64))
            .arg(l.ping_sent_id)
            .arg(l.ping_rcvd_id)
            .arg(Arg::Double(elapsed));
        self.send(to, vec![msg]);
    }

    /// Send `/signal` for our end and the given map command to the peer.
    fn send_map_state(&mut self, mi: usize, cmd: &str) {
        let m = &self.maps[mi];
        let Some(to) = self
            .link_index(&m.remote_dev)
            .and_then(|li| self.links[li].admin.clone())
        else {
            return;
        };
        let msgs = vec![self.signal_msg(m.local_sig), self.map_msg(m, cmd)];
        self.send(to, msgs);
    }

    fn notify_subscribers(&mut self, mi: usize, cmd: &str) {
        let m = &self.maps[mi];
        let wanted = match m.role {
            Role::Src => flags::MAP_OUT,
            Role::Dst => flags::MAP_IN,
        };
        let msgs = vec![
            self.device_msg(),
            self.signal_msg(m.local_sig),
            self.map_msg(m, cmd),
        ];
        self.send_to_subscribers(wanted | flags::DEVICE, msgs);
    }

    // -----------------------------------------------------------------------
    // Links

    /// Make sure we have a link to `remote`, asking for its `/device` if new.
    fn ensure_link(&mut self, remote: &str) -> usize {
        if let Some(i) = self.link_index(remote) {
            return i;
        }
        let now = secs(self.now);
        self.links.push(Link {
            remote: remote.into(),
            remote_id: id_from_name(remote),
            admin: None,
            data: None,
            last_subscribe: now,
            ping_sent_id: 0,
            ping_rcvd_id: -1,
            ping_rcvd_time: now,
            ever_pinged: false,
            next_ping: now,
        });
        // No @lease: a one-shot request. "@lease 0" would mean unsubscribe.
        self.send(
            Endpoint::Bus,
            vec![Message::new(format!("/{remote}/subscribe")).arg("device")],
        );
        self.links.len() - 1
    }

    /// `/device <name> @port <p> ...`: connect a pending link.
    pub(crate) fn on_device(&mut self, from: &Endpoint, args: &[Arg]) {
        let Some(name) = args.first().and_then(Arg::as_str) else {
            return;
        };
        if name == self.name {
            return;
        }
        let Some(li) = self.link_index(name) else {
            return;
        };
        if self.links[li].admin.is_some() {
            return;
        }
        let port = args
            .windows(2)
            .find(|w| w[0].as_str() == Some("@port"))
            .and_then(|w| w[1].as_int());
        let (Some(port), Endpoint::Peer { addr, .. }) = (port, from) else {
            return;
        };
        let l = &mut self.links[li];
        l.admin = Some(from.clone());
        l.data = Some(Endpoint::Peer {
            addr: *addr,
            port: port as u16,
        });
        self.send_ping(li);

        let waiting: Vec<u64> = self
            .maps
            .iter()
            .filter(|m| m.remote_dev == name && !m.active)
            .map(|m| m.id)
            .collect();
        for id in waiting {
            let Some(mi) = self.maps.iter().position(|m| m.id == id) else {
                continue;
            };
            self.send_map_state(mi, "/mapTo");
            // The peer's /mapTo may already have told us everything we need.
            if self.update_status(mi) && self.maps[mi].ready {
                self.send_map_state(mi, "/mapped");
            }
        }
    }

    /// `/signal <dev/sig> @length <n> @type <c> ...`: remember remote signal properties.
    pub(crate) fn on_signal(&mut self, args: &[Arg]) {
        let Some(full) = args.first().and_then(Arg::as_str) else {
            return;
        };
        let Some((dev, _)) = split_full(full) else {
            return;
        };
        if dev == self.name {
            return;
        }
        let full = full.strip_prefix('/').unwrap_or(full);
        let entry = self.remote_signals.entry(full.into()).or_default();
        let mut i = 1;
        while i + 1 < args.len() {
            let key = args[i].as_str().unwrap_or("");
            let rest = &args[i + 1..];
            match key {
                "@length" => entry.length = rest[0].as_int(),
                "@type" => {
                    if let Arg::Char(c) = rest[0] {
                        entry.ty = SignalType::from_tag(c);
                    }
                }
                "@min" => entry.min = first_number(rest),
                "@max" => entry.max = first_number(rest),
                _ => {}
            }
            i += 1;
            while i < args.len() && !args[i].as_str().is_some_and(|k| k.starts_with('@')) {
                i += 1;
            }
        }
    }

    /// `/ping <dev id> <sent id> <last received id> <elapsed>`
    pub(crate) fn on_ping(&mut self, args: &[Arg]) {
        let (Some(Arg::Long(id)), Some(sent)) = (args.first(), args.get(1).and_then(Arg::as_int))
        else {
            return;
        };
        let Some(li) = self.links.iter().position(|l| l.remote_id == *id as u64) else {
            return;
        };
        let now = secs(self.now);
        let l = &mut self.links[li];
        l.ping_rcvd_id = sent;
        l.ping_rcvd_time = now;
        l.ever_pinged = true;
        // Answer the first pings quickly so both sides converge, as C does.
        if sent < 8 {
            self.send_ping(li);
        }
    }

    // -----------------------------------------------------------------------
    // Map lifecycle

    fn apply_props(&mut self, mi: usize, a: &MapArgs) {
        let role = self.maps[mi].role;
        let remote_full = self.maps[mi].remote_full();
        let remote_prefix = match role {
            Role::Src => "@dst",
            Role::Dst => "@src",
        };
        {
            let rs = self.remote_signals.entry(remote_full).or_default();
            if let Some(n) = a.int(&format!("{remote_prefix}@length")) {
                rs.length = Some(n);
            }
            if let Some(Arg::Char(c)) = a
                .get(&format!("{remote_prefix}@type"))
                .and_then(|v| v.first())
            {
                rs.ty = SignalType::from_tag(*c);
            }
        }
        let m = &mut self.maps[mi];
        // C ignores a message whose @version is lower than its own (and then
        // does not even re-check readiness), so never fall behind the peer.
        if let Some(v) = a.int("@version") {
            m.version = m.version.max(v);
        }
        if role == Role::Src
            && let Some(slot) = a.int("@slot")
        {
            m.slot = slot;
        }
        if let Some(loc) = a.str("@process_loc").and_then(Loc::parse) {
            m.process_loc = loc;
        }
        if let Some(e) = a.expr() {
            if e.contains("y{-") {
                m.process_loc = Loc::Dst;
            }
            if m.expr_str.as_deref() != Some(e) {
                m.expr_str = Some(e.into());
                m.expr = None;
            }
        }
        if let Some(muted) = a.bool("@muted") {
            m.muted = muted;
        }
    }

    fn new_map(
        &mut self,
        id: u64,
        role: Role,
        local_sig: usize,
        remote_dev: &str,
        remote_sig: &str,
    ) -> usize {
        let slot = if role == Role::Dst {
            self.next_resource_id() as i32
        } else {
            -1
        };
        self.maps.push(Map {
            id,
            role,
            local_sig,
            remote_dev: remote_dev.into(),
            remote_sig: remote_sig.into(),
            slot,
            process_loc: Loc::Src,
            expr_str: None,
            expr: None,
            muted: false,
            version: 0,
            ready: false,
            active: false,
            created: secs(self.now),
        });
        self.ensure_link(remote_dev);
        self.maps.len() - 1
    }

    /// Compile the expression on the processing side, generating libmapper's
    /// default when none was given. Returns an error message on failure.
    fn prepare_expression(&mut self, mi: usize) -> Result<(), String> {
        let m = &self.maps[mi];
        if !m.processes_here() {
            return Ok(());
        }
        let wants_default = m.expr_str.as_deref().is_none_or(|e| e.contains("linear"));
        if wants_default {
            let local = &self.signals[m.local_sig];
            let local_range = local.min.zip(local.max);
            let remote = self.remote_signal(m).cloned().unwrap_or_default();
            let remote_range = remote.min.zip(remote.max);
            let (src, dst) = match m.role {
                Role::Src => (local_range, remote_range),
                Role::Dst => (remote_range, local_range),
            };
            self.maps[mi].expr_str = Some(expr::default_expression(src, dst));
        }
        let m = &self.maps[mi];
        let local = &self.signals[m.local_sig];
        let local_sig = Signature {
            ty: local.ty.expr_type(),
            len: local.length.max(1) as usize,
        };
        let remote = self.remote_signal(m).cloned().unwrap_or_default();
        let remote_sig = Signature {
            ty: remote.ty.map(SignalType::expr_type).unwrap_or(local_sig.ty),
            len: remote
                .length
                .map(|l| l.max(1) as usize)
                .unwrap_or(local_sig.len),
        };
        let (src, dst) = match m.role {
            Role::Src => (local_sig, remote_sig),
            Role::Dst => (remote_sig, local_sig),
        };
        let text = m.expr_str.clone().unwrap_or_default();
        match Expr::new(&text, &[src], dst) {
            Ok(e) => {
                self.maps[mi].expr = Some(e);
                Ok(())
            }
            Err(e) => Err(format!("expression: {e}")),
        }
    }

    fn reject(&mut self, mi: usize, reason: String) {
        let m = self.maps.remove(mi);
        let local = format!("{}/{}", self.name, self.signals[m.local_sig].name);
        let (src, dst) = match m.role {
            Role::Src => (local, m.remote_full()),
            Role::Dst => (m.remote_full(), local),
        };
        self.events
            .push_back(Event::MapRejected { src, dst, reason });
    }

    /// Re-evaluate readiness. Returns false if the map had to be dropped.
    fn update_status(&mut self, mi: usize) -> bool {
        if self.maps[mi].ready {
            return true;
        }
        let m = &self.maps[mi];
        let remote_known = self
            .remote_signal(m)
            .is_some_and(|r| r.length.is_some() && r.ty.is_some());
        let linked = self
            .link_index(&m.remote_dev)
            .is_some_and(|li| self.links[li].data.is_some());
        if !(remote_known && linked) {
            return true;
        }
        if let Err(reason) = self.prepare_expression(mi) {
            self.reject(mi, reason);
            return false;
        }
        self.maps[mi].ready = true;
        true
    }

    fn activate(&mut self, mi: usize) {
        let m = &mut self.maps[mi];
        m.active = true;
        let local = format!("{}/{}", self.name, self.signals[m.local_sig].name);
        let (src, dst) = match m.role {
            Role::Src => (local, m.remote_full()),
            Role::Dst => (m.remote_full(), local),
        };
        let event = Event::MapActivated {
            id: m.id,
            src,
            dst,
            expr: m.expr_str.clone(),
        };
        self.version += 1;
        self.events.push_back(event);
        self.notify_subscribers(mi, "/mapped");
    }

    fn remove_map(&mut self, mi: usize) {
        let m = self.maps.remove(mi);
        if m.active {
            self.version += 1;
            let local = format!("{}/{}", self.name, self.signals[m.local_sig].name);
            let wanted = match m.role {
                Role::Src => flags::MAP_OUT,
                Role::Dst => flags::MAP_IN,
            };
            let msgs = vec![self.device_msg(), self.map_msg(&m, "/unmapped")];
            self.send_to_subscribers(wanted | flags::DEVICE, msgs);
            let (src, dst) = match m.role {
                Role::Src => (local, m.remote_full()),
                Role::Dst => (m.remote_full(), local),
            };
            self.events
                .push_back(Event::MapRemoved { id: m.id, src, dst });
        }
        if !self.maps.iter().any(|x| x.remote_dev == m.remote_dev)
            && let Some(li) = self.link_index(&m.remote_dev)
        {
            self.links.remove(li);
        }
    }

    /// Drop everything we know about a device that logged out or timed out.
    pub(crate) fn forget_device(&mut self, name: &str) {
        while let Some(mi) = self.maps.iter().position(|m| m.remote_dev == name) {
            self.remove_map(mi);
        }
        if let Some(li) = self.link_index(name) {
            self.links.remove(li);
        }
        let prefix = format!("{name}/");
        self.remote_signals.retain(|k, _| !k.starts_with(&prefix));
    }

    /// `/map src -> dst [@props]` from a third party. Only the destination acts.
    pub(crate) fn on_map(&mut self, args: &[Arg]) {
        let Some(a) = MapArgs::parse(args) else {
            return;
        };
        let Some((role, local_sig, rdev, rsig)) = self.locate(&a) else {
            return;
        };
        if role != Role::Dst || self.signals[local_sig].direction != Direction::Input {
            return;
        }
        let mi = match self.find_map(a.id(), role, local_sig, (rdev, rsig)) {
            Some(mi) if self.maps[mi].active => return,
            Some(mi) => mi,
            None => {
                let id = self.id | self.next_resource_id() as u64;
                self.new_map(id, role, local_sig, rdev, rsig)
            }
        };
        self.apply_props(mi, &a);
        self.send_map_state(mi, "/mapTo");
    }

    /// `/mapTo` from the peer device during the handshake.
    pub(crate) fn on_map_to(&mut self, args: &[Arg]) {
        let Some(a) = MapArgs::parse(args) else {
            return;
        };
        let Some((role, local_sig, rdev, rsig)) = self.locate(&a) else {
            return;
        };
        let mi = match self.find_map(a.id(), role, local_sig, (rdev, rsig)) {
            Some(mi) => mi,
            None => {
                // An id with our own upper bits that we do not know was probably deleted.
                let id = match a.id() {
                    Some(id) if id >> 32 == self.id >> 32 => return,
                    Some(id) => id,
                    None => self.id | self.next_resource_id() as u64,
                };
                self.new_map(id, role, local_sig, rdev, rsig)
            }
        };
        if !self.maps[mi].active {
            self.apply_props(mi, &a);
        }
        if !self.update_status(mi) {
            return;
        }
        if self.maps[mi].ready {
            self.send_map_state(mi, "/mapped");
        }
    }

    /// `/mapped` from the peer: activate when both sides are ready.
    pub(crate) fn on_mapped(&mut self, args: &[Arg]) {
        let Some(a) = MapArgs::parse(args) else {
            return;
        };
        let Some((role, local_sig, rdev, rsig)) = self.locate(&a) else {
            return;
        };
        let Some(mi) = self.find_map(a.id(), role, local_sig, (rdev, rsig)) else {
            return;
        };
        let mut loc = a
            .str("@process_loc")
            .and_then(Loc::parse)
            .unwrap_or(self.maps[mi].process_loc);
        if a.expr().is_some_and(|e| e.contains("y{-")) {
            loc = Loc::Dst;
        }
        // The processing side is authoritative for the expression.
        if loc != role.loc() {
            self.apply_props(mi, &a);
        }
        if !self.update_status(mi) {
            return;
        }
        let m = &self.maps[mi];
        if m.ready && !m.active {
            self.activate(mi);
            self.send_map_state(mi, "/mapped");
        }
    }

    /// `/map/modify`: only the processing side applies it.
    pub(crate) fn on_map_modify(&mut self, args: &[Arg]) {
        let Some(a) = MapArgs::parse(args) else {
            return;
        };
        let Some((role, local_sig, rdev, rsig)) = self.locate(&a) else {
            return;
        };
        let Some(mi) = self.find_map(a.id(), role, local_sig, (rdev, rsig)) else {
            return self.on_map(args);
        };
        if !self.maps[mi].active {
            return;
        }
        let loc = a
            .str("@process_loc")
            .and_then(Loc::parse)
            .unwrap_or(self.maps[mi].process_loc);
        if loc != role.loc() {
            return;
        }
        let before = (self.maps[mi].expr_str.clone(), self.maps[mi].expr.clone());
        self.apply_props(mi, &a);
        if self.maps[mi].processes_here()
            && self.maps[mi].expr.is_none()
            && let Err(reason) = self.prepare_expression(mi)
        {
            // Keep the previous working expression, as C does.
            let m = &mut self.maps[mi];
            (m.expr_str, m.expr) = before;
            self.events.push_back(Event::MapRejected {
                src: a.src.into(),
                dst: a.dst.into(),
                reason,
            });
            return;
        }
        self.maps[mi].version += 1;
        self.send_map_state(mi, "/mapped");
        self.notify_subscribers(mi, "/mapped");
    }

    /// `/unmap`: from a third party on the bus, or forwarded by the destination.
    pub(crate) fn on_unmap(&mut self, args: &[Arg]) {
        let Some(a) = MapArgs::parse(args) else {
            return;
        };
        let Some((role, local_sig, rdev, rsig)) = self.locate(&a) else {
            return;
        };
        let Some(mi) = self.find_map(a.id(), role, local_sig, (rdev, rsig)) else {
            return;
        };
        if role == Role::Dst {
            let m = &self.maps[mi];
            if let Some(to) = self
                .link_index(&m.remote_dev)
                .and_then(|li| self.links[li].admin.clone())
            {
                let msg = self.map_msg(m, "/unmap");
                self.send(to, vec![msg]);
            }
        }
        self.remove_map(mi);
    }

    // -----------------------------------------------------------------------
    // Periodic work

    pub(crate) fn map_housekeeping(&mut self, now: f64) {
        // Abandon maps whose handshake never finished.
        while let Some(mi) = self
            .maps
            .iter()
            .position(|m| !m.active && now - m.created > STAGED_TIMEOUT)
        {
            self.reject(mi, "handshake timed out".into());
        }
        let mut li = 0;
        while li < self.links.len() {
            let l = &self.links[li];
            if l.admin.is_none() {
                if now - l.last_subscribe > SUBSCRIBE_RETRY {
                    let remote = l.remote.clone();
                    self.links[li].last_subscribe = now;
                    self.send(
                        Endpoint::Bus,
                        vec![Message::new(format!("/{remote}/subscribe")).arg("device")],
                    );
                }
            } else if now - l.ping_rcvd_time > LINK_TIMEOUT {
                let remote = l.remote.clone();
                self.forget_device(&remote);
                continue;
            } else if now >= l.next_ping {
                self.send_ping(li);
            }
            li += 1;
        }
    }

    // -----------------------------------------------------------------------
    // Signal data

    /// Update a local signal and send the value through its outgoing maps.
    /// Returns false if the signal does not exist.
    pub fn set_value(&mut self, signal: &str, value: &[f64]) -> bool {
        let Some(idx) = self.signal_index(signal) else {
            return false;
        };
        self.values[idx] = Some(value.to_vec());
        let ty = self.signals[idx].ty;
        let time = Time::from_unix_micros(self.now);
        let maps: Vec<usize> = (0..self.maps.len())
            .filter(|&i| {
                let m = &self.maps[i];
                m.active && m.role == Role::Src && m.local_sig == idx && !m.muted
            })
            .collect();
        let mut out: Vec<(Endpoint, Message)> = Vec::new();
        for mi in maps {
            let m = &self.maps[mi];
            let Some(to) = self
                .link_index(&m.remote_dev)
                .and_then(|li| self.links[li].data.clone())
            else {
                continue;
            };
            let path = format!("/{}", m.remote_sig);
            let msg = if m.processes_here() {
                let rty = self.remote_signal(m).and_then(|r| r.ty).unwrap_or(ty);
                let Some(e) = self.maps[mi].expr.as_mut() else {
                    continue;
                };
                let Some(y) = e.update(0, value, time) else {
                    continue;
                };
                let mut msg = Message::new(path);
                y.into_iter()
                    .for_each(|v| msg.push(v.map(|v| rty.arg(v)).unwrap_or(Arg::Nil)));
                msg
            } else {
                let mut msg = Message::new(path).arg("@sl").arg(m.slot);
                value.iter().for_each(|&v| msg.push(ty.arg(v)));
                msg
            };
            out.push((to, msg));
        }
        for (to, msg) in out {
            self.send_on(Channel::Data, to, vec![msg]);
        }
        true
    }

    /// `/<signal> [@sl <slot>] [@in <instance>] <values...>` on the data port.
    pub(crate) fn on_data(&mut self, msg: &Message) {
        let Some(idx) = msg
            .addr
            .strip_prefix('/')
            .and_then(|n| self.signal_index(n))
        else {
            return;
        };
        let args = &msg.args;
        let mut i = 0;
        let mut slot = None;
        while let Some(key) = args.get(i).and_then(Arg::as_str) {
            match key {
                "@sl" => slot = args.get(i + 1).and_then(Arg::as_int),
                "@in" => {}
                _ => return,
            }
            i += 2;
        }
        let raw: Vec<f64> = args[i.min(args.len())..]
            .iter()
            .filter_map(Arg::as_f64)
            .collect();
        if raw.is_empty() {
            return;
        }
        let len = self.signals[idx].length.max(1) as usize;
        let value: Vec<f64> =
            match slot {
                None => raw.into_iter().take(len).collect(),
                Some(s) => {
                    let time = Time::from_unix_micros(self.now);
                    let Some(m) = self.maps.iter_mut().find(|m| {
                        m.active && m.role == Role::Dst && m.local_sig == idx && m.slot == s
                    }) else {
                        return;
                    };
                    if m.muted {
                        return;
                    }
                    let Some(y) = m.expr.as_mut().and_then(|e| e.update(0, &raw, time)) else {
                        return;
                    };
                    // keep the previous value for elements the expression left unknown
                    let prev = self.values[idx].clone().unwrap_or_default();
                    y.iter()
                        .enumerate()
                        .map(|(i, v)| v.unwrap_or(prev.get(i).copied().unwrap_or(0.0)))
                        .take(len)
                        .collect()
                }
            };
        self.values[idx] = Some(value.clone());
        let signal = self.signals[idx].name.clone();
        self.events.push_back(Event::Value { signal, value });
    }
}
