// The ship data cards over a picture, shared by the Live page, the stations, the recordings and exported players.
// ShipCards.render(el, view, header, on) draws what vg360-nmea's View says; a missing reading reads NO DATA.
const ShipCards = (() => {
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
      heading: v("heading", point), speed: v(s.speed === "water" ? "stw" : "sog", (x) => x.toFixed(1) + " kn"),
      pressure: v("pressure", (x) => x.toFixed(1) + " hPa"), temp: v("air_temp", (x) => x.toFixed(1) + " °C"),
    };
  }
  const put = (e, t) => { if (e.textContent !== t) e.textContent = t; };
  // el: holds .ship (and perhaps .stage); s: a view; o: the header names and camera status; on: whether to show them
  function render(el, s, o, on = true) {
    const box = el.querySelector(".ship");
    if (!box) return;
    box.hidden = !(s || o) || !on;
    const stage = box.closest(".stage");
    stage?.classList.toggle("osd", !box.hidden);
    if (!s && !o) return;
    if (!box.firstChild) box.innerHTML = SHELL; // fixed markup; every reading and name goes in as text
    box.classList.remove("old");
    const top = box.querySelector(".top"), foot = box.querySelector(".foot");
    top.hidden = !o;
    foot.hidden = !o || !o.status;
    stage?.classList.toggle("named", !box.hidden && !!o);
    if (o) { put(top.children[0], o.maker || ""); put(top.children[1], o.model || ""); put(top.children[2], o.badge || "LIVE"); top.children[2].classList.toggle("rec", !!o.badge); put(top.children[3], "Camera ID: " + o.label); }
    box.querySelectorAll(".col").forEach((c) => { c.hidden = !s; });
    const r = { ...(s ? readings(s) : {}), ...(o ? { zoom: o.zoom, preset: o.preset, ir: o.ir } : {}) };
    box.querySelectorAll("[data-v]").forEach((b) => {
      const t = r[b.dataset.v];
      put(b, t == null ? "NO DATA" : t);
      b.classList.toggle("nd", t == null);
    });
    if (!s) return;
    box.querySelectorAll('[data-card="D"] h4 span').forEach((e) => put(e, s.wind === "true" ? "True wind" : "Wind on deck"));
    put(box.querySelector('[data-v="speed"]').previousElementSibling, s.speed === "water" ? "Water speed" : "Speed");
    for (const k of ["roll", "heading"]) {
      const g = box.querySelector(`[data-ic=${k}] [data-turn]`);
      g.setAttribute("transform", `rotate(${s[k] ? s[k].v : 0} 24 ${k === "roll" ? 32 : 24})`);
    }
  }
  return { render };
})();
