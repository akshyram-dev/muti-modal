// VisionGuard360 live console (from dhaneshkk/test_clifford, Apache-2.0): subscribes to /api/live/events
// (server-sent events) and updates each camera tile (latest JPEG + detection overlay) and the live alert
// feed. No framework. muti-modal additions: fire/smoke tiles, forklifts, fused PPE, guard label.
(() => {
  const st = document.getElementById("live-state");
  const feed = document.getElementById("live-alerts");
  const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
  const tiles = {};
  document.querySelectorAll("[data-cam]").forEach((el) => (tiles[el.dataset.cam] = el));

  // calibration health: pill + (when NEEDS_ASSISTANCE) detail and next step; text only, never innerHTML
  function health(cam, h) {
    if (!h) return;
    document.querySelectorAll("[data-health-cam]").forEach((el) => {
      if (el.dataset.healthCam !== cam) return;
      let pill = el.querySelector("[data-health-pill]");
      if (!pill) { pill = document.createElement("span"); pill.setAttribute("data-health-pill", ""); el.prepend(pill); }
      pill.className = "pill " + (h.health === "OK" ? "ok" : h.health === "AUTO_CORRECTING" ? "warn" : "bad");
      pill.textContent = h.health + (h.reason ? " · " + h.reason : "");
      let note = el.querySelector("[data-health-note]");
      if (h.health === "NEEDS_ASSISTANCE") {
        if (!note) { note = document.createElement("div"); note.className = "note"; note.setAttribute("data-health-note", ""); el.append(note); }
        note.textContent = (h.detail || "") + " Next step: " + (h.next_step || "");
      } else if (note) note.remove();
    });
  }

  // Ship data over the video: the readings that belong to this frame (vg360-nmea). A missing one reads NO DATA.
  const shown = {}; // camera -> when its last frame came
  const p3 = (a) => String(Math.round(a) % 360).padStart(3, "0") + "°";
  const sg = (x, d) => (Number(x.toFixed(d)) < 0 ? "-" : "+") + Math.abs(x).toFixed(d);
  const POINTS = "N NNE NE ENE E ESE SE SSE S SSW SW WSW W WNW NW NNW".split(" ");
  const point = (a) => `${p3(a)} (${POINTS[Math.round(a / 22.5) % 16]})`;
  const dm = (v, plus, minus) => { // 18° 56.123′ N
    const t = Math.round(Math.abs(v) * 60000);
    return `${String(Math.floor(t / 60000)).padStart(2, "0")}° ${((t % 60000) / 1000).toFixed(3).padStart(6, "0")}′ ${v < 0 ? minus : plus}`;
  };
  // line drawings, 48 x 48; [data-turn] is rotated by a reading
  const ICON = {
    date: '<rect x="8" y="10" width="32" height="30" rx="3"/><path d="M8 19h32M16 6v8M32 6v8M15 26h4M22 26h4M29 26h4M15 33h4M22 33h4"/>',
    clock: '<circle cx="24" cy="24" r="17"/><path d="M24 13v11l8 5"/>',
    pin: '<path d="M24 41C15 30 12 25 12 19a12 12 0 0 1 24 0c0 6-3 11-12 22z"/><circle cx="24" cy="19" r="4.5"/>',
    roll: '<g data-turn><path d="M7 26h34l-7 13H14zM15 26v-8h18v8M24 18V7M19 11h10"/></g><path d="M5 44q5-4 9.500 0t9.500 0 9.500 0 9.500 0"/>',
    yaw: '<g data-turn><path d="M24 7q8 8 8 17v14H16V24q0-9 8-17zM20 28h8"/></g><path d="M6 27a19 19 0 0 0 8 14M42 27a19 19 0 0 1-8 14M8 41h6v-6M40 41h-6v-6"/>',
    wind: '<path d="M8 6v37M8 9l31 5v9L8 28M18 10.600v15.800M28 12.200v12.600"/>',
    heading: '<circle cx="24" cy="24" r="19"/><path d="M24 5v5M24 38v5M5 24h5M38 24h5"/><g data-turn><path d="M24 11l5 15h-10z" fill="currentColor"/><path d="M24 26v9"/></g>',
    temp: '<path d="M20 28V10a4 4 0 0 1 8 0v18a8 8 0 1 1-8 0z"/><circle cx="24" cy="34" r="3.500" fill="currentColor"/><path d="M24 31V17"/>',
  };
  const icon = (k) => `<svg class="ic" data-ic="${k}" viewBox="0 0 48 48" aria-hidden="true">${ICON[k]}</svg>`;
  // the six cards: letter, title, side, rows of [icon, label, reading]
  const CARDS = [
    ["A", "Date & GPS time|GPS time", "l", [["date", "", "date"], ["clock", "", "time"], ["pin", "", "lat"], ["", "", "lon"]]],
    ["B", "Roll & pitch", "l", [["roll", "Roll", "roll"], ["", "Pitch", "pitch"]]],
    ["C", "Yaw & heave", "l", [["yaw", "Yaw", "yaw"], ["", "Heave", "heave"]]],
    ["D", "Wind on deck", "l", [["wind", "Speed", "wspeed"], ["", "Direction", "wdir"]]],
    ["E", "Ship’s heading & speed|Heading, speed", "r", [["heading", "Heading", "heading"], ["", "Speed", "speed"]]],
    ["F", "Pressure & temperature|Pressure, air", "r", [["temp", "Pressure", "pressure"], ["", "Temperature", "temp"]]],
  ];
  const col = (side) => `<div class="col ${side}">` + CARDS.filter((c) => c[2] === side).map(([n, title, , rows]) =>
    `<section class="sc" data-card="${n}"><h4><i>${n}</i><span class="f">${title.split("|")[0]}</span><span class="s">${title.split("|").pop()}</span></h4>` + rows.map(([ic, label, k]) =>
      `<p>${ic ? icon(ic) : ""}${label ? `<span class="k">${label}</span>` : ""}<b data-v="${k}"></b></p>`).join("") + "</section>").join("") + "</div>";
  const SHELL = '<div class="top"><span class="mk"></span><span class="md"></span><span class="on">LIVE</span><span class="lb"></span></div>' + col("l") + col("r") +
    '<div class="foot"><span>Optical zoom: <b data-v="zoom"></b></span><span>Preset: <b data-v="preset"></b><em></em>IR mode: <b data-v="ir"></b></span></div>';
  function readings(s) {
    const v = (k, f) => (s[k] ? f(s[k].v) : null);
    const pad = (n) => String(n).padStart(2, "0");
    // the site's clock: shift, then read the UTC fields, so the viewer's own time zone never matters
    const u = s.utc_ms == null ? null : new Date(s.utc_ms + s.utc_offset_min * 60000);
    const real = s.wind === "true";
    return {
      date: u && `${pad(u.getUTCDate())}-${pad(u.getUTCMonth() + 1)}-${u.getUTCFullYear()}`,
      time: u && `${pad(u.getUTCHours())}:${pad(u.getUTCMinutes())}:${pad(u.getUTCSeconds())} (${s.clock})`,
      lat: v("lat", (x) => dm(x, "N", "S")), lon: v("lon", (x) => dm(x, "E", "W")),
      roll: v("roll", (x) => sg(x, 1) + "°"), pitch: v("pitch", (x) => sg(x, 1) + "°"),
      yaw: v("yaw", (x) => s.yaw_style === "signed" ? sg(x, 1) + "°"
        : (Math.round((((x % 360) + 360) % 360) * 10) / 10 % 360).toFixed(1).padStart(5, "0") + "°"),
      heave: v("heave", (x) => sg(x, 1) + " m"),
      wspeed: v(real ? "true_wind_speed" : "rel_wind_speed", (x) => x.toFixed(1) + " kn"),
      wdir: s.wind_from && (real || s.wind_dir === "compass" ? point(s.wind_from.v)
        : s.wind_from.v <= 180 ? p3(s.wind_from.v) + " STBD" : p3(360 - s.wind_from.v) + " PORT"),
      heading: v("heading", point), speed: v("sog", (x) => x.toFixed(1) + " kn"),
      pressure: v("pressure", (x) => x.toFixed(1) + " hPa"), temp: v("air_temp", (x) => x.toFixed(1) + " °C"),
    };
  }
  const showBox = document.getElementById("ship-show");
  const wanted = () => !showBox || showBox.checked;
  const put = (e, t) => { if (e.textContent !== t) e.textContent = t; };
  function ship(el, s, o) {
    const box = el.querySelector(".ship");
    if (!box) return;
    box.hidden = !(s || o) || !wanted();
    el.querySelector(".stage")?.classList.toggle("osd", !box.hidden);
    if (!s && !o) return;
    if (!box.firstChild) box.innerHTML = SHELL; // fixed markup; every reading and name goes in as text
    box.classList.remove("old");
    const top = box.querySelector(".top"), foot = box.querySelector(".foot");
    top.hidden = !o;
    foot.hidden = !o || !o.status;
    el.querySelector(".stage")?.classList.toggle("named", !box.hidden && !!o);
    if (o) { put(top.children[0], o.maker || ""); put(top.children[1], o.model || ""); put(top.children[3], "Camera ID: " + o.label); }
    box.querySelectorAll(".col").forEach((c) => { c.hidden = !s; });
    const r = { ...(s ? readings(s) : {}), ...(o ? { zoom: o.zoom, preset: o.preset, ir: o.ir } : {}) };
    box.querySelectorAll("[data-v]").forEach((b) => {
      const t = r[b.dataset.v];
      put(b, t == null ? "NO DATA" : t);
      b.classList.toggle("nd", t == null);
    });
    if (!s) return;
    box.querySelectorAll('[data-card="D"] h4 span').forEach((e) => put(e, s.wind === "true" ? "True wind" : "Wind on deck"));
    for (const k of ["roll", "heading"]) {
      const g = box.querySelector(`[data-ic=${k}] [data-turn]`);
      g.setAttribute("transform", `rotate(${s[k] ? s[k].v : 0} 24 ${k === "roll" ? 32 : 24})`);
    }
  }
  if (showBox) {
    try { showBox.checked = localStorage.getItem("vg360-ship") !== "off"; } catch (_) { /* no storage */ }
    showBox.addEventListener("change", () => {
      try { localStorage.setItem("vg360-ship", showBox.checked ? "on" : "off"); } catch (_) { /* no storage */ }
      Object.values(tiles).forEach((el) => { const b = el.querySelector(".ship"); if (!b) return; b.hidden = !showBox.checked || !b.children.length; const g = el.querySelector(".stage"); g?.classList.toggle("osd", !b.hidden); g?.classList.toggle("named", !b.hidden && !b.querySelector(".top")?.hidden); });
    });
    const list = document.getElementById("ship-links");
    const links = () => fetch("/api/ship").then((r) => r.json()).then((d) => {
      list.replaceChildren(...d.links.map((l) => {
        const li = document.createElement("li");
        li.textContent = `${l.name} (${l.source}): ${l.error ? l.error :
          l.last_sentence_s == null ? "nothing received yet" : `last sentence ${l.last_sentence_s.toFixed(1)} s ago`}` +
          ` · ${l.received} received, ${l.rejected} rejected`;
        if (l.last_rejected) li.title = "last rejected: " + l.last_rejected;
        return li;
      }));
    }).catch(() => { list.textContent = "link status not available"; });
    links();
    setInterval(links, 2000);
  }
  document.querySelectorAll(".stage .fs").forEach((b) => {
    if (!document.fullscreenEnabled) { b.hidden = true; return; }
    b.addEventListener("click", () => (document.fullscreenElement ? document.exitFullscreen() : b.closest(".stage").requestFullscreen()).catch(() => {}));
  });
  // a picture that stopped keeps its readings, but must not pass for the present
  setInterval(() => {
    for (const [cam, el] of Object.entries(tiles)) {
      const b = el.querySelector(".ship");
      if (b && shown[cam] && performance.now() - shown[cam] > 5000) b.classList.add("old");
    }
  }, 1000);

  function frame(m) {
    if (m.latest && m.health) health(m.latest.camera, m.health);
    const l = m.latest; if (!l) return;
    const el = tiles[l.camera]; if (!el) return;
    const img = el.querySelector("img.lv");
    img.src = `/api/live/${encodeURIComponent(l.camera)}/frame.jpg?t=${l.t}`;
    shown[l.camera] = performance.now();
    ship(el, l.ship, l.osd);
    const svg = el.querySelector("svg.ov");
    let g = "";
    if (l.ref_box && l.mode !== "Aligned") g += `<polygon class="refbox" points="${l.ref_box.map((p) => p.join(",")).join(" ")}"/>`;
    const sw = Math.max(1.5, svg.viewBox.baseVal.width / 500);
    for (const t of l.tiles || []) {
      const [x1, y1, x2, y2] = t.box;
      g += `<rect class="tile ${esc(t.cls)} ${esc(t.state)}" x="${x1}" y="${y1}" width="${x2 - x1}" height="${y2 - y1}"/>`;
    }
    for (const p of l.people) {
      const [x1, y1, x2, y2] = p.box;
      const person = !p.cls || p.cls === "Person";
      const cls = !person ? "pb fork" : p.down ? "pb down" : (p.inside && p.inside.length ? "pb in" :
                  (p.fused === "no" || (p.fused == null && p.helmet != null && p.helmet < 0.5) ? "pb noppe" : "pb"));
      const ppe = person && p.fused ? `helmet ${p.fused}` + (p.vest ? ` · vest ${p.vest}` : "") :
                  (person && p.helmet != null ? `helmet ${(p.helmet * 100).toFixed(0)}%` : "");
      const tag = [p.track != null ? `${p.track}` : "", p.down ? "DOWN" : "", (p.inside || []).join(" "), ppe,
                   p.deck_m ? `(${p.deck_m[0].toFixed(1)}, ${p.deck_m[1].toFixed(1)}) m` : ""].filter(Boolean).join(" · ");
      g += `<rect class="${cls}" style="stroke-width:${sw}" x="${x1}" y="${y1}" width="${x2 - x1}" height="${y2 - y1}"/><text class="pt" style="font-size:${sw * 7}px" x="${x1}" y="${Math.max(14, y1 - 5)}">${esc(tag)}</text>`;
    }
    svg.innerHTML = g;
    el.querySelector(".stat").textContent =
      `${m.fps.toFixed(1)} fps · ${l.ms.toFixed(0)} ms · ${l.people.length} tracked${l.mode ? " · " + l.mode : ""}${l.status !== "Ok" ? " · guard " + (l.guard_label || l.status) : ""}` +
      (l.calibrating ? " · capturing guard reference" : "") + (l.height_m != null ? ` · h ${l.height_m.toFixed(1)} m` : "") +
      ((l.guidance || []).length ? " · " + l.guidance.join(" · ") : "");
  }

  function alert(a) {
    if (!feed) return;
    const li = document.createElement("li");
    li.className = a.armed ? "armed" : "shadow";
    li.innerHTML = `<span class="t">${a.t.toFixed(1)}s</span><span class="chip r">${esc(a.rule)}</span>` +
      `<span class="who">${esc(a.camera)} ${esc(a.track)} — ${esc(a.kind)} ${esc(a.alert)}</span>` +
      `<span class="pill ${a.armed ? "bad" : "warn"}">${a.armed ? "armed" : "shadow"}</span>` +
      (a.incident && a.snapshot_sha256 ? `<span class="snap"><a href="/api/evidence/${encodeURIComponent(a.incident)}/snapshot.jpg" target="_blank">snapshot</a> <code>${esc(a.snapshot_sha256.slice(0, 10))}</code></span>` : "");
    feed.prepend(li);
    while (feed.children.length > 40) feed.lastChild.remove();
  }

  const es = new EventSource("/api/live/events");
  es.addEventListener("hello", (e) => {
    const s = JSON.parse(e.data);
    if (st) { st.textContent = s.cameras.length ? "streaming" : "idle"; st.className = "pill " + (s.cameras.length ? "ok" : "warn"); }
    if (feed) { feed.innerHTML = ""; s.alerts.slice().reverse().forEach(alert); }
    s.cameras.forEach((c) => { health(c.id, c.health); if (c.latest) frame(c); });
  });
  es.addEventListener("frame", (e) => frame(JSON.parse(e.data)));
  es.addEventListener("alert", (e) => alert(JSON.parse(e.data)));
  es.onerror = () => { if (st) { st.textContent = "reconnecting…"; st.className = "pill warn"; } };

  const form = document.getElementById("signals");
  if (form) form.addEventListener("change", () => {
    const active = form.elements["pipe-handling"].checked ? ["pipe-handling"] : [];
    fetch("/api/signals", { method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ suspended_load: form.elements["suspended_load"].checked, active }) });
  });
})();
