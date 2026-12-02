//! Deterministic tests of the device state machine on a simulated network.
//!
//! The simulated bus delivers every multicast packet to every device,
//! including the sender, as a real multicast socket with loopback does.

use oxmapper_core::osc::{self, Arg, Message, Packet};
use oxmapper_core::{Config, Device, Direction, Endpoint, Micros, SansIo, Signal, SignalType};

const T0: Micros = 1_800_000_000_000_000;
const STEP: Micros = 10_000;

fn peer(n: u8) -> Endpoint {
    Endpoint::Peer { addr: [10, 0, 0, n], port: 9000 + n as u16 }
}

fn messages(payload: &[u8]) -> Vec<Message> {
    let mut out = Vec::new();
    osc::decode(payload).unwrap().for_each_message(&mut |m| out.push(m.clone()));
    out
}

struct Net {
    devs: Vec<Device>,
    now: Micros,
    /// Everything sent on the bus, for assertions.
    bus_log: Vec<Message>,
    /// Unicast packets addressed to endpoints that are not devices.
    unicast: Vec<(Endpoint, Message)>,
}

impl Net {
    fn new(prefixes: &[(&str, i32)]) -> Self {
        let devs = prefixes
            .iter()
            .enumerate()
            .map(|(i, (p, rid))| Device::new(Config { prefix: (*p).into(), port: 7000 + i as u16, random_id: *rid }, T0))
            .collect();
        Net { devs, now: T0, bus_log: Vec::new(), unicast: Vec::new() }
    }

    /// Deliver all pending output, repeatedly, until the network is quiet.
    fn flush(&mut self) {
        loop {
            let mut pending = Vec::new();
            for (i, d) in self.devs.iter_mut().enumerate() {
                while let Some(t) = d.poll_transmit() {
                    pending.push((i, t));
                }
            }
            if pending.is_empty() {
                return;
            }
            for (i, t) in pending {
                match t.to {
                    Endpoint::Bus => {
                        self.bus_log.extend(messages(&t.payload));
                        for d in self.devs.iter_mut() {
                            d.handle_packet(peer(i as u8 + 1), &t.payload, self.now);
                        }
                    }
                    to => {
                        for m in messages(&t.payload) {
                            self.unicast.push((to.clone(), m));
                        }
                    }
                }
            }
        }
    }

    fn run_for(&mut self, us: Micros) {
        let end = self.now + us;
        self.flush();
        while self.now < end {
            self.now += STEP;
            for d in self.devs.iter_mut() {
                d.handle_timeout(self.now);
            }
            self.flush();
        }
    }

    /// Inject a packet as if `from` had sent it to the bus.
    fn inject(&mut self, from: Endpoint, msg: Message) {
        let bytes = osc::encode(&Packet::Message(msg));
        for d in self.devs.iter_mut() {
            d.handle_packet(from.clone(), &bytes, self.now);
        }
        self.flush();
    }
}

#[test]
fn single_device_registers_after_one_second() {
    let mut net = Net::new(&[("synth", 1234)]);
    net.run_for(900_000);
    assert!(!net.devs[0].is_registered());
    net.run_for(300_000);
    let d = &net.devs[0];
    assert!(d.is_registered());
    assert_eq!(d.name(), "synth.1");

    let addrs: Vec<&str> = net.bus_log.iter().map(|m| m.addr.as_str()).collect();
    assert_eq!(addrs, ["/name/probe", "/name/registered", "/sync"]);
    assert_eq!(net.bus_log[0].args, [Arg::from("synth.1"), Arg::Int(1234)]);
    assert_eq!(net.bus_log[1].args, [Arg::from("synth.1")]);
}

#[test]
fn device_without_loopback_stays_offline_and_reprobes() {
    // Without hearing its own probe the device must not claim a name.
    let mut d = Device::new(Config { prefix: "x".into(), port: 1, random_id: 5 }, T0);
    let mut probes = 0;
    let mut now = T0;
    for _ in 0..1100 {
        now += STEP;
        d.handle_timeout(now);
        while let Some(t) = d.poll_transmit() {
            probes += messages(&t.payload).iter().filter(|m| m.addr == "/name/probe").count();
        }
    }
    assert!(!d.is_registered());
    assert_eq!(probes, 3, "initial probe plus one every 5 s");
}

#[test]
fn two_devices_with_same_prefix_get_distinct_names() {
    let mut net = Net::new(&[("synth", 100), ("synth", 200)]);
    net.run_for(5_000_000);
    let names: Vec<&str> = net.devs.iter().map(|d| d.name()).collect();
    assert!(net.devs.iter().all(|d| d.is_registered()), "{names:?}");
    assert_ne!(names[0], names[1]);
    assert!(names.contains(&"synth.1"), "{names:?}");
}

#[test]
fn late_device_skips_taken_ordinal() {
    let mut net = Net::new(&[("synth", 100)]);
    net.run_for(1_500_000);
    net.devs.push(Device::new(Config { prefix: "synth".into(), port: 7001, random_id: 50 }, net.now));
    net.run_for(3_000_000);
    assert_eq!(net.devs[0].name(), "synth.1");
    assert_eq!(net.devs[1].name(), "synth.2");
}

#[test]
fn subscribe_returns_device_and_signals() {
    let mut net = Net::new(&[("synth", 100)]);
    net.devs[0].add_signal(Signal::new("freq", Direction::Input, SignalType::Float).range(20.0, 2000.0).unit("Hz"));
    net.devs[0].add_signal(Signal::new("env", Direction::Output, SignalType::Float));
    net.run_for(1_200_000);

    let observer = Endpoint::Peer { addr: [10, 0, 0, 99], port: 5555 };
    let sub = Message::new("/synth.1/subscribe")
        .arg("device")
        .arg("signals")
        .arg("@lease")
        .arg(10)
        .arg("@version")
        .arg(-1);
    net.inject(observer.clone(), sub);

    let replies: Vec<&Message> = net.unicast.iter().filter(|(to, _)| *to == observer).map(|(_, m)| m).collect();
    let addrs: Vec<&str> = replies.iter().map(|m| m.addr.as_str()).collect();
    assert_eq!(addrs, ["/device", "/signal", "/signal"]);

    let dev = replies[0];
    assert_eq!(dev.args[0], Arg::from("synth.1"));
    let prop = |m: &Message, key: &str| -> Arg {
        let i = m.args.iter().position(|a| a.as_str() == Some(key)).unwrap_or_else(|| panic!("missing {key}"));
        m.args[i + 1].clone()
    };
    assert_eq!(prop(dev, "@port"), Arg::Int(7000));
    assert_eq!(prop(dev, "@num_sigs_in"), Arg::Int(1));
    assert_eq!(prop(dev, "@num_sigs_out"), Arg::Int(1));
    assert_eq!(prop(dev, "@id"), Arg::Long(oxmapper_core::id::id_from_name("synth.1") as i64));

    let freq = replies[1];
    assert_eq!(freq.args[0], Arg::from("synth.1/freq"));
    assert_eq!(prop(freq, "@direction"), Arg::from("input"));
    assert_eq!(prop(freq, "@type"), Arg::Char('f'));
    assert_eq!(prop(freq, "@min"), Arg::Float(20.0));
    assert_eq!(prop(freq, "@unit"), Arg::from("Hz"));

    // The subscriber then receives periodic /sync until the lease ends.
    net.unicast.clear();
    net.run_for(4_100_000);
    let syncs = net.unicast.iter().filter(|(to, m)| *to == observer && m.addr == "/sync").count();
    assert!(syncs >= 2, "got {syncs} syncs");
    net.run_for(8_000_000);
    net.unicast.clear();
    net.run_for(4_000_000);
    assert!(net.unicast.iter().all(|(to, _)| *to != observer), "lease should have expired");
}

#[test]
fn who_triggers_sync_and_logout_is_announced() {
    let mut net = Net::new(&[("synth", 100)]);
    net.run_for(1_200_000);
    net.bus_log.clear();
    net.inject(peer(50), Message::new("/who"));
    assert_eq!(net.bus_log.last().unwrap().addr, "/sync");

    net.devs[0].logout();
    net.flush();
    let last = net.bus_log.last().unwrap();
    assert_eq!(last.addr, "/logout");
    assert_eq!(last.args, [Arg::from("synth.1")]);
}
