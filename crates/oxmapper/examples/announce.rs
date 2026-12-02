//! Register a device with two signals and keep it alive on the bus.
//!
//! Usage: cargo run -p oxmapper --example announce -- [prefix] [seconds]

use std::time::{Duration, Instant};

use oxmapper::{Device, Direction, Signal, SignalType};

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let prefix = args.next().unwrap_or_else(|| "oxdev".into());
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);

    let mut dev = Device::new(&prefix)?;
    dev.add_signal(Signal::new("out", Direction::Output, SignalType::Float).range(0.0, 1.0));
    dev.add_signal(Signal::new("in", Direction::Input, SignalType::Float).range(0.0, 1.0));

    let start = Instant::now();
    let mut announced = false;
    while start.elapsed() < Duration::from_secs(secs) {
        dev.poll(Duration::from_millis(50))?;
        if dev.is_ready() && !announced {
            announced = true;
            println!("[{:6.3}] READY as {}", start.elapsed().as_secs_f64(), dev.name());
        }
    }
    Ok(())
}
