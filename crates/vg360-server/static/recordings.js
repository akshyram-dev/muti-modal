// Recorded video with its ship data: a day's timeline, playback with the cards of each frame, and export.
(() => {
  const $ = (i) => document.getElementById(i), root = $("rec");
  if (!root) return;
  const OFF = Number(root.dataset.offset) * 60000, CLOCK = root.dataset.clock, DAY = 86400000;
  const video = $("rec-video"), stage = $("rec-stage"), note = $("rec-note"), bar = $("rec-bar"), now = $("rec-now");
  const pad = (n) => String(n).padStart(2, "0");
  // times on the page are the site's clock, whatever the viewer's own time zone
  const day = (ms) => new Date(ms + OFF).toISOString().slice(0, 10);
  const hms = (ms) => new Date(ms + OFF).toISOString().slice(11, 19);
  const at = (d, t) => Date.parse(`${d}T${t.length === 5 ? t + ":00" : t}Z`) - OFF;
  const say = (t) => { note.textContent = t; };
  let segs = [], header = null, cur = -1, views = null, start = 0, wanted = 0, asked = 0;
  const cam = () => $("rec-cam").value, api = (p) => `/api/recordings/${encodeURIComponent(cam())}${p}`;
  const get = async (u) => { const r = await fetch(u); if (!r.ok) throw new Error((await r.json().catch(() => null))?.error?.message || `HTTP ${r.status}`); return r.json(); };

  async function load(go) {
    const from = at($("rec-day").value, "00:00:00");
    if (!Number.isFinite(from)) return say("Choose a day.");
    try {
      const d = await get(api(`?from=${from}&to=${from + DAY}`));
      segs = d.segments; header = d.header;
    } catch (e) { segs = []; return say(e.message); }
    bar.replaceChildren(...segs.map((s) => {
      const i = document.createElement("i");
      i.style.left = Math.max(0, (s.start - from) / DAY * 100) + "%";
      i.style.width = Math.max(0.12, (s.end - s.start) / DAY * 100) + "%";
      return i;
    }), now);
    if (!segs.length) { video.removeAttribute("src"); video.load(); cur = -1; return say("Nothing recorded on this day (the last minute appears once its segment is finished)."); }
    say(`Recorded ${hms(segs[0].start)} to ${hms(segs[segs.length - 1].end)} (${CLOCK}).`);
    if (go !== undefined) seek(go);
  }

  // the segment that holds `t`, or the next one after a gap
  function seek(t, play = false) {
    const n = segs.findIndex((s) => t < s.end);
    if (n < 0) return say("No recording after this time.");
    open(n, Math.max(0, t - segs[n].start) / 1000, play);
  }
  async function open(n, offset, play) {
    const mine = ++asked, s = segs[n];
    if (n === cur && video.readyState) { video.currentTime = offset; if (play) video.play(); return; }
    cur = n; views = null; start = s.start; wanted = offset;
    video.src = api(`/${s.id}/video.mp4`);
    video.playbackRate = Number($("rec-speed").value);
    if (play) video.play().catch(() => {});
    try {
      const d = await get(api(`/${s.id}/ship`));
      if (mine === asked) { views = d; draw(video.currentTime); }
    } catch (e) { if (mine === asked) say("Ship data: " + e.message); }
  }
  video.addEventListener("loadedmetadata", () => { video.currentTime = wanted; video.playbackRate = Number($("rec-speed").value); });
  video.addEventListener("ended", () => { if (cur + 1 < segs.length) open(cur + 1, 0, true); else load(); });
  video.addEventListener("error", () => { if (video.getAttribute("src")) say("This browser cannot play this video. H.265 needs a browser with hardware support: set the camera to H.264, or export and use another player."); });

  // the cards of the frame on the screen: `media` is that frame's own time in the segment
  function draw(media) {
    if (cur < 0) return;
    const t = start + media * 1000, s = segs[cur];
    const v = views && views.views.length ? views.views[Math.min(views.views.length - 1, Math.floor(media * 1000 / views.step + 1e-3))] : null;
    ShipCards.render(stage, v, { ...header, badge: s.approximate ? "RECORDED, TIME APPROXIMATE" : "RECORDED" });
    $("rec-time").textContent = `${day(t)} ${hms(t)} (${CLOCK})`;
    now.style.left = ((t - at($("rec-day").value, "00:00:00")) / DAY * 100) + "%";
    stage.dataset.t = Math.round(t);
  }
  if (video.requestVideoFrameCallback) {
    const each = (_, m) => { draw(m.mediaTime); video.requestVideoFrameCallback(each); };
    video.requestVideoFrameCallback(each);
  } else video.addEventListener("timeupdate", () => draw(video.currentTime));

  bar.addEventListener("click", (e) => {
    const r = bar.getBoundingClientRect();
    seek(at($("rec-day").value, "00:00:00") + (e.clientX - r.left) / r.width * DAY, !video.paused);
  });
  const here = () => start + video.currentTime * 1000;
  $("rec-day").addEventListener("change", () => { cur = -1; load().then(() => segs.length && open(0, 0, false)); });
  $("rec-cam").addEventListener("change", () => { const t = cur < 0 ? null : here(); cur = -1; load().then(() => segs.length && (t ? seek(t) : open(0, 0, false))); });
  $("rec-go").addEventListener("submit", (e) => { e.preventDefault(); seek(at($("rec-day").value, $("rec-at").value), !video.paused); });
  $("rec-speed").addEventListener("change", () => { video.playbackRate = Number($("rec-speed").value); });
  root.querySelectorAll("[data-skip]").forEach((b) => b.addEventListener("click", () => cur >= 0 && seek(here() + Number(b.dataset.skip) * 1000, !video.paused)));
  root.querySelectorAll("[data-mark]").forEach((b) => b.addEventListener("click", () => { if (cur >= 0) $(b.dataset.mark).value = hms(here()); }));
  $("rec-export").addEventListener("submit", async (e) => {
    e.preventDefault();
    const d = $("rec-day").value, b = $("rec-save"), out = $("rec-saved");
    b.disabled = true; out.textContent = "Preparing the export…";
    try {
      const r = await fetch(api("/export"), { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ from: at(d, $("rec-from").value), to: at(d, $("rec-to").value) }) });
      if (!r.ok) throw new Error((await r.json().catch(() => null))?.error?.message || `HTTP ${r.status}`);
      const a = document.createElement("a"), name = /filename="([^"]+)"/.exec(r.headers.get("content-disposition"))?.[1] || "recording.zip";
      a.href = URL.createObjectURL(await r.blob()); a.download = name; a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 60000);
      out.textContent = `Saved ${name}. Unzip it and open play.html. This export was logged.`;
    } catch (x) { out.textContent = x.message; }
    b.disabled = false;
  });

  $("rec-day").value = day(Date.now());
  load().then(() => segs.length && open(segs.length - 1, 0, false));
})();
