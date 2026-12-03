//! Deterministic tests of the device state machine on a simulated network.
//!
//! The simulated bus delivers every multicast packet to every device,
//! including the sender, as a real multicast socket with loopback does.

use oxmapper_core::osc::{self, Arg, Message, Packet};
use oxmapper_core::{
    Channel, Config, Device, Direction, Endpoint, Event, Graph, Micros, SansIo, Signal, SignalType,
};

const T0: Micros = 1_800_000_000_000_000;
const STEP: Micros = 10_000;

fn peer(n: u8) -> Endpoint {
    Endpoint::Peer {
        addr: [10, 0, 0, n],
        port: 9000 + n as u16,
    }
}

fn messages(payload: &[u8]) -> Vec<Message> {
    let mut out = Vec::new();
    osc::decode(payload)
        .unwrap()
        .for_each_message(&mut |m| out.push(m.clone()));
    out
}

/// Admin endpoint of the simulated graph (an observer such as webmapper).
const GRAPH: Endpoint = Endpoint::Peer {
    addr: [10, 0, 0, 99],
    port: 9099,
};

struct Net {
    devs: Vec<Device>,
    graph: Option<Graph>,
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
            .map(|(i, (p, rid))| {
                Device::new(
                    Config {
                        prefix: (*p).into(),
                        port: 7000 + i as u16,
                        random_id: *rid,
                    },
                    T0,
                )
            })
            .collect();
        Net {
            devs,
            graph: None,
            now: T0,
            bus_log: Vec::new(),
            unicast: Vec::new(),
        }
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
            if let Some(g) = self.graph.as_mut() {
                while let Some(t) = g.poll_transmit() {
                    pending.push((usize::MAX, t));
                }
            }
            if pending.is_empty() {
                return;
            }
            for (i, t) in pending {
                let from = if i == usize::MAX {
                    GRAPH
                } else {
                    peer(i as u8 + 1)
                };
                match t.to {
                    Endpoint::Bus => {
                        self.bus_log.extend(messages(&t.payload));
                        for d in self.devs.iter_mut() {
                            d.handle_packet(Channel::Admin, from.clone(), &t.payload, self.now);
                        }
                        if let Some(g) = self.graph.as_mut() {
                            g.handle_packet(Channel::Admin, from.clone(), &t.payload, self.now);
                        }
                    }
                    ref to if *to == GRAPH => {
                        if let Some(g) = self.graph.as_mut() {
                            g.handle_packet(Channel::Admin, from, &t.payload, self.now);
                        }
                    }
                    to => match self.route(&to) {
                        Some((dev, channel)) => {
                            self.devs[dev].handle_packet(channel, from, &t.payload, self.now);
                        }
                        None => {
                            for m in messages(&t.payload) {
                                self.unicast.push((to.clone(), m));
                            }
                        }
                    },
                }
            }
        }
    }

    /// Device `n` (1-based) has admin endpoint 10.0.0.n:9000+n and data
    /// endpoint 10.0.0.n:7000+n-1 (its configured `@port`).
    fn route(&self, to: &Endpoint) -> Option<(usize, Channel)> {
        let Endpoint::Peer {
            addr: [10, 0, 0, n],
            port,
        } = to
        else {
            return None;
        };
        let n = *n as usize;
        if n == 0 || n > self.devs.len() {
            return None;
        }
        if *port as usize == 9000 + n {
            Some((n - 1, Channel::Admin))
        } else if *port as usize == 7000 + n - 1 {
            Some((n - 1, Channel::Data))
        } else {
            None
        }
    }

    fn events(&mut self, dev: usize) -> Vec<Event> {
        std::iter::from_fn(|| self.devs[dev].poll_event()).collect()
    }

    fn run_for(&mut self, us: Micros) {
        let end = self.now + us;
        self.flush();
        while self.now < end {
            self.now += STEP;
            for d in self.devs.iter_mut() {
                d.handle_timeout(self.now);
            }
            if let Some(g) = self.graph.as_mut() {
                g.handle_timeout(self.now);
            }
            self.flush();
        }
    }

    /// Inject a packet as if `from` had sent it to the bus.
    fn inject(&mut self, from: Endpoint, msg: Message) {
        let bytes = osc::encode(&Packet::Message(msg));
        for d in self.devs.iter_mut() {
            d.handle_packet(Channel::Admin, from.clone(), &bytes, self.now);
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
    let mut d = Device::new(
        Config {
            prefix: "x".into(),
            port: 1,
            random_id: 5,
        },
        T0,
    );
    let mut probes = 0;
    let mut now = T0;
    for _ in 0..1100 {
        now += STEP;
        d.handle_timeout(now);
        while let Some(t) = d.poll_transmit() {
            probes += messages(&t.payload)
                .iter()
                .filter(|m| m.addr == "/name/probe")
                .count();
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
    net.devs.push(Device::new(
        Config {
            prefix: "synth".into(),
            port: 7001,
            random_id: 50,
        },
        net.now,
    ));
    net.run_for(3_000_000);
    assert_eq!(net.devs[0].name(), "synth.1");
    assert_eq!(net.devs[1].name(), "synth.2");
}

#[test]
fn subscribe_returns_device_and_signals() {
    let mut net = Net::new(&[("synth", 100)]);
    net.devs[0].add_signal(
        Signal::new("freq", Direction::Input, SignalType::Float)
            .range(20.0, 2000.0)
            .unit("Hz"),
    );
    net.devs[0].add_signal(Signal::new("env", Direction::Output, SignalType::Float));
    net.run_for(1_200_000);

    let observer = Endpoint::Peer {
        addr: [10, 0, 0, 99],
        port: 5555,
    };
    let sub = Message::new("/synth.1/subscribe")
        .arg("device")
        .arg("signals")
        .arg("@lease")
        .arg(10)
        .arg("@version")
        .arg(-1);
    net.inject(observer.clone(), sub);

    let replies: Vec<&Message> = net
        .unicast
        .iter()
        .filter(|(to, _)| *to == observer)
        .map(|(_, m)| m)
        .collect();
    let addrs: Vec<&str> = replies.iter().map(|m| m.addr.as_str()).collect();
    assert_eq!(addrs, ["/device", "/signal", "/signal"]);

    let dev = replies[0];
    assert_eq!(dev.args[0], Arg::from("synth.1"));
    let prop = |m: &Message, key: &str| -> Arg {
        let i = m
            .args
            .iter()
            .position(|a| a.as_str() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"));
        m.args[i + 1].clone()
    };
    assert_eq!(prop(dev, "@port"), Arg::Int(7000));
    assert_eq!(prop(dev, "@num_sigs_in"), Arg::Int(1));
    assert_eq!(prop(dev, "@num_sigs_out"), Arg::Int(1));
    assert_eq!(
        prop(dev, "@id"),
        Arg::Long(oxmapper_core::id::id_from_name("synth.1") as i64)
    );

    let freq = replies[1];
    assert_eq!(freq.args[0], Arg::from("synth.1/freq"));
    assert_eq!(prop(freq, "@direction"), Arg::from("input"));
    assert_eq!(prop(freq, "@type"), Arg::Char('f'));
    assert_eq!(prop(freq, "@min"), Arg::Float(20.0));
    assert_eq!(prop(freq, "@unit"), Arg::from("Hz"));

    // The subscriber then receives periodic /sync until the lease ends.
    net.unicast.clear();
    net.run_for(4_100_000);
    let syncs = net
        .unicast
        .iter()
        .filter(|(to, m)| *to == observer && m.addr == "/sync")
        .count();
    assert!(syncs >= 2, "got {syncs} syncs");
    net.run_for(8_000_000);
    net.unicast.clear();
    net.run_for(4_000_000);
    assert!(
        net.unicast.iter().all(|(to, _)| *to != observer),
        "lease should have expired"
    );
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

/// Two devices, `src.1/out` in 0..1 and `dst.1/in` in 0..100, both registered.
fn mapped_pair() -> Net {
    let mut net = Net::new(&[("src", 100), ("dst", 200)]);
    net.devs[0]
        .add_signal(Signal::new("out", Direction::Output, SignalType::Float).range(0.0, 1.0));
    net.devs[1]
        .add_signal(Signal::new("in", Direction::Input, SignalType::Float).range(0.0, 100.0));
    net.run_for(1_200_000);
    assert!(net.devs.iter().all(|d| d.is_registered()));
    net
}

fn request_map(net: &mut Net, extra: &[(&str, Arg)]) {
    let mut msg = Message::new("/map")
        .arg("src.1/out")
        .arg("->")
        .arg("dst.1/in");
    for (k, v) in extra {
        msg = msg.arg(*k).arg(v.clone());
    }
    net.inject(peer(50), msg);
    net.run_for(500_000);
}

fn activated(events: &[Event]) -> Option<Option<String>> {
    events.iter().find_map(|e| match e {
        Event::MapActivated { expr, .. } => Some(expr.clone()),
        _ => None,
    })
}

#[test]
fn map_with_default_linear_expression() {
    let mut net = mapped_pair();
    request_map(&mut net, &[]);
    let src_events = net.events(0);
    let expr = activated(&src_events)
        .expect("source map active")
        .expect("expression");
    assert!(expr.starts_with("sMin=0;sMax=1;dMin=0;dMax=100;"), "{expr}");
    assert!(
        activated(&net.events(1)).is_some(),
        "destination map active"
    );

    net.devs[0].set_value("out", &[0.25]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), Some(&[25.0][..]));
    assert_eq!(
        net.events(1),
        [Event::Value {
            signal: "in".into(),
            value: vec![25.0]
        }]
    );
}

#[test]
fn map_with_requested_expression_processed_at_source() {
    let mut net = mapped_pair();
    request_map(&mut net, &[("@expr", Arg::from("y=x*10+1"))]);
    assert_eq!(activated(&net.events(0)), Some(Some("y=x*10+1".into())));
    net.devs[0].set_value("out", &[0.3]);
    net.flush();
    let v = net.devs[1].value("in").unwrap()[0];
    assert!((v - 4.0).abs() < 1e-5, "{v}");
}

#[test]
fn map_with_history_and_functions() {
    let mut net = mapped_pair();
    request_map(&mut net, &[("@expr", Arg::from("y=y{-1}+round(x*10)"))]);
    assert!(activated(&net.events(0)).is_some());
    for (v, want) in [(0.1, 1.0), (0.24, 3.0), (0.5, 8.0)] {
        net.devs[0].set_value("out", &[v]);
        net.flush();
        assert_eq!(net.devs[1].value("in"), Some(&[want][..]));
    }
}

#[test]
fn map_processed_at_destination() {
    let mut net = mapped_pair();
    request_map(
        &mut net,
        &[
            ("@expr", Arg::from("y=x*2")),
            ("@process_loc", Arg::from("dst")),
        ],
    );
    assert!(activated(&net.events(0)).is_some());
    assert!(activated(&net.events(1)).is_some());
    net.devs[0].set_value("out", &[0.5]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), Some(&[1.0][..]));
}

#[test]
fn invalid_expression_is_rejected() {
    let mut net = mapped_pair();
    // libmapper rejects a constant division by zero at parse time
    request_map(&mut net, &[("@expr", Arg::from("y=x/0"))]);
    let events = net.events(0);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::MapRejected { .. })),
        "{events:?}"
    );
    net.devs[0].set_value("out", &[0.5]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), None);
}

#[test]
fn unmap_stops_data_on_both_sides() {
    let mut net = mapped_pair();
    request_map(&mut net, &[]);
    net.events(0);
    net.events(1);
    let unmap = Message::new("/unmap")
        .arg("src.1/out")
        .arg("->")
        .arg("dst.1/in");
    net.inject(peer(50), unmap);
    assert!(
        net.events(0)
            .iter()
            .any(|e| matches!(e, Event::MapRemoved { .. }))
    );
    assert!(
        net.events(1)
            .iter()
            .any(|e| matches!(e, Event::MapRemoved { .. }))
    );
    net.devs[0].set_value("out", &[1.0]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), None);
}

#[test]
fn maps_survive_with_pings_and_die_on_logout() {
    let mut net = mapped_pair();
    request_map(&mut net, &[]);
    net.run_for(40_000_000);
    net.devs[0].set_value("out", &[1.0]);
    net.flush();
    assert_eq!(
        net.devs[1].value("in"),
        Some(&[100.0][..]),
        "map should still be alive after 40 s"
    );

    net.devs[0].logout();
    net.flush();
    assert!(
        net.events(1)
            .iter()
            .any(|e| matches!(e, Event::MapRemoved { .. }))
    );
}

/// Regression: C ignores a `/mapTo` or `/mapped` whose `@version` is lower
/// than its own map version and then never becomes ready. Also checks that a
/// source becomes ready as soon as the link connects when the peer's
/// `/mapTo` arrived first (the order C uses).
#[test]
fn source_follows_c_peer_version_and_handshake_order() {
    let mut net = Net::new(&[("r", 100)]);
    net.devs[0]
        .add_signal(Signal::new("out", Direction::Output, SignalType::Float).range(0.0, 1.0));
    net.run_for(1_200_000);
    let c_admin = Endpoint::Peer {
        addr: [10, 0, 0, 60],
        port: 4444,
    };
    let map_id: i64 = 0x2000_0000_0000_0005;

    let map_to = Message::new("/mapTo")
        .arg("c.1/in")
        .arg("<-")
        .arg("r.1/out")
        .arg("@id")
        .arg(Arg::Long(map_id))
        .arg("@expr")
        .arg("y=x*10+1")
        .arg("@process_loc")
        .arg("src")
        .arg("@version")
        .arg(3)
        .arg("@slot")
        .arg(0)
        .arg("@dst@length")
        .arg(1)
        .arg("@dst@type")
        .arg(Arg::Char('f'));
    net.inject(c_admin.clone(), map_to);
    assert!(
        net.bus_log.iter().any(|m| m.addr == "/c.1/subscribe"),
        "source should ask for the peer's /device"
    );

    let device = Message::new("/device").arg("c.1").arg("@port").arg(7777);
    net.inject(c_admin.clone(), device);
    let sent: Vec<&Message> = net
        .unicast
        .iter()
        .filter(|(to, _)| *to == c_admin)
        .map(|(_, m)| m)
        .collect();
    let mapped = sent
        .iter()
        .find(|m| m.addr == "/mapped")
        .expect("source sends /mapped once linked");
    let version = mapped
        .args
        .windows(2)
        .find(|w| w[0].as_str() == Some("@version"))
        .map(|w| w[1].clone());
    assert_eq!(version, Some(Arg::Int(3)));

    // C answers /mapped; the map activates and data flows to the data port.
    let c_mapped = Message::new("/mapped")
        .arg("c.1/in")
        .arg("<-")
        .arg("r.1/out")
        .arg("@id")
        .arg(Arg::Long(map_id));
    net.inject(c_admin, c_mapped);
    assert!(activated(&net.events(0)).is_some());
    net.unicast.clear();
    net.devs[0].set_value("out", &[0.5]);
    net.flush();
    let data_to = Endpoint::Peer {
        addr: [10, 0, 0, 60],
        port: 7777,
    };
    let data: Vec<&Message> = net
        .unicast
        .iter()
        .filter(|(to, _)| *to == data_to)
        .map(|(_, m)| m)
        .collect();
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].addr, "/in");
    assert_eq!(data[0].args, [Arg::Float(6.0)]);
}

#[test]
fn map_modify_changes_expression_at_processing_side() {
    let mut net = mapped_pair();
    request_map(&mut net, &[("@expr", Arg::from("y=x"))]);
    let modify = Message::new("/map/modify")
        .arg("src.1/out")
        .arg("->")
        .arg("dst.1/in")
        .arg("@expr")
        .arg("y=x*4");
    net.inject(peer(50), modify);
    net.devs[0].set_value("out", &[0.5]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), Some(&[2.0][..]));

    // An invalid expression keeps the previous one working.
    let bad = Message::new("/map/modify")
        .arg("src.1/out")
        .arg("->")
        .arg("dst.1/in")
        .arg("@expr")
        .arg("y=x+");
    net.inject(peer(50), bad);
    net.devs[0].set_value("out", &[0.25]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), Some(&[1.0][..]));
}

#[test]
fn graph_discovers_devices_and_drives_maps() {
    let mut net = mapped_pair();
    net.graph = Some(Graph::new(net.now));
    net.run_for(1_000_000);

    let g = net.graph.as_ref().unwrap();
    let devices: Vec<&str> = g.devices().map(|d| d.name.as_str()).collect();
    assert_eq!(devices, ["dst.1", "src.1"]);
    let signals: Vec<String> = g.signals().map(|s| s.full_name()).collect();
    assert_eq!(signals, ["dst.1/in", "src.1/out"]);
    assert_eq!(
        g.signals().find(|s| s.name == "in").unwrap().direction(),
        Some("input")
    );

    net.graph
        .as_mut()
        .unwrap()
        .map("src.1/out", "dst.1/in", Some("y=x*3"));
    net.run_for(500_000);
    let g = net.graph.as_ref().unwrap();
    let maps: Vec<_> = g.maps().collect();
    assert_eq!(maps.len(), 1, "{maps:?}");
    assert_eq!(
        (maps[0].src.as_str(), maps[0].dst.as_str()),
        ("src.1/out", "dst.1/in")
    );
    assert_eq!(maps[0].expr(), Some("y=x*3"));

    net.graph
        .as_mut()
        .unwrap()
        .set_expression("src.1/out", "dst.1/in", "y=x*5");
    net.run_for(300_000);
    assert_eq!(
        net.graph.as_ref().unwrap().maps().next().unwrap().expr(),
        Some("y=x*5")
    );
    net.devs[0].set_value("out", &[1.0]);
    net.flush();
    assert_eq!(net.devs[1].value("in"), Some(&[5.0][..]));

    net.graph.as_mut().unwrap().unmap("src.1/out", "dst.1/in");
    net.run_for(300_000);
    assert_eq!(net.graph.as_ref().unwrap().maps().count(), 0);

    // Leases are renewed, and a device that logs out disappears.
    net.run_for(90_000_000);
    assert_eq!(net.graph.as_ref().unwrap().devices().count(), 2);
    net.devs[0].logout();
    net.flush();
    let names: Vec<String> = net
        .graph
        .as_ref()
        .unwrap()
        .devices()
        .map(|d| d.name.clone())
        .collect();
    assert_eq!(names, ["dst.1"]);
}
