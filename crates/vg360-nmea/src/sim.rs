//! Simulated ship sensors: smooth motion, a wind that agrees with the ship's own movement, and optional faults.
use crate::nmea::encode;
use crate::time::civil;
use std::f64::consts::TAU;

/// The simulated ship at `t` seconds.
#[derive(Clone, Copy, Debug)]
pub struct Truth {
    pub roll: f64,
    pub pitch: f64,
    pub yaw: f64,
    pub heave: f64,
    pub heading: f64,
    pub sog: f64,
    pub cog: f64,
    pub rel_wind_speed: f64,
    pub rel_wind_angle: f64,
    pub true_wind_speed: f64,
    pub true_wind_dir: f64,
    pub pressure: f64,
    pub air_temp: f64,
}

pub fn truth(t: f64) -> Truth {
    let s = |a: f64, p: f64, ph: f64| a * (TAU * t / p + ph).sin();
    let yaw = s(1.8, 17.0, 0.0) + s(0.6, 6.3, 1.0);
    let heading = (72.0 + yaw).rem_euclid(360.0);
    let (sog, cog) = (12.4 + s(0.3, 23.0, 0.0), 73.5f64);
    let (twd, tws) = ((128.0 + s(6.0, 31.0, 0.0)).rem_euclid(360.0), 21.0 + s(2.5, 13.0, 0.0) + s(1.0, 4.1, 2.0));
    // the air's velocity over the deck: true wind minus the ship's own (north, east)
    let n = -tws * twd.to_radians().cos() - sog * cog.to_radians().cos();
    let e = -tws * twd.to_radians().sin() - sog * cog.to_radians().sin();
    Truth {
        roll: s(5.2, 9.5, 0.0) + s(1.1, 4.7, 1.0),
        pitch: s(2.1, 7.2, 0.7) + s(0.5, 3.9, 0.0),
        yaw,
        heave: s(1.1, 8.1, 0.3),
        heading,
        sog,
        cog,
        rel_wind_speed: n.hypot(e),
        rel_wind_angle: ((-e).atan2(-n).to_degrees() - heading).rem_euclid(360.0),
        true_wind_speed: tws,
        true_wind_dir: twd,
        pressure: 1009.3 + s(0.2, 60.0, 0.0),
        air_temp: 27.4 + s(0.2, 45.0, 0.0),
    }
}

/// The sentences sent at tick `tick` (0.1 s each), with GPS time `utc_ms`. `wind`: whether the anemometer works.
pub fn sentences(tick: u64, utc_ms: i64, wind: bool) -> Vec<String> {
    let v = truth(tick as f64 / 10.0);
    // a value that rounds up to 360.0 is 0.0
    let deg = |x: f64| if x >= 359.95 { 0.0 } else { x };
    // an inertial sensor gives yaw as a compass angle; the position runs on from off Mumbai
    let yaw = deg((v.heading + 0.4).rem_euclid(360.0));
    let nm = v.sog * tick as f64 / 36_000.0;
    let lat = 18.0 * 60.0 + 56.123 + nm * v.cog.to_radians().cos();
    let lon = 72.0 * 60.0 + 50.456 + nm * v.cog.to_radians().sin() / 18.9f64.to_radians().cos();
    let mut o = vec![
        encode(&format!("IIXDR,A,{:.2},D,ROLL,A,{:.2},D,PTCH,D,{:.2},M,HEAV,A,{:.2},D,YAW", v.roll, v.pitch, v.heave, yaw)),
        encode(&format!("HEHDT,{:.1},T", deg(v.heading))),
    ];
    if tick.is_multiple_of(5) && wind {
        o.push(encode(&format!("WIMWV,{:.1},R,{:.1},N,A", deg(v.rel_wind_angle), v.rel_wind_speed)));
    }
    if tick.is_multiple_of(10) {
        let (y, mo, d, h, mi, s, ms) = civil(utc_ms);
        let hms = format!("{h:02}{mi:02}{s:02}.{:02}", ms / 10);
        o.push(encode(&format!("GPZDA,{hms},{d:02},{mo:02},{y},00,00")));
        let dm = |x: f64, w: usize| format!("{:0w$}{:06.3}", (x / 60.0).floor() as i64, x % 60.0);
        o.push(encode(&format!(
            "GPRMC,{hms},A,{},N,{},E,{:.1},{:.1},{d:02}{mo:02}{:02},,,A",
            dm(lat, 2),
            dm(lon, 3),
            v.sog,
            v.cog,
            y % 100
        )));
        o.push(encode(&format!("GPVTG,{:.1},T,,M,{:.1},N,{:.1},K,A", v.cog, v.sog, v.sog * 1.852)));
        o.push(encode(&format!("VDVBW,{:.1},0.1,A,{:.1},0.1,A", v.sog - 0.5, v.sog)));
        if wind {
            let ms = v.true_wind_speed * 0.514_444;
            o.push(encode(&format!("WIMWD,{:.1},T,,M,{:.1},N,{ms:.1},M", deg(v.true_wind_dir), v.true_wind_speed)));
        }
        let (inhg, bar) = (v.pressure * 0.029_53, v.pressure / 1000.0);
        o.push(encode(&format!("WIMDA,{inhg:.2},I,{bar:.4},B,{:.1},C,,C,,,,C,,T,,M,,N,,M", v.air_temp)));
    }
    o
}

/// The motion sensor's `$PASHR` at tick `tick`: what an inertial sensor may send in place of XDR.
pub fn pashr(tick: u64, utc_ms: i64) -> String {
    let v = truth(tick as f64 / 10.0);
    let (_, _, _, h, mi, s, ms) = civil(utc_ms);
    // a value that rounds up to 360.00 is 0.00
    let hdg = if v.heading >= 359.995 { 0.0 } else { v.heading };
    encode(&format!(
        "PASHR,{h:02}{mi:02}{s:02}.{ms:03},{hdg:06.2},T,{:+.2},{:+.2},{:+.2},0.020,0.020,0.050,1,1",
        v.roll, v.pitch, v.heave
    ))
}

/// The same ship behind a serial-to-Ethernet gateway, one sensor to a port: GNSS, fibre-optic gyro (TSS1 and THS),
/// anemometer, gyrocompass, speed log (VHW), weather station (XDR).
pub fn ports(tick: u64, utc_ms: i64) -> [Vec<String>; 6] {
    let v = truth(tick as f64 / 10.0);
    let hdg = if v.heading >= 359.95 { 0.0 } else { v.heading };
    let of =
        |ids: &[&str]| -> Vec<String> { sentences(tick, utc_ms, true).into_iter().filter(|s| ids.contains(&&s[3..6])).collect() };
    let slow = |s: String| if tick.is_multiple_of(10) { vec![s] } else { vec![] };
    [
        of(&["RMC"]),
        vec![tss1(&v), encode(&format!("HETHS,{hdg:.1},A"))],
        of(&["MWV"]),
        of(&["HDT"]),
        slow(encode(&format!("VDVHW,,T,,M,{:.1},N,{:.1},K", v.sog - 0.5, (v.sog - 0.5) * 1.852))),
        slow(encode(&format!("WIXDR,P,{:.4},B,BARO,C,{:.1},C,AIRT", v.pressure / 1000.0, v.air_temp))),
    ]
}

/// The motion as a TSS1 record, settled.
pub fn tss1(v: &Truth) -> String {
    let f = |x: f64| {
        let n = (x * 100.0).round() as i64;
        format!("{}{:04}", if n < 0 { '-' } else { ' ' }, n.abs())
    };
    format!(":00FFCA {}F{} {}\r\n", f(v.heave), f(v.roll), f(v.pitch))
}

/// A small deterministic random generator (xorshift64*), for faults and tests.
pub struct Rng(pub u64);

impl Rng {
    pub fn draw(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        ((self.draw() >> 33) as usize) % n
    }
    pub fn chance(&mut self, p: f64) -> bool {
        (self.draw() >> 11) as f64 / (1u64 << 53) as f64 <= p && p > 0.0
    }
}

/// `n` different characters of the sentence changed on the wire (its line end is left alone).
pub fn damage(line: &str, n: usize, r: &mut Rng) -> Vec<u8> {
    let mut b = line.as_bytes().to_vec();
    let len = b.len() - 2;
    let mut hit = std::collections::BTreeSet::new();
    while hit.len() < n.min(len) {
        let i = r.below(len);
        if hit.insert(i) {
            b[i] ^= 1 + r.below(255) as u8;
        }
    }
    b
}
