// A viewing station (Bridge, Landing Safety Officer): one camera at a time over the whole screen, with its ship data.
// Each station is its own connection: what one shows never affects another.
(() => {
  const root = document.getElementById("station"), img = root.querySelector("img"), lost = root.querySelector(".lost");
  const tabs = [...root.querySelectorAll("[data-cam]")], KEY = "vg360-station-" + root.dataset.name;
  let cam = tabs[0]?.dataset.cam, came = performance.now(), when = null, busy = false, next = null;
  const pick = (c) => {
    cam = c; came = performance.now(); when = null; img.removeAttribute("src"); root.dataset.on = c;
    tabs.forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.cam === c)));
    ShipCards.render(root, null, null);
    try { localStorage.setItem(KEY, c); } catch (_) { /* no storage */ }
  };
  tabs.forEach((b) => b.addEventListener("click", () => pick(b.dataset.cam)));
  let saved = null;
  try { saved = localStorage.getItem(KEY); } catch (_) { /* no storage */ }
  if (tabs.some((b) => b.dataset.cam === saved)) cam = saved;
  if (cam) pick(cam);

  // the picture and its cards change together, once the picture has come; frames that come meanwhile are skipped
  function show(l) {
    if (busy) { next = l; return; }
    busy = true;
    const p = new Image();
    const done = (ok) => {
      busy = false;
      if (ok && l.camera === cam) { img.src = p.src; ShipCards.render(root, l.ship, l.osd || { label: l.camera }); came = performance.now(); when = new Date(); }
      if (next) { const n = next; next = null; show(n); }
    };
    p.onload = () => done(true);
    p.onerror = () => done(false);
    p.src = `/api/live/${encodeURIComponent(l.camera)}/frame.jpg?t=${l.t}`;
  }
  let es;
  function connect() {
    es = new EventSource("/api/live/events");
    es.addEventListener("frame", (e) => { const l = JSON.parse(e.data).latest; if (l && l.camera === cam) show(l); });
  }
  connect();
  setInterval(() => {
    const s = (performance.now() - came) / 1000;
    lost.hidden = s < 2;
    if (s >= 2) lost.textContent = when ? `NO PICTURE for ${Math.floor(s)} s. What you see is from ${when.toLocaleTimeString()}` : `No picture from ${cam} yet`;
    root.querySelector(".ship").classList.toggle("old", s >= 5);
    // refused (signed out, server restarted): the page itself asks for a sign-in when that is needed
    if (es.readyState === EventSource.CLOSED) fetch(location.href, { cache: "no-store" }).then((r) => (r.redirected ? location.assign(r.url) : r.ok && location.reload())).catch(() => {});
  }, 1000);
  const full = root.querySelector(".fs");
  if (!document.fullscreenEnabled) full.hidden = true;
  full.addEventListener("click", () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen()).catch(() => {}));
  const awake = () => navigator.wakeLock?.request("screen").catch(() => {});
  document.addEventListener("visibilitychange", () => document.visibilityState === "visible" && awake());
  awake();
})();
