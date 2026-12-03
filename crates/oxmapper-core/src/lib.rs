//! oxmapper core: data model, OSC codec and the libmapper protocol state
//! machine, with no I/O at all.
//!
//! The core is `no_std` + `alloc` and sans-IO: it never opens sockets or reads
//! the clock. Whatever wraps it (desktop/Bela, ESP32, browser) feeds it with
//! received packets and the current time, and collects the packets to send.
//! The same code therefore runs on every platform and can be tested
//! deterministically.

#![no_std]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod device;
pub mod expr;
pub mod frame;
pub mod graph;
pub mod id;
pub mod map;
pub mod osc;

use alloc::vec::Vec;

pub use device::{Config, Device, Direction, Event, Signal, SignalType};
pub use graph::Graph;

/// A point in time in microseconds since the Unix epoch. It is also used to
/// stamp outgoing OSC bundles, so runtimes should use wall-clock time.
pub type Micros = u64;

/// Where a packet goes to or comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// The multicast admin bus (224.0.1.3:7570 by default).
    Bus,
    /// Unicast address of a peer: IPv4 address and port.
    Peer { addr: [u8; 4], port: u16 },
}

/// Which socket a packet travels on.
///
/// libmapper keeps administration and signal data apart: every admin message
/// (bus traffic included) is sent from one unicast "admin" socket, whose port
/// peers learn from the packet source and reply to, while signal values go
/// between per-device data sockets (the `@port` announced in `/device`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Admin traffic: received on the bus or on the admin socket, sent from the admin socket.
    Admin,
    /// Signal data: received on and sent from the device data socket.
    Data,
}

/// A serialized OSC packet, ready for the transport.
#[derive(Clone, Debug)]
pub struct Transmit {
    pub channel: Channel,
    pub to: Endpoint,
    pub payload: Vec<u8>,
}

/// Contract between the core and any runtime.
///
/// The runtime drives this loop:
/// 1. `handle_packet` for every received datagram;
/// 2. `poll_transmit` until it returns `None`, sending each packet;
/// 3. sleep until `poll_timeout` (or until another packet arrives) and call `handle_timeout`.
pub trait SansIo {
    fn handle_packet(&mut self, channel: Channel, from: Endpoint, data: &[u8], now: Micros);
    fn handle_timeout(&mut self, now: Micros);
    fn poll_transmit(&mut self) -> Option<Transmit>;
    fn poll_timeout(&self) -> Option<Micros>;
}
