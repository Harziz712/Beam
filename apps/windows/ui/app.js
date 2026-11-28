// Beam for Windows: the window. All networking is in Rust (src-tauri/src/main.rs);
// this file shows state and passes the user's answers back.
"use strict";

const invoke = (window.__TAURI__ && window.__TAURI__.core.invoke) || (async () => { throw new Error("Not running inside Beam"); });
const listen = (window.__TAURI__ && window.__TAURI__.event.listen) || (async () => {});

const $ = (id) => document.getElementById(id);
let state = null;
let question = null;        // the question on screen, if any
let queue = [];             // questions waiting behind it
let pairingWanted = false;  // user opened the pairing panel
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
  return state ? state.paired.filter((d) => d.address) : [];
}

function render() {
  if (!state) return;
  $("me").textContent = `${state.me} · ${state.short}`;
  $("pairing-me").textContent = state.me;
  $("pairing-ip").textContent = state.addresses && state.addresses.length
    ? `If the phone can't see this PC, type ${state.addresses.join(" or ")} on the phone.`
    : "";
  $("inbox").textContent = state.inbox;
  $("listening").textContent = state.listen_error ? "Not receiving" : `Receiving on port ${state.port}`;
  $("alert").hidden = !state.listen_error;
  $("alert").textContent = state.listen_error || "";

  // Paired devices
  const devices = $("devices");
  devices.replaceChildren(
    ...state.paired.map((d) =>
      el("div", { class: "item", title: `Key ID ${d.short}` },
        icon(d.platform),
        el("div", { class: "text" },
          el("div", { class: "name" }, d.name),
          el("div", { class: "sub" },
            el("i", { class: "dot" + (d.address ? " ok" : ""), "aria-hidden": "true" }),
            d.address ? "On this network" : "Not on this network")),
        el("button", { class: "secondary", type: "button", disabled: !d.address, onclick: () => call("send_files", { id: d.id, paths: [] }) }, "Send files"),
        el("button", { class: "link quiet", type: "button", "aria-label": `Forget ${d.name}`, onclick: () => confirmForget(d) }, "Forget"))
    )
  );
  $("no-devices").hidden = state.paired.length > 0 || pairingOpen();
  $("pair-new").hidden = state.paired.length === 0 || pairingOpen();

  // Pairing panel
  const open = pairingOpen();
  $("pairing").hidden = !open;
  if (open) {
    const left = state.pairing_seconds_left;
    $("pairing-left").textContent = left > 0 ? `Open for ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}` : "";
    $("nearby").replaceChildren(
      ...(state.nearby.length
        ? state.nearby.map((d) =>
            el("div", { class: "item" },
              icon(d.platform),
              el("div", { class: "text" }, el("div", { class: "name" }, d.name), el("div", { class: "sub" }, d.address)),
              el("button", { class: "primary", type: "button", onclick: () => call("pair_with", { id: d.id, address: null }) }, "Pair")))
        : [el("div", { class: "muted small" }, "Looking for phones with Beam open on this network…")])
    );
  }

  // Drop zone
  const targets = reachable();
  const drop = $("drop");
  drop.disabled = targets.length === 0;
  if (state.paired.length === 0) {
    $("drop-title").textContent = "Pair a phone to send files";
    $("drop-sub").textContent = "Then files you drop here go straight to it";
  } else if (targets.length === 0) {
    $("drop-title").textContent = "Your phone isn't on this network";
    $("drop-sub").textContent = "Open Beam on it, on the same Wi-Fi or hotspot";
  } else {
    $("drop-title").textContent = targets.length === 1 ? `Drop files here to send to ${targets[0].name}` : "Drop files here to send";
    $("drop-sub").textContent = "or click to browse";
  }

  // Received
  $("received").replaceChildren(
    ...state.received.map((r) =>
      el("div", { class: "item" },
        el("span", { class: "icon file", "aria-hidden": "true" }, ext(r.name)),
        el("div", { class: "text" },
          el("div", { class: "name", title: r.name }, r.name),
          el("div", { class: "sub" }, `${size(r.size)} · from ${r.from} · ${ago(r.at)}`)),
        el("button", { class: "link", type: "button", onclick: () => call("show_file", { path: r.path }) }, "Show")))
  );
  $("no-received").hidden = state.received.length > 0;
}

function pairingOpen() {
  return pairingWanted || (state && state.pairing_seconds_left > 0);
}

// ---------------------------------------------------------- questions

function sheet({ title, sub, body, actions }) {
  $("sheet-title").textContent = title;
  $("sheet-sub").textContent = sub || "";
  $("sheet-sub").hidden = !sub;
  $("sheet-body").replaceChildren(...(body || []));
  $("sheet-actions").replaceChildren(...actions);
  $("scrim").hidden = false;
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

$("pair-new").addEventListener("click", () => { pairingWanted = true; call("open_pairing"); render(); });
$("pair-first").addEventListener("click", () => { pairingWanted = true; call("open_pairing"); render(); });
$("pairing-cancel").addEventListener("click", () => { pairingWanted = false; call("close_pairing"); render(); });
$("by-ip").addEventListener("submit", (e) => {
  e.preventDefault();
  call("pair_with", { id: null, address: $("ip").value });
});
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
  if (state.pairing_seconds_left === 0 && pairingWanted && state.paired.length) {
    // The window closed (paired, timed out, or stopped): fold the panel away.
    pairingWanted = false;
  }
  render();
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
  call("get_state").then((s) => { state = s; if (e.payload.ok) pairingWanted = false; render(); });
});
listen("drag", (e) => $("drop").classList.toggle("over", !!e.payload && reachable().length > 0));
listen("dropped", (e) => sendPaths(e.payload));

call("get_state").then((s) => { state = s; render(); });
setInterval(render, 30000); // keep "x min ago" fresh
