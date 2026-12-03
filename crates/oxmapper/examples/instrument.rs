//! A small instrument: one output and one input signal, both float in 0..1.
//!
//! Usage: cargo run -p oxmapper --example instrument -- [prefix] [seconds] [--ramp]
//!
//! With `--ramp` the output sends 0.0, 0.1, ... 0.9 every 100 ms. Every value
//! received on the input and every map change is printed.

use std::time::{Duration, Instant};

use oxmapper::{Device, Direction, Event, Signal, SignalType};

fn main() -> std::io::Result<()> {
    let ramp = std::env::args().any(|a| a == "--ramp");
    let mut args = std::env::args().skip(1).filter(|a| !a.starts_with("--"));
    let prefix = args.next().unwrap_or_else(|| "oxdev".into());
    let secs: f64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(10.0);

    let mut dev = Device::new(&prefix)?;
    dev.add_signal(Signal::new("out", Direction::Output, SignalType::Float).range(0.0, 1.0));
    dev.add_signal(Signal::new("in", Direction::Input, SignalType::Float).range(0.0, 1.0));

    let start = Instant::now();
    let t = || start.elapsed().as_secs_f64();
    let mut announced = false;
    let mut step = 0u32;
    let mut next_send = 0.0;
    while t() < secs {
        dev.poll(Duration::from_millis(10))?;
        if dev.is_ready() && !announced {
            announced = true;
            println!(
                "[{:6.3}] READY as {} on {}",
                t(),
                dev.name(),
                dev.interface().addr
            );
        }
        while let Some(e) = dev.poll_event() {
            match e {
                Event::Value { signal, value } => {
                    println!("[{:6.3}] RECV {signal} = {value:?}", t())
                }
                other => println!("[{:6.3}] {other:?}", t()),
            }
        }
        if ramp && announced && t() >= next_send {
            next_send = t() + 0.1;
            dev.set_value("out", &[(step % 10) as f64 / 10.0])?;
            step += 1;
        }
    }
    Ok(())
}
