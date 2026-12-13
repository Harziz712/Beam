// Beam for Windows: the Grab tab. Paste a link → preview → grab with yt-dlp →
// saved to Downloads\Beam, with one tap to Beam it to the phone.
// Uses el(), size(), toast(), call(), state and reachable() from app.js.
"use strict";

const G = {
  stage: "idle",     // idle | reading | scanning | preview | downloading | stashing | done | error
  link: "",
  site: null,
  quality: "hd",
  job: null,
  info: null,
  saved: null,       // path of the last grabbed file
  setup: false,
  anyLink: false,    // test builds only: accept links from other sites
};
const SITES = ["instagram", "tiktok", "x", "threads", "facebook"];
const SPARK = ["#FFB020", "#FF6B4A", "#8B5CF6", "#22D3EE"];

// ---------------------------------------------------------------- tabs

function showTab(name) {
  const grab = name === "grab";
  $("tab-devices").setAttribute("aria-selected", String(!grab));
  $("tab-grab").setAttribute("aria-selected", String(grab));
  $("view-devices").hidden = grab;
  $("view-grab").hidden = !grab;
  if (grab) {
    if (!G.setup) prepare();
    renderRecent();
    if (G.stage === "idle") $("g-link").focus();
  }
}
$("tab-devices").addEventListener("click", () => showTab("devices"));
$("tab-grab").addEventListener("click", () => showTab("grab"));

/** Fetch yt-dlp in the background the first time, so the first grab isn't slow. */
function prepare() {
  G.setup = true;
  const note = $("g-setup");
  const old = note.textContent;
  const slow = setTimeout(() => (note.textContent = "Setting up Grab (first time only)…"), 600);
  invoke("grab_setup")
    .then((any) => { G.anyLink = !!any; note.textContent = old; })
    .catch((e) => (note.textContent = String(e)))
    .finally(() => clearTimeout(slow));
}

// --------------------------------------------------------------- helpers

function siteOf(link) {
  const m = /^https?:\/\/([^\/?#:@]+)/i.exec(link.trim());
  if (!m) return null;
  let h = m[1].toLowerCase().replace(/^(www|m|mobile|web|vm|vt)\./, "");
  const is = (d) => h === d || h.endsWith("." + d);
  if (is("instagram.com") || is("instagr.am")) return "instagram";
  if (is("tiktok.com")) return "tiktok";
  if (is("x.com") || is("twitter.com")) return "x";
  if (is("threads.net") || is("threads.com")) return "threads";
  if (is("facebook.com") || is("fb.watch") || is("fb.com")) return "facebook";
  return null;
}
const SITE_NAME = { instagram: "Instagram", tiktok: "TikTok", x: "X", threads: "Threads", facebook: "Facebook" };

function findLink(text) {
  const m = /https?:\/\/[^\s"<>]+/.exec(text || "");
  return m ? m[0].replace(/[.,)!]+$/, "") : null;
}

function clock(secs) {
  if (!secs && secs !== 0) return "";
  const s = Math.round(secs);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

// toggleAttribute, not .hidden: SVG elements have no .hidden property.
function show(id, on) { $(id).toggleAttribute("hidden", !on); }

function setMode(mode) { $("g-form").dataset.mode = mode; }

function lightSite(site) {
  $("g-sites").classList.toggle("picked", !!site);
  for (const s of $("g-sites").children) s.classList.toggle("lit", s.dataset.site === site);
}

/** 24 particles that fly in from all around and settle into the card's shape. */
function gather() {
  const dots = $("g-dots");
  dots.classList.remove("gone");
  dots.replaceChildren();
  for (let i = 0; i < 24; i++) {
    const col = i % 4, row = Math.floor(i / 4);
    const a = i * 2.39996, r = 150 + (i % 5) * 26;
    const d = document.createElement("span");
    d.style.left = 14 + col * 36 + "px";
    d.style.top = 14 + row * 34 + "px";
    d.style.background = SPARK[i % 4];
    d.style.setProperty("--dx", Math.round(Math.cos(a) * r) + "px");
    d.style.setProperty("--dy", Math.round(Math.sin(a) * r) + "px");
    d.style.animationDelay = (i * 0.025).toFixed(3) + "s, " + (1 + (i % 6) * 0.12).toFixed(2) + "s";
    dots.append(d);
  }
}

function sparks() {
  const box = $("g-sparks");
  box.replaceChildren();
  for (let i = 0; i < 10; i++) {
    const s = document.createElement("span");
    s.style.background = SPARK[i % 4];
    s.style.setProperty("--r", i * 36 + "deg");
    s.style.animationDelay = (0.05 + (i % 3) * 0.04).toFixed(2) + "s";
    box.append(s);
  }
}

function sizeFor(q) {
  const i = G.info || {};
  const b = q === "audio" ? i.size_audio : q === "sd" ? i.size_sd : i.size_hd;
  return b ? "about " + size(b) : "";
}

function subtitle() {
  $("g-sub").textContent = [G.info && G.info.uploader, SITE_NAME[G.site], qualityText()].filter(Boolean).join(" · ");
}

function qualityText() {
  const label = { hd: "Best up to 1080p", sd: "720p, smaller file", audio: "Audio only" }[G.quality];
  const s = sizeFor(G.quality);
  return s ? `${label} · ${s}` : label;
}

// ---------------------------------------------------------------- stages

function reset(keepLink) {
  G.stage = "idle";
  G.job = null;
  G.info = null;
  if (!keepLink) {
    G.link = "";
    $("g-link").value = "";
  }
  $("g-link").hidden = false;
  show("g-typed", false);
  show("g-paste", true);
  setMode("idle");
  lightSite(null);
  show("g-idle", true);
  show("g-work", false);
  show("g-done", false);
  show("g-error", false);
}

function fail(message) {
  G.stage = "error";
  setMode("idle");
  show("g-work", false);
  show("g-done", false);
  show("g-idle", false);
  $("g-error-text").textContent = message;
  show("g-error", true);
  const cap = $("g-form");
  cap.classList.remove("shake");
  void cap.offsetWidth;
  cap.classList.add("shake");
}

/** A link arrived (pasted, typed or dropped): type it in, light its site, look it up. */
function start(link) {
  link = (findLink(link) || "").trim();
  if (!link) return fail("That isn't a link. Copy the video's link (Share → Copy link) and press Paste.");
  const site = siteOf(link);
  if (!site && !(G.anyLink && /^https?:\/\//.test(link))) return fail("Grab works with Instagram, TikTok, X, Threads and Facebook links.");
  Object.assign(G, { stage: "reading", link, site, info: null, saved: null });

  // The link types itself into the capsule.
  $("g-link").value = link;
  $("g-link").hidden = true;
  const typed = $("g-typed");
  typed.textContent = link.replace(/^https?:\/\/(www\.)?/, "");
  typed.className = "typed blink";
  show("g-typed", true);
  show("g-paste", false);
  setMode("busy");
  show("g-idle", false);
  show("g-error", false);
  show("g-done", false);
  setTimeout(() => lightSite(site), 450);

  // Particles gather into the card while yt-dlp looks the video up.
  setTimeout(() => {
    if (G.link !== link) return;
    G.stage = "scanning";
    show("g-work", true);
    $("g-card").classList.remove("stash");
    show("g-media", false);
    show("g-ring", false);
    show("g-pct", false);
    show("g-scan", true);
    show("g-quality", false);
    show("g-go", false);
    show("g-cancel", false);
    show("g-trail", false);
    $("g-title").textContent = "Finding the video…";
    $("g-sub").textContent = SITE_NAME[site] || "";
    gather();
  }, 800);

  const began = Date.now();
  invoke("grab_preview", { link })
    .then((p) => {
      // Let the gathering play for at least a moment, even on a fast lookup.
      setTimeout(() => G.link === link && preview(p), Math.max(0, 1800 - (Date.now() - began)));
    })
    .catch((e) => G.link === link && fail(String(e)));
}

function preview(p) {
  G.stage = "preview";
  G.info = p.info;
  setMode("calm");
  $("g-typed").className = "typed";
  $("g-dots").classList.add("gone");
  show("g-scan", false);
  const img = $("g-thumb");
  img.hidden = !p.image;
  if (p.image) img.src = p.image;
  $("g-dur").textContent = clock(p.info.duration);
  show("g-dur", !!p.info.duration);
  show("g-media", true);
  $("g-title").textContent = p.info.title || "Video";
  for (const b of $("g-quality").children) b.classList.toggle("on", b.dataset.q === G.quality);
  show("g-quality", true);
  show("g-go", true);
  show("g-play", true);
  subtitle();
}

function grab() {
  if (G.stage !== "preview") return;
  call("grab_start", { link: G.link, quality: G.quality }).then((job) => {
    G.job = job;
    G.stage = "downloading";
    show("g-quality", false);
    show("g-go", false);
    show("g-cancel", true);
    show("g-ring", true);
    show("g-pct", true);
    show("g-play", false);
    $("g-ring-fill").style.strokeDashoffset = "100";
    $("g-pct-n").textContent = "0%";
    $("g-speed").textContent = "Starting…";
    setMode("busy");
  });
}

function progress(ev) {
  const pct = ev.total ? Math.min(100, Math.floor((ev.done * 100) / ev.total)) : 0;
  $("g-ring-fill").style.strokeDashoffset = String(100 - pct);
  $("g-pct-n").textContent = ev.total ? pct + "%" : size(ev.done);
  $("g-speed").textContent = ev.speed ? size(ev.speed) + "/s" : "";
}

function finished(ev) {
  G.saved = ev.path;
  G.stage = "stashing";
  progress({ done: 1, total: 1, speed: 0 });
  show("g-cancel", false);
  setMode("calm");
  // The card lifts, then dives into the Downloads\Beam shelf on a trail of light.
  const card = $("g-card");
  const drop = $("g-shelf").getBoundingClientRect().top - card.getBoundingClientRect().top - 60;
  card.style.setProperty("--drop", Math.max(160, drop) + "px");
  card.classList.add("stash");
  show("g-trail", true);
  setTimeout(() => {
    const shelf = $("g-shelf");
    shelf.classList.remove("bump");
    void shelf.offsetWidth;
    shelf.classList.add("bump");
    G.stage = "done";
    show("g-work", false);
    sparks();
    $("g-done-title").textContent = G.quality === "audio" ? "Saved the audio" : "Saved to your PC";
    $("g-done-sub").textContent = `${ev.name} · ${size(ev.size)}`;
    const phone = reachable()[0];
    $("g-beam").disabled = !phone;
    $("g-beam").textContent = phone ? `Beam to ${phone.name}` : "Beam to phone";
    $("g-beam").title = phone ? "" : "Pair a phone, on the same Wi-Fi or hotspot, to Beam it over";
    show("g-done", true);
    renderRecent();
  }, 850);
}

// ------------------------------------------------------------------ events

listen("grab", (e) => {
  const ev = e.payload;
  if (ev.origin === "for") return forPhone(ev);
  if (ev.origin !== "here" || ev.job !== G.job) return;
  if (ev.stage === "download") progress(ev);
  else if (ev.stage === "done") finished(ev);
  else if (ev.stage === "error") fail(ev.message || "The grab didn't work.");
});

/** The phone asked this PC to grab: show it on every tab. */
function forPhone(ev) {
  const box = $("g-for");
  const who = ev.peer || "your phone";
  const site = ev.site ? SITE_NAME[ev.site] : "a";
  if (ev.stage === "done" || ev.stage === "error") {
    setTimeout(() => (box.hidden = true), ev.stage === "done" ? 2500 : 0);
    if (ev.stage === "error") toast(`Couldn't grab that video for ${who}: ${ev.message}`, false);
    $("g-for-title").textContent = `Sent the ${site} video to ${who}`;
    $("g-for-pct").textContent = "100%";
    $("g-for-fill").style.width = "100%";
    renderRecent();
    return;
  }
  box.hidden = false;
  const pct = ev.total ? Math.floor((ev.done * 100) / ev.total) : 0;
  $("g-for-title").textContent =
    ev.stage === "transfer" ? `Beaming it to ${who}` : ev.stage === "fetch" ? `${who} asked for a ${site} video` : `Grabbing a ${site} video for ${who}`;
  $("g-for-pct").textContent = ev.total ? pct + "%" : "";
  $("g-for-fill").style.width = pct + "%";
}

// ------------------------------------------------------------------ wiring

$("g-paste").addEventListener("click", async () => {
  const typed = $("g-link").value.trim();
  if (typed) return start(typed);
  const link = await invoke("grab_clipboard").catch(() => null);
  if (link) start(link);
  else fail("There's no Instagram, TikTok, X, Threads or Facebook link on the clipboard. Copy one first (Share → Copy link).");
});
$("g-form").addEventListener("submit", (e) => {
  e.preventDefault();
  if (G.stage === "idle" || G.stage === "error") start($("g-link").value);
});
$("g-link").addEventListener("paste", (e) => {
  const text = e.clipboardData && e.clipboardData.getData("text");
  if (text && findLink(text)) {
    e.preventDefault();
    start(text);
  }
});
for (const b of $("g-quality").children) {
  b.addEventListener("click", () => {
    G.quality = b.dataset.q;
    for (const o of $("g-quality").children) o.classList.toggle("on", o === b);
    subtitle();
  });
}
$("g-go").addEventListener("click", grab);
$("g-cancel").addEventListener("click", () => G.job != null && invoke("grab_cancel", { job: G.job }));
$("g-again").addEventListener("click", () => { reset(); $("g-link").focus(); });
$("g-retry").addEventListener("click", () => { reset(); $("g-link").focus(); });
$("g-open").addEventListener("click", () => G.saved && call("open_file", { path: G.saved }));
$("g-show").addEventListener("click", () => G.saved && call("show_file", { path: G.saved }));
$("g-folder").addEventListener("click", () => call("open_inbox"));
$("g-beam").addEventListener("click", () => {
  const phone = reachable()[0];
  if (phone && G.saved) call("send_files", { id: phone.id, paths: [G.saved] });
});

// Ctrl+V anywhere on the Grab tab pastes into the capsule.
document.addEventListener("keydown", (e) => {
  if ($("view-grab").hidden || !(e.ctrlKey && e.key.toLowerCase() === "v")) return;
  if (document.activeElement === $("g-link")) return;
  if (G.stage === "idle" || G.stage === "error") $("g-paste").click();
});

// ------------------------------------------------------------------ history

function renderRecent() {
  if (!state) return;
  const grabs = state.received.filter((r) => r.from.startsWith("Grab"));
  $("g-recent").replaceChildren(
    ...(grabs.length
      ? grabs.slice(0, 8).map((r) =>
          el("div", { class: "item" },
            el("span", { class: "icon thumb", "aria-hidden": "true" }, ext(r.name)),
            el("div", { class: "text" },
              el("div", { class: "name", title: r.name }, r.name),
              el("div", { class: "sub" }, `${size(r.size)} · ${r.from.replace("Grab · ", "")} · ${ago(r.at)}`)),
            el("button", { class: "link", type: "button", onclick: () => call("show_file", { path: r.path }) }, "Show")))
      : [el("div", { class: "muted small" }, "Videos you grab show up here.")])
  );
}
listen("state", () => setTimeout(renderRecent, 0));
