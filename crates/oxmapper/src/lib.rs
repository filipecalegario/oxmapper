//! `std` runtime for oxmapper (desktop, Linux, Bela): UDP multicast and TCP on
//! top of the sans-IO core.
//!
//! ```no_run
//! use oxmapper::{Device, Direction, Signal, SignalType};
//! use std::time::Duration;
//!
//! let mut dev = Device::new("synth")?;
//! dev.add_signal(Signal::new("freq", Direction::Input, SignalType::Float).range(20.0, 2000.0));
//! loop {
//!     dev.poll(Duration::from_millis(100))?;
//! }
//! # Ok::<(), std::io::Error>(())
//! ```

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oxmapper_core::{Channel, Endpoint, Micros, SansIo};
use socket2::{Domain, Protocol, Socket, Type};

pub use oxmapper_core::{Direction, Event, Signal, SignalType};

/// Default libmapper multicast group and port.
pub const BUS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 1, 3);
pub const BUS_PORT: u16 = 7570;

fn now_micros() -> Micros {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as Micros)
        .unwrap_or(0)
}

fn random_i32() -> i32 {
    // RandomState is seeded from OS entropy; mix in time and pid for good measure.
    let mut h = RandomState::new().build_hasher();
    h.write_u64(now_micros());
    h.write_u32(std::process::id());
    (h.finish() as i32) & i32::MAX
}

/// Network interface used for the bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub addr: Ipv4Addr,
}

/// Pick the interface the way libmapper's `get_iface_addr` does, so that Rust
/// and C devices on the same machine end up on the same network: the last
/// IPv4 interface reported by the OS, skipping `utun*` tunnels, unless
/// `preferred` names one. Falls back to loopback.
pub fn choose_interface(preferred: Option<&str>) -> io::Result<Interface> {
    let mut chosen = None;
    let mut loopback = None;
    for i in if_addrs::get_if_addrs()? {
        let std::net::IpAddr::V4(addr) = i.ip() else {
            continue;
        };
        if addr.is_unspecified() {
            continue;
        }
        let is_preferred = preferred == Some(i.name.as_str());
        if i.name.starts_with("utun") && !is_preferred {
            continue;
        }
        let iface = Interface {
            name: i.name.clone(),
            addr,
        };
        if addr.is_loopback() {
            loopback = Some(iface.clone());
        }
        chosen = Some(iface);
        if is_preferred {
            break;
        }
    }
    chosen
        .or(loopback)
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "no IPv4 interface"))
}

/// Options for [`Device::with_options`].
#[derive(Clone, Debug)]
pub struct Options {
    /// Interface name, e.g. `"en0"`. `None` follows libmapper's default choice.
    pub interface: Option<String>,
    pub group: Ipv4Addr,
    pub port: u16,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            interface: None,
            group: BUS_GROUP,
            port: BUS_PORT,
        }
    }
}

/// Non-blocking socket joined to the multicast bus on `iface`; receive only.
pub fn bus_socket(group: Ipv4Addr, port: u16, iface: Ipv4Addr) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    s.join_multicast_v4(&group, &iface)?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// The unicast socket every admin message is sent from (bus traffic too),
/// as libmapper's "mesh" socket. Peers reply to its port.
pub fn admin_socket(iface: Ipv4Addr) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())?;
    s.set_multicast_if_v4(&iface)?;
    // The allocation protocol relies on hearing our own probes.
    s.set_multicast_loop_v4(true)?;
    s.set_multicast_ttl_v4(1)?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

/// Print an admin packet when `OXMAPPER_TRACE` is set (debugging aid).
fn trace(dir: &str, peer: SocketAddr, payload: &[u8]) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("OXMAPPER_TRACE").is_some()) {
        return;
    }
    let Ok(packet) = oxmapper_core::osc::decode(payload) else {
        return;
    };
    packet.for_each_message(&mut |m| {
        if !matches!(
            m.addr.as_str(),
            "/sync" | "/name/probe" | "/name/registered"
        ) {
            eprintln!("{dir} {peer} {} {:?}", m.addr, m.args);
        }
    });
}

fn to_socket_addr(ep: &Endpoint, group: Ipv4Addr, port: u16) -> SocketAddr {
    match ep {
        Endpoint::Bus => SocketAddrV4::new(group, port).into(),
        Endpoint::Peer { addr, port } => SocketAddrV4::new(Ipv4Addr::from(*addr), *port).into(),
    }
}

fn to_endpoint(addr: SocketAddr) -> Option<Endpoint> {
    match addr {
        SocketAddr::V4(a) => Some(Endpoint::Peer {
            addr: a.ip().octets(),
            port: a.port(),
        }),
        SocketAddr::V6(_) => None,
    }
}

/// A libmapper device running on the standard library's networking.
///
/// Call [`Device::poll`] regularly; it sends and receives everything. Values
/// arriving on input signals are reported through [`Device::poll_event`] and
/// [`Device::value`]; [`Device::set_value`] updates a signal and sends it
/// through its maps.
pub struct Device {
    core: oxmapper_core::Device,
    /// Joined to the multicast group; receive only.
    bus: UdpSocket,
    /// Sends all admin traffic and receives unicast admin replies.
    admin: UdpSocket,
    /// Receives and sends signal data; its port is announced as `@port`.
    data: UdpSocket,
    group: Ipv4Addr,
    port: u16,
    iface: Interface,
    buf: Vec<u8>,
}

impl Device {
    /// Create a device on the default bus (224.0.1.3:7570).
    pub fn new(prefix: &str) -> io::Result<Self> {
        Self::with_options(prefix, Options::default())
    }

    pub fn with_options(prefix: &str, opts: Options) -> io::Result<Self> {
        let Options {
            interface,
            group,
            port,
        } = opts;
        let iface = choose_interface(interface.as_deref())?;
        let bus = bus_socket(group, port, iface.addr)?;
        let admin = admin_socket(iface.addr)?;
        let data = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        data.set_nonblocking(true)?;
        let config = oxmapper_core::Config {
            prefix: prefix.into(),
            port: data.local_addr()?.port(),
            random_id: random_i32(),
        };
        let core = oxmapper_core::Device::new(config, now_micros());
        let mut dev = Device {
            core,
            bus,
            admin,
            data,
            group,
            port,
            iface,
            buf: vec![0; 65536],
        };
        dev.flush()?;
        Ok(dev)
    }

    pub fn name(&self) -> &str {
        self.core.name()
    }

    /// The network interface this device uses.
    pub fn interface(&self) -> &Interface {
        &self.iface
    }

    pub fn is_ready(&self) -> bool {
        self.core.is_registered()
    }

    pub fn add_signal(&mut self, sig: Signal) {
        self.core.add_signal(sig);
    }

    /// Update a local signal and send it through its maps. Returns false if
    /// the signal does not exist.
    pub fn set_value(&mut self, signal: &str, value: &[f64]) -> io::Result<bool> {
        let found = self.core.set_value(signal, value);
        self.flush()?;
        Ok(found)
    }

    /// Current value of a local signal.
    pub fn value(&self, signal: &str) -> Option<&[f64]> {
        self.core.value(signal)
    }

    /// Next event (incoming value, map activated or removed), if any.
    pub fn poll_event(&mut self) -> Option<Event> {
        self.core.poll_event()
    }

    /// Access the protocol core directly.
    pub fn core(&self) -> &oxmapper_core::Device {
        &self.core
    }

    fn flush(&mut self) -> io::Result<()> {
        while let Some(t) = self.core.poll_transmit() {
            let to = to_socket_addr(&t.to, self.group, self.port);
            let socket = match t.channel {
                Channel::Admin => &self.admin,
                Channel::Data => &self.data,
            };
            if t.channel == Channel::Admin {
                trace(">>", to, &t.payload);
            }
            if let Err(e) = socket.send_to(&t.payload, to) {
                // A vanished peer must not take the device down.
                if t.to == Endpoint::Bus {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Read every pending datagram from all sockets. Returns how many were handled.
    fn drain(&mut self) -> io::Result<usize> {
        let mut handled = 0;
        for (socket, channel) in [(0, Channel::Admin), (1, Channel::Admin), (2, Channel::Data)] {
            loop {
                let sock = match socket {
                    0 => &self.bus,
                    1 => &self.admin,
                    _ => &self.data,
                };
                match sock.recv_from(&mut self.buf) {
                    Ok((n, addr)) => {
                        if channel == Channel::Admin {
                            trace("<<", addr, &self.buf[..n]);
                        }
                        if let Some(from) = to_endpoint(addr) {
                            self.core
                                .handle_packet(channel, from, &self.buf[..n], now_micros());
                            handled += 1;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    // ICMP "port unreachable" from a vanished peer shows up here on some systems.
                    Err(e) if e.kind() == ErrorKind::ConnectionReset => break,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(handled)
    }

    /// Process network traffic and timers for up to `timeout`.
    pub fn poll(&mut self, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let handled = self.drain()?;
            self.core.handle_timeout(now_micros());
            self.flush()?;
            if Instant::now() >= deadline {
                return Ok(());
            }
            if handled == 0 {
                // Three sockets without a poller: short sleeps keep latency low.
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.core.logout();
        let _ = self.flush();
    }
}
