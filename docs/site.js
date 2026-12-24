"use strict";
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const calm = matchMedia("(prefers-reduced-motion: reduce)");

/* ------------------------------------------------------------ menu, theme */
{
  const nav = $(".nav"), btn = $(".menu-btn"), icon = $("use", btn);
  const set = (open) => {
    nav.classList.toggle("open", open);
    btn.setAttribute("aria-expanded", open);
    icon.setAttribute("href", open ? "#i-x" : "#i-menu");
  };
  btn.addEventListener("click", () => set(!nav.classList.contains("open")));
  nav.addEventListener("click", (e) => e.target.closest("a") && set(false));
  addEventListener("keydown", (e) => {
    if (e.key === "Escape" && nav.classList.contains("open")) { set(false); btn.focus(); }
  });

  const themes = $(".themes"), alt = $("[data-shot=dark]").alt;
  $$(".seg button").forEach((b) => b.addEventListener("click", () => {
    themes.dataset.shown = b.dataset.theme;
    $$(".seg button").forEach((x) => x.setAttribute("aria-pressed", x === b));
    $$("[data-shot]").forEach((img) => {
      const on = img.dataset.shot === b.dataset.theme;
      img.alt = on ? alt : "";
      img.toggleAttribute("aria-hidden", !on);
      if (!on) img.setAttribute("aria-hidden", "true");
    });
  }));

  // A quiet waveform under the recording clips.
  let d = "";
  for (let x = 2; x < 400; x += 6) {
    const h = 3 + 15 * Math.abs(Math.sin(x * 0.043) * Math.cos(x * 0.171 + 1));
    d += `M${x} ${20 - h}V${20 + h}`;
  }
  $("[data-wave]").setAttribute("d", d);
}

/* --------------------------------------------------------------- download */
// Every link already goes to the latest release; this makes it one click.
(async () => {
  try {
    const r = await fetch("https://api.github.com/repos/amrutgawade/PrismDesk/releases/latest");
    if (!r.ok) return;
    const { tag_name, assets } = await r.json();
    const version = String(tag_name).replace(/^v/, "");
    if (!/^[\d.]+$/.test(version)) return;
    for (const [kind, end] of [["setup", "setup.exe"], ["portable", ".zip"]]) {
      const a = assets.find((x) => x.name.endsWith(end));
      if (!a || !a.browser_download_url.startsWith("https://github.com/amrutgawade/PrismDesk/")) continue;
      $$(`[data-get=${kind}]`).forEach((el) => (el.href = a.browser_download_url));
      $(`[data-size=${kind}]`).textContent = `${(a.size / 1048576).toFixed(1)} MB ${end.slice(end.lastIndexOf("."))}`;
    }
    $("[data-release]").textContent = `Version ${version} for Windows 10 or 11, 64-bit.`;
    $("[data-release-long]").textContent = `Version ${version}. Free, open source and MIT licensed.`;
  } catch { /* offline or rate-limited: the plain links still work */ }
})();

// An .exe is no use on the phone someone is reading this on.
if (/Android|iPhone|iPad/i.test(navigator.userAgent) && navigator.share) {
  const b = $(".hero [data-get=setup]");
  b.removeAttribute("data-get");
  b.href = location.href;
  $("use", b).setAttribute("href", "#i-share");
  $("span", b).textContent = "Send the link to your PC";
  b.addEventListener("click", (e) => {
    e.preventDefault();
    navigator.share({ title: document.title, url: location.origin + location.pathname }).catch(() => {});
  });
}

/* ------------------------------------------------------------------- demo */
{
  const demo = $("[data-demo]"), live = $("[data-live]", demo), glass = $("[data-clone]", demo);
  const stage = $(".stage", demo), win = $(".win", demo);
  const at = (s) => $(s, live);
  const key = (k) => $(`[data-key=${k}]`, demo);
  const input = at(".compose input"), chat = at("[data-chat]");

  /* The phone is a copy of the live screen, refreshed after every change. */
  let queued = false;
  const sync = () => {
    queued = false;
    const copy = live.cloneNode(true);
    copy.removeAttribute("data-live");
    $(".compose input", copy).setAttribute("value", input.value);
    glass.replaceChildren(copy);
  };
  const changed = () => { if (!queued) { queued = true; requestAnimationFrame(sync); } };
  new MutationObserver(changed).observe(live, { subtree: true, childList: true, characterData: true, attributes: true });
  input.addEventListener("input", changed);

  const pulse = $(".pulse", demo);
  const replay = (el) => { el.classList.remove("go"); void el.getBoundingClientRect(); el.classList.add("go"); };
  let toastTimer;
  const toast = (text) => {
    const t = $("[data-toast]", demo);
    t.textContent = text; t.classList.add("on");
    clearTimeout(toastTimer); toastTimer = setTimeout(() => t.classList.remove("on"), 1900);
  };

  /* Clock */
  const tick = () => {
    const now = new Date();
    const time = now.toLocaleTimeString([], { hour: "numeric", minute: "2-digit", hour12: false });
    $$("[data-time]", live).forEach((e) => { if (e.textContent !== time) e.textContent = time; });
    const date = now.toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" });
    if (at("[data-date]").textContent !== date) at("[data-date]").textContent = date;
  };
  tick(); setInterval(tick, 5000);

  /* Apps */
  const APPS = { messages: ["Messages", "#2563eb", "message"], music: ["Music", "#db2777", "music"], calc: ["Calculator", "#ea580c", "calc"], timer: ["Stopwatch", "#0f766e", "timer"] };
  let used = [];
  const open = (app) => {
    if (APPS[app]) used = [app, ...used.filter((a) => a !== app)].slice(0, 3);
    if (app === "recents") {
      at("[data-cards]").innerHTML = used.length
        ? used.map((a) => `<button type="button" data-open="${a}"><i style="--c:${APPS[a][1]}"><svg class="ic"><use href="#i-${APPS[a][2]}"/></svg></i>${APPS[a][0]}</button>`).join("")
        : "<p>No recent apps</p>";
    }
    live.dataset.app = app;
    $$("[data-view]", live).forEach((v) => (v.hidden = v.dataset.view !== app));
  };

  /* Messages */
  const REPLIES = ["Perfect, see you soon", "Sounds good", "Nice, thanks!"];
  let replies = 0;
  const say = (text, me) => {
    const p = document.createElement("p");
    if (me) p.className = "me";
    p.textContent = text; chat.append(p);
    while (chat.children.length > 14) chat.firstElementChild.remove();
  };
  const send = () => {
    const text = input.value.trim();
    if (!text) return;
    say(text, true); input.value = "";
    setTimeout(() => say(REPLIES[replies++ % REPLIES.length]), 1000);
  };
  at("[data-compose]").addEventListener("submit", (e) => { e.preventDefault(); send(); });

  // On a touch screen the real keyboard would cover the demo, so it types itself.
  let typing = 0;
  const type = async (text) => {
    const id = ++typing;
    for (let i = 1; i <= text.length; i++) {
      if (id !== typing) return;
      input.value = text.slice(0, i); changed();
      await new Promise((r) => setTimeout(r, 55));
    }
  };
  if (matchMedia("(pointer: coarse)").matches) {
    input.readOnly = true;
    $("[data-hint]", demo).innerHTML = "Tap in the window. <br>The phone follows.";
    input.addEventListener("click", () => { if (!input.value) type(["On my way", "Anything else?", "Got it"][replies % 3]); });
  }

  /* Music */
  const TRACKS = [["Glass Hour", "Low Meridian"], ["Tide Table", "Ana Ferro"], ["Late Copper", "The Fourth Room"]];
  let track = 0, playing = false, progress = 32;
  const bar = at("[data-progress]");
  const setPlaying = (on) => {
    playing = on;
    $("use", at("[data-play]")).setAttribute("href", on ? "#i-pause" : "#i-play");
    at("[data-play]").setAttribute("aria-label", on ? "Pause" : "Play");
  };
  const skip = (n) => {
    track = (track + n + TRACKS.length) % TRACKS.length; progress = 0;
    at("[data-track]").textContent = TRACKS[track][0]; at("[data-artist]").textContent = TRACKS[track][1];
    at("[data-art]").dataset.art = track; bar.style.width = "0%";
  };
  setInterval(() => { if (playing && !document.hidden) { progress += 0.5; if (progress > 100) skip(1); bar.style.width = progress + "%"; } }, 1000);

  /* Calculator */
  const pad = at("[data-pad]"), out = at("[data-out]");
  "C ± % ÷ 7 8 9 × 4 5 6 − 1 2 3 + 0 . ⌫ =".split(" ").forEach((k) => {
    const b = document.createElement("button");
    b.type = "button"; b.textContent = k; b.dataset.calc = k;
    if ("÷×−+C±%".includes(k)) b.className = "op";
    if (k === "=") b.className = "eq";
    if (k === "⌫") b.setAttribute("aria-label", "Delete");
    pad.append(b);
  });
  let left = null, op = null, fresh = true;
  const calc = (k) => {
    let v = out.textContent;
    const show = (n) => { out.textContent = Number.isFinite(n) ? String(+n.toPrecision(8)).slice(0, 10) : "Error"; };
    if (/[\d.]/.test(k)) {
      if (fresh || v === "Error") v = k === "." ? "0" : "";
      if ((k === "." && v.includes(".")) || v.length > 7) return;
      out.textContent = v === "0" && k !== "." ? k : v + k; fresh = false;
    } else if (k === "C") { left = op = null; fresh = true; out.textContent = "0"; }
    else if (k === "⌫") { out.textContent = fresh || v.length < 2 ? "0" : v.slice(0, -1); }
    else if (k === "±") show(-v);
    else if (k === "%") show(v / 100);
    else {
      if (op && !fresh) { left = { "÷": left / v, "×": left * v, "−": left - v, "+": left + +v }[op]; show(left); } else left = +v;
      op = k === "=" ? null : k; fresh = true;
    }
  };

  /* Stopwatch */
  let started = 0, kept = 0, watch;
  const drawWatch = () => {
    const t = kept + (started ? performance.now() - started : 0);
    const two = (n) => String(Math.floor(n)).padStart(2, "0");
    at("[data-watch]").textContent = `${two(t / 60000 % 100)}:${two(t / 1000 % 60)}.${Math.floor(t / 100 % 10)}`;
  };
  const toggleWatch = () => {
    if (started) { kept += performance.now() - started; started = 0; clearInterval(watch); } else { started = performance.now(); watch = setInterval(drawWatch, 100); }
    at("[data-start]").textContent = started ? "Stop" : "Start"; drawWatch();
  };

  live.addEventListener("click", (e) => {
    const b = e.target.closest("button"); if (!b) return;
    const d = b.dataset;
    if (d.open) open(d.open);
    else if (d.skip) skip(+d.skip);
    else if ("play" in d) setPlaying(!playing);
    else if (d.calc) calc(d.calc);
    else if ("start" in d) toggleWatch();
    else if ("reset" in d) { kept = 0; if (started) started = performance.now(); drawWatch(); }
  });

  /* Touches: the same finger in the same place on both screens. */
  const finger = document.createElement("i"); finger.className = "touch";
  const place = (x, y) => {
    const r = live.getBoundingClientRect();
    finger.style.left = ((x - r.left) / r.width * 100).toFixed(1) + "%"; finger.style.top = ((y - r.top) / r.height * 100).toFixed(1) + "%";
  };
  let lift;
  const press = (x, y) => { clearTimeout(lift); place(x, y); live.append(finger); replay(pulse); };
  const release = () => { clearTimeout(lift); lift = setTimeout(() => finger.remove(), 140); };
  live.addEventListener("pointerdown", (e) => { if (e.button === 0) press(e.clientX, e.clientY); });
  live.addEventListener("pointermove", (e) => { if (e.buttons & 1 && finger.isConnected) place(e.clientX, e.clientY); });
  addEventListener("pointerup", release); addEventListener("pointercancel", release);

  /* Toolbar */
  const goBack = () => live.dataset.app !== "home" && open("home");
  let level = 60, volTimer, recStart = 0, recTimer;
  const volume = (by) => {
    level = Math.max(0, Math.min(100, level + by));
    const v = at("[data-volume]"); v.hidden = false; $("i", v).style.height = level + "%";
    clearTimeout(volTimer); volTimer = setTimeout(() => (v.hidden = true), 1300);
  };
  const toggle = (k) => { const b = key(k), on = b.getAttribute("aria-pressed") !== "true"; b.setAttribute("aria-pressed", on); return on; };
  const clock = (s) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  const KEYS = {
    back: goBack, home: () => open("home"), recents: () => open("recents"),
    up: () => volume(10), down: () => volume(-10),
    rotate() {
      stage.style.opacity = 0;
      setTimeout(() => {
        demo.classList.toggle("land"); stage.style.opacity = "";
        if (recStart) toast("New file for the new shape");
      }, calm.matches ? 0 : 160);
    },
    screen() { const off = toggle("screen"); demo.classList.toggle("off", off); toast(off ? "Phone screen off. Mirroring continues." : "Phone screen on"); },
    shot() { replay($("[data-flash]", demo)); toast("Screenshot saved"); },
    record() {
      const on = toggle("record"), pill = $("[data-rec]", demo);
      pill.hidden = !on; clearInterval(recTimer);
      if (on) { recStart = Date.now(); $("span", pill).textContent = "0:00"; recTimer = setInterval(() => ($("span", pill).textContent = clock(Math.floor((Date.now() - recStart) / 1000))), 500); }
      else { recStart = 0; toast("Recording saved"); }
    },
    mute() { toast(toggle("mute") ? "Muted on this PC" : "Sound on"); },
  };
  $(".bar", demo).addEventListener("click", (e) => {
    const b = e.target.closest("[data-key]"); if (!b) return;
    replay(pulse); KEYS[b.dataset.key]();
  });
  live.addEventListener("contextmenu", (e) => { e.preventDefault(); replay(pulse); goBack(); });
  live.addEventListener("auxclick", (e) => { if (e.button === 1) { e.preventDefault(); open("home"); } });

  /* Once, on arrival: a pointer shows what the window does. Any input stops it. */
  const ghost = $("[data-ghost]", demo);
  let touring = false, met = false;
  const stop = () => { met = true; if (touring) { touring = false; typing++; ghost.style.opacity = 0; release(); } };
  for (const ev of ["pointerdown", "pointermove", "keydown"]) win.addEventListener(ev, (e) => e.isTrusted && stop(), { passive: true });
  const wait = (ms) => new Promise((ok, no) => setTimeout(() => (touring ? ok() : no()), ms));
  const point = async (el, tap = true) => {
    const r = el.getBoundingClientRect(), o = demo.getBoundingClientRect();
    const x = r.left + r.width / 2, y = r.top + r.height / 2;
    ghost.style.transform = `translate(${x - o.left - 5}px,${y - o.top - 3}px)`;
    await wait(650);
    if (tap) { press(x, y); await wait(110); release(); }
  };
  const tour = async () => {
    touring = true;
    const r = win.getBoundingClientRect(), o = demo.getBoundingClientRect();
    ghost.style.transform = `translate(${r.left - o.left + r.width * 0.6}px,${r.top - o.top + r.height * 0.45}px)`;
    ghost.style.opacity = 1;
    try {
      await wait(350);
      await point($("[data-open=messages]", live)); open("messages");
      await wait(300);
      await point(input); await type("On my way");
      await wait(120);
      await point($(".compose button", live)); send();
      await wait(500);
    } catch { /* interrupted */ }
    touring = false; ghost.style.opacity = 0;
  };
  sync();
  if (!calm.matches && !new URLSearchParams(location.search).has("still")) {
    const seen = new IntersectionObserver(([e]) => {
      if (!e.isIntersecting) return;
      seen.disconnect(); setTimeout(() => met || tour(), 900);
    }, { threshold: 0.6 });
    seen.observe(win);
  }

  // For making the page's own pictures: ?still=messages
  const still = new URLSearchParams(location.search).get("still");
  if (still && live.querySelector(`[data-view="${CSS.escape(still)}"]`)) open(still);
}
