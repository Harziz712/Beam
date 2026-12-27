// Beam for Windows: the window. All networking is in Rust (src-tauri/src/main.rs);
// this file shows state and passes the user's answers back.
"use strict";

const invoke = (window.__TAURI__ && window.__TAURI__.core.invoke) || (async () => { throw new Error("Not running inside Beam"); });
const listen = (window.__TAURI__ && window.__TAURI__.event.listen) || (async () => {});

const $ = (id) => document.getElementById(id);
let state = null;
let question = null;        // the question on screen, if any
let queue = [];             // questions waiting behind it
let toastTimer = 0;
let lastTransfer = 0;

// ------------------------------------------------------------- helpers

function el(tag, props = {}, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "class") n.className = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) n.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) if (c != null) n.append(c instanceof Node ? c : document.createTextNode(String(c)));
  return n;
}

function icon(kind) {
  const paths = {
    android: '<rect x="6" y="2" width="12" height="20" rx="3"/><path d="M11 18h2"/>',
    windows: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
    other: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  };
  const span = el("span", { class: "icon", "aria-hidden": "true" });
  span.innerHTML = `<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8">${paths[kind] || paths.other}</svg>`;
  return span;
}

function size(b) {
  if (b >= 1e9) return (b / 1e9).toFixed(2) + " GB";
  if (b >= 1e6) return (b / 1e6).toFixed(1) + " MB";
  if (b >= 1e3) return Math.round(b / 1e3) + " KB";
  return b + " B";
}

function ago(unixSecs) {
  const s = Math.max(0, Date.now() / 1000 - unixSecs);
  if (s < 60) return "Just now";
  if (s < 3600) return Math.floor(s / 60) + " min ago";
  if (s < 86400) return Math.floor(s / 3600) + " h ago";
  return new Date(unixSecs * 1000).toLocaleDateString();
}

function ext(name) {
  const m = /\.([a-z0-9]{1,4})$/i.exec(name);
  return m ? m[1].toUpperCase() : "FILE";
}

function toast(message, ok = true) {
  const t = $("toast");
  t.textContent = message;
  t.className = "toast " + (ok ? "ok" : "bad");
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 6000);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(String(e), false);
    throw e;
  }
}

// ---------------------------------------------------------- rendering

function reachable() {
  return state ? state.paired.filter((d) => d.nearby || d.address) : [];
}

/** The paired phone that's on the network now, if any. */
function connected() {
  return state ? state.paired.find((d) => d.nearby) : null;
}

// ---------------------------------------------------------------- views

const TITLES = { hub: "Beam", radar: "Devices", transfer: "Transfer", remote: "Remote", grab: "Grab" };
let view = "hub";

function go(name) {
  view = name;
  for (const v of Object.keys(TITLES)) $("view-" + v).hidden = v !== name;
  $("back").hidden = name === "hub";
  $("logo").hidden = name !== "hub";
  $("title").textContent = TITLES[name];
  $("open-radar").hidden = name === "radar";
  document.body.dataset.view = name;
  if (name === "grab" && typeof onGrabShown === "function") onGrabShown();
  if (name === "remote") checkMacPermissions();
  render();
}

function render() {
  if (!state) return;
  $("me").textContent = `${state.me} · ${state.short}`;
  $("inbox").textContent = state.inbox;
  $("listening").textContent = state.listen_error ? "Not receiving" : (connected() ? `Connected to ${connected().name}` : "Waiting for your phone");
  $("alert").hidden = !state.listen_error;
  $("alert").textContent = state.listen_error || "";
  renderHub();
  renderRadar();
  renderRemote();
  renderViewed();
  renderTransfer();
}

function renderHub() {
  const c = connected();
  const link = $("hub-link");
  link.classList.toggle("on", !!c);
  if (c) {
    $("hub-link-title").textContent = `Connected to ${c.name}`;
    $("hub-link-sub").textContent = "Encrypted, straight over your Wi-Fi";
  } else if (state.paired.length) {
    $("hub-link-title").textContent = `${state.paired[0].name} isn't around`;
    $("hub-link-sub").textContent = "Open Beam on it, on the same Wi-Fi or hotspot";
  } else {
    $("hub-link-title").textContent = "Pair your phone";
    $("hub-link-sub").textContent = state.nearby.length ? `${state.nearby[0].name} is nearby. Tap to pair` : "Tap to find it on the radar";
  }
  const n = state.received.filter((r) => !r.from.startsWith("Grab")).length;
  $("tile-transfer-sub").textContent = n ? `${n} file${n === 1 ? "" : "s"} received` : "Files both ways, no data used";
  $("tile-remote-sub").textContent = state.controlled_by ? `${state.controlled_by} is in control` : (state.remote_allowed ? "Your phone drives this PC" : "Off");
  $("tile-remote").classList.toggle("live", !!state.controlled_by);

  $("clip-sync").checked = state.clip_sync;
  const clip = state.last_clip;
  $("clip-card").classList.toggle("has", !!clip);
  $("clip-card").classList.toggle("off", !state.clip_sync);
  if (clip) {
    $("clip-text").textContent = clip.text;
    $("clip-sub").textContent = `${clip.direction === "in" ? "From" : "Sent to"} ${clip.peer} · ${ago(clip.at)}${clip.direction === "in" ? " · ready to paste" : ""}`;
    $("clip-dir").dataset.dir = clip.direction;
  } else {
    $("clip-text").textContent = state.clip_sync ? "Copy something on either device and it's ready to paste on the other." : "Clipboard sharing is off.";
    $("clip-sub").textContent = "";
  }
}

/** A stable angle for each device, so blips don't jump around. */
function angleOf(id) {
  let h = 0;
  for (let i = 0; i < 8; i++) h = (h * 31 + id.charCodeAt(i)) >>> 0;
  return (h % 360) * Math.PI / 180;
}

const blips = new Map();
function renderRadar() {
  const box = $("radar-blips");
  const everyone = [...state.nearby.map((d) => ({ ...d, paired: false })), ...state.paired.filter((d) => d.nearby)];
  const seen = new Set();
  for (const d of everyone) {
    seen.add(d.id);
    let b = blips.get(d.id);
    if (!b) {
      b = el("button", { class: "blip", type: "button" },
        el("span", { class: "blip-dot" }, icon(d.platform)),
        el("span", { class: "blip-name" }));
      b.addEventListener("click", () => tapBlip(b.device));
      box.append(b);
      blips.set(d.id, b);
    }
    b.device = d;
    const a = angleOf(d.id), r = d.paired ? 30 : 41; // % of the radar's size
    b.style.left = `${50 + r * Math.cos(a)}%`;
    b.style.top = `${50 + r * Math.sin(a)}%`;
    b.classList.toggle("paired", d.paired);
    b.querySelector(".blip-name").textContent = d.name;
    b.setAttribute("aria-label", d.paired ? `${d.name}, paired` : `Pair with ${d.name}`);
  }
  for (const [id, b] of blips) if (!seen.has(id)) { b.remove(); blips.delete(id); }
  $("radar-hint").textContent = state.nearby.length
    ? "Tap a device to pair. Both screens will show the same four words."
    : everyone.length
      ? "Your paired phone is here. Other phones with Beam open will appear too."
      : "Open Beam on your phone, on the same Wi-Fi as this PC (or connect this PC to your phone's hotspot). It appears here. Tap it to pair.";

  $("devices").replaceChildren(
    ...state.paired.map((d) =>
      el("div", { class: "item", title: `Key ID ${d.short}` },
        icon(d.platform),
        el("div", { class: "text" },
          el("div", { class: "name" }, d.name),
          el("div", { class: "sub" }, el("i", { class: "dot" + (d.nearby ? " ok" : ""), "aria-hidden": "true" }), d.nearby ? "Connected" : "Not around")),
        el("button", { class: "link quiet", type: "button", "aria-label": `Forget ${d.name}`, onclick: () => confirmForget(d) }, "Forget")))
  );
  $("no-devices").hidden = state.paired.length > 0;
}

let pairingWith = null;
function tapBlip(d) {
  if (!d) return;
  if (d.paired) {
    sheet({
      title: d.name,
      sub: "Paired and connected.",
      actions: [
        el("button", { class: "secondary", type: "button", onclick: () => { closeSheet(); confirmForget(d); } }, "Forget"),
        el("button", { class: "primary", type: "button", onclick: () => { closeSheet(); go("transfer"); } }, "Send files"),
      ],
    });
    return;
  }
  pairingWith = d.id;
  blips.get(d.id)?.classList.add("calling");
  call("pair_with", { id: d.id, address: null }).catch(() => {});
}

function renderViewed() {
  const v = state.screen_viewer;
  $("viewed").hidden = !v;
  if (v) $("viewed-text").textContent = `${v} is viewing this screen`;
}

function renderRemote() {
  $("remote-allowed").checked = state.remote_allowed;
  const live = !!state.controlled_by || !!state.screen_viewer;
  $("remote-hero").dataset.live = live ? "yes" : (state.remote_allowed ? "no" : "off");
  if (state.screen_viewer && !state.controlled_by) {
    $("remote-title").textContent = `${state.screen_viewer} is viewing this screen`;
    $("remote-sub").textContent = "Press Stop at the top to end it.";
  } else if (live) {
    $("remote-title").textContent = `${state.controlled_by} is controlling this PC`;
    $("remote-sub").textContent = "Mouse, keyboard and media keys are coming from the phone.";
  } else if (!state.remote_allowed) {
    $("remote-title").textContent = "Remote control is off";
    $("remote-sub").textContent = "Turn it on below to let your phone drive this PC.";
  } else if (!state.can_be_controlled) {
    $("remote-title").textContent = "Remote control isn't available";
    $("remote-sub").textContent = "This copy of Beam can't move the mouse.";
  } else {
    $("remote-title").textContent = connected() ? `Ready for ${connected().name}` : "Ready for your phone";
    $("remote-sub").textContent = "On your phone, open Beam and tap Remote.";
  }
}

function renderTransfer() {
  const targets = reachable();
  const drop = $("drop");
  drop.disabled = targets.length === 0;
  if (state.paired.length === 0) {
    $("drop-title").textContent = "Pair a phone to send files";
    $("drop-sub").textContent = "Find it on the radar (top right)";
  } else if (targets.length === 0) {
    $("drop-title").textContent = "Your phone isn't on this network";
    $("drop-sub").textContent = "Open Beam on it, on the same Wi-Fi or hotspot";
  } else {
    $("drop-title").textContent = targets.length === 1 ? `Drop files here to send to ${targets[0].name}` : "Drop files here to send";
    $("drop-sub").textContent = "or click to browse";
  }
  const files = state.received.filter((r) => !r.from.startsWith("Grab"));
  $("received").replaceChildren(
    ...files.map((r) =>
      el("div", { class: "item" },
        el("span", { class: "icon file", "aria-hidden": "true" }, ext(r.name)),
        el("div", { class: "text" },
          el("div", { class: "name", title: r.name }, r.name),
          el("div", { class: "sub" }, `${size(r.size)} · from ${r.from} · ${ago(r.at)}`)),
        el("button", { class: "link", type: "button", onclick: () => call("show_file", { path: r.path }) }, "Show")))
  );
  $("no-received").hidden = files.length > 0;
}

// ---------------------------------------------------------- questions

function sheet({ title, sub, body, actions }) {
  $("sheet-title").textContent = title;
  $("sheet-sub").textContent = sub || "";
  $("sheet-sub").hidden = !sub;
  $("sheet-body").replaceChildren(...(body || []));
  $("sheet-actions").replaceChildren(...actions);
  $("scrim").hidden = false;
  $("toast").hidden = true; // never cover the sheet's buttons
  const focus = actions[actions.length - 1];
  setTimeout(() => focus && focus.focus(), 30);
}

function closeSheet() {
  $("scrim").hidden = true;
}

function showQuestion(q) {
  question = q;
  const reply = (yes) => {
    invoke("answer", { id: q.id, yes });
    nextQuestion();
  };
  if (q.kind === "pair") {
    sheet({
      title: "Do these words match your phone?",
      sub: `${q.asked_by_them ? `${q.from} wants to pair.` : `Pairing with ${q.from}.`} Check its screen: this makes sure you're connecting to your own device.`,
      body: [el("div", { class: "words" }, q.words.map((w) => el("div", { class: "word" }, w)))],
      actions: [
        el("button", { class: "secondary", type: "button", onclick: () => reply(false) }, "Not a match"),
        el("button", { class: "primary", type: "button", onclick: () => reply(true) }, "They match"),
      ],
    });
  } else if (q.kind === "remote") {
    sheet({
      title: `Let ${q.from} see and control this PC?`,
      sub: "It will be able to see this screen, move the mouse, type, and lock or shut down this PC. You can turn this off any time on the Remote page.",
      actions: [
        el("button", { class: "secondary", type: "button", onclick: () => reply(false) }, "Not now"),
        el("button", { class: "primary", type: "button", onclick: () => reply(true) }, "Allow"),
      ],
    });
  } else {
    const n = q.files.length;
    sheet({
      title: `${q.from} wants to send ${n} file${n === 1 ? "" : "s"}`,
      sub: `${size(q.total)} · saved to ${state ? state.inbox : "Downloads\\Beam"}`,
      body: [el("div", { class: "files" }, q.files.map((f) => el("div", {}, el("span", { title: f.name }, f.name), el("span", {}, size(f.size)))))],
      actions: [
        el("button", { class: "secondary", type: "button", onclick: () => reply(false) }, "Decline"),
        el("button", { class: "primary", type: "button", onclick: () => reply(true) }, "Accept"),
      ],
    });
  }
}

function nextQuestion() {
  question = null;
  const q = queue.shift();
  if (q) showQuestion(q);
  else closeSheet();
}

function chooseDevice(paths) {
  const targets = reachable();
  sheet({
    title: `Send ${paths.length} item${paths.length === 1 ? "" : "s"} to…`,
    body: [el("div", { class: "list" }, targets.map((d) =>
      el("button", { class: "item", type: "button", onclick: () => { closeSheet(); call("send_files", { id: d.id, paths }); } },
        icon(d.platform), el("div", { class: "text" }, el("div", { class: "name" }, d.name)))))],
    actions: [el("button", { class: "secondary", type: "button", onclick: closeSheet }, "Cancel")],
  });
}

function confirmForget(d) {
  sheet({
    title: `Forget ${d.name}?`,
    sub: "It won't be able to send to this PC, or receive from it, until you pair again.",
    actions: [
      el("button", { class: "secondary", type: "button", onclick: closeSheet }, "Keep"),
      el("button", { class: "primary", type: "button", onclick: () => { closeSheet(); call("forget", { id: d.id }); } }, "Forget"),
    ],
  });
}

function sendPaths(paths) {
  const targets = reachable();
  if (!paths.length) return;
  if (targets.length === 0) toast(state && state.paired.length ? "Your phone isn't on this network right now." : "Pair a phone first.", false);
  else if (targets.length === 1) call("send_files", { id: targets[0].id, paths });
  else chooseDevice(paths);
}

// ------------------------------------------------------------- transfer

function showProgress(p) {
  lastTransfer = Date.now();
  $("transfer").hidden = false;
  if (p.direction === "prep") {
    $("transfer-title").textContent = `Getting files ready for ${p.peer}…`;
    $("transfer-pct").textContent = "";
    $("transfer-fill").style.width = "0%";
    $("transfer-sub").textContent = "Checking each file so it can resume if the connection drops.";
    return;
  }
  const pct = p.total ? Math.floor((p.done * 100) / p.total) : 100;
  $("transfer-title").textContent = p.direction === "in" ? `Receiving from ${p.peer}` : `Sending to ${p.peer}`;
  $("transfer-pct").textContent = pct + "%";
  $("transfer-fill").style.width = pct + "%";
  $("transfer-bar").setAttribute("aria-valuenow", String(pct));
  $("transfer-sub").textContent = `${p.file} · ${size(p.done)} of ${size(p.total)}`;
}

// ------------------------------------------------------------------ wiring

document.querySelectorAll("[data-go]").forEach((b) => b.addEventListener("click", () => go(b.dataset.go)));
$("back").addEventListener("click", () => go("hub"));
$("viewed-stop").addEventListener("click", () => call("stop_screen"));
$("open-radar").addEventListener("click", () => go("radar"));
$("hub-link").addEventListener("click", () => go(connected() ? "transfer" : "radar"));
$("clip-sync").addEventListener("change", (e) => call("set_setting", { name: "clip_sync", on: e.target.checked }));
$("remote-allowed").addEventListener("change", (e) => call("set_setting", { name: "remote_allowed", on: e.target.checked }));
$("clip-card").addEventListener("click", () => state && state.last_clip && call("copy_text", { text: state.last_clip.text }).then(() => toast("Copied.")));
$("open-inbox").addEventListener("click", () => call("open_inbox"));
$("drop").addEventListener("click", () => {
  const targets = reachable();
  if (targets.length === 1) call("send_files", { id: targets[0].id, paths: [] });
  else if (targets.length > 1) {
    sheet({
      title: "Send files to…",
      body: [el("div", { class: "list" }, targets.map((d) =>
        el("button", { class: "item", type: "button", onclick: () => { closeSheet(); call("send_files", { id: d.id, paths: [] }); } },
          icon(d.platform), el("div", { class: "text" }, el("div", { class: "name" }, d.name)))))],
      actions: [el("button", { class: "secondary", type: "button", onclick: closeSheet }, "Cancel")],
    });
  }
});
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape" || $("scrim").hidden) return;
  if (question) { invoke("answer", { id: question.id, yes: false }); nextQuestion(); }
  else closeSheet();
});

listen("state", (e) => {
  state = e.payload;
  render();
});
listen("clip", (e) => {
  if (e.payload.direction === "in") toast(`Copied from ${e.payload.peer}. Ready to paste.`);
});
listen("ask", (e) => (question ? queue.push(e.payload) : showQuestion(e.payload)));
listen("ask-closed", (e) => {
  // Timed out or answered elsewhere.
  queue = queue.filter((q) => q.id !== e.payload);
  if (question && question.id === e.payload) nextQuestion();
});
listen("progress", (e) => showProgress(e.payload));
listen("finished", (e) => {
  toast(e.payload.message, e.payload.ok);
  setTimeout(() => { if (Date.now() - lastTransfer > 1500) $("transfer").hidden = true; }, 2000);
  if (pairingWith) { blips.get(pairingWith)?.classList.remove("calling"); pairingWith = null; }
  if (e.payload.ok && /^Paired with/.test(e.payload.message) && view === "radar") setTimeout(() => go("hub"), 900);
  call("get_state").then((s) => { state = s; render(); });
});
listen("drag", (e) => $("drop").classList.toggle("over", !!e.payload && reachable().length > 0));
listen("dropped", (e) => sendPaths(e.payload));

call("get_state").then((s) => { state = s; go("hub"); });
call("build").then((b) => { $("build").textContent = b; });
let os = "windows";
call("platform").then((p) => {
  os = p;
  document.body.dataset.os = p;
  if (p === "mac") macWording();
  render();
});

/** On a Mac, the window says "Mac" (not "PC") and Downloads/Beam. Applies to text drawn later too. */
function macWording() {
  const fix = (t) => t.replace(/\bPC\b/g, "Mac").replace(/Downloads\\Beam/g, "Downloads/Beam");
  const walk = (root) => {
    const it = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let n = it.nextNode(); n; n = it.nextNode()) {
      const v = fix(n.nodeValue);
      if (v !== n.nodeValue) n.nodeValue = v;
    }
    if (root.querySelectorAll) root.querySelectorAll("[aria-label],[title]").forEach((e) => {
      for (const a of ["aria-label", "title"]) if (e.hasAttribute(a)) { const v = fix(e.getAttribute(a)); if (v !== e.getAttribute(a)) e.setAttribute(a, v); }
    });
  };
  walk(document.body);
  new MutationObserver((ms) => {
    for (const m of ms) {
      if (m.type === "characterData") { const v = fix(m.target.nodeValue); if (v !== m.target.nodeValue) m.target.nodeValue = v; }
      else m.addedNodes.forEach((n) => (n.nodeType === 3 ? (n.nodeValue = fix(n.nodeValue)) : walk(n)));
    }
  }).observe(document.body, { subtree: true, childList: true, characterData: true });
}

/** Mac only: show what macOS still has to allow, and re-check while the Remote page is open. */
function checkMacPermissions() {
  if (os !== "mac") return;
  call("mac_permissions").then((p) => {
    $("mac-perms").hidden = p.control && p.screen;
    $("perm-control").classList.toggle("ok", p.control);
    $("perm-screen").classList.toggle("ok", p.screen);
  });
}
setInterval(() => { if (view === "remote") checkMacPermissions(); }, 3000);
document.querySelectorAll("[data-perm]").forEach((b) => b.addEventListener("click", () => call("mac_open_settings", { which: b.dataset.perm })));
setInterval(render, 30000); // keep "x min ago" fresh
