//! The names in a camera tile's header bar, and the camera's own status at its foot: zoom, preset and IR mode.
//!
//! SAFETY: status is only read (ONVIF GetStatus, GetPresets, GetImagingSettings, through the read-only client in
//! snapshot.rs). Nothing here can move a camera or change a setting. What a camera does not report is shown as
//! NO DATA, never guessed.
use crate::site::{CamInfo, CameraCfg};
use crate::snapshot::{attr, escape, find_tag, soap, tag_text, OnvifError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);
/// a status older than this is not shown
const MAX_AGE: Duration = Duration::from_secs(10);
/// presets are read again after this many status reads
const PRESETS_EVERY: u32 = 30;
/// how close to a preset's position counts as being there (ONVIF generic units, -1 to 1 and 0 to 1)
const AT_PRESET: f64 = 0.005;

/// `[camera.overlay]`
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverlayCfg {
    /// plain text in the header bar
    pub maker: Option<String>,
    pub model: Option<String>,
    /// where the camera is: `CAM-01 - Fo'c'sle Deck` (default: the camera's name)
    pub label: Option<String>,
    /// read zoom, preset and IR mode from the camera over ONVIF
    #[serde(default)]
    pub status: bool,
    /// the lens's optical zoom, `30.0` for 30x: turns the camera's 0 to 1 zoom position into `1.0X` to `30.0X`
    pub optical_zoom: Option<f64>,
}

impl OverlayCfg {
    pub fn check(&self, has_onvif: bool) -> Result<(), String> {
        if self.status && !has_onvif {
            return Err("status = true needs the camera's `onvif` or `onvif_snapshot` address".into());
        }
        match self.optical_zoom {
            Some(z) if !(z.is_finite() && (1.0..=100.0).contains(&z)) => Err(format!("optical_zoom = {z}: use 1 to 100")),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Status {
    /// 0 (wide) to 1 (tele)
    zoom: Option<f64>,
    preset: Option<String>,
    ir: Option<&'static str>,
}

/// What a frame's header and foot show.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OsdView {
    pub maker: Option<String>,
    pub model: Option<String>,
    pub label: String,
    /// whether the foot is shown at all
    pub status: bool,
    /// `1.0X`, or the share of the zoom range when the lens is not given
    pub zoom: Option<String>,
    /// `01`, a name, or `NONE` when the camera is at no preset
    pub preset: Option<String>,
    pub ir: Option<&'static str>,
}

pub struct Osd {
    cams: BTreeMap<String, OverlayCfg>,
    status: Mutex<BTreeMap<String, (Instant, Status)>>,
}

impl Osd {
    pub fn view(&self, camera: &str, now: Instant) -> Option<OsdView> {
        let c = self.cams.get(camera)?;
        let st = crate::lk(&self.status)
            .get(camera)
            .filter(|(t, _)| now.saturating_duration_since(*t) <= MAX_AGE)
            .map(|(_, s)| s.clone())
            .unwrap_or_default();
        Some(OsdView {
            maker: c.maker.clone(),
            model: c.model.clone(),
            label: c.label.clone().unwrap_or_else(|| camera.to_string()),
            status: c.status,
            zoom: st.zoom.map(|z| match c.optical_zoom {
                Some(max) => format!("{:.1}X", 1.0 + z * (max - 1.0)),
                None => format!("{:.0} %", z * 100.0),
            }),
            preset: st.preset,
            ir: st.ir,
        })
    }
}

/// None when no camera has an `[camera.overlay]`; otherwise also starts a status reader per camera that asks for one.
pub fn start(cameras: &[CameraCfg], infos: &[CamInfo]) -> Option<Arc<Osd>> {
    let cams: BTreeMap<String, OverlayCfg> = cameras.iter().filter_map(|c| Some((c.name.clone(), c.overlay.clone()?))).collect();
    if cams.is_empty() {
        return None;
    }
    let osd = Arc::new(Osd { cams, status: Mutex::default() });
    for i in infos.iter().filter(|i| osd.cams.get(&i.name).is_some_and(|c| c.status)) {
        let (i, osd) = (i.clone(), osd.clone());
        let _ = std::thread::Builder::new().name(format!("osd {}", i.name)).spawn(move || poll(&i, &osd));
    }
    Some(osd)
}

fn poll(cam: &CamInfo, osd: &Osd) {
    let mut failing = false;
    loop {
        let r = Reader::connect(cam).and_then(|mut r| loop {
            let s = r.read()?;
            if std::mem::take(&mut failing) {
                eprintln!("{}: camera status is back", cam.name);
            }
            crate::lk(&osd.status).insert(cam.name.clone(), (Instant::now(), s));
            std::thread::sleep(EVERY);
        });
        let e: OnvifError = match r {
            Ok(never) => never,
            Err(e) => e,
        };
        if !std::mem::replace(&mut failing, true) {
            eprintln!("{}: camera status: {e}", cam.name);
        }
        // a wrong password must not lock the account
        std::thread::sleep(if matches!(e, OnvifError::Auth(_)) { Duration::from_secs(60) } else { EVERY * 5 });
    }
}

struct Preset {
    name: String,
    at: [Option<f64>; 3],
}

struct Reader<'a> {
    cam: &'a CamInfo,
    ptz: Option<String>,
    imaging: Option<String>,
    profile: String,
    source: Option<String>,
    presets: Vec<Preset>,
    reads: u32,
}

/// `x` or `y` of the first `<..:tag>` in `xml`.
fn coord(xml: &str, tag: &str, axis: &str) -> Option<f64> {
    attr(find_tag(xml, tag, 0)?.open, axis)?.parse().ok().filter(|v: &f64| v.is_finite())
}

/// The text of each `<..:tag ...>` up to the next one, with its opening tag.
fn each<'a>(xml: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    let (mut v, mut from) = (vec![], 0);
    while let Some(t) = find_tag(xml, tag, from) {
        v.push((t.open, t.start, t.content));
        from = t.content;
    }
    (0..v.len()).map(|i| (v[i].0, &xml[v[i].2..v.get(i + 1).map_or(xml.len(), |n| n.1)])).collect()
}

impl<'a> Reader<'a> {
    fn ask(cam: &CamInfo, url: &str, body: &str) -> Result<String, OnvifError> {
        soap(url, cam.user.as_deref(), cam.password.as_deref(), body)
    }

    fn connect(cam: &'a CamInfo) -> Result<Reader<'a>, OnvifError> {
        let device = cam.onvif.as_deref().unwrap_or("");
        let caps = Self::ask(
            cam,
            device,
            "<tds:GetCapabilities xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\"><tds:Category>All</tds:Category></tds:GetCapabilities>",
        )?;
        let addr = |s: &str| find_tag(&caps, s, 0).and_then(|t| tag_text(&caps, "XAddr", t.start));
        let media = addr("Media").ok_or_else(|| OnvifError::Parse("no Media service".into()))?;
        let xml = Self::ask(cam, &media, "<trt:GetProfiles xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\"/>")?;
        let profiles = each(&xml, "Profiles");
        // the profile that has the PTZ unit, if one does
        let (open, p) = profiles
            .iter()
            .find(|(_, p)| find_tag(p, "PTZConfiguration", 0).is_some())
            .or(profiles.first())
            .ok_or_else(|| OnvifError::Parse("no media profile".into()))?;
        Ok(Reader {
            cam,
            ptz: addr("PTZ"),
            imaging: addr("Imaging"),
            profile: attr(open, "token").ok_or_else(|| OnvifError::Parse("profile without a token".into()))?,
            source: tag_text(p, "SourceToken", 0),
            presets: vec![],
            reads: 0,
        })
    }

    fn read(&mut self) -> Result<Status, OnvifError> {
        const PTZ: &str = "xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\"";
        let mut s = Status::default();
        // a camera without one of these services simply has no such reading
        let optional = |r: Result<String, OnvifError>| match r {
            Err(OnvifError::NotSupported(_)) => Ok(None),
            r => r.map(Some),
        };
        if let Some(url) = &self.ptz {
            let token = escape(&self.profile);
            if self.reads.is_multiple_of(PRESETS_EVERY) {
                let body = format!("<tptz:GetPresets {PTZ}><tptz:ProfileToken>{token}</tptz:ProfileToken></tptz:GetPresets>");
                self.presets = optional(Self::ask(self.cam, url, &body))?.map(|x| presets(&x)).unwrap_or_default();
            }
            let body = format!("<tptz:GetStatus {PTZ}><tptz:ProfileToken>{token}</tptz:ProfileToken></tptz:GetStatus>");
            if let Some(x) = optional(Self::ask(self.cam, url, &body))? {
                (s.zoom, s.preset) = position(&x, &self.presets);
            }
        }
        if let (Some(url), Some(src)) = (&self.imaging, &self.source) {
            let body = format!(
                "<timg:GetImagingSettings xmlns:timg=\"http://www.onvif.org/ver20/imaging/wsdl\"><timg:VideoSourceToken>{}</timg:VideoSourceToken></timg:GetImagingSettings>",
                escape(src)
            );
            s.ir = optional(Self::ask(self.cam, url, &body))?.and_then(|x| ir_mode(&x));
        }
        self.reads = self.reads.wrapping_add(1);
        Ok(s)
    }
}

fn presets(xml: &str) -> Vec<Preset> {
    each(xml, "Preset")
        .into_iter()
        .filter_map(|(open, p)| {
            let token = attr(open, "token")?;
            let name = match token.parse::<u32>() {
                Ok(n) => format!("{n:02}"),
                Err(_) => tag_text(p, "Name", 0).filter(|n| !n.is_empty()).unwrap_or(token),
            };
            Some(Preset { name, at: [coord(p, "PanTilt", "x"), coord(p, "PanTilt", "y"), coord(p, "Zoom", "x")] })
        })
        .collect()
}

/// The zoom, and the preset the camera is at: `NONE` between presets, None when it cannot be told.
fn position(xml: &str, presets: &[Preset]) -> (Option<f64>, Option<String>) {
    let now = [coord(xml, "PanTilt", "x"), coord(xml, "PanTilt", "y"), coord(xml, "Zoom", "x")];
    let known: Vec<&Preset> = presets.iter().filter(|p| p.at[0].is_some() && p.at[1].is_some()).collect();
    let preset = (now[0].is_some() && now[1].is_some() && !known.is_empty()).then(|| {
        known
            .iter()
            .find(|p| p.at.iter().zip(&now).all(|(a, b)| a.zip(*b).is_none_or(|(a, b)| (a - b).abs() <= AT_PRESET)))
            .map_or("NONE".to_string(), |p| p.name.clone())
    });
    (now[2].filter(|z| (0.0..=1.0).contains(z)), preset)
}

/// The IR-cut filter: in place by day, moved out for IR (night) pictures.
fn ir_mode(xml: &str) -> Option<&'static str> {
    match tag_text(xml, "IrCutFilter", 0)?.as_str() {
        "ON" => Some("OFF"),
        "OFF" => Some("ON"),
        "AUTO" => Some("AUTO"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: &str = "<r><tptz:Preset token=\"1\"><tt:Name>Bow</tt:Name><tt:PTZPosition><tt:PanTilt x=\"0.1\" y=\"-0.2\"/><tt:Zoom x=\"0\"/></tt:PTZPosition></tptz:Preset>\
        <tptz:Preset token=\"crane\"><tt:Name>Crane</tt:Name><tt:PTZPosition><tt:PanTilt x=\"0.5\" y=\"0\"/><tt:Zoom x=\"0.5\"/></tt:PTZPosition></tptz:Preset></r>";

    fn status(x: &str, y: &str, z: &str) -> String {
        format!("<s><tt:Position><tt:PanTilt x=\"{x}\" y=\"{y}\"/><tt:Zoom x=\"{z}\"/></tt:Position></s>")
    }

    #[test]
    fn zoom_and_preset() {
        let p = presets(PRESETS);
        assert_eq!(position(&status("0.1", "-0.201", "0"), &p), (Some(0.0), Some("01".into())));
        assert_eq!(position(&status("0.5", "0", "0.5"), &p), (Some(0.5), Some("Crane".into())));
        assert_eq!(position(&status("0.5", "0", "0.9"), &p), (Some(0.9), Some("NONE".into())), "zoomed away from it");
        assert_eq!(position(&status("0.1", "0", "7"), &[]), (None, None), "no presets known, zoom out of range");
        assert_eq!(position("<s/>", &p), (None, None));
        // presets without positions: which one is current cannot be told
        assert_eq!(position(&status("0", "0", "0"), &presets("<r><Preset token=\"1\"/></r>")).1, None);
    }

    #[test]
    fn ir() {
        let x = |v: &str| format!("<a><tt:IrCutFilter>{v}</tt:IrCutFilter></a>");
        assert_eq!(
            [ir_mode(&x("ON")), ir_mode(&x("OFF")), ir_mode(&x("AUTO")), ir_mode("<a/>")],
            [Some("OFF"), Some("ON"), Some("AUTO"), None]
        );
    }

    #[test]
    fn view_and_staleness() {
        let cfg = OverlayCfg { model: Some("M1".into()), status: true, optical_zoom: Some(30.0), ..Default::default() };
        let osd = Osd { cams: [("BOW".to_string(), cfg)].into(), status: Mutex::default() };
        let t = Instant::now();
        assert_eq!(osd.view("BOW", t).unwrap().zoom, None, "nothing read yet");
        let s = Status { zoom: Some(0.5), preset: Some("01".into()), ir: Some("OFF") };
        crate::lk(&osd.status).insert("BOW".into(), (t, s));
        let v = osd.view("BOW", t + Duration::from_secs(9)).unwrap();
        assert_eq!((v.label.as_str(), v.zoom.as_deref(), v.ir), ("BOW", Some("15.5X"), Some("OFF")));
        let v = osd.view("BOW", t + Duration::from_secs(11)).unwrap();
        assert_eq!((v.zoom, v.preset, v.ir), (None, None, None));
        assert!(osd.view("STERN", t).is_none());
    }

    /// The whole reader against a camera on 127.0.0.1, which records every operation it is asked for.
    #[test]
    fn reads_a_camera_and_only_reads() {
        use tamserve_boxes::config::Camera;
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let seen = asked.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let a = l.local_addr().unwrap();
                tx.send(a).unwrap();
                let answer = move |body: String| async move {
                    let op = body.split("<s:Body><").nth(1).and_then(|b| b.split([':', ' ', '>', '/']).nth(1)).unwrap_or("").to_string();
                    crate::lk(&seen).push(op.clone());
                    match op.as_str() {
                        "GetCapabilities" => ["Media", "PTZ", "Imaging"]
                            .map(|s| format!("<tt:{s}><tt:XAddr>http://{a}/</tt:XAddr></tt:{s}>"))
                            .concat(),
                        "GetProfiles" => "<trt:Profiles token=\"fixed\"/><trt:Profiles token=\"dome\"><tt:SourceToken>v0</tt:SourceToken><tt:PTZConfiguration/></trt:Profiles>".into(),
                        "GetPresets" if body.contains(">dome<") => PRESETS.into(),
                        "GetStatus" if body.contains(">dome<") => status("0.5", "0", "0.5"),
                        "GetImagingSettings" if body.contains(">v0<") => "<tt:IrCutFilter>OFF</tt:IrCutFilter>".into(),
                        _ => "<s:Fault><s:Value>ter:InvalidArgVal</s:Value></s:Fault>".to_string(),
                    }
                };
                axum::serve(l, axum::Router::new().fallback(axum::routing::post(answer))).await.unwrap();
            });
        });
        let url = format!("http://{}/", rx.recv().unwrap());
        let camera = Camera {
            name: "BOW".into(),
            url: "rtsp://127.0.0.1:1/x".into(),
            onvif: None,
            user: None,
            password: None,
            look_every: None,
            weight: 1.0,
            record: false,
            live: false,
            encode: false,
            colour: false,
            motion_mask: vec![],
            safety: None,
            iogp: None,
        };
        let cam = CamInfo::new(&camera, Some(url), crate::site::CaptureMode::Auto);
        let mut r = Reader::connect(&cam).unwrap();
        let want = Status { zoom: Some(0.5), preset: Some("Crane".into()), ir: Some("ON") };
        assert_eq!((r.read().unwrap(), r.read().unwrap()), (want.clone(), want));
        let asked = crate::lk(&asked);
        assert!(asked.iter().all(|o| o.starts_with("Get")), "{asked:?}");
        assert_eq!(asked.iter().filter(|o| *o == "GetPresets").count(), 1);
    }

    #[test]
    fn config() {
        let c = OverlayCfg { status: true, ..Default::default() };
        assert!(c.check(false).is_err() && c.check(true).is_ok());
        assert!(OverlayCfg { optical_zoom: Some(0.5), ..Default::default() }.check(true).is_err());
    }
}
