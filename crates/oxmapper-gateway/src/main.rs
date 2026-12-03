//! Bridge between the libmapper network and code running in a browser.
//!
//! Browsers cannot speak UDP, let alone multicast. The browser runs the
//! oxmapper core compiled to WebAssembly and sends every packet it produces
//! to this gateway over a WebSocket; the gateway puts it on the network and
//! relays back everything it receives. The protocol logic stays entirely in
//! the browser; the gateway only moves bytes (see `oxmapper_core::frame`).
//!
//! Each WebSocket connection gets its own sockets (bus, admin and data), so
//! from the network's point of view every browser tab is a separate libmapper
//! process. The same port also serves the web UI over plain HTTP.
//!
//! Usage: oxmapper-gateway [--bind 127.0.0.1:8970] [--web <dir>] [--interface <name>]
//!
//! By default the gateway only listens on localhost: anyone who can reach it
//! can act on the libmapper network.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

use oxmapper::{BUS_GROUP, BUS_PORT, Interface, admin_socket, bus_socket, choose_interface};
use oxmapper_core::{Channel, Endpoint, frame};
use tungstenite::{Message, WebSocket};

struct Config {
    bind: SocketAddr,
    web: PathBuf,
    iface: Interface,
}

fn parse_args() -> io::Result<Config> {
    let mut bind: SocketAddr = "127.0.0.1:8970".parse().expect("valid default");
    let mut web = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web"));
    let mut iface_name = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || {
            args.next().ok_or_else(|| {
                io::Error::new(ErrorKind::InvalidInput, format!("{a} needs a value"))
            })
        };
        match a.as_str() {
            "--bind" => {
                bind = value()?
                    .parse()
                    .map_err(|e| io::Error::new(ErrorKind::InvalidInput, format!("--bind: {e}")))?
            }
            "--web" => web = value()?.into(),
            "--interface" => iface_name = Some(value()?),
            "-h" | "--help" => {
                println!(
                    "usage: oxmapper-gateway [--bind 127.0.0.1:8970] [--web <dir>] [--interface <name>]"
                );
                std::process::exit(0);
            }
            other => {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("unknown argument {other}"),
                ));
            }
        }
    }
    let iface = choose_interface(iface_name.as_deref())?;
    Ok(Config { bind, web, iface })
}

fn main() -> io::Result<()> {
    let cfg = parse_args()?;
    let listener = TcpListener::bind(cfg.bind)?;
    println!(
        "oxmapper-gateway on http://{} (network interface {} {})",
        cfg.bind, cfg.iface.name, cfg.iface.addr
    );
    println!("serving web UI from {}", cfg.web.display());
    let cfg = std::sync::Arc::new(cfg);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle_connection(stream, &cfg)
                && e.kind() != ErrorKind::ConnectionReset
                && e.kind() != ErrorKind::BrokenPipe
            {
                eprintln!("connection error: {e}");
            }
        });
    }
    Ok(())
}

fn handle_connection(stream: TcpStream, cfg: &Config) -> io::Result<()> {
    let mut head = [0u8; 2048];
    let n = stream.peek(&mut head)?;
    let request = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
    if request.contains("upgrade: websocket") {
        serve_websocket(stream, cfg)
    } else {
        serve_file(stream, &cfg.web)
    }
}

// ---------------------------------------------------------------------------
// Static files

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

fn serve_file(mut stream: TcpStream, root: &Path) -> io::Result<()> {
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf)?;
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let path = path.split('?').next().unwrap_or("/");
    let rel = if path == "/" {
        "index.html"
    } else {
        path.trim_start_matches('/')
    };
    let file = root.join(rel);
    let safe = !rel.split('/').any(|c| c == ".." || c.is_empty());
    let (status, body, ctype) = match std::fs::read(&file) {
        Ok(body) if safe => ("200 OK", body, content_type(&file)),
        _ => ("404 Not Found", b"not found".to_vec(), "text/plain"),
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&body)
}

// ---------------------------------------------------------------------------
// WebSocket relay

struct Sockets {
    bus: UdpSocket,
    admin: UdpSocket,
    data: UdpSocket,
}

fn to_ws_err(e: tungstenite::Error) -> io::Error {
    match e {
        tungstenite::Error::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

fn serve_websocket(stream: TcpStream, cfg: &Config) -> io::Result<()> {
    let peer = stream.peer_addr()?;
    let mut ws = tungstenite::accept(stream).map_err(|e| io::Error::other(e.to_string()))?;
    ws.get_mut()
        .set_read_timeout(Some(Duration::from_millis(2)))?;
    ws.get_mut().set_nodelay(true)?;
    let data = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    data.set_nonblocking(true)?;
    let sockets = Sockets {
        bus: bus_socket(BUS_GROUP, BUS_PORT, cfg.iface.addr)?,
        admin: admin_socket(cfg.iface.addr)?,
        data,
    };
    println!(
        "browser connected from {peer} (data port {})",
        sockets.data.local_addr()?.port()
    );

    // Tell the browser which data port it owns, so a device running in the
    // page can announce it as its @port.
    let hello = format!(
        "{{\"data_port\":{},\"interface\":\"{}\"}}",
        sockets.data.local_addr()?.port(),
        cfg.iface.addr
    );
    ws.send(Message::Text(hello.into())).map_err(to_ws_err)?;

    let result = relay(&mut ws, &sockets);
    println!("browser {peer} disconnected");
    result
}

fn relay(ws: &mut WebSocket<TcpStream>, s: &Sockets) -> io::Result<()> {
    let mut buf = vec![0u8; 65536];
    loop {
        // Browser -> network
        match ws.read() {
            Ok(Message::Binary(frame)) => {
                if let Some((channel, to, payload)) = frame::decode_outgoing(&frame) {
                    let addr: SocketAddr = match to {
                        Endpoint::Bus => SocketAddrV4::new(BUS_GROUP, BUS_PORT).into(),
                        Endpoint::Peer { addr, port } => {
                            SocketAddrV4::new(addr.into(), port).into()
                        }
                    };
                    let sock = if channel == Channel::Data {
                        &s.data
                    } else {
                        &s.admin
                    };
                    let _ = sock.send_to(payload, addr);
                }
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return Ok(());
            }
            Err(e) => return Err(to_ws_err(e)),
        }

        // Network -> browser
        for (sock, channel) in [
            (&s.bus, Channel::Admin),
            (&s.admin, Channel::Admin),
            (&s.data, Channel::Data),
        ] {
            loop {
                match sock.recv_from(&mut buf) {
                    Ok((n, SocketAddr::V4(from))) => {
                        let f = frame::encode_incoming(
                            channel,
                            from.ip().octets(),
                            from.port(),
                            &buf[..n],
                        );
                        ws.send(Message::Binary(f.into())).map_err(to_ws_err)?;
                    }
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::ConnectionReset
                        ) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
}
