//! Recorded video with its ship data: `[recording]` in site.toml.
//!
//! * **Video.** tamserve-boxes writes each camera's own H.264/H.265 stream, never re-encoded, to
//!   `DIR/<camera>/<ms>.ts`. For a browser a segment is re-wrapped (not re-encoded) as MP4.
//! * **Ship data.** Every accepted reading is logged with its arrival time to `DIR/ibs-data` ([`vg360_nmea::journal`]).
//! * **Together.** A recorded frame shows what the live overlay showed: same readings, same rule, same clock.
//! * **When a segment starts.** The recorder names a segment when it *opens the file*, which is after it has collected
//!   the segment's first group of pictures: 1 to 3 s late on common cameras. So the start is the name less the length of
//!   that group ([`timeline`]). The first segment of a connection is opened early instead, and is timed back from the
//!   next one; when there is no next one it is marked approximate.
//! * **Who.** Operators and above: recordings are unblurred pictures of people. Every export is logged.
//! * Nothing here uses any network but the one the browser came in on.
use crate::{lk, AppRef};
use axum::extract::{Path as UrlPath, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use gstreamer as gst;
use gstreamer::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tamserve_boxes::retention::{self, Policy, Segment};
use vg360_nmea::journal::{self, Replay};
use vg360_nmea::{Key, ShipCfg};

pub const SHIP_DIR: &str = "ibs-data";
const MP4_DIR: &str = ".mp4";
/// ship data for playback: a view every this many ms
const STEP_MS: u64 = 100;
/// re-wrapped segments kept for the next viewer
const MP4_KEPT: usize = 40;
const EXPORT_MAX_BYTES: u64 = 1 << 30;
const DAY_MS: u64 = 86_400_000;

/// `[recording]`
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingSection {
    /// where the segments go (relative to site.toml)
    pub dir: PathBuf,
    /// cameras to record (empty: all)
    #[serde(default)]
    pub cameras: Vec<String>,
    #[serde(default = "sixty")]
    pub segment_seconds: f64,
    #[serde(default = "seven")]
    pub days: f64,
    /// the most the video may take; the oldest goes first
    pub max_gb: Option<f64>,
}
fn sixty() -> f64 {
    60.0
}
fn seven() -> f64 {
    7.0
}

impl RecordingSection {
    pub fn check(&self, cameras: &[String]) -> Result<(), String> {
        if let Some(c) = self.cameras.iter().find(|c| !cameras.contains(c)) {
            return Err(format!("[recording] cameras: {c:?} is not a camera of this site"));
        }
        if !(self.segment_seconds.is_finite() && (5.0..=600.0).contains(&self.segment_seconds)) {
            return Err(format!("[recording] segment_seconds = {}: use 5 to 600", self.segment_seconds));
        }
        if !(self.days.is_finite() && (0.01..=3660.0).contains(&self.days)) {
            return Err(format!("[recording] days = {}: use 0.01 to 3660", self.days));
        }
        if self.max_gb.is_some_and(|g| !(g.is_finite() && g > 0.0)) {
            return Err("[recording] max_gb must be more than 0".into());
        }
        // the camera's name is its folder
        match cameras
            .iter()
            .filter(|c| self.records(c))
            .find(|c| c.starts_with('.') || *c == SHIP_DIR || !c.chars().all(|x| x.is_ascii_alphanumeric() || "-_.".contains(x)))
        {
            Some(c) => Err(format!("camera {c:?}: a recorded camera's name may hold letters, digits, '-', '_' and '.' only")),
            None => Ok(()),
        }
    }

    pub fn records(&self, camera: &str) -> bool {
        self.cameras.is_empty() || self.cameras.iter().any(|c| c == camera)
    }
}

// ---------------------------------------------------------------- MPEG-TS timing

/// What a segment's own clock says, in 90 kHz ticks (33 bits, wrapping every 26.5 h).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Clock {
    first: u64,
    /// the start of the last frame
    last: u64,
    /// the first group of pictures: from the first keyframe to the second (or to the end)
    gop: u64,
    /// one frame
    frame: u64,
}

const WRAP: u64 = 1 << 33;
/// `b - a` on the wrapping clock, as a signed number of ms.
fn ms_between(a: u64, b: u64) -> i64 {
    let d = (b.wrapping_sub(a) % WRAP) as i64;
    (if d >= (WRAP / 2) as i64 { d - WRAP as i64 } else { d }) / 90
}

/// The video frames in whole 188-byte packets: (time stamp, whether a keyframe).
fn frames(data: &[u8]) -> Vec<(u64, bool)> {
    let mut out = vec![];
    let mut i = 0;
    while i + 188 <= data.len() {
        let p = &data[i..i + 188];
        if p[0] != 0x47 {
            i += 1; // find the packets again
            continue;
        }
        i += 188;
        let (start, adaptation, payload) = (p[1] & 0x40 != 0, p[3] & 0x20 != 0, p[3] & 0x10 != 0);
        if !start || !payload {
            continue;
        }
        let key = adaptation && p[4] > 0 && p[5] & 0x40 != 0;
        let at = if adaptation { 5 + p[4] as usize } else { 4 };
        let Some(h) = p.get(at..at + 14) else { continue };
        // a video PES header with a presentation time
        if h[..3] == [0, 0, 1] && (0xe0..=0xef).contains(&h[3]) && h[7] & 0x80 != 0 {
            let b = |n: usize| u64::from(h[9 + n]);
            out.push(((b(0) >> 1 & 7) << 30 | b(1) << 22 | (b(2) >> 1) << 15 | b(3) << 7 | b(4) >> 1, key));
        }
    }
    out
}

/// Read a segment's clock: its head up to the second keyframe, and its tail.
fn clock(path: &Path) -> std::io::Result<Option<Clock>> {
    const CHUNK: usize = 188 * 4096; // 770 KB
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut head = vec![];
    let mut seen = vec![];
    while (head.len() as u64) < len {
        let n = f.by_ref().take(CHUNK as u64).read_to_end(&mut head)?;
        seen = frames(&head);
        if n == 0 || seen.iter().filter(|s| s.1).count() >= 2 {
            break;
        }
    }
    let Some(&(first, _)) = seen.first() else { return Ok(None) };
    f.seek(SeekFrom::Start(len.saturating_sub(CHUNK as u64) / 188 * 188))?;
    let mut tail = vec![];
    f.read_to_end(&mut tail)?;
    // B-frames: the latest time stamp is not always the last one written
    let later = |a: u64, b: u64| if ms_between(a, b) > 0 { b } else { a };
    let last = frames(&tail).iter().map(|s| s.0).fold(first, later);
    let mut steps: Vec<u64> =
        seen.windows(2).filter_map(|w| u64::try_from(ms_between(w[0].0, w[1].0)).ok()).filter(|d| *d > 0).collect();
    steps.sort_unstable();
    let frame = steps.get(steps.len() / 2).map_or(3600, |ms| ms * 90);
    let end = (last + frame) % WRAP;
    let second = seen.iter().skip(1).find(|s| s.1).map_or(end, |s| s.0);
    Ok(Some(Clock { first, last, gop: second.wrapping_sub(first) % WRAP, frame }))
}

/// A recorded segment on the server's clock.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Piece {
    /// the file: its name, ms
    pub id: u64,
    /// when its first frame arrived, ms since 1970
    pub start: u64,
    pub end: u64,
    /// the start could be off by a few seconds (a connection's only segment)
    pub approximate: bool,
    pub bytes: u64,
}

/// Each segment's true start from its name and its own clock (oldest first): see the module's notes.
fn timeline(segs: &[(u64, u64, Clock)]) -> Vec<Piece> {
    // whether segment i carries on the connection of segment i - 1
    let follows = |i: usize| i > 0 && ms_between((segs[i - 1].2.last + segs[i - 1].2.frame) % WRAP, segs[i].2.first).abs() <= 500;
    let by_name = |i: usize| segs[i].0.saturating_sub(segs[i].2.gop / 90);
    (0..segs.len())
        .map(|i| {
            let (id, bytes, c) = segs[i];
            let (start, approximate) = if follows(i) {
                (by_name(i), false)
            } else if i + 1 < segs.len() && follows(i + 1) {
                (by_name(i + 1).saturating_sub(ms_between(c.first, segs[i + 1].2.first).max(0) as u64), false)
            } else {
                (id, true)
            };
            let len = ms_between(c.first, (c.last + c.frame) % WRAP).max(0) as u64;
            Piece { id, start, end: start + len, approximate, bytes }
        })
        .collect()
}

// ---------------------------------------------------------------- the store

pub struct Store {
    dir: PathBuf,
    cfg: RecordingSection,
    ship: Option<ShipCfg>,
    names: BTreeMap<String, crate::osd::OverlayCfg>,
    clocks: Mutex<HashMap<(PathBuf, u64), Option<Clock>>>,
    wrap: Mutex<()>,
}

type Fail = (StatusCode, String);
fn bad(e: impl std::fmt::Display) -> Fail {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

impl Store {
    pub fn new(
        cfg: &RecordingSection,
        ship: Option<ShipCfg>,
        names: BTreeMap<String, crate::osd::OverlayCfg>,
    ) -> Result<Store, String> {
        retention::private_dir(&cfg.dir).map_err(|e| format!("[recording] {}: {e}", cfg.dir.display()))?;
        Ok(Store { dir: cfg.dir.clone(), cfg: cfg.clone(), ship, names, clocks: Mutex::default(), wrap: Mutex::default() })
    }

    pub fn records(&self, camera: &str) -> bool {
        self.cfg.records(camera)
    }

    pub fn ship_dir(&self) -> PathBuf {
        self.dir.join(SHIP_DIR)
    }

    /// The finished segments of `camera` that touch `from` to `to` (ms).
    pub fn pieces(&self, camera: &str, from: u64, to: u64) -> Result<Vec<Piece>, Fail> {
        if !self.cfg.records(camera) {
            return Err((StatusCode::NOT_FOUND, format!("{camera:?} is not recorded")));
        }
        let mut all: Vec<Segment> = retention::scan(&self.dir).map_err(bad)?.remove(camera).unwrap_or_default();
        // the newest is still being written while its file changes
        if all.last().is_some_and(|s| {
            let age = std::fs::metadata(&s.path).and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok());
            age.is_none_or(|a| a < Duration::from_secs(5))
        }) {
            all.pop();
        }
        // one segment more on each side: timing needs the neighbours, and names run late
        let near = (self.cfg.segment_seconds * 2000.0) as u64 + 60_000;
        let near = all.iter().filter(|s| s.start + near >= from && s.start <= to + near);
        let mut segs = vec![];
        for s in near {
            let key = (s.path.clone(), s.bytes);
            let known = lk(&self.clocks).get(&key).copied();
            let c = match known {
                Some(c) => c,
                None => {
                    let c = clock(&s.path).unwrap_or(None);
                    let mut m = lk(&self.clocks);
                    if m.len() > 50_000 {
                        m.clear();
                    }
                    m.insert(key, c);
                    c
                }
            };
            segs.extend(c.map(|c| (s.start, s.bytes, c)));
        }
        Ok(timeline(&segs).into_iter().filter(|p| p.end > from && p.start < to).collect())
    }

    fn piece(&self, camera: &str, id: u64) -> Result<Piece, Fail> {
        let near = (self.cfg.segment_seconds * 1000.0) as u64 + 60_000;
        self.pieces(camera, id.saturating_sub(near), id + near)?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or((StatusCode::NOT_FOUND, format!("no recording {id} of {camera}")))
    }

    /// The segment as MP4 for a browser (`camera` and `id` must have come from [`Store::piece`]).
    fn mp4(&self, camera: &str, id: u64) -> Result<PathBuf, Fail> {
        let dir = self.dir.join(MP4_DIR);
        retention::private_dir(&dir).map_err(bad)?;
        let out = dir.join(format!("{camera}-{id}.mp4"));
        let _one = lk(&self.wrap);
        if !out.exists() {
            let part = dir.join(format!("{camera}-{id}.part"));
            rewrap(&self.dir.join(camera).join(format!("{id}.ts")), &part).map_err(bad)?;
            std::fs::rename(&part, &out).map_err(bad)?;
            let mut kept: Vec<_> = std::fs::read_dir(&dir)
                .map_err(bad)?
                .flatten()
                .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
                .collect();
            kept.sort();
            for (_, p) in kept.iter().take(kept.len().saturating_sub(MP4_KEPT)) {
                let _ = std::fs::remove_file(p);
            }
        }
        Ok(out)
    }

    fn views(&self, camera: &str, p: &Piece) -> Vec<Value> {
        let Some(cfg) = self.ship.as_ref().filter(|c| c.shows_on(camera)) else { return vec![] };
        let r = Replay::load(&self.ship_dir(), cfg, p.start, p.end);
        (p.start..p.end).step_by(STEP_MS as usize).map(|t| json!(r.view(t))).collect()
    }

    fn header(&self, camera: &str) -> Value {
        let c = self.names.get(camera);
        json!({"maker": c.and_then(|c| c.maker.clone()), "model": c.and_then(|c| c.model.clone()),
               "label": c.and_then(|c| c.label.clone()).unwrap_or_else(|| camera.to_string()), "status": false})
    }

    /// The stretch as a zip: whole segments that touch it, their ship data, and a page that plays them together.
    pub fn export(&self, camera: &str, from: u64, to: u64, who: &str) -> Result<(String, Vec<u8>, Value), Fail> {
        let ps = self.pieces(camera, from, to)?;
        if ps.is_empty() {
            return Err((StatusCode::NOT_FOUND, "nothing was recorded then".into()));
        }
        if ps.iter().map(|p| p.bytes).sum::<u64>() > EXPORT_MAX_BYTES {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "more than 1 GB of video: export it in shorter stretches".into()));
        }
        let mut zip = crate::clips::ZipWriter::default();
        let (mut files, mut listed, mut play) = (vec![], vec![], vec![]);
        let mut put = |zip: &mut crate::clips::ZipWriter, name: String, data: &[u8]| {
            files.push(json!({"file": name, "sha256": vg360_evidence::sha256_hex(data)}));
            zip.add(&name, data);
        };
        for (n, p) in ps.iter().enumerate() {
            let video = format!("video/{n:03}.mp4");
            put(&mut zip, video.clone(), &std::fs::read(self.mp4(camera, p.id)?).map_err(bad)?);
            let views = self.views(camera, p);
            // the same name beside the video: common players show it as subtitles
            put(&mut zip, format!("video/{n:03}.srt"), self.subtitles(camera, p).as_bytes());
            listed.push(json!({"file": video, "start_ms": p.start, "end_ms": p.end, "start_approximate": p.approximate}));
            play.push(json!({"file": video, "start": p.start, "approximate": p.approximate, "step": STEP_MS, "views": views}));
        }
        let (a, b) = (ps[0].start, ps[ps.len() - 1].end);
        put(&mut zip, "ship-data.csv".into(), self.csv(a, b).as_bytes());
        let page = include_str!("../static/export-player.html")
            .replace("/*CSS*/", include_str!("../static/ship.css"))
            .replace("/*CARDS*/", include_str!("../static/ship-cards.js"))
            // data inside a script: nothing in it may end the script
            .replace("/*DATA*/null", &json!({"header": self.header(camera), "pieces": play}).to_string().replace('<', "\\u003c"));
        put(&mut zip, "play.html".into(), page.as_bytes());
        let manifest = json!({"camera": camera, "requested": {"from_ms": from, "to_ms": to}, "video": listed, "files": files,
            "ship_data": "readings by arrival time on the server's clock; each frame shows the newest that had arrived, as live",
            "exported_by": who, "exported_at": crate::incidents::now_iso(), "blurred": false});
        zip.add("manifest.json", serde_json::to_string_pretty(&manifest).unwrap_or_default().as_bytes());
        Ok((format!("recording-{camera}-{a}.zip"), zip.finish(), manifest))
    }

    fn subtitles(&self, camera: &str, p: &Piece) -> String {
        let Some(cfg) = self.ship.as_ref().filter(|c| c.shows_on(camera)) else { return String::new() };
        let r = Replay::load(&self.ship_dir(), cfg, p.start, p.end);
        let at = |ms: u64| format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
        let mut s = String::new();
        for (n, t) in (0..p.end - p.start).step_by(500).enumerate() {
            let text = r.view(p.start + t).caption();
            s.push_str(&format!("{}\n{} --> {}\n{text}\n\n", n + 1, at(t), at((t + 500).min(p.end - p.start))));
        }
        s
    }

    /// Every reading that arrived from `from` to `to`.
    fn csv(&self, from: u64, to: u64) -> String {
        let keys: Vec<Key> = Key::ALL.into_iter().collect();
        let name = |k: &Key| json!(k).as_str().unwrap_or("").to_string();
        let mut s = format!("arrival_utc,arrival_ms,sentence,{}\n", keys.iter().map(name).collect::<Vec<_>>().join(","));
        for e in journal::read(&self.ship_dir(), from, to) {
            let (y, mo, d, h, mi, sec, ms) = vg360_nmea::time::civil(e.t as i64);
            let v: Vec<String> = keys.iter().map(|k| e.v.get(k).map_or(String::new(), |v| v.to_string())).collect();
            // sentence identifiers are five letters or digits (checked on arrival)
            s.push_str(&format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{sec:02}.{ms:03}Z,{},{},{}\n", e.t, e.id, v.join(",")));
        }
        s
    }

    /// Delete what is past its days, or over the size limit. The ship data of the days kept stays whole.
    fn sweep(&self, now: u64) {
        let keep = (self.cfg.days * DAY_MS as f64) as u64;
        let policy = Policy {
            all: keep,
            motion: 0,
            objects: 0,
            labels: Default::default(),
            pre: 0,
            post: 0,
            max_bytes: self.cfg.max_gb.map(|g| (g * 1e9) as u64),
        };
        match retention::sweep(&self.dir, &policy, now, false) {
            Ok(s) if !s.deleted.is_empty() => {
                eprintln!("recordings: {} segments past their time deleted ({} MB)", s.deleted.len(), s.deleted_bytes / 1_000_000)
            }
            Ok(_) => {}
            Err(e) => eprintln!("recordings: sweep: {e}"),
        }
        // a pinned segment outlives its days: so does the ship data from its time on
        let oldest = retention::scan(&self.dir).ok().and_then(|c| c.values().flatten().map(|s| s.start).min());
        journal::prune(&self.ship_dir(), oldest.unwrap_or(now).min(now.saturating_sub(keep)).saturating_sub(journal::HOUR_MS));
    }
}

/// MPEG-TS to MP4, the video itself untouched.
fn rewrap(ts: &Path, mp4: &Path) -> Result<(), String> {
    gst::init().map_err(|e| e.to_string())?;
    let make = |f: &str| gst::ElementFactory::make(f).build().map_err(|_| format!("GStreamer has no {f}: install its plugins"));
    let (src, demux, mux, sink) = (make("filesrc")?, make("tsdemux")?, make("mp4mux")?, make("filesink")?);
    src.set_property("location", ts.to_string_lossy().to_string());
    sink.set_property("location", mp4.to_string_lossy().to_string());
    mux.set_property("faststart", true);
    let pipe = gst::Pipeline::new();
    pipe.add_many([&src, &demux, &mux, &sink]).map_err(|e| e.to_string())?;
    src.link(&demux).map_err(|e| e.to_string())?;
    mux.link(&sink).map_err(|e| e.to_string())?;
    let (p, m) = (pipe.downgrade(), mux.clone());
    demux.connect_pad_added(move |_, pad| {
        let Some(p) = p.upgrade() else { return };
        let kind = pad.current_caps().and_then(|c| c.structure(0).map(|s| s.name().to_string())).unwrap_or_default();
        let parser = match kind.as_str() {
            "video/x-h264" => "h264parse",
            "video/x-h265" => "h265parse",
            _ => return,
        };
        let ok = (|| {
            let parse = gst::ElementFactory::make(parser).build().ok()?;
            p.add(&parse).ok()?;
            parse.link(&m).ok()?;
            parse.sync_state_with_parent().ok()?;
            pad.link(&parse.static_pad("sink")?).ok()
        })();
        if ok.is_none() {
            let _ = p.post_message(gst::message::Error::builder(gst::CoreError::Negotiation, "cannot re-wrap the video").build());
        }
    });
    let bus = pipe.bus().ok_or("no bus")?;
    let run = pipe.set_state(gst::State::Playing).map_err(|e| e.to_string());
    let end = run.and_then(|_| {
        match bus.timed_pop_filtered(gst::ClockTime::from_seconds(120), &[gst::MessageType::Eos, gst::MessageType::Error]) {
            None => Err("re-wrapping took too long".to_string()),
            Some(m) => match m.view() {
                gst::MessageView::Error(e) => Err(e.error().to_string()),
                _ => Ok(()),
            },
        }
    });
    let _ = pipe.set_state(gst::State::Null);
    end
}

/// Start the log and the sweeper. The cameras themselves record through their own pipelines (site.rs).
pub fn start(app: &AppRef, store: Store) -> Result<(), String> {
    if let Some(hub) = app.ship.get() {
        let j = journal::Journal::new(&store.ship_dir()).map_err(|e| format!("{}: {e}", store.ship_dir().display()))?;
        hub.keep_log(j);
    }
    eprintln!("recording to {} for {} days", store.dir.display(), store.cfg.days);
    let store = Arc::new(store);
    let _ = app.recordings.set(store.clone());
    let _ = std::thread::Builder::new().name("vg360 recordings".into()).spawn(move || loop {
        store.sweep((crate::now() * 1000.0) as u64);
        std::thread::sleep(Duration::from_secs(60));
    });
    Ok(())
}

// ---------------------------------------------------------------- HTTP

fn store(app: &AppRef) -> Result<Arc<Store>, Fail> {
    app.recordings.get().cloned().ok_or((StatusCode::NOT_FOUND, "this site does not record ([recording] in site.toml)".into()))
}

async fn work<T: Send + 'static>(f: impl FnOnce() -> Result<T, Fail> + Send + 'static) -> Result<T, Fail> {
    tokio::task::spawn_blocking(f).await.map_err(bad)?
}

fn answer(r: Result<Response, Fail>) -> Response {
    r.unwrap_or_else(|(c, m)| crate::err(c, m))
}

#[derive(Deserialize)]
pub struct Span {
    from: u64,
    to: u64,
}

type A = axum::Extension<AppRef>;

/// GET /api/recordings/{camera}?from=ms&to=ms
pub async fn api_list(axum::Extension(app): A, UrlPath(cam): UrlPath<String>, Query(q): Query<Span>) -> Response {
    if q.to <= q.from || q.to - q.from > 2 * DAY_MS {
        return crate::err(StatusCode::BAD_REQUEST, "from and to: at most two days apart");
    }
    answer(
        async {
            let s = store(&app)?;
            let head = s.header(&cam);
            let v = work(move || s.pieces(&cam, q.from, q.to)).await?;
            Ok(Json(json!({"segments": v, "header": head})).into_response())
        }
        .await,
    )
}

/// GET /api/recordings/{camera}/{id}/ship
pub async fn api_ship(axum::Extension(app): A, UrlPath((cam, id)): UrlPath<(String, u64)>) -> Response {
    answer(
        async {
            let s = store(&app)?;
            if let Some(h) = app.ship.get() {
                h.flush_log();
            }
            work(move || {
                let p = s.piece(&cam, id)?;
                Ok(Json(json!({"start": p.start, "step": STEP_MS, "views": s.views(&cam, &p)})).into_response())
            })
            .await
        }
        .await,
    )
}

/// `bytes=a-b` of a file of `len` bytes (one range, as browsers ask).
fn range(h: &HeaderMap, len: u64) -> Option<(u64, u64)> {
    let (a, b) = h.get(header::RANGE)?.to_str().ok()?.strip_prefix("bytes=")?.split_once('-')?;
    let last = len.checked_sub(1)?;
    let r = match (a.parse::<u64>().ok(), b.parse::<u64>().ok()) {
        (Some(a), Some(b)) => (a, b.min(last)),
        (Some(a), None) if b.is_empty() => (a, last),
        (None, Some(n)) if a.is_empty() && n > 0 => (len.saturating_sub(n), last),
        _ => return None,
    };
    (r.0 <= r.1).then_some(r)
}

/// GET /api/recordings/{camera}/{id}/video.mp4
pub async fn api_video(axum::Extension(app): A, UrlPath((cam, id)): UrlPath<(String, u64)>, h: HeaderMap) -> Response {
    answer(
        async {
            let s = store(&app)?;
            work(move || {
                s.piece(&cam, id)?;
                let mut f = std::fs::File::open(s.mp4(&cam, id)?).map_err(bad)?;
                let len = f.metadata().map_err(bad)?.len();
                let part = range(&h, len);
                let (a, b) = part.unwrap_or((0, len.saturating_sub(1)));
                f.seek(SeekFrom::Start(a)).map_err(bad)?;
                let mut body = vec![];
                f.take(b - a + 1).read_to_end(&mut body).map_err(bad)?;
                let mut r = body.into_response();
                let hs = r.headers_mut();
                hs.insert(header::CONTENT_TYPE, header::HeaderValue::from_static("video/mp4"));
                hs.insert(header::ACCEPT_RANGES, header::HeaderValue::from_static("bytes"));
                hs.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("private, no-store"));
                if part.is_some() {
                    hs.insert(header::CONTENT_RANGE, format!("bytes {a}-{b}/{len}").parse().map_err(bad)?);
                    *r.status_mut() = StatusCode::PARTIAL_CONTENT;
                }
                Ok(r)
            })
            .await
        }
        .await,
    )
}

/// POST /api/recordings/{camera}/export {from, to}
pub async fn api_export(
    axum::Extension(app): A,
    axum::Extension(who): axum::Extension<crate::auth::Identity>,
    UrlPath(cam): UrlPath<String>,
    Json(q): Json<Span>,
) -> Response {
    answer(
        async {
            let s = store(&app)?;
            if q.to <= q.from {
                return Err((StatusCode::BAD_REQUEST, "to must be after from".into()));
            }
            if let Some(h) = app.ship.get() {
                h.flush_log();
            }
            work(move || {
                let (file, zip, m) = s.export(&cam, q.from, q.to, &who.name)?;
                app.evidence.camera_event(
                    &cam,
                    "recording-exported",
                    json!({"by": who.name, "from_ms": q.from, "to_ms": q.to, "file": file, "segments": m["video"],
                           "sha256": vg360_evidence::sha256_hex(&zip), "blurred": false}),
                );
                Ok((
                    [
                        (header::CONTENT_TYPE, "application/zip".to_string()),
                        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
                    ],
                    zip,
                )
                    .into_response())
            })
            .await
        }
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(first_s: f64, len_s: f64, gop_s: f64) -> Clock {
        let t = |s: f64| (s * 90_000.0) as u64 % WRAP;
        Clock { first: t(first_s), last: t(first_s + len_s - 0.05), gop: t(gop_s), frame: 4500 }
    }

    /// Measured on a live RTSP stream whose frames carried their own clock (3 s between keyframes): names came
    /// 3.054 to 3.057 s after the first frame, but 2.24 s before it for the connection's first segment.
    #[test]
    fn starts_from_late_names() {
        let t = 1_798_446_865_512u64; // the first frame
        let segs = [
            (t - 2240, 1, c(3601.039, 8.3, 3.0)),
            (t + 8300 + 3057, 1, c(3609.339, 9.0, 3.0)),
            (t + 17_300 + 3054, 1, c(3618.339, 9.0, 3.0)),
            // the camera reconnected: a new clock, and only one segment of it so far
            (t + 60_000, 1, c(3600.5, 9.0, 3.0)),
        ];
        let p = timeline(&segs);
        let off: Vec<i64> = [0, 8300, 17_300].iter().zip(&p).map(|(o, p)| p.start as i64 - (t + o) as i64).collect();
        assert_eq!(off, [57, 57, 54], "each within the network's delay");
        assert_eq!(p.iter().map(|p| p.approximate).collect::<Vec<_>>(), [false, false, false, true]);
        assert!((p[1].end as i64 - p[2].start as i64).abs() <= 60);
    }

    #[test]
    fn the_33_bit_clock_wraps() {
        let day = WRAP as f64 / 90_000.0;
        let segs = [(10_000, 1, c(day - 4.0, 9.0, 1.0)), (20_000, 1, c(day + 5.0, 9.0, 1.0))];
        let p = timeline(&segs);
        assert!(!p[0].approximate && !p[1].approximate);
        assert_eq!((p[1].start, p[0].start), (19_000, 10_000));
        assert_eq!(ms_between(WRAP - 90, 90), 2);
        assert_eq!(ms_between(90, WRAP - 90), -2);
    }

    #[test]
    fn ranges() {
        let r = |s: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::RANGE, s.parse().unwrap());
            range(&h, 100)
        };
        assert_eq!((r("bytes=0-"), r("bytes=10-19"), r("bytes=90-500")), (Some((0, 99)), Some((10, 19)), Some((90, 99))));
        assert_eq!((r("bytes=-10"), r("bytes=100-"), r("bytes=9-5"), r("x")), (Some((90, 99)), None, None, None));
    }

    #[test]
    fn config() {
        let s = |v: Value| serde_json::from_value::<RecordingSection>(v).unwrap();
        let cams = ["BOW".to_string(), "HELI DECK".to_string()];
        assert!(s(json!({"dir": "r", "cameras": ["BOW"]})).check(&cams).is_ok());
        assert!(s(json!({"dir": "r"})).check(&cams).unwrap_err().contains("HELI DECK"));
        assert!(s(json!({"dir": "r", "cameras": ["X"]})).check(&cams).is_err());
        assert!(s(json!({"dir": "r"})).check(&["ibs-data".to_string()]).is_err());
        assert!(s(json!({"dir": "r", "cameras": ["BOW"], "days": 0.0})).check(&cams).is_err());
    }

    #[test]
    fn a_name_from_outside_reads_no_file() {
        let d = std::env::temp_dir().join(format!("vg360-rec-{}", std::process::id()));
        let cfg =
            RecordingSection { dir: d.clone(), cameras: vec!["BOW".into()], segment_seconds: 60.0, days: 1.0, max_gb: None };
        let s = Store::new(&cfg, None, BTreeMap::new()).unwrap();
        assert_eq!(s.pieces("../../etc", 0, 1).unwrap_err().0, StatusCode::NOT_FOUND);
        assert_eq!(s.piece("BOW", 5).unwrap_err().0, StatusCode::NOT_FOUND);
        let _ = std::fs::remove_dir_all(&d);
    }
}
