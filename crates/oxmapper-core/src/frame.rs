//! Framing used between `oxmapper-gateway` and code running in a browser.
//!
//! A browser cannot open UDP sockets, so the sans-IO core running there hands
//! its packets to the gateway over a WebSocket, and the gateway sends them on
//! the real network (and relays what it receives). Each WebSocket binary
//! message carries exactly one OSC packet plus a small header:
//!
//! ```text
//! browser -> gateway:  channel:u8  target:u8  ipv4:[u8;4]  port:u16be  payload
//! gateway -> browser:  channel:u8             ipv4:[u8;4]  port:u16be  payload
//! ```
//!
//! `channel` is 0 for admin traffic and 1 for signal data (see [`Channel`]).
//! `target` is 0 for the multicast bus (address bytes ignored) and 1 for a
//! unicast peer. Incoming frames always carry the sender's address.

use alloc::vec::Vec;

use crate::{Channel, Endpoint, Transmit};

fn channel_byte(c: Channel) -> u8 {
    match c {
        Channel::Admin => 0,
        Channel::Data => 1,
    }
}

fn channel_from(b: u8) -> Option<Channel> {
    match b {
        0 => Some(Channel::Admin),
        1 => Some(Channel::Data),
        _ => None,
    }
}

/// Encode an outgoing packet (browser side).
pub fn encode_outgoing(t: &Transmit) -> Vec<u8> {
    let (target, addr, port) = match &t.to {
        Endpoint::Bus => (0, [0; 4], 0),
        Endpoint::Peer { addr, port } => (1, *addr, *port),
    };
    let mut out = Vec::with_capacity(8 + t.payload.len());
    out.push(channel_byte(t.channel));
    out.push(target);
    out.extend_from_slice(&addr);
    out.extend_from_slice(&port.to_be_bytes());
    out.extend_from_slice(&t.payload);
    out
}

/// Decode an outgoing packet (gateway side).
pub fn decode_outgoing(frame: &[u8]) -> Option<(Channel, Endpoint, &[u8])> {
    let (head, payload) = frame.split_at_checked(8)?;
    let channel = channel_from(head[0])?;
    let to = match head[1] {
        0 => Endpoint::Bus,
        1 => Endpoint::Peer {
            addr: [head[2], head[3], head[4], head[5]],
            port: u16::from_be_bytes([head[6], head[7]]),
        },
        _ => return None,
    };
    Some((channel, to, payload))
}

/// Encode a received packet (gateway side).
pub fn encode_incoming(channel: Channel, from: [u8; 4], port: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + payload.len());
    out.push(channel_byte(channel));
    out.extend_from_slice(&from);
    out.extend_from_slice(&port.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Decode a received packet (browser side).
pub fn decode_incoming(frame: &[u8]) -> Option<(Channel, Endpoint, &[u8])> {
    let (head, payload) = frame.split_at_checked(7)?;
    let channel = channel_from(head[0])?;
    let from = Endpoint::Peer {
        addr: [head[1], head[2], head[3], head[4]],
        port: u16::from_be_bytes([head[5], head[6]]),
    };
    Some((channel, from, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn roundtrip() {
        let t = Transmit {
            channel: Channel::Data,
            to: Endpoint::Peer {
                addr: [10, 1, 2, 3],
                port: 7570,
            },
            payload: vec![1, 2, 3],
        };
        let f = encode_outgoing(&t);
        assert_eq!(
            decode_outgoing(&f),
            Some((Channel::Data, t.to.clone(), &[1u8, 2, 3][..]))
        );

        let bus = Transmit {
            channel: Channel::Admin,
            to: Endpoint::Bus,
            payload: vec![],
        };
        assert_eq!(
            decode_outgoing(&encode_outgoing(&bus)),
            Some((Channel::Admin, Endpoint::Bus, &[][..]))
        );

        let f = encode_incoming(Channel::Admin, [192, 168, 0, 1], 9000, &[9]);
        assert_eq!(
            decode_incoming(&f),
            Some((
                Channel::Admin,
                Endpoint::Peer {
                    addr: [192, 168, 0, 1],
                    port: 9000
                },
                &[9u8][..]
            ))
        );
        assert_eq!(decode_incoming(&[0, 1]), None);
        assert_eq!(decode_outgoing(&[7, 0, 0, 0, 0, 0, 0, 0]), None);
    }
}
