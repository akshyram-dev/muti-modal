//! The timestamped readings, and what a frame shows.
use crate::config::{LinkSpec, ShipCfg, SpeedRef, WindDir, WindRef, YawStyle};
use crate::journal::{Entry, Journal};
use crate::nmea::{decode, Key, Line};
use crate::time::civil;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The reading a frame shows: the newest that had arrived by `at`, unless it is older than `max_age`.
/// `times` newest first. `proofs/ShipData.lean` proves this choice; `matches_the_lean_model` ties the two.
pub fn pick(times: impl Iterator<Item = u64>, at: u64, max_age: u64) -> Option<usize> {
    let mut times = times.enumerate();
    let (i, t) = times.find(|&(_, t)| t <= at)?;
    (at - t <= max_age).then_some(i)
}

/// A value shown on a frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Shown {
    pub v: f64,
    /// how long before the frame it arrived, seconds
    pub age_s: f64,
}

/// What one frame shows. A value that is `None` reads NO DATA.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct View {
    pub wind: WindRef,
    pub wind_dir: WindDir,
    pub yaw_style: YawStyle,
    pub speed: SpeedRef,
    /// the clock beside the GPS time: minutes from UTC, and its name
    pub utc_offset_min: i32,
    pub clock: String,
    /// where the shown wind comes from, as `wind_dir` says. Wind on deck in compass degrees needs the heading too:
    /// without a fresh one it is None.
    pub wind_from: Option<Shown>,
    /// GPS time at the frame: the last GPS time, carried forward by the time since it arrived
    pub utc_ms: Option<i64>,
    #[serde(flatten)]
    pub values: BTreeMap<Key, Option<Shown>>,
}

impl View {
    fn get(&self, k: Key) -> Option<f64> {
        self.values.get(&k).copied().flatten().map(|s| s.v)
    }

    /// The whole view in one line, for clip captions.
    pub fn caption(&self) -> String {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let num = |k: Key, d: usize, sign: bool, unit: &str| match self.get(k) {
            Some(v) if sign => format!("{v:+.d$}{unit}"),
            Some(v) => format!("{v:.d$}{unit}"),
            None => "NO DATA".into(),
        };
        let d3 = |v: f64, after: &str| format!("{:03}\u{b0}{after}", v.round() as i64 % 360);
        let utc = match self.utc_ms.map(|m| civil(m + i64::from(self.utc_offset_min) * 60_000)) {
            Some((y, m, d, h, mi, s, _)) => {
                format!("{d:02} {} {y} {h:02}:{mi:02}:{s:02} {}", MONTHS[(m - 1) as usize], self.clock)
            }
            None => "GPS time NO DATA".into(),
        };
        let (speed, what) = match self.wind {
            WindRef::Relative => (Key::RelWindSpeed, "Wind on deck"),
            WindRef::True => (Key::TrueWindSpeed, "True wind"),
        };
        let from = if self.wind == WindRef::Relative && self.wind_dir == WindDir::Bow { " off the bow" } else { " true" };
        let dir = self.wind_from.map_or("NO DATA".into(), |s| d3(s.v, from));
        let position = match (self.get(Key::Lat), self.get(Key::Lon)) {
            (Some(a), Some(o)) => format!("{} {}", dm(a, 2, 'N', 'S'), dm(o, 3, 'E', 'W')),
            _ => "Position NO DATA".into(),
        };
        let yaw = match self.yaw_style {
            YawStyle::Signed => num(Key::Yaw, 1, true, "\u{b0}"),
            YawStyle::Compass => self
                .get(Key::Yaw)
                .map_or("NO DATA".into(), |v| format!("{:05.1}\u{b0}", (v.rem_euclid(360.0) * 10.0).round() / 10.0 % 360.0)),
        };
        let (speed_key, speed_name) = match self.speed {
            SpeedRef::Ground => (Key::Sog, "Speed"),
            SpeedRef::Water => (Key::Stw, "Water speed"),
        };
        [
            utc,
            position,
            format!("Roll {}", num(Key::Roll, 1, true, "\u{b0}")),
            format!("Pitch {}", num(Key::Pitch, 1, true, "\u{b0}")),
            format!("Yaw {yaw}"),
            format!("Heave {}", num(Key::Heave, 2, true, " m")),
            format!("{what} {} from {dir}", num(speed, 1, false, " kn")),
            format!("Heading {}", self.get(Key::Heading).map_or("NO DATA".into(), |v| d3(v, " true"))),
            format!("{speed_name} {}", num(speed_key, 1, false, " kn")),
            format!("Pressure {}", num(Key::Pressure, 1, false, " hPa")),
            format!("Air {}", num(Key::AirTemp, 1, false, " \u{b0}C")),
        ]
        .join(" \u{b7} ")
    }
}

/// `18° 56.123' N`
fn dm(v: f64, width: usize, plus: char, minus: char) -> String {
    let thousandths = (v.abs() * 60_000.0).round() as u64;
    let (d, m) = (thousandths / 60_000, (thousandths % 60_000) as f64 / 1000.0);
    format!("{d:0width$}\u{b0} {m:06.3}' {}", if v < 0.0 { minus } else { plus })
}

#[derive(Clone, Debug, Default)]
struct Link {
    take: Vec<Key>,
    source: String,
    received: u64,
    rejected: u64,
    unused: u64,
    last: Option<u64>,
    error: Option<String>,
    rejected_why: Option<String>,
}

/// One link's health, for the console and the API.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LinkView {
    pub name: String,
    pub source: String,
    /// sentences received, damaged or implausible ones thrown away, and good ones with nothing to show
    pub received: u64,
    pub rejected: u64,
    pub unused: u64,
    /// seconds since the last good sentence
    pub last_sentence_s: Option<f64>,
    /// the link itself (cannot connect, unplugged); None while it works
    pub error: Option<String>,
    pub last_rejected: Option<String>,
}

/// What a frame of the moment `at` (microseconds, on the clock of `hist`; None before anything could have arrived)
/// shows. Live and playback both come here, so a recorded frame shows what it showed live.
pub(crate) fn view_at(cfg: &ShipCfg, hist: &BTreeMap<Key, VecDeque<(u64, f64)>>, at: Option<u64>) -> View {
    let find = |k: Key| {
        let (q, at) = (hist.get(&k)?, at?);
        let max = us(Duration::from_secs_f64(cfg.max_age(k)));
        let (t, v) = q[pick(q.iter().map(|s| s.0), at, max)?];
        Some(Shown { v, age_s: ((at - t) as f64 / 1000.0).round() / 1000.0 })
    };
    let hidden = match cfg.wind {
        WindRef::Relative => [Key::TrueWindSpeed, Key::TrueWindDir],
        WindRef::True => [Key::RelWindSpeed, Key::RelWindAngle],
    };
    let wind_from = match (cfg.wind, cfg.wind_dir) {
        (WindRef::True, _) => find(Key::TrueWindDir),
        (WindRef::Relative, WindDir::Bow) => find(Key::RelWindAngle),
        (WindRef::Relative, WindDir::Compass) => find(Key::RelWindAngle)
            .zip(find(Key::Heading))
            .map(|(w, h)| Shown { v: ((w.v + h.v) % 360.0 * 10.0).round() / 10.0, age_s: w.age_s.max(h.age_s) }),
    };
    View {
        wind: cfg.wind,
        wind_dir: cfg.wind_dir,
        yaw_style: cfg.yaw,
        speed: cfg.speed,
        utc_offset_min: cfg.offset_min().unwrap_or(0),
        clock: cfg.clock_name(),
        wind_from,
        utc_ms: find(Key::Utc).map(|s| (s.v + s.age_s * 1000.0).round() as i64),
        values: Key::ALL.into_iter().filter(|k| *k != Key::Utc && !hidden.contains(k)).map(|k| (k, find(k))).collect(),
    }
}

#[derive(Default)]
struct State {
    /// newest first: (arrival, microseconds since `epoch`; value)
    hist: BTreeMap<Key, VecDeque<(u64, f64)>>,
    links: BTreeMap<String, Link>,
}

/// Every reading of the last seconds, with its arrival time.
pub struct Hub {
    pub cfg: ShipCfg,
    epoch: Instant,
    st: Mutex<State>,
    journal: std::sync::OnceLock<Journal>,
}

fn us(d: Duration) -> u64 {
    d.as_micros() as u64
}

impl Hub {
    pub fn new(cfg: ShipCfg, links: &[LinkSpec]) -> Hub {
        let mut st = State::default();
        for l in links {
            st.links.insert(l.name.clone(), Link { source: l.describe(), take: l.take.clone(), ..Default::default() });
        }
        Hub { cfg, epoch: Instant::now(), st: Mutex::new(st), journal: Default::default() }
    }

    /// Keep every accepted reading in `j` too (recording). Once.
    pub fn keep_log(&self, j: Journal) {
        let _ = self.journal.set(j);
    }

    /// Everything read so far is in the log's files.
    pub fn flush_log(&self) {
        if let Some(j) = self.journal.get() {
            j.flush();
        }
    }

    fn lk(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The values this link is there for (`take`).
    fn taken(&self, link: &str, got: Line) -> Line {
        let Line::Values(id, mut v) = got else { return got };
        let take = self.lk().links.get(link).map(|l| l.take.clone()).unwrap_or_default();
        if take.is_empty() {
            return Line::Values(id, v);
        }
        let has = |v: &[(Key, f64)], k: Key| v.iter().find(|x| x.0 == k).map(|x| x.1);
        if take.contains(&Key::Yaw) && !take.contains(&Key::Heading) && self.cfg.yaw == YawStyle::Compass {
            if let (Some(h), None) = (has(&v, Key::Heading), has(&v, Key::Yaw)) {
                v.push((Key::Yaw, h));
            }
        }
        v.retain(|(k, _)| take.contains(k));
        if v.is_empty() {
            Line::Unused(id)
        } else {
            Line::Values(id, v)
        }
    }

    /// Take one line that arrived at `at` on `link`: check it, stamp its values, keep them.
    pub fn ingest(&self, link: &str, line: &[u8], at: Instant) {
        let t = us(at.saturating_duration_since(self.epoch));
        let got = decode(line, &self.cfg).map(|g| self.taken(link, g));
        if let (Some(j), Ok(Line::Values(id, v))) = (self.journal.get(), &got) {
            // the arrival on the wall clock, which the video segments are timed by
            let wall = SystemTime::now().checked_sub(at.elapsed()).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            j.write(&Entry { t: wall.map_or(0, |d| d.as_millis() as u64), id: id.clone(), v: v.iter().copied().collect() });
        }
        let mut st = self.lk();
        let State { hist, links } = &mut *st;
        let l = links.entry(link.to_string()).or_default();
        l.received += 1;
        l.error = None;
        match got {
            Err(why) => {
                l.rejected += 1;
                let text: String =
                    String::from_utf8_lossy(line.trim_ascii()).chars().filter(|c| !c.is_control()).take(90).collect();
                l.rejected_why = Some(format!("{why}: {text}"));
            }
            Ok(Line::Unused(_)) => {
                l.unused += 1;
                l.last = Some(t);
            }
            Ok(Line::Values(_, vals)) => {
                l.last = Some(t);
                for (k, v) in vals {
                    let q = hist.entry(k).or_default();
                    // two links can race by microseconds: keep the order by arrival
                    let i = q.iter().take_while(|s| s.0 > t).count();
                    q.insert(i, (t, v));
                    // as far back as a delayed frame can look, and never without bound
                    let keep = us(Duration::from_secs_f64(self.cfg.max_age(k) + 5.0)) + self.cfg.video_delay_ms * 1000;
                    while q.back().is_some_and(|s| t.saturating_sub(s.0) > keep) || q.len() > 8192 {
                        q.pop_back();
                    }
                }
            }
        }
    }

    /// The link failed (it retries on its own).
    pub fn link_error(&self, link: &str, e: String) {
        self.lk().links.entry(link.to_string()).or_default().error = Some(e);
    }

    /// What a frame taken by the server at `taken` shows.
    pub fn view(&self, taken: Instant) -> View {
        // before the server's first moment nothing had arrived
        let at = taken
            .checked_duration_since(self.epoch)
            .and_then(|d| d.checked_sub(Duration::from_millis(self.cfg.video_delay_ms)))
            .map(us);
        view_at(&self.cfg, &self.lk().hist, at)
    }

    /// The view for a frame of `camera`, if that camera shows ship data.
    pub fn view_for(&self, camera: &str, taken: Instant) -> Option<View> {
        self.cfg.shows_on(camera).then(|| self.view(taken))
    }

    pub fn links(&self, now: Instant) -> Vec<LinkView> {
        let now = us(now.saturating_duration_since(self.epoch));
        self.lk()
            .links
            .iter()
            .map(|(n, l)| LinkView {
                name: n.clone(),
                source: l.source.clone(),
                received: l.received,
                rejected: l.rejected,
                unused: l.unused,
                last_sentence_s: l.last.map(|t| (now.saturating_sub(t) as f64 / 1000.0).round() / 1000.0),
                error: l.error.clone(),
                last_rejected: l.rejected_why.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nmea::encode;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// `pick` against the definition proved in ShipData.lean, on every small case: histories of up to four
    /// arrivals at times 0..5, every frame time and every age limit.
    #[test]
    fn matches_the_lean_model() {
        fn lean(max: u64, at: u64, l: &[u64]) -> Option<u64> {
            match l {
                [] => None,
                [t, rest @ ..] => {
                    if *t <= at {
                        (at - t <= max).then_some(*t)
                    } else {
                        lean(max, at, rest)
                    }
                }
            }
        }
        let mut cases = 0;
        for n in 0..=4u32 {
            for code in 0..6u64.pow(n) {
                let mut l: Vec<u64> = (0..n).map(|i| code / 6u64.pow(i) % 6).collect();
                l.sort_by(|a, b| b.cmp(a));
                for at in 0..8 {
                    for max in 0..8 {
                        let got = pick(l.iter().copied(), at, max).map(|i| l[i]);
                        assert_eq!(got, lean(max, at, &l));
                        // and by brute force: the newest arrival not after the frame, if fresh enough
                        assert_eq!(got, l.iter().copied().filter(|t| *t <= at).max().filter(|t| at - t <= max));
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, (1 + 6 + 36 + 216 + 1296) * 64);
    }

    #[test]
    fn the_frame_gets_its_own_reading() {
        let h = Hub::new(ShipCfg::default(), &[]);
        let t0 = h.epoch + ms(1000);
        for (i, hdg) in [70, 71, 72].iter().enumerate() {
            h.ingest("b", encode(&format!("HEHDT,{hdg}.0,T")).as_bytes(), t0 + ms(500 * i as u64));
        }
        let at = |n: u64| h.view(t0 + ms(n)).values[&Key::Heading].map(|s| (s.v, s.age_s));
        assert_eq!(h.view(h.epoch).values[&Key::Heading], None, "nothing had arrived yet");
        assert_eq!(at(0), Some((70.0, 0.0)));
        assert_eq!(at(499), Some((70.0, 0.499)), "never the reading that arrived 1 ms after the frame");
        assert_eq!(at(500), Some((71.0, 0.0)));
        assert_eq!(at(2000), Some((72.0, 1.0)), "heading is shown up to 1 s old");
        assert_eq!(at(2001), None, "then NO DATA");
    }

    #[test]
    fn video_delay_looks_back() {
        let h = Hub::new(ShipCfg { video_delay_ms: 400, ..Default::default() }, &[]);
        let t0 = h.epoch + ms(1000);
        h.ingest("b", encode("HEHDT,70.0,T").as_bytes(), t0);
        h.ingest("b", encode("HEHDT,90.0,T").as_bytes(), t0 + ms(300));
        assert_eq!(h.view(t0 + ms(500)).values[&Key::Heading].unwrap().v, 70.0, "the frame is from 0.1 s");
        assert_eq!(h.view(h.epoch + ms(100)).values[&Key::Heading], None);
    }

    #[test]
    fn gps_time_runs_on_between_fixes_and_stops_when_lost() {
        let h = Hub::new(ShipCfg::default(), &[]);
        let t0 = h.epoch + ms(10);
        h.ingest("b", encode("GPZDA,063002.00,04,01,2027,00,00").as_bytes(), t0);
        assert_eq!(h.view(t0 + ms(850)).utc_ms, Some(1_799_044_202_850));
        assert_eq!(h.view(t0 + ms(3001)).utc_ms, None);
    }

    #[test]
    fn a_rejected_sentence_changes_nothing_but_the_counters() {
        let h = Hub::new(ShipCfg::default(), &[]);
        let t0 = h.epoch + ms(10);
        h.ingest("b", encode("HEHDT,70.0,T").as_bytes(), t0);
        h.ingest("b", b"$HEHDT,99.0,T*00\r\n", t0 + ms(100));
        h.ingest("b", encode("GPGGA,1").as_bytes(), t0 + ms(200));
        assert_eq!(h.view(t0 + ms(300)).values[&Key::Heading].unwrap().v, 70.0);
        let l = &h.links(t0 + ms(300))[0];
        assert_eq!((l.received, l.rejected, l.unused, l.last_sentence_s), (3, 1, 1, Some(0.1)));
        assert!(l.last_rejected.as_deref().unwrap().contains("checksum says 00"));
    }

    #[test]
    fn options() {
        let cfg = ShipCfg {
            cameras: vec!["BOW".into()],
            wind: WindRef::True,
            only: [(Key::Heading, "HEHDT".to_string())].into(),
            xdr: [("ROLL#MRU1".to_string(), Key::Roll)].into(),
            flip: vec![Key::Roll],
            ..Default::default()
        };
        let h = Hub::new(cfg, &[]);
        let t = h.epoch + ms(10);
        for s in ["HEHDT,70.0,T", "GPHDT,75.0,T", "YXXDR,A,2.5,D,ROLL#MRU1", "WIMWD,128.0,T,,M,21.0,N,10.8,M"] {
            h.ingest("b", encode(s).as_bytes(), t);
        }
        assert!(h.view_for("STERN", t).is_none());
        let v = h.view_for("BOW", t).unwrap();
        assert_eq!(v.values[&Key::Heading].unwrap().v, 70.0, "the GPS compass is not the chosen source");
        assert_eq!(v.values[&Key::Roll].unwrap().v, -2.5);
        assert_eq!(v.values[&Key::TrueWindSpeed].unwrap().v, 21.0);
        assert!(!v.values.contains_key(&Key::RelWindSpeed));
        let j = serde_json::to_value(&v).unwrap();
        assert_eq!((j["wind"].as_str(), j["roll"]["v"].as_f64(), j["pitch"].is_null()), (Some("true"), Some(-2.5), true));
        let c = v.caption();
        assert!(
            c.contains("Roll -2.5\u{b0}") && c.contains("Pitch NO DATA") && c.contains("True wind 21.0 kn from 128\u{b0} true"),
            "{c}"
        );
        assert!(c.starts_with("GPS time NO DATA"), "{c}");
    }

    #[test]
    fn position_local_time_and_wind_by_compass() {
        let cfg = ShipCfg { utc_offset: "+05:30".into(), time_label: Some("IST".into()), ..Default::default() };
        cfg.check().unwrap();
        let h = Hub::new(cfg, &[]);
        let t = h.epoch + ms(10);
        for s in [
            "GPRMC,090215.00,A,1856.123,N,07250.456,E,12.4,42.0,100726,,,A",
            "HEHDT,42.0,T",
            "WIMWV,86.0,R,18.6,N,A",
            "IIXDR,A,45.3,D,YAW",
        ] {
            h.ingest("b", encode(s).as_bytes(), t);
        }
        let v = h.view(t);
        assert_eq!(v.wind_from.unwrap().v, 128.0);
        let c = v.caption();
        assert!(c.starts_with("10 Jul 2026 14:32:15 IST \u{b7} 18\u{b0} 56.123' N 072\u{b0} 50.456' E \u{b7} "), "{c}");
        assert!(c.contains("Yaw 045.3\u{b0}") && c.contains("Wind on deck 18.6 kn from 128\u{b0} true"), "{c}");
        // the heading is shown for 1 s: after that the wind keeps its speed and loses its compass direction
        let v = h.view(t + ms(1500));
        assert!(v.wind_from.is_none() && v.values[&Key::RelWindSpeed].is_some());
        assert_eq!(dm(-0.99999999, 3, 'E', 'W'), "001\u{b0} 00.000' W");
    }

    #[test]
    fn history_stays_bounded() {
        let h = Hub::new(ShipCfg::default(), &[]);
        for i in 0..20_000u64 {
            h.ingest("b", encode("HEHDT,70.0,T").as_bytes(), h.epoch + ms(i * 10));
        }
        assert!(h.lk().hist[&Key::Heading].len() <= 602);
    }
}
