//! Simulated ship sensors over UDP, for demos and bench tests:
//!
//!     cargo run -p vg360-nmea --bin nmea-sim -- 127.0.0.1:10110 [--damage 0.03] [--no-wind 20:32]
//!
//!     cargo run -p vg360-nmea --bin nmea-sim -- --gateway 127.0.0.1:4001
//!
//! `--gateway` plays a serial-to-Ethernet gateway instead: a TCP server on that port and the next five, one sensor
//! each (GNSS, fibre-optic gyro with TSS1 and THS, anemometer, gyrocompass, speed log, weather station).
//! `--damage` corrupts that share of the sentences; `--no-wind A:B` unplugs the anemometer from A to B seconds
//! into every minute.
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vg360_nmea::sim::{damage, ports, sentences, Rng};

fn utc() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn gateway(at: &str) -> Result<(), String> {
    use std::io::Write;
    let (host, port) = at.rsplit_once(':').ok_or("--gateway HOST:PORT")?;
    let port: u16 = port.parse().map_err(|_| "--gateway HOST:PORT")?;
    let mut to = vec![];
    for p in 0..6 {
        let l = std::net::TcpListener::bind((host, port + p)).map_err(|e| format!("{host}:{}: {e}", port + p))?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        to.push((l, vec![]));
    }
    eprintln!("SIMULATED ship sensors on {host}, ports {port} to {}", port + 5);
    let start = Instant::now();
    let mut tick = 0u64;
    loop {
        std::thread::sleep((start + Duration::from_millis(tick * 100)).saturating_duration_since(Instant::now()));
        for ((l, clients), lines) in to.iter_mut().zip(ports(tick, utc())) {
            while let Ok((c, _)) = l.accept() {
                let _ = c.set_nodelay(true);
                clients.push(c);
            }
            clients.retain_mut(|c| lines.iter().all(|s| c.write_all(s.as_bytes()).is_ok()));
        }
        tick += 1;
    }
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1));
    if let Some(at) = opt("--gateway") {
        return gateway(at);
    }
    let to = args.first().filter(|a| a.contains(':')).ok_or("usage: nmea-sim HOST:PORT [--damage SHARE] [--no-wind FROM:TO]")?;
    let bad: f64 = opt("--damage").map_or(Ok(0.0), |v| v.parse()).map_err(|_| "--damage: a share such as 0.03")?;
    let gap = match opt("--no-wind") {
        Some(v) => v.split_once(':').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))).ok_or("--no-wind FROM:TO")?,
        None => (0u64, 0u64),
    };
    let s = std::net::UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    eprintln!("SIMULATED ship data to {to}");
    let (start, mut r) = (Instant::now(), Rng(7));
    let mut tick = 0u64;
    loop {
        std::thread::sleep((start + Duration::from_millis(tick * 100)).saturating_duration_since(Instant::now()));
        let sec = tick / 10 % 60;
        for line in sentences(tick, utc(), !(gap.0..gap.1).contains(&sec)) {
            let bytes = if r.chance(bad) { damage(&line, 1, &mut r) } else { line.into_bytes() };
            // the receiver may not be up yet
            let _ = s.send_to(&bytes, to.as_str());
        }
        tick += 1;
    }
}
