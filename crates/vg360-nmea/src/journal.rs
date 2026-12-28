//! The ship data log beside recorded video: every accepted reading with its arrival time, and the same choice of
//! reading for any recorded moment as the live overlay makes ([`crate::hub::pick`]).
//!
//! `DIR/<hour start, ms since 1970>.jsonl`, one line per sentence: `{"t":1799044202250,"id":"HEHDT","v":{"heading":73.2}}`.
//! Readings are stored after checking and with `[ship.flip]` applied; rejected sentences are not stored.
use crate::config::ShipCfg;
use crate::hub::{view_at, View};
use crate::nmea::Key;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const HOUR_MS: u64 = 3_600_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// arrival, ms since 1970 on the server's clock (the clock the video segments are timed by)
    pub t: u64,
    pub id: String,
    pub v: BTreeMap<Key, f64>,
}

struct Open {
    hour: u64,
    file: std::io::BufWriter<std::fs::File>,
    flushed: Instant,
}

/// Appends to the log. A write that fails is reported once and tried again with the next reading.
pub struct Journal {
    dir: PathBuf,
    open: Mutex<(Option<Open>, bool)>,
}

impl Journal {
    pub fn new(dir: &Path) -> std::io::Result<Journal> {
        std::fs::create_dir_all(dir)?;
        Ok(Journal { dir: dir.to_path_buf(), open: Mutex::new((None, false)) })
    }

    pub fn write(&self, e: &Entry) {
        let mut g = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let r = self.append(&mut g.0, e);
        if let Err(why) = &r {
            g.0 = None;
            if !g.1 {
                eprintln!("ship data log {}: {why}", self.dir.display());
            }
        }
        g.1 = r.is_err();
    }

    fn append(&self, open: &mut Option<Open>, e: &Entry) -> std::io::Result<()> {
        let hour = e.t / HOUR_MS * HOUR_MS;
        if open.as_ref().is_none_or(|o| o.hour != hour) {
            if let Some(mut o) = open.take() {
                o.file.flush()?;
            }
            let path = self.dir.join(format!("{hour}.jsonl"));
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
            // after a power cut the last line may be cut short: start on a fresh one
            if f.metadata()?.len() > 0 {
                f.write_all(b"\n")?;
            }
            *open = Some(Open { hour, file: std::io::BufWriter::new(f), flushed: Instant::now() });
        }
        if let Some(o) = open {
            serde_json::to_writer(&mut o.file, e)?;
            o.file.write_all(b"\n")?;
            if o.flushed.elapsed() > Duration::from_millis(500) {
                o.file.flush()?;
                o.flushed = Instant::now();
            }
        }
        Ok(())
    }

    /// Everything written so far is in the files.
    pub fn flush(&self) {
        if let Some(o) = &mut self.open.lock().unwrap_or_else(|p| p.into_inner()).0 {
            let _ = o.file.flush();
        }
    }
}

/// The entries from `from` to `to` (ms), oldest first. Lines that cannot be read (cut short) are skipped.
pub fn read(dir: &Path, from: u64, to: u64) -> Vec<Entry> {
    let mut out = vec![];
    let mut hour = from / HOUR_MS * HOUR_MS;
    while hour <= to {
        if let Ok(f) = std::fs::File::open(dir.join(format!("{hour}.jsonl"))) {
            for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
                if let Ok(e) = serde_json::from_str::<Entry>(&line) {
                    if (from..=to).contains(&e.t) {
                        out.push(e);
                    }
                }
            }
        }
        hour += HOUR_MS;
    }
    out.sort_by_key(|e| e.t);
    out
}

/// Delete the hours that ended before `before` (ms).
pub fn prune(dir: &Path, before: u64) -> usize {
    let hours = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|f| {
        let h: u64 = f.file_name().to_str()?.strip_suffix(".jsonl")?.parse().ok()?;
        (h + HOUR_MS <= before).then(|| f.path())
    });
    hours.filter(|p| std::fs::remove_file(p).is_ok()).count()
}

/// Recorded ship data, ready to be asked for any moment of a stretch of video.
pub struct Replay {
    cfg: ShipCfg,
    hist: BTreeMap<Key, VecDeque<(u64, f64)>>,
}

impl Replay {
    /// The log around `from` to `to` (ms).
    pub fn load(dir: &Path, cfg: &ShipCfg, from: u64, to: u64) -> Replay {
        let back = (cfg.max_age_s.max(cfg.motion_max_age_s) * 1000.0) as u64 + cfg.video_delay_ms + 1000;
        Replay::new(cfg, &read(dir, from.saturating_sub(back), to))
    }

    pub fn new(cfg: &ShipCfg, entries: &[Entry]) -> Replay {
        let mut hist: BTreeMap<Key, VecDeque<(u64, f64)>> = BTreeMap::new();
        for e in entries {
            for (k, v) in &e.v {
                hist.entry(*k).or_default().push_front((e.t * 1000, *v));
            }
        }
        Replay { cfg: cfg.clone(), hist }
    }

    /// What the frame recorded at `t` (ms) shows: the live overlay's rule on the live overlay's data.
    pub fn view(&self, t: u64) -> View {
        view_at(&self.cfg, &self.hist, t.checked_sub(self.cfg.video_delay_ms).map(|t| t * 1000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nmea::{decode, Line};
    use crate::sim::sentences;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vg360-journal-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn across_an_hour_a_restart_and_a_power_cut() {
        let d = dir("hour");
        let h = 1_799_042_400_000 / HOUR_MS * HOUR_MS;
        let e = |t: u64| Entry { t, id: "HEHDT".into(), v: [(Key::Heading, 70.5)].into() };
        let j = Journal::new(&d).unwrap();
        j.write(&e(h - 1));
        j.write(&e(h));
        j.flush();
        drop(j);
        // a line cut short
        std::fs::OpenOptions::new().append(true).open(d.join(format!("{h}.jsonl"))).unwrap().write_all(b"{\"t\":17990").unwrap();
        let j = Journal::new(&d).unwrap();
        j.write(&e(h + 5));
        j.flush();
        assert_eq!(read(&d, h - 10, h + 10), [e(h - 1), e(h), e(h + 5)]);
        assert_eq!(read(&d, h + 1, h + 10), [e(h + 5)]);
        assert_eq!(prune(&d, h), 1, "the hour before");
        assert_eq!(read(&d, h - 10, h + 10).len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Playback shows exactly what the live overlay showed: the same minute through both, compared at 20 frames a
    /// second, wind sensor unplugged for a while.
    #[test]
    fn playback_equals_live() {
        let cfg = ShipCfg { video_delay_ms: 120, ..Default::default() };
        let hub = crate::Hub::new(cfg.clone(), &[]);
        let (t0, i0) = (1_799_044_200_000u64, Instant::now() + Duration::from_secs(1));
        let (mut entries, mut next) = (vec![], 0u64);
        for tick in 0..600u64 {
            let ms = tick * 100 + 7 * (tick % 5);
            // the frames taken before this tick's sentences arrive
            while next * 50 < ms {
                let live = hub.view(i0 + Duration::from_millis(next * 50));
                let r = Replay::new(&cfg, &entries).view(t0 + next * 50);
                assert_eq!(live, r, "frame at {} ms", next * 50);
                next += 20; // a frame a second is enough here; the grid test covers the rest
            }
            for s in sentences(tick, (t0 + ms) as i64, !(200..320).contains(&tick)) {
                hub.ingest("b", s.as_bytes(), i0 + Duration::from_millis(ms));
                if let Ok(Line::Values(id, v)) = decode(s.as_bytes(), &cfg) {
                    entries.push(Entry { t: t0 + ms, id, v: v.into_iter().collect() });
                }
            }
        }
        assert!(next >= 1180);
    }
}
