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

use oxmapper_core::{Endpoint, Micros, SansIo};
use socket2::{Domain, Protocol, Socket, Type};

pub use oxmapper_core::{Direction, Signal, SignalType};

/// Default libmapper multicast group and port.
pub const BUS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 1, 3);
pub const BUS_PORT: u16 = 7570;

fn now_micros() -> Micros {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as Micros).unwrap_or(0)
}

fn random_i32() -> i32 {
    // RandomState is seeded from OS entropy; mix in time and pid for good measure.
    let mut h = RandomState::new().build_hasher();
    h.write_u64(now_micros());
    h.write_u32(std::process::id());
    (h.finish() as i32) & i32::MAX
}

fn bus_socket(group: Ipv4Addr, port: u16) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    s.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)?;
    // The allocation protocol relies on hearing our own probes.
    s.set_multicast_loop_v4(true)?;
    s.set_multicast_ttl_v4(1)?;
    Ok(s.into())
}

fn to_socket_addr(ep: &Endpoint, group: Ipv4Addr, port: u16) -> SocketAddr {
    match ep {
        Endpoint::Bus => SocketAddrV4::new(group, port).into(),
        Endpoint::Peer { addr, port } => SocketAddrV4::new(Ipv4Addr::from(*addr), *port).into(),
    }
}

fn to_endpoint(addr: SocketAddr) -> Option<Endpoint> {
    match addr {
        SocketAddr::V4(a) => Some(Endpoint::Peer { addr: a.ip().octets(), port: a.port() }),
        SocketAddr::V6(_) => None,
    }
}

/// A libmapper device running on the standard library's networking.
pub struct Device {
    core: oxmapper_core::Device,
    bus: UdpSocket,
    /// Receives signal data. Bound now so that `@port` is real; read in phase 2.
    data: UdpSocket,
    group: Ipv4Addr,
    port: u16,
    buf: Vec<u8>,
}

impl Device {
    /// Create a device on the default bus (224.0.1.3:7570).
    pub fn new(prefix: &str) -> io::Result<Self> {
        Self::with_bus(prefix, BUS_GROUP, BUS_PORT)
    }

    pub fn with_bus(prefix: &str, group: Ipv4Addr, port: u16) -> io::Result<Self> {
        let bus = bus_socket(group, port)?;
        let data = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        data.set_nonblocking(true)?;
        let config = oxmapper_core::Config {
            prefix: prefix.into(),
            port: data.local_addr()?.port(),
            random_id: random_i32(),
        };
        let core = oxmapper_core::Device::new(config, now_micros());
        let mut dev = Device { core, bus, data, group, port, buf: vec![0; 65536] };
        dev.flush()?;
        Ok(dev)
    }

    pub fn name(&self) -> &str {
        self.core.name()
    }

    pub fn is_ready(&self) -> bool {
        self.core.is_registered()
    }

    pub fn add_signal(&mut self, sig: Signal) {
        self.core.add_signal(sig);
    }

    /// Access the protocol core directly.
    pub fn core(&self) -> &oxmapper_core::Device {
        &self.core
    }

    fn flush(&mut self) -> io::Result<()> {
        while let Some(t) = self.core.poll_transmit() {
            let to = to_socket_addr(&t.to, self.group, self.port);
            if let Err(e) = self.bus.send_to(&t.payload, to) {
                // A vanished peer must not take the device down.
                if t.to == Endpoint::Bus {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Process network traffic and timers for up to `timeout`.
    pub fn poll(&mut self, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            self.core.handle_timeout(now_micros());
            self.flush()?;

            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            let mut wait = deadline - now;
            if let Some(t) = self.core.poll_timeout() {
                let until = Duration::from_micros(t.saturating_sub(now_micros()));
                wait = wait.min(until);
            }
            self.bus.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
            match self.bus.recv_from(&mut self.buf) {
                Ok((n, from)) => {
                    if let Some(from) = to_endpoint(from) {
                        self.core.handle_packet(from, &self.buf[..n], now_micros());
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
            // Signal data is not handled yet; keep the socket from filling up.
            while self.data.recv_from(&mut self.buf).is_ok() {}
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.core.logout();
        let _ = self.flush();
    }
}
