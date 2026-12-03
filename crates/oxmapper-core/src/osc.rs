//! Minimal OSC 1.0 codec, `no_std` + `alloc`.
//!
//! Supports the argument types libmapper puts on the wire: `i h f d s S c t b`
//! and the payload-free `T F N I`. Bundles may nest.

use alloc::string::String;
use alloc::vec::Vec;

/// An NTP timestamp as used by OSC: seconds since 1900 in the upper 32 bits,
/// fraction of a second in the lower 32 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeTag(pub u64);

impl TimeTag {
    /// The special value meaning "process immediately".
    pub const IMMEDIATELY: TimeTag = TimeTag(1);

    /// Seconds between the NTP epoch (1900) and the Unix epoch (1970).
    const UNIX_TO_NTP: u64 = 2_208_988_800;

    /// Build a timetag from microseconds since the Unix epoch.
    pub fn from_unix_micros(us: u64) -> TimeTag {
        let secs = us / 1_000_000 + Self::UNIX_TO_NTP;
        let frac = ((us % 1_000_000) << 32) / 1_000_000;
        TimeTag((secs << 32) | frac)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Str(String),
    Symbol(String),
    Char(char),
    Time(TimeTag),
    Blob(Vec<u8>),
    True,
    False,
    Nil,
    Infinitum,
}

impl Arg {
    fn tag(&self) -> u8 {
        match self {
            Arg::Int(_) => b'i',
            Arg::Long(_) => b'h',
            Arg::Float(_) => b'f',
            Arg::Double(_) => b'd',
            Arg::Str(_) => b's',
            Arg::Symbol(_) => b'S',
            Arg::Char(_) => b'c',
            Arg::Time(_) => b't',
            Arg::Blob(_) => b'b',
            Arg::True => b'T',
            Arg::False => b'F',
            Arg::Nil => b'N',
            Arg::Infinitum => b'I',
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Arg::Str(s) | Arg::Symbol(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i32> {
        match self {
            Arg::Int(i) => Some(*i),
            _ => None,
        }
    }

    /// Numeric value as `f64`, accepting any numeric OSC type.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Arg::Int(i) => Some(*i as f64),
            Arg::Long(i) => Some(*i as f64),
            Arg::Float(f) => Some(*f as f64),
            Arg::Double(d) => Some(*d),
            _ => None,
        }
    }
}

impl From<&str> for Arg {
    fn from(s: &str) -> Self {
        Arg::Str(s.into())
    }
}

impl From<String> for Arg {
    fn from(s: String) -> Self {
        Arg::Str(s)
    }
}

impl From<i32> for Arg {
    fn from(i: i32) -> Self {
        Arg::Int(i)
    }
}

impl From<bool> for Arg {
    fn from(b: bool) -> Self {
        if b { Arg::True } else { Arg::False }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub addr: String,
    pub args: Vec<Arg>,
}

impl Message {
    pub fn new(addr: impl Into<String>) -> Self {
        Message {
            addr: addr.into(),
            args: Vec::new(),
        }
    }

    pub fn arg(mut self, a: impl Into<Arg>) -> Self {
        self.args.push(a.into());
        self
    }

    pub fn push(&mut self, a: impl Into<Arg>) {
        self.args.push(a.into());
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Packet {
    Message(Message),
    Bundle { time: TimeTag, content: Vec<Packet> },
}

impl Packet {
    /// Visit every message in this packet, flattening nested bundles.
    pub fn for_each_message(&self, f: &mut impl FnMut(&Message)) {
        match self {
            Packet::Message(m) => f(m),
            Packet::Bundle { content, .. } => content.iter().for_each(|p| p.for_each_message(f)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    BadString,
    BadTypeTags,
    UnknownType(u8),
}

// ---------------------------------------------------------------------------
// Encoding

fn pad4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn put_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
    pad4(buf);
}

fn encode_message(m: &Message, buf: &mut Vec<u8>) {
    put_str(buf, &m.addr);
    buf.push(b',');
    for a in &m.args {
        buf.push(a.tag());
    }
    buf.push(0);
    pad4(buf);
    for a in &m.args {
        match a {
            Arg::Int(i) => buf.extend_from_slice(&i.to_be_bytes()),
            Arg::Long(i) => buf.extend_from_slice(&i.to_be_bytes()),
            Arg::Float(f) => buf.extend_from_slice(&f.to_be_bytes()),
            Arg::Double(d) => buf.extend_from_slice(&d.to_be_bytes()),
            Arg::Str(s) | Arg::Symbol(s) => put_str(buf, s),
            Arg::Char(c) => buf.extend_from_slice(&(*c as u32).to_be_bytes()),
            Arg::Time(t) => buf.extend_from_slice(&t.0.to_be_bytes()),
            Arg::Blob(b) => {
                buf.extend_from_slice(&(b.len() as i32).to_be_bytes());
                buf.extend_from_slice(b);
                pad4(buf);
            }
            Arg::True | Arg::False | Arg::Nil | Arg::Infinitum => {}
        }
    }
}

fn encode_into(p: &Packet, buf: &mut Vec<u8>) {
    match p {
        Packet::Message(m) => encode_message(m, buf),
        Packet::Bundle { time, content } => {
            buf.extend_from_slice(b"#bundle\0");
            buf.extend_from_slice(&time.0.to_be_bytes());
            for elem in content {
                let start = buf.len();
                buf.extend_from_slice(&[0; 4]);
                encode_into(elem, buf);
                let len = (buf.len() - start - 4) as i32;
                buf[start..start + 4].copy_from_slice(&len.to_be_bytes());
            }
        }
    }
}

pub fn encode(p: &Packet) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_into(p, &mut buf);
    buf
}

// ---------------------------------------------------------------------------
// Decoding

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::Truncated)?;
        let s = self.data.get(self.pos..end).ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let mut a = [0; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    fn string(&mut self) -> Result<&'a str, DecodeError> {
        let rest = self.data.get(self.pos..).ok_or(DecodeError::Truncated)?;
        let nul = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(DecodeError::BadString)?;
        let s = core::str::from_utf8(&rest[..nul]).map_err(|_| DecodeError::BadString)?;
        self.take((nul + 4) & !3)?;
        Ok(s)
    }
}

fn decode_message(data: &[u8]) -> Result<Message, DecodeError> {
    let mut r = Reader { data, pos: 0 };
    let addr = r.string()?.into();
    // A message without a type tag string is legal OSC 1.0 and has no args.
    if r.pos >= data.len() {
        return Ok(Message {
            addr,
            args: Vec::new(),
        });
    }
    let tags = r.string()?;
    let tags = tags.strip_prefix(',').ok_or(DecodeError::BadTypeTags)?;
    let mut args = Vec::with_capacity(tags.len());
    for t in tags.bytes() {
        let a = match t {
            b'i' => Arg::Int(i32::from_be_bytes(r.array()?)),
            b'h' => Arg::Long(i64::from_be_bytes(r.array()?)),
            b'f' => Arg::Float(f32::from_be_bytes(r.array()?)),
            b'd' => Arg::Double(f64::from_be_bytes(r.array()?)),
            b's' => Arg::Str(r.string()?.into()),
            b'S' => Arg::Symbol(r.string()?.into()),
            b'c' => Arg::Char(char::from_u32(u32::from_be_bytes(r.array()?)).unwrap_or('\0')),
            b't' => Arg::Time(TimeTag(u64::from_be_bytes(r.array()?))),
            b'b' => {
                let n = i32::from_be_bytes(r.array()?);
                let n = usize::try_from(n).map_err(|_| DecodeError::Truncated)?;
                let b = r.take(n)?.to_vec();
                r.take((4 - n % 4) % 4)?;
                Arg::Blob(b)
            }
            b'T' => Arg::True,
            b'F' => Arg::False,
            b'N' => Arg::Nil,
            b'I' => Arg::Infinitum,
            other => return Err(DecodeError::UnknownType(other)),
        };
        args.push(a);
    }
    Ok(Message { addr, args })
}

pub fn decode(data: &[u8]) -> Result<Packet, DecodeError> {
    if let Some(rest) = data.strip_prefix(b"#bundle\0") {
        let mut r = Reader { data: rest, pos: 0 };
        let time = TimeTag(u64::from_be_bytes(r.array()?));
        let mut content = Vec::new();
        while r.pos < rest.len() {
            let n = i32::from_be_bytes(r.array()?);
            let n = usize::try_from(n).map_err(|_| DecodeError::Truncated)?;
            content.push(decode(r.take(n)?)?);
        }
        Ok(Packet::Bundle { time, content })
    } else {
        decode_message(data).map(Packet::Message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn roundtrip_all_types() {
        let m = Message {
            addr: "/test".into(),
            args: vec![
                Arg::Int(-3),
                Arg::Long(1 << 40),
                Arg::Float(0.5),
                Arg::Double(-2.25),
                Arg::Str("abc".into()),
                Arg::Symbol("abcd".into()),
                Arg::Char('f'),
                Arg::Time(TimeTag(42)),
                Arg::Blob(vec![1, 2, 3, 4, 5]),
                Arg::True,
                Arg::False,
                Arg::Nil,
                Arg::Infinitum,
            ],
        };
        let p = Packet::Bundle {
            time: TimeTag(7),
            content: vec![
                Packet::Message(m.clone()),
                Packet::Bundle {
                    time: TimeTag(8),
                    content: vec![Packet::Message(m)],
                },
            ],
        };
        let bytes = encode(&p);
        assert_eq!(bytes.len() % 4, 0);
        assert_eq!(decode(&bytes).unwrap(), p);
    }

    /// `/name/probe ,si ['cdev.1', 381082530]` as captured from C libmapper 2.6.1.
    #[test]
    fn encodes_like_liblo() {
        let m = Message::new("/name/probe").arg("cdev.1").arg(381082530);
        let expected: &[u8] = b"/name/probe\0,si\0cdev.1\0\0\x16\xb6\xdb\xa2";
        assert_eq!(encode(&Packet::Message(m)), expected);
    }

    #[test]
    fn rejects_truncated() {
        assert_eq!(decode(b"/a\0\0,i\0\0\0\0"), Err(DecodeError::Truncated));
        assert!(decode(b"#bundle\0\0\0\0\0\0\0\0\x01\0\0\0\x08").is_err());
    }

    #[test]
    fn timetag_from_unix() {
        // 1970-01-01T00:00:00.5Z
        assert_eq!(
            TimeTag::from_unix_micros(500_000).0,
            (2_208_988_800u64 << 32) | 0x8000_0000
        );
    }
}
