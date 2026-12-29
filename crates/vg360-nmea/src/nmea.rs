//! NMEA 0183 sentences: framing, checksum, and the values the overlay shows.
use crate::config::{ShipCfg, YawStyle};
use crate::time::{days_in_month, unix_ms};
use serde::{Deserialize, Serialize};

/// One value of the ship.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    /// GPS time, Unix milliseconds (UTC)
    Utc,
    /// degrees, + north and + east
    Lat,
    Lon,
    /// degrees
    Roll,
    Pitch,
    Yaw,
    /// metres
    Heave,
    /// degrees true
    Heading,
    /// speed over ground, knots
    Sog,
    /// speed through the water, knots
    Stw,
    /// wind as felt on deck: knots, and degrees clockwise from the bow it comes from
    RelWindSpeed,
    RelWindAngle,
    /// wind over the sea: knots, and degrees true it comes from
    TrueWindSpeed,
    TrueWindDir,
    /// hectopascal
    Pressure,
    /// degrees Celsius
    AirTemp,
}

impl Key {
    pub const ALL: [Key; 16] = [
        Key::Utc,
        Key::Lat,
        Key::Lon,
        Key::Roll,
        Key::Pitch,
        Key::Yaw,
        Key::Heave,
        Key::Heading,
        Key::Sog,
        Key::Stw,
        Key::RelWindSpeed,
        Key::RelWindAngle,
        Key::TrueWindSpeed,
        Key::TrueWindDir,
        Key::Pressure,
        Key::AirTemp,
    ];

    /// Values outside these limits are a faulty sensor or a damaged sentence, never a reading.
    fn range(self) -> (f64, f64) {
        match self {
            Key::Utc => (946_684_800_000.0, 4_102_444_800_000.0), // 2000 to 2100
            Key::Lat => (-90.0, 90.0),
            Key::Lon => (-180.0, 180.0),
            Key::Roll => (-90.0, 90.0),
            Key::Pitch => (-60.0, 60.0),
            Key::Yaw => (-360.0, 360.0),
            Key::Heave => (-30.0, 30.0),
            Key::Heading | Key::RelWindAngle | Key::TrueWindDir => (0.0, 360.0),
            Key::Sog => (0.0, 80.0),
            Key::Stw => (-20.0, 80.0),
            Key::RelWindSpeed | Key::TrueWindSpeed => (0.0, 200.0),
            Key::Pressure => (850.0, 1100.0),
            Key::AirTemp => (-60.0, 70.0),
        }
    }

    /// Motion changes within a second; the rest is slower.
    pub fn is_motion(self) -> bool {
        matches!(self, Key::Roll | Key::Pitch | Key::Yaw | Key::Heave | Key::Heading)
    }
}

/// What one line gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// a good sentence with readings: its identifier (`HEHDT`) and values
    Values(String, Vec<(Key, f64)>),
    /// a good sentence that carries nothing to show (another type, or empty or invalid-flagged fields)
    Unused(String),
}

/// XOR of the characters between `$` and `*`.
pub fn checksum(body: &[u8]) -> u8 {
    body.iter().fold(0, |c, b| c ^ b)
}

/// `$BODY*HH\r\n`
pub fn encode(body: &str) -> String {
    format!("${body}*{:02X}\r\n", checksum(body.as_bytes()))
}

/// Skip an IEC 61162-450 datagram header (`UdPbC\0`).
pub fn strip_datagram(d: &[u8]) -> &[u8] {
    match d.strip_prefix(b"UdPbC") {
        Some(r) => r.strip_prefix(b"\0").unwrap_or(r),
        None => d,
    }
}

/// The sentence's start character and body after every framing check: `$` or `!`, printable characters, `*` and a matching checksum.
fn body(line: &[u8]) -> Result<(u8, &str), String> {
    let mut l = line.trim_ascii();
    // a tag block (\s:GP0001,n:12*hh\) in front of the sentence
    if let Some(r) = l.strip_prefix(b"\\") {
        let end = r.iter().position(|&b| b == b'\\').ok_or("tag block without an end")?;
        l = &r[end + 1..];
    }
    let (&start, l) = l.split_first().filter(|(c, _)| b"$!".contains(c)).ok_or("does not start with $")?;
    if l.len() < 8 || l[l.len() - 3] != b'*' {
        return Err("no *checksum at the end".into());
    }
    let (b, cs) = l.split_at(l.len() - 3);
    if b.iter().any(|&c| !(32..127).contains(&c) || b"$*!\\".contains(&c)) {
        return Err("a character that no sentence may contain".into());
    }
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let want = match (hex(cs[1]), hex(cs[2])) {
        (Some(h), Some(l)) => h << 4 | l,
        _ => return Err("checksum is not two hex digits".into()),
    };
    let got = checksum(b);
    if got != want {
        return Err(format!("checksum says {want:02X}, worked out {got:02X}"));
    }
    std::str::from_utf8(b).map(|b| (start, b)).map_err(|_| "not text".into())
}

/// A number field: None when empty.
fn num(f: &[&str], i: usize) -> Result<Option<f64>, String> {
    let s = f.get(i).copied().unwrap_or("").trim();
    if s.is_empty() {
        return Ok(None);
    }
    if !s.bytes().all(|b| b.is_ascii_digit() || b"+-.".contains(&b)) {
        return Err(format!("field {i} {s:?} is not a number"));
    }
    s.parse().map(Some).map_err(|_| format!("field {i} {s:?} is not a number"))
}

fn unit(f: &[&str], i: usize, want: &str) -> Result<(), String> {
    match f.get(i).copied().unwrap_or("").trim() {
        u if u == want => Ok(()),
        u => Err(format!("field {i}: unit {u:?}, expected {want:?}")),
    }
}

fn hms(s: &str) -> Result<(u32, u32, f64), String> {
    let e = || format!("time {s:?}");
    if s.len() < 6 || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(e());
    }
    let (h, m) = (s[..2].parse().map_err(|_| e())?, s[2..4].parse().map_err(|_| e())?);
    let sec: f64 = s[4..].parse().map_err(|_| e())?;
    if h > 23 || m > 59 || sec >= 61.0 {
        return Err(e());
    }
    Ok((h, m, sec))
}

fn utc(time: &str, d: &str, m: &str, y: i64) -> Result<f64, String> {
    let (h, mi, s) = hms(time)?;
    let (d, m) = (d.parse::<u32>().map_err(|_| "day")?, m.parse::<u32>().map_err(|_| "month")?);
    if !(1..=12).contains(&m) || !(1..=days_in_month(y, m)).contains(&d) {
        return Err(format!("date {y}-{m}-{d}"));
    }
    Ok(unix_ms(y, m, d, h, mi, s) as f64)
}

/// Latitude and longitude from the four fields at `i` (`1856.123,N,07250.456,E`); None when empty.
fn position(f: &[&str], i: usize) -> Result<Option<[(Key, f64); 2]>, String> {
    let one = |i: usize, deg_digits: usize, plus: &str, minus: &str| -> Result<Option<f64>, String> {
        let Some(_) = num(f, i)? else { return Ok(None) };
        let s = f[i].trim();
        let e = || format!("field {i} {s:?} is not a position");
        if s.len() < deg_digits + 2 || !s.as_bytes()[..deg_digits + 2].iter().all(u8::is_ascii_digit) {
            return Err(e());
        }
        let (d, m): (f64, f64) = (s[..deg_digits].parse().map_err(|_| e())?, s[deg_digits..].parse().map_err(|_| e())?);
        if m >= 60.0 {
            return Err(e());
        }
        match f.get(i + 1).copied().unwrap_or("").trim() {
            h if h == plus => Ok(Some(d + m / 60.0)),
            h if h == minus => Ok(Some(-(d + m / 60.0))),
            h => Err(format!("field {}: hemisphere {h:?}", i + 1)),
        }
    };
    Ok(match (one(i, 2, "N", "S")?, one(i + 2, 3, "E", "W")?) {
        (Some(a), Some(o)) => Some([(Key::Lat, a), (Key::Lon, o)]),
        _ => None,
    })
}

/// `$PASHR,hhmmss.ss,heading,T,roll,pitch,heave,roll sd,pitch sd,heading sd,GNSS quality[,INS status]`: the attitude
/// sentence of many motion sensors (NovAtel, Applanix, Trimble). Ashtech's older `$PASHR,ATT,...` family has the
/// same name and another order, so only this exact shape is read.
fn pashr(f: &[&str], cfg: &ShipCfg) -> Result<Vec<(Key, f64)>, String> {
    let field = |i: usize| f.get(i).copied().unwrap_or("").trim();
    let mut out = vec![];
    if !matches!(f.len(), 11 | 12) || !field(1).bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Ok(out);
    }
    if !field(1).is_empty() {
        hms(field(1))?;
    }
    // INS status 0: not aligned, its angles mean nothing yet
    if field(11) == "0" {
        return Ok(out);
    }
    out.extend(num(f, 4)?.map(|v| (Key::Roll, v)));
    out.extend(num(f, 5)?.map(|v| (Key::Pitch, v)));
    out.extend(num(f, 6)?.map(|v| (Key::Heave, v)));
    // without T the heading is not from true north; without a GNSS fix (quality 0) it drifts, roll and pitch do not
    if let (Some(v), "T", true) = (num(f, 2)?, field(3), !matches!(field(10), "" | "0")) {
        out.push((Key::Heading, v));
        if cfg.yaw == YawStyle::Compass {
            out.push((Key::Yaw, v));
        }
    }
    Ok(out)
}

/// The TSS1 motion record, `:XXAAAASMHHHHQMRRRRSMPPPP`: accelerations in hex, then heave (cm), a status letter, roll
/// and pitch (0.01 degrees), each with a space or a minus for its sign. Roll is + port up, pitch + bow up, heave + up.
/// It has no checksum, so every character must be of its kind. The letter is lower case while the sensor settles.
fn tss1(l: &[u8]) -> Result<Vec<(Key, f64)>, String> {
    if l.len() != 25 {
        return Err(format!("TSS1: {} characters, not 25", l.len()));
    }
    let hex = l[1..7].iter().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(b));
    if !hex || l[7] != b' ' || l[19] != b' ' {
        return Err("TSS1: accelerations or spacing".into());
    }
    let value = |i: usize| -> Result<f64, String> {
        let sign = match l[i] {
            b' ' => 1.0,
            b'-' => -1.0,
            _ => return Err(format!("TSS1: sign at {i}")),
        };
        let d = &l[i + 1..i + 5];
        if !d.iter().all(u8::is_ascii_digit) {
            return Err(format!("TSS1: digits at {}", i + 1));
        }
        Ok(sign * d.iter().fold(0.0, |v, b| v * 10.0 + f64::from(b - b'0')) / 100.0)
    };
    let out = vec![(Key::Heave, value(8)?), (Key::Roll, value(14)?), (Key::Pitch, value(20)?)];
    match l[13] {
        b'U' | b'G' | b'H' | b'F' => Ok(out),
        b'u' | b'g' | b'h' | b'f' => Ok(vec![]),
        c => Err(format!("TSS1: status {:?}", c as char)),
    }
}

/// Decode one line. `Err` is a damaged or implausible sentence: nothing of it is used.
pub fn decode(line: &[u8], cfg: &ShipCfg) -> Result<Line, String> {
    let t = line.trim_ascii();
    if t.starts_with(b":") {
        if !cfg.tss1 {
            return Err("a TSS1 record: set tss1 = true under [ship] to read it".into());
        }
        return finish("TSS1", tss1(t)?, cfg);
    }
    let (start, b) = body(line)?;
    // AIS and other encapsulated sentences share the wire
    if start == b'!' {
        return Ok(Line::Unused("!".into()));
    }
    let f: Vec<&str> = b.split(',').collect();
    let id = f[0];
    // other proprietary sentences ($P...) and anything that is not talker + three letters
    if (id.starts_with('P') && id != "PASHR") || id.len() != 5 || !id.is_ascii() {
        return Ok(Line::Unused(id.into()));
    }
    let mut out: Vec<(Key, f64)> = vec![];
    let field = |i: usize| f.get(i).copied().unwrap_or("").trim();
    match &id[2..] {
        "SHR" if id == "PASHR" => out = pashr(&f, cfg)?,
        "ZDA" if !field(1).is_empty() && !field(4).is_empty() => {
            let y = field(4).parse().map_err(|_| "year".to_string())?;
            out.push((Key::Utc, utc(field(1), field(2), field(3), y)?));
        }
        // V: the receiver warns that its fix is not valid
        "RMC" if field(2) == "A" => {
            let d = field(9);
            if d.len() == 6 && d.is_ascii() && !field(1).is_empty() {
                let y = 2000 + d[4..].parse::<i64>().map_err(|_| "year".to_string())?;
                out.push((Key::Utc, utc(field(1), &d[..2], &d[2..4], y)?));
            }
            out.extend(position(&f, 3)?.into_iter().flatten());
            out.extend(num(&f, 7)?.map(|v| (Key::Sog, v)));
        }
        // quality 0: no fix
        "GGA" if !matches!(field(6), "" | "0") => out.extend(position(&f, 2)?.into_iter().flatten()),
        "GLL" if field(6) == "A" => out.extend(position(&f, 1)?.into_iter().flatten()),
        "HDT" => {
            if let Some(v) = num(&f, 1)? {
                unit(&f, 2, "T")?;
                out.push((Key::Heading, v));
            }
        }
        // A: measured. Estimated, typed in, simulated and invalid headings are not shown
        "THS" if field(2) == "A" => out.extend(num(&f, 1)?.map(|v| (Key::Heading, v))),
        // mode N: not valid
        "VTG" if field(9) != "N" => {
            if let Some(v) = num(&f, 5)? {
                unit(&f, 6, "N")?;
                out.push((Key::Sog, v));
            }
        }
        "VBW" if field(3) == "A" => out.extend(num(&f, 1)?.map(|v| (Key::Stw, v))),
        // speed through the water in knots, or only in km/h; its heading is another sensor's, passed on
        "VHW" => {
            if let Some(v) = num(&f, 5)? {
                unit(&f, 6, "N")?;
                out.push((Key::Stw, v));
            } else if let Some(v) = num(&f, 7)? {
                unit(&f, 8, "K")?;
                out.push((Key::Stw, v / 1.852));
            }
        }
        "MWV" if field(2) == "R" && field(5) == "A" => {
            if let (Some(a), Some(s)) = (num(&f, 1)?, num(&f, 3)?) {
                let knots = match field(4) {
                    "N" => s,
                    "M" => s * 3600.0 / 1852.0,
                    "K" => s / 1.852,
                    u => return Err(format!("field 4: speed unit {u:?}")),
                };
                out.extend([(Key::RelWindAngle, a), (Key::RelWindSpeed, knots)]);
            }
        }
        "MWD" => {
            if let (Some(d), Some(s)) = (num(&f, 1)?, num(&f, 5)?) {
                unit(&f, 2, "T")?;
                unit(&f, 6, "N")?;
                out.extend([(Key::TrueWindDir, d), (Key::TrueWindSpeed, s)]);
            }
        }
        "MDA" => {
            if let Some(bar) = num(&f, 3)? {
                unit(&f, 4, "B")?;
                out.push((Key::Pressure, bar * 1000.0));
            }
            if let Some(c) = num(&f, 5)? {
                unit(&f, 6, "C")?;
                out.push((Key::AirTemp, c));
            }
        }
        // groups of type, value, unit, transducer name
        "XDR" => {
            for g in 0..(f.len() - 1) / 4 {
                let i = 1 + 4 * g;
                let Some(key) = cfg.xdr_key(field(i + 3)) else { continue };
                let Some(v) = num(&f, i + 1)? else { continue };
                let v = match (key, field(i + 2)) {
                    (Key::Roll | Key::Pitch | Key::Yaw, "D") | (Key::Heave, "M") | (Key::AirTemp, "C") => v,
                    (Key::Pressure, "B") => v * 1000.0,
                    (Key::Pressure, "P") => v / 100.0,
                    (_, u) => return Err(format!("{}: unit {u:?} not understood", field(i + 3))),
                };
                out.push((key, v));
            }
        }
        _ => {}
    }
    finish(id, out, cfg)
}

/// What the site takes from this sentence, inside the possible range and with its signs.
fn finish(id: &str, mut out: Vec<(Key, f64)>, cfg: &ShipCfg) -> Result<Line, String> {
    out.retain(|(k, _)| cfg.accepts(*k, id));
    for (k, v) in &mut out {
        let (lo, hi) = k.range();
        if !(lo..=hi).contains(v) {
            return Err(format!("{k:?} = {v}: outside {lo} to {hi}"));
        }
        if cfg.flip.contains(k) {
            *v = -*v;
        }
        // unit changes leave digits no sensor sent (1009.1000000000001)
        *v = (*v * 1e7).round() / 1e7;
    }
    Ok(if out.is_empty() { Line::Unused(id.into()) } else { Line::Values(id.into(), out) })
}

/// Cuts a byte stream (TCP, serial) into lines; an endless line is dropped up to its end.
#[derive(Default)]
pub struct Lines {
    buf: Vec<u8>,
    skipping: bool,
}

impl Lines {
    const MAX: usize = 1024;

    pub fn push(&mut self, data: &[u8], mut line: impl FnMut(&[u8])) {
        for &b in data {
            if b == b'\n' {
                if !self.skipping && !self.buf.trim_ascii().is_empty() {
                    line(&self.buf);
                }
                self.buf.clear();
                self.skipping = false;
            } else if !self.skipping {
                self.buf.push(b);
                if self.buf.len() > Self::MAX {
                    self.buf.clear();
                    self.skipping = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(body: &str) -> Result<Line, String> {
        decode(encode(body).as_bytes(), &ShipCfg::default())
    }
    fn vals(body: &str) -> Vec<(Key, f64)> {
        match dec(body) {
            Ok(Line::Values(_, v)) => v,
            o => panic!("{body}: {o:?}"),
        }
    }

    #[test]
    fn published_checksums() {
        // widely published example sentences
        let c = ShipCfg::default();
        assert!(decode(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n", &c).is_ok());
        assert!(decode(b"$GPVTG,054.7,T,034.4,M,005.5,N,010.2,K*48", &c).is_ok());
        assert!(decode(b"$GPZDA,201530.00,04,07,2002,00,00*60\n", &c).is_ok());
    }

    #[test]
    fn every_sentence() {
        assert_eq!(vals("GPZDA,063002.25,04,01,2027,00,00"), [(Key::Utc, 1_799_044_202_250.0)]);
        assert_eq!(
            vals("GPRMC,063002.00,A,1903.2,N,07218.5,E,12.4,73.5,040127,,,A"),
            [(Key::Utc, 1_799_044_202_000.0), (Key::Lat, 19.0533333), (Key::Lon, 72.3083333), (Key::Sog, 12.4)]
        );
        assert_eq!(
            vals("GPGGA,063002.00,1856.123,S,07250.456,W,1,9,1.0,12.0,M,,M,,"),
            [(Key::Lat, -18.9353833), (Key::Lon, -72.8409333)]
        );
        assert_eq!(vals("GPGLL,0000.000,N,00000.000,E,063002.00,A,A"), [(Key::Lat, 0.0), (Key::Lon, 0.0)]);
        assert_eq!(vals("HEHDT,073.2,T"), [(Key::Heading, 73.2)]);
        assert_eq!(vals("GPVTG,73.5,T,,M,12.4,N,23.0,K,A"), [(Key::Sog, 12.4)]);
        assert_eq!(vals("VDVBW,-1.5,0.1,A,12.4,0.1,A"), [(Key::Stw, -1.5)]);
        assert_eq!(vals("HETHS,073.2,A"), [(Key::Heading, 73.2)]);
        // a log that passes on the gyro's heading: only the speed is its own
        assert_eq!(vals("VDVHW,73.5,T,73.1,M,12.0,N,22.2,K"), [(Key::Stw, 12.0)]);
        assert_eq!(vals("VDVHW,,,,,,,18.52,K"), [(Key::Stw, 10.0)]);
        assert_eq!(vals("WIMWV,040.0,R,23.1,N,A"), [(Key::RelWindAngle, 40.0), (Key::RelWindSpeed, 23.1)]);
        assert!((vals("WIMWV,040.0,R,10.0,M,A")[1].1 - 19.438).abs() < 1e-3);
        assert_eq!(vals("WIMWD,128.0,T,,M,21.0,N,10.8,M"), [(Key::TrueWindDir, 128.0), (Key::TrueWindSpeed, 21.0)]);
        let mda = vals("WIMDA,29.80,I,1.0093,B,27.4,C,,C,,,,C,,T,,M,,N,,M");
        assert!((mda[0].1 - 1009.3).abs() < 1e-9 && mda[1] == (Key::AirTemp, 27.4));
        assert_eq!(
            vals("IIXDR,A,3.8,D,ROLL,A,-0.7,D,PTCH,D,0.61,M,HEAV,A,1.2,D,YAW"),
            [(Key::Roll, 3.8), (Key::Pitch, -0.7), (Key::Heave, 0.61), (Key::Yaw, 1.2)]
        );
        assert_eq!(vals("WIXDR,P,100930,P,BARO"), [(Key::Pressure, 1009.3)]);
    }

    #[test]
    fn pashr_attitude() {
        // Trimble's published example, with a heave put in
        let l = "PASHR,001735.000,319.758,T,-0.397,-0.342,0.25,0.062,0.046,0.231,5,3";
        let motion = [(Key::Roll, -0.397), (Key::Pitch, -0.342), (Key::Heave, 0.25)];
        let all = |h| [&motion[..], &[(Key::Heading, h), (Key::Yaw, h)]].concat();
        assert_eq!(vals(l), all(319.758));
        // without the INS status, as older NovAtel firmware sends it
        assert_eq!(vals(l.strip_suffix(",3").unwrap()), all(319.758));
        // no GNSS fix, or a heading not from true north: motion only
        assert_eq!(vals(&l.replace(",5,3", ",0,3")), motion);
        assert_eq!(vals(&l.replace(",T,", ",,")), motion);
        // no heave fitted
        assert_eq!(vals(&l.replace(",0.25,", ",,")).len(), 4);
        // a signed yaw is a swing, which a heading is not; the gyrocompass can be named for the heading
        let mut c = ShipCfg { yaw: YawStyle::Signed, flip: vec![Key::Roll], ..Default::default() };
        c.only.insert(Key::Heading, "HEHDT".into());
        assert_eq!(
            decode(encode(l).as_bytes(), &c),
            Ok(Line::Values("PASHR".into(), vec![(Key::Roll, 0.397), motion[1], motion[2]]))
        );
        c.only.insert(Key::Roll, "PASHR".into());
        assert_eq!(decode(encode("IIXDR,A,3.8,D,ROLL").as_bytes(), &c), Ok(Line::Unused("IIXDR".into())));
    }

    #[test]
    fn tss1_records() {
        let c = ShipCfg { tss1: true, ..Default::default() };
        // NovAtel's published example
        let good = ":00FFCA -0003F-0325  0319";
        let is = |v: &[(Key, f64)]| Ok(Line::Values("TSS1".into(), v.to_vec()));
        assert_eq!(
            decode(format!("{good}\r\n").as_bytes(), &c),
            is(&[(Key::Heave, -0.03), (Key::Roll, -3.25), (Key::Pitch, 3.19)])
        );
        // roll is + port up, as TSS1 defines it; a sensor set the other way is turned with flip
        let f = ShipCfg { flip: vec![Key::Roll], ..c.clone() };
        assert!(matches!(decode(good.as_bytes(), &f), Ok(Line::Values(_, v)) if v[1] == (Key::Roll, 3.25)));
        assert_eq!(decode(b":00FFCA -0003f-0325  0319", &c), Ok(Line::Unused("TSS1".into())));
        for bad in [
            ":00FFCA -0003F-0325  031",
            ":00FFCA -0003F-0325  03190",
            ":00FFCA -0003X-0325  0319",
            ":00FFCA +0003F-0325  0319",
            ":00FFCA -0O03F-0325  0319",
            ":00FfCA -0003F-0325  0319",
            ":00FFCA--0003F-0325  0319",
            ":00FFCA -0003F-9325  0319", // 93 degrees
            ":00FFCA -4003F-0325  0319", // 40 m
        ] {
            assert!(decode(bad.as_bytes(), &c).is_err(), "{bad}");
        }
        assert!(decode(good.as_bytes(), &ShipCfg::default()).unwrap_err().contains("tss1 = true"));
        let only = ShipCfg { only: [(Key::Roll, "TSS1".to_string())].into(), ..c };
        assert!(matches!(decode(good.as_bytes(), &only), Ok(Line::Values(_, v)) if v.len() == 3));
        assert_eq!(decode(encode("IIXDR,A,3.8,D,ROLL").as_bytes(), &only), Ok(Line::Unused("IIXDR".into())));
    }

    #[test]
    fn invalid_flags_and_empty_fields_give_no_value() {
        for s in [
            "GPRMC,063002.00,V,,,,,,,040127,,,N",
            "GPVTG,,T,,M,,N,,K,N",
            "GPVTG,73.5,T,,M,12.4,N,23.0,K,N",
            "WIMWV,040.0,R,23.1,N,V",
            "WIMWV,040.0,T,23.1,N,A", // theoretical wind: not what is felt on deck
            "VDVBW,11.9,0.1,V,,,V",
            "HEHDT,,T",
            "GPZDA,,,,,,",
            "IIXDR,A,,D,ROLL",
            "IIXDR,A,3.0,D,RUDDER",
            "GPGGA,1,2,3",
            "HETHS,,A",
            "HETHS,73.2,V",
            "HETHS,73.2,S", // a simulator
            "HETHS,73.2,E",
            "HETHS,73.2",
            "VDVHW,,T,,M,,N,,K",
            "GPGGA,063002.00,,,,,0,0,,,M,,M,,",
            "GPGLL,1856.123,N,07250.456,E,063002.00,V,N",
            "PASHR,1,2,3",
            "PASHR,,,,,,,,,,0,0",                                           // NovAtel before alignment
            "PASHR,063002.00,073.20,T,2.40,-1.10,0.60,0.1,0.1,0.2,1,0",     // INS status: not aligned
            "PASHR,ATT,88536.0000,345.9640,0.0390,-0.9052,0.0024,0.0144,0", // Ashtech: pitch before roll
            "PASHR,AT2,562358.0,254.2,0.1,0.2,0.1,1.0,1,00,5.778,1.70",
            "PTNL,1,2,3",
        ] {
            assert!(matches!(dec(s), Ok(Line::Unused(_))), "{s}: {:?}", dec(s));
        }
        assert!(matches!(
            decode(encode("AIVDM,1,1,,A,xx,0").replace('$', "!").as_bytes(), &ShipCfg::default()),
            Ok(Line::Unused(_))
        ));
    }

    #[test]
    fn implausible_or_malformed_values_are_rejected() {
        for s in [
            "HEHDT,361.0,T",
            "HEHDT,73.2,M",
            "HETHS,361.0,A",
            "VDVHW,,T,,M,12.0,K,,",
            "HEHDT,nan,T",
            "HEHDT,inf,T",
            "HEHDT,1e2,T",
            "GPZDA,250000.00,04,01,2027,00,00",
            "GPZDA,063002.00,31,02,2027,00,00",
            "GPZDA,063002.00,04,01,1980,00,00",
            "GPGLL,1866.123,N,07250.456,E,063002.00,A,A",
            "GPGLL,1856.123,E,07250.456,N,063002.00,A,A",
            "GPGLL,9156.123,N,07250.456,E,063002.00,A,A",
            "IIXDR,A,95.0,D,ROLL",
            "PASHR,063002.00,073.20,T,95.00,-1.10,0.60,0.1,0.1,0.2,1,1",
            "PASHR,250000.00,073.20,T,2.40,-1.10,0.60,0.1,0.1,0.2,1,1",
            "PASHR,063002.00,073.20,T,x,-1.10,0.60,0.1,0.1,0.2,1,1",
            "IIXDR,A,0.05,R,ROLL", // radians
            "WIMDA,29.80,I,10.093,B,27.4,C",
        ] {
            assert!(dec(s).is_err(), "{s}: {:?}", dec(s));
        }
        let c = ShipCfg::default();
        for l in
            [&b"$HEHDT,073.2,T*1B"[..], b"HEHDT,073.2,T*2B", b"$HEHDT,073.2,T", b"$*00", b"", b"$HEHDT,07$3.2,T*00", b"\\s:x"]
        {
            assert!(decode(l, &c).is_err(), "{:?}", String::from_utf8_lossy(l));
        }
    }

    #[test]
    fn iec_61162_450_framing() {
        let s = format!("UdPbC\0\\s:HE0001,n:12*1A\\{}", encode("HEHDT,073.2,T"));
        assert_eq!(
            decode(strip_datagram(s.as_bytes()), &ShipCfg::default()),
            Ok(Line::Values("HEHDT".into(), vec![(Key::Heading, 73.2)]))
        );
    }

    #[test]
    fn lines_across_reads_and_endless_garbage() {
        let (mut l, mut got) = (Lines::default(), vec![]);
        for part in [&b"$A"[..], b"B\r\n$C", b"D\n\r\n"] {
            l.push(part, |x| got.push(x.trim_ascii().to_vec()));
        }
        l.push(&[b'x'; 5000], |x| got.push(x.to_vec()));
        l.push(b"tail\n$E\n", |x| got.push(x.to_vec()));
        assert_eq!(got, [b"$AB".to_vec(), b"$CD".to_vec(), b"$E".to_vec()]);
    }
}
