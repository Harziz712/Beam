//! A running Beam device, shared by the Windows app (Tauri) and the Android app (JNI).
//!
//! [`Node::start`] opens the listening port, announces this device on the network,
//! listens for other devices, and closes the pairing window when it runs out. The
//! app talks to it two ways:
//!
//! - **Commands** are plain method calls: [`Node::open_pairing`], [`Node::pair_with`],
//!   [`Node::send`], [`Node::answer`], [`Node::forget`], [`Node::state`].
//! - **Events** go to the app's [`Ui`] as a name plus a JSON payload:
//!
//! | Event        | Payload                                                         |
//! | ------------ | --------------------------------------------------------------- |
//! | `state`      | [`StateView`]: this device, paired, nearby, pairing window, received |
//! | `ask`        | [`Question`]: pairing words, or an incoming file offer          |
//! | `ask-closed` | the question's id (answered or timed out)                       |
//! | `progress`   | [`ProgressView`]                                                |
//! | `finished`   | [`Finished`]: a sentence to show, and whether it went well      |
//! | `grab`       | [`grab::GrabEvent`]: a video being grabbed from a link          |
//!
//! Questions block the connection that asked them until [`Node::answer`] is
//! called, or until [`ASK_TIMEOUT`] passes, which counts as "no".

pub mod grab;

use beam_core::discovery::{self, Announce, Platform, DISCOVERY_PORT};
use beam_core::frame::FileMeta;
use beam_core::secure::{is_not_paired, DeviceKey, Fingerprint, Tls, TrustStore};
use beam_core::session::{self, Host, Remote, Served};
use beam_core::transfer::{self, Identity, Progress, Source};
use grab::{GrabEvent, GrabProgress, Grabber, Quality, Site};
use beam_core::DEFAULT_PORT;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long the pairing window stays open.
pub const PAIRING_WINDOW: Duration = Duration::from_secs(120);
/// How long a question waits for the user before it counts as "no".
pub const ASK_TIMEOUT: Duration = Duration::from_secs(90);
/// A device not heard from for this long is no longer "nearby".
const NEARBY_TTL: Duration = Duration::from_secs(8);
/// Least time between two `progress` events.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
/// How many received files the list keeps.
const RECEIVED_KEPT: usize = 30;

/// What the app tells the node at start.
#[derive(Debug, Clone)]
pub struct Config {
    /// Where the device key and paired list live.
    pub data_dir: PathBuf,
    /// Where incoming files are written.
    pub inbox: PathBuf,
    /// The name other devices see, e.g. "Ada's itel A70".
    pub device_name: String,
    pub platform: Platform,
    /// TCP port to receive on.
    pub port: u16,
    /// Announce and listen on the LAN. Off in tests.
    pub discovery: bool,
    /// Let Grab take any http(s) link, not just the supported sites. Tests only:
    /// it lets a paired device make this one fetch any address.
    pub grab_any_link: bool,
}

impl Config {
    pub fn new(data_dir: PathBuf, inbox: PathBuf, device_name: String, platform: Platform) -> Config {
        Config { data_dir, inbox, device_name, platform, port: DEFAULT_PORT, discovery: true, grab_any_link: false }
    }
}

/// The app's side: where events go.
pub trait Ui: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: Value);
    /// A question is waiting: bring the window forward, or post a notification.
    fn attention(&self) {}
    /// A file was received and checked (or grabbed: `grabbed` is true for videos from
    /// Grab). The app may move it somewhere else (Android moves files into
    /// Downloads/Beam and grabbed videos into the Gallery) and returns where it is
    /// now, as the string the app will later need to open it.
    fn file_received(&self, path: &Path, grabbed: bool) -> String {
        let _ = grabbed;
        path.display().to_string()
    }
}

// ------------------------------------------------------------ what the UI sees

#[derive(Serialize, Clone, Debug)]
pub struct DeviceView {
    pub id: String,
    pub short: String,
    pub name: String,
    pub platform: &'static str,
    pub paired: bool,
    /// "192.168.43.1:47820" when it is on this network right now (or was last reached there).
    pub address: Option<String>,
    /// Heard on the network in the last few seconds.
    pub nearby: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct StateView {
    pub me: String,
    pub short: String,
    pub inbox: String,
    pub port: u16,
    /// The IP addresses other devices can reach this one on, for "pair by IP".
    pub addresses: Vec<String>,
    pub listen_error: Option<String>,
    pub pairing_seconds_left: u64,
    pub paired: Vec<DeviceView>,
    /// Devices on this network that are not paired yet.
    pub nearby: Vec<DeviceView>,
    pub received: Vec<ReceivedView>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ReceivedView {
    pub name: String,
    /// Where the file is now, as [`Ui::file_received`] returned it.
    pub path: String,
    pub size: u64,
    pub from: String,
    pub at: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct FileView {
    pub name: String,
    pub size: u64,
}

#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Question {
    /// `asked_by_them`: the other device started pairing (else this one did).
    Pair { id: u64, from: String, words: [&'static str; 4], asked_by_them: bool },
    Offer { id: u64, from: String, files: Vec<FileView>, total: u64 },
}

#[derive(Serialize, Clone, Debug)]
pub struct ProgressView {
    /// "in", "out", or "prep" (hashing files before sending).
    pub direction: &'static str,
    pub peer: String,
    pub file: String,
    pub done: u64,
    pub total: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Finished {
    pub ok: bool,
    pub message: String,
}

// -------------------------------------------------------------------- state

struct Nearby {
    name: String,
    addr: SocketAddr,
    platform: Platform,
    seen: Instant,
}

struct Inner {
    tls: Tls,
    me: Identity,
    cfg: Config,
    ui: Arc<dyn Ui>,
    listen_error: Mutex<Option<String>>,
    nearby: Mutex<HashMap<Fingerprint, Nearby>>,
    last_addr: Mutex<HashMap<Fingerprint, SocketAddr>>,
    pairing_until: Mutex<Option<Instant>>,
    questions: Mutex<HashMap<u64, mpsc::Sender<bool>>>,
    next_id: AtomicU64,
    received: Mutex<Vec<ReceivedView>>,
    stopped: AtomicBool,
    grabber: Mutex<Option<Arc<dyn Grabber>>>,
    grab_cancels: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

/// A running device. Cheap to clone; clones share everything.
#[derive(Clone)]
pub struct Node {
    inner: Arc<Inner>,
}

impl Node {
    /// Load (or make) this device's key and start receiving and discovery.
    /// A busy port is not an error here: it shows up as `listen_error` in the state.
    pub fn start(cfg: Config, ui: Arc<dyn Ui>) -> io::Result<Node> {
        let key = DeviceKey::load_or_create(&cfg.data_dir)?;
        let trust = TrustStore::load(&cfg.data_dir)?;
        let tls = Tls::new(key, trust)?;
        let me = Identity::new(tls.fingerprint(), cfg.device_name.clone());
        let node = Node {
            inner: Arc::new(Inner {
                tls,
                me,
                cfg,
                ui,
                listen_error: Mutex::new(None),
                nearby: Mutex::new(HashMap::new()),
                last_addr: Mutex::new(HashMap::new()),
                pairing_until: Mutex::new(None),
                questions: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                received: Mutex::new(Vec::new()),
                stopped: AtomicBool::new(false),
                grabber: Mutex::new(None),
                grab_cancels: Mutex::new(HashMap::new()),
            }),
        };
        node.start_listener();
        if node.inner.cfg.discovery {
            node.start_discovery();
        }
        node.start_pairing_timer();
        Ok(node)
    }

    /// Stop announcing and close the pairing window. (The listening thread ends with the process.)
    pub fn stop(&self) {
        self.inner.stopped.store(true, Ordering::SeqCst);
        self.set_pairing(false);
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.inner.tls.fingerprint()
    }

    // ------------------------------------------------------------ commands

    pub fn state(&self) -> StateView {
        let i = &self.inner;
        let now = Instant::now();
        let nearby = i.nearby.lock().unwrap();
        let last = i.last_addr.lock().unwrap();
        let fresh = |fp: &Fingerprint| nearby.get(fp).filter(|n| now.duration_since(n.seen) < NEARBY_TTL);
        let paired = i
            .tls
            .trust()
            .list()
            .into_iter()
            .map(|p| {
                let n = fresh(&p.fingerprint);
                DeviceView {
                    id: p.fingerprint.to_hex(),
                    short: p.fingerprint.short(),
                    name: n.map(|n| n.name.clone()).unwrap_or(p.name),
                    platform: n.map(|n| platform_name(n.platform)).unwrap_or("other"),
                    paired: true,
                    address: n.map(|n| n.addr.to_string()).or_else(|| last.get(&p.fingerprint).map(|a| a.to_string())),
                    nearby: n.is_some(),
                }
            })
            .collect();
        let mut unpaired: Vec<DeviceView> = nearby
            .iter()
            .filter(|(fp, n)| now.duration_since(n.seen) < NEARBY_TTL && !i.tls.trust().is_trusted(fp))
            .map(|(fp, n)| DeviceView {
                id: fp.to_hex(),
                short: fp.short(),
                name: n.name.clone(),
                platform: platform_name(n.platform),
                paired: false,
                address: Some(n.addr.to_string()),
                nearby: true,
            })
            .collect();
        unpaired.sort_by(|a, b| a.name.cmp(&b.name));
        let left = i.pairing_until.lock().unwrap().map(|t| t.saturating_duration_since(now).as_secs()).unwrap_or(0);
        StateView {
            me: i.me.device_name.clone(),
            short: i.tls.fingerprint().short(),
            inbox: i.cfg.inbox.display().to_string(),
            port: i.cfg.port,
            addresses: local_addresses(),
            listen_error: i.listen_error.lock().unwrap().clone(),
            pairing_seconds_left: left,
            paired,
            nearby: unpaired,
            received: i.received.lock().unwrap().clone(),
        }
    }

    /// Answer a question from an `ask` event.
    pub fn answer(&self, id: u64, yes: bool) {
        if let Some(tx) = self.inner.questions.lock().unwrap().remove(&id) {
            let _ = tx.send(yes);
        }
    }

    /// Let a new device pair with this one for the next two minutes.
    pub fn open_pairing(&self) {
        self.set_pairing(true);
        self.push_state();
    }

    pub fn close_pairing(&self) {
        self.set_pairing(false);
        self.push_state();
    }

    /// Pair with a nearby device (`id` from the state) or a typed address.
    /// Returns at once; the outcome arrives as `ask` and then `finished`.
    pub fn pair_with(&self, id: Option<&str>, address: Option<&str>) -> Result<(), String> {
        let addr = self.target(id, address)?;
        let node = self.clone();
        thread::spawn(move || {
            let i = &node.inner;
            let result = dial(addr).and_then(|tcp| {
                session::pair(&i.tls, tcp, &i.me, |remote, words| {
                    let from = remote.name.clone();
                    node.ask(|id| Question::Pair { id, from, words, asked_by_them: false })
                })
            });
            match result {
                Ok(Some(r)) => {
                    i.last_addr.lock().unwrap().insert(r.key, addr);
                    node.set_pairing(false);
                    node.finished(true, format!("Paired with {}. You can send files both ways now.", r.name));
                }
                Ok(None) => node.finished(false, "Not paired: the words weren't confirmed on both screens."),
                Err(e) => node.finished(false, sentence(&e)),
            }
            node.push_state();
        });
        Ok(())
    }

    /// The name of a paired device that can be sent to right now, or why not.
    pub fn send_target(&self, id: &str) -> Result<String, String> {
        self.resolve_send(id).map(|(name, _)| name)
    }

    /// Send files to a paired device. Returns at once; progress and the outcome
    /// arrive as events. Open files in `files` are closed when the transfer ends.
    pub fn send(&self, id: &str, files: Vec<Source>) -> Result<(), String> {
        let (name, addr) = self.resolve_send(id)?;
        if files.is_empty() {
            return Err("Pick at least one file.".into());
        }
        let node = self.clone();
        thread::spawn(move || {
            let i = &node.inner;
            i.ui.emit("progress", to_json(&ProgressView { direction: "prep", peer: name.clone(), file: String::new(), done: 0, total: 0 }));
            let result = transfer::prepare_sources(files).and_then(|prepared| {
                let tcp = dial(addr)?;
                let id = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1);
                let mut last = Instant::now() - PROGRESS_EVERY;
                let peer = name.clone();
                session::send(&i.tls, tcp, &i.me, id, &prepared, |p| {
                    if last.elapsed() >= PROGRESS_EVERY || p.bytes_done == p.bytes_total {
                        last = Instant::now();
                        i.ui.emit(
                            "progress",
                            to_json(&ProgressView { direction: "out", peer: peer.clone(), file: p.file_name.clone(), done: p.bytes_done, total: p.bytes_total }),
                        );
                    }
                })
                .map(|(remote, report)| (remote, report, prepared.len()))
            });
            match result {
                Ok((r, report, _)) if report.declined => node.finished(false, format!("{} declined the files.", r.name)),
                Ok((r, _, n)) => node.finished(true, format!("Sent {n} file{} to {}.", plural(n), r.name)),
                Err(e) => node.finished(false, sentence(&e)),
            }
        });
        Ok(())
    }

    /// Unpair a device. It can no longer connect until paired again.
    pub fn forget(&self, id: &str) -> Result<(), String> {
        let fp = Fingerprint::from_hex(id).ok_or("unknown device")?;
        self.inner.tls.trust().remove(&fp).map_err(|e| e.to_string())?;
        self.inner.last_addr.lock().unwrap().remove(&fp);
        self.push_state();
        Ok(())
    }

    // ----------------------------------------------------------------- grab

    /// Let this device grab videos, for itself and for paired devices that ask.
    pub fn set_grabber(&self, grabber: Arc<dyn Grabber>) {
        *self.inner.grabber.lock().unwrap() = Some(grabber);
    }

    pub fn can_grab(&self) -> bool {
        self.inner.grabber.lock().unwrap().is_some()
    }

    /// Grab a video on this device. Returns the job id at once; `grab` events follow.
    pub fn grab_here(&self, link: &str, quality: Quality) -> Result<u64, String> {
        let site = self.check_link(link)?;
        let grabber = self.inner.grabber.lock().unwrap().clone().ok_or("This device can't grab videos.")?;
        let (job, cancel) = self.new_grab_job();
        let node = self.clone();
        let link = link.to_string();
        thread::spawn(move || {
            let i = &node.inner;
            node.emit_grab(GrabEvent::new(job, "here", None, site, "fetch"));
            let mut last = Instant::now() - PROGRESS_EVERY;
            let result = grabber.grab(&link, quality, &i.cfg.inbox, &mut |p: GrabProgress| {
                if last.elapsed() >= PROGRESS_EVERY {
                    last = Instant::now();
                    let mut ev = GrabEvent::new(job, "here", None, site, "download");
                    (ev.done, ev.total, ev.speed) = (p.done, p.total, p.speed);
                    node.emit_grab(ev);
                }
            }, &cancel);
            i.grab_cancels.lock().unwrap().remove(&job);
            match result {
                Ok(path) => {
                    node.grab_finished(job, "here", None, site, &path);
                }
                Err(e) => node.grab_failed(job, "here", None, site, if cancel.load(Ordering::SeqCst) { "Cancelled.".into() } else { e }),
            }
        });
        Ok(job)
    }

    /// Ask a paired device (`id`) to grab a video and Beam it here: "Download on: Laptop".
    pub fn grab_on(&self, id: &str, link: &str, quality: Quality) -> Result<u64, String> {
        let site = self.check_link(link)?;
        let (name, addr) = self.resolve_send(id)?;
        let (job, _) = self.new_grab_job();
        let node = self.clone();
        let link = link.to_string();
        thread::spawn(move || {
            let i = &node.inner;
            let peer = Some(name.clone());
            node.emit_grab(GrabEvent::new(job, "remote", peer.clone(), site, "fetch"));
            let mut last = Instant::now() - PROGRESS_EVERY;
            let mut last_in = Instant::now() - PROGRESS_EVERY;
            let result = dial(addr).and_then(|tcp| {
                session::request_grab(
                    &i.tls,
                    tcp,
                    &i.me,
                    &link,
                    quality.code(),
                    &i.cfg.inbox,
                    |stage, done, total, speed| {
                        if last.elapsed() >= PROGRESS_EVERY {
                            last = Instant::now();
                            let mut ev = GrabEvent::new(job, "remote", peer.clone(), site, if stage == 0 { "fetch" } else { "download" });
                            (ev.done, ev.total, ev.speed) = (done, total, speed);
                            node.emit_grab(ev);
                        }
                    },
                    |p| {
                        if last_in.elapsed() >= PROGRESS_EVERY || p.bytes_done == p.bytes_total {
                            last_in = Instant::now();
                            let mut ev = GrabEvent::new(job, "remote", peer.clone(), site, "transfer");
                            (ev.done, ev.total) = (p.bytes_done, p.bytes_total);
                            node.emit_grab(ev);
                        }
                    },
                )
            });
            i.grab_cancels.lock().unwrap().remove(&job);
            match result {
                Ok((_, report)) if !report.saved.is_empty() => {
                    node.grab_finished(job, "remote", peer, site, &report.saved[0]);
                }
                Ok(_) => node.grab_failed(job, "remote", peer, site, "The video didn't arrive.".into()),
                Err(e) if e.kind() == io::ErrorKind::Other => node.grab_failed(job, "remote", peer, site, e.to_string()),
                Err(e) => node.grab_failed(job, "remote", peer, site, sentence(&e)),
            }
        });
        Ok(job)
    }

    /// Stop a grab running on this device.
    pub fn cancel_grab(&self, job: u64) {
        if let Some(flag) = self.inner.grab_cancels.lock().unwrap().get(&job) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn check_link(&self, link: &str) -> Result<Option<Site>, String> {
        if self.inner.cfg.grab_any_link && (link.starts_with("http://") || link.starts_with("https://")) {
            return Ok(grab::site_of(link));
        }
        grab::check_link(link).map(Some)
    }

    fn new_grab_job(&self) -> (u64, Arc<AtomicBool>) {
        let job = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let cancel = Arc::new(AtomicBool::new(false));
        self.inner.grab_cancels.lock().unwrap().insert(job, cancel.clone());
        (job, cancel)
    }

    fn emit_grab(&self, ev: GrabEvent) {
        self.inner.ui.emit("grab", to_json(&ev));
    }

    /// Record a grabbed file in Received, let the app move it, and tell the UI.
    fn grab_finished(&self, job: u64, origin: &'static str, peer: Option<String>, site: Option<Site>, file: &Path) -> String {
        let i = &self.inner;
        let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let shown = if origin == "for" { file.display().to_string() } else { i.ui.file_received(file, true) };
        let from = match (&peer, site) {
            (Some(p), _) if origin == "remote" => format!("Grab · via {p}"),
            (_, Some(s)) => format!("Grab · {}", s.label()),
            _ => "Grab".to_string(),
        };
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        {
            let mut list = i.received.lock().unwrap();
            list.insert(0, ReceivedView { name: name.clone(), path: shown.clone(), size, from, at });
            list.truncate(RECEIVED_KEPT);
        }
        let mut ev = GrabEvent::new(job, origin, peer, site, "done");
        (ev.name, ev.path, ev.size, ev.done, ev.total) = (Some(name), Some(shown.clone()), size, size, size);
        self.emit_grab(ev);
        self.push_state();
        shown
    }

    fn grab_failed(&self, job: u64, origin: &'static str, peer: Option<String>, site: Option<Site>, message: String) {
        let mut ev = GrabEvent::new(job, origin, peer, site, "error");
        ev.message = Some(message);
        self.emit_grab(ev);
    }

    // ------------------------------------------------------------ internals

    fn set_pairing(&self, open: bool) {
        *self.inner.pairing_until.lock().unwrap() = open.then(|| Instant::now() + PAIRING_WINDOW);
        self.inner.tls.set_pairing_open(open);
    }

    fn push_state(&self) {
        self.inner.ui.emit("state", to_json(&self.state()));
    }

    fn finished(&self, ok: bool, message: impl Into<String>) {
        self.inner.ui.emit("finished", to_json(&Finished { ok, message: message.into() }));
    }

    /// Put a question to the user and wait for the answer (or the timeout: "no").
    fn ask(&self, make: impl FnOnce(u64) -> Question) -> bool {
        let i = &self.inner;
        let id = i.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        i.questions.lock().unwrap().insert(id, tx);
        i.ui.attention();
        i.ui.emit("ask", to_json(&make(id)));
        let answer = rx.recv_timeout(ASK_TIMEOUT).unwrap_or(false);
        i.questions.lock().unwrap().remove(&id);
        i.ui.emit("ask-closed", json!(id));
        answer
    }

    fn address_of(&self, fp: &Fingerprint) -> Option<SocketAddr> {
        let nearby = self.inner.nearby.lock().unwrap();
        if let Some(n) = nearby.get(fp).filter(|n| n.seen.elapsed() < NEARBY_TTL) {
            return Some(n.addr);
        }
        self.inner.last_addr.lock().unwrap().get(fp).copied()
    }

    fn resolve_send(&self, id: &str) -> Result<(String, SocketAddr), String> {
        let fp = Fingerprint::from_hex(id).ok_or("unknown device")?;
        let name = self.inner.tls.trust().get(&fp).map(|p| p.name).ok_or("That device isn't paired with this one.")?;
        let addr = self
            .address_of(&fp)
            .ok_or_else(|| format!("{name} isn't on this network right now. Open Beam on it, on the same Wi-Fi or hotspot."))?;
        Ok((name, addr))
    }

    fn target(&self, id: Option<&str>, address: Option<&str>) -> Result<SocketAddr, String> {
        if let Some(fp) = id.and_then(Fingerprint::from_hex) {
            return self.address_of(&fp).ok_or_else(|| "That device isn't on this network any more.".to_string());
        }
        let typed = address.map(str::trim).filter(|a| !a.is_empty()).ok_or("Type the other device's IP address, like 192.168.43.1")?;
        if let Ok(ip) = typed.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, DEFAULT_PORT));
        }
        typed
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .ok_or_else(|| format!("\"{typed}\" isn't an address Beam understands. Use the IP shown in Beam on the other device."))
    }

    fn start_listener(&self) {
        let port = self.inner.cfg.port;
        let listener = match TcpListener::bind(("0.0.0.0", port)) {
            Ok(l) => l,
            Err(e) => {
                *self.inner.listen_error.lock().unwrap() =
                    Some(format!("Can't receive: port {port} is in use ({e}). Close the other copy of Beam (or `beam receive`), then restart Beam."));
                return;
            }
        };
        let node = self.clone();
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(tcp) = conn else { continue };
                let node = node.clone();
                thread::spawn(move || node.serve_one(tcp));
            }
        });
    }

    fn serve_one(&self, tcp: TcpStream) {
        let i = &self.inner;
        let ip = tcp.peer_addr().ok();
        let mut host = NodeHost { node: self.clone(), last_progress: Instant::now() - PROGRESS_EVERY, grab_job: None };
        match session::serve(&i.tls, tcp, &i.me, &i.cfg.inbox, &mut host) {
            Ok(Served::Paired(r)) => {
                if let Some(ip) = ip {
                    i.last_addr.lock().unwrap().insert(r.key, SocketAddr::new(ip.ip(), DEFAULT_PORT));
                }
                self.set_pairing(false);
                self.finished(true, format!("Paired with {}. You can send files both ways now.", r.name));
            }
            Ok(Served::PairingDeclined(r)) => {
                self.finished(false, format!("Not paired with {}: the words weren't confirmed on both screens.", r.name))
            }
            Ok(Served::Received(r, report)) if report.declined => self.finished(false, format!("Declined files from {}.", r.name)),
            Ok(Served::Received(r, report)) => {
                let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let mut items = Vec::new();
                for p in &report.saved {
                    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let path = i.ui.file_received(p, false);
                    items.push(ReceivedView { name, path, size, from: r.name.clone(), at });
                }
                {
                    let mut list = i.received.lock().unwrap();
                    for item in items {
                        list.insert(0, item);
                    }
                    list.truncate(RECEIVED_KEPT);
                }
                let n = report.saved.len();
                self.finished(true, format!("Received {n} file{} from {}.", plural(n), r.name));
            }
            Ok(Served::Grabbed(r, path)) => {
                let what = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.finished(true, format!("Grabbed {what} for {} and sent it over.", r.name));
            }
            Ok(Served::GrabFailed(r, reason)) => self.finished(false, format!("Couldn't grab that video for {}: {reason}", r.name)),
            // Strangers knocking are refused quietly; there is nothing for the user to do.
            Err(e) if is_not_paired(&e) || e.kind() == io::ErrorKind::PermissionDenied => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof || e.kind() == io::ErrorKind::ConnectionReset => {
                self.finished(false, "The transfer stopped because the other device disconnected. Send again and it will pick up where it stopped.")
            }
            Err(e) => self.finished(false, format!("Something went wrong: {e}")),
        }
        self.push_state();
    }

    fn start_discovery(&self) {
        let i = &self.inner;
        let me = Announce { device_id: i.me.device_id.clone(), device_name: i.me.device_name.clone(), port: i.cfg.port, platform: i.cfg.platform };
        let node = self.clone();
        thread::spawn(move || {
            while !node.inner.stopped.load(Ordering::SeqCst) {
                let _ = discovery::announce(&me);
                thread::sleep(Duration::from_secs(2));
            }
        });

        let node = self.clone();
        thread::spawn(move || {
            while !node.inner.stopped.load(Ordering::SeqCst) {
                let heard = discovery::listen(DISCOVERY_PORT, Duration::from_secs(2)).unwrap_or_else(|_| {
                    thread::sleep(Duration::from_secs(2));
                    Vec::new()
                });
                let i = &node.inner;
                let mut changed = false;
                {
                    let mut nearby = i.nearby.lock().unwrap();
                    for (a, from) in heard {
                        let Some(fp) = Fingerprint::from_hex(&a.device_id) else { continue };
                        if fp == i.tls.fingerprint() {
                            continue;
                        }
                        let addr = SocketAddr::new(from.ip(), a.port);
                        let entry = Nearby { name: a.device_name, addr, platform: a.platform, seen: Instant::now() };
                        changed |= nearby.insert(fp, entry).is_none_or(|old| old.addr != addr || old.seen.elapsed() >= NEARBY_TTL);
                        if i.tls.trust().is_trusted(&fp) {
                            i.last_addr.lock().unwrap().insert(fp, addr);
                        }
                    }
                    let before = nearby.len();
                    nearby.retain(|_, n| n.seen.elapsed() < NEARBY_TTL * 3);
                    changed |= nearby.len() != before;
                }
                if changed {
                    node.push_state();
                }
            }
        });
    }

    /// Ticks once a second while the pairing window is open, so the countdown
    /// moves and the window closes on time.
    fn start_pairing_timer(&self) {
        let node = self.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(1));
            let until = *node.inner.pairing_until.lock().unwrap();
            match until {
                Some(t) if Instant::now() >= t => {
                    node.set_pairing(false);
                    node.push_state();
                }
                Some(_) => node.push_state(),
                None => {}
            }
        });
    }
}

/// The receiving side's questions go to the app.
struct NodeHost {
    node: Node,
    last_progress: Instant,
    /// The grab this connection is doing for the other device, if any.
    grab_job: Option<(u64, Option<Site>)>,
}

impl Host for NodeHost {
    fn grab(&mut self, remote: &Remote, link: &str, quality: u8, status: &mut dyn FnMut(u8, u64, u64, u64)) -> Result<PathBuf, String> {
        let node = self.node.clone();
        let site = node.check_link(link)?;
        let grabber = node.inner.grabber.lock().unwrap().clone().ok_or("That device can't grab videos.")?;
        let (job, cancel) = node.new_grab_job();
        self.grab_job = Some((job, site));
        let peer = Some(remote.name.clone());
        node.emit_grab(GrabEvent::new(job, "for", peer.clone(), site, "fetch"));
        status(0, 0, 0, 0);
        let mut last = Instant::now() - PROGRESS_EVERY;
        let result = grabber.grab(link, Quality::from_code(quality), &node.inner.cfg.inbox, &mut |p: GrabProgress| {
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                status(1, p.done, p.total, p.speed);
                let mut ev = GrabEvent::new(job, "for", peer.clone(), site, "download");
                (ev.done, ev.total, ev.speed) = (p.done, p.total, p.speed);
                node.emit_grab(ev);
            }
        }, &cancel);
        node.inner.grab_cancels.lock().unwrap().remove(&job);
        match result {
            Ok(path) => {
                // Keep the PC's copy too, and show it in Received.
                node.grab_finished(job, "for", peer, site, &path);
                Ok(path)
            }
            Err(e) => {
                node.grab_failed(job, "for", peer, site, e.clone());
                Err(e)
            }
        }
    }

    fn sent_progress(&mut self, remote: &Remote, p: &Progress) {
        if self.last_progress.elapsed() < PROGRESS_EVERY && p.bytes_done < p.bytes_total {
            return;
        }
        self.last_progress = Instant::now();
        if let Some((job, site)) = self.grab_job {
            let mut ev = GrabEvent::new(job, "for", Some(remote.name.clone()), site, "transfer");
            (ev.done, ev.total) = (p.bytes_done, p.bytes_total);
            self.node.emit_grab(ev);
        }
    }

    fn confirm_pairing(&mut self, remote: &Remote, words: [&'static str; 4]) -> bool {
        let from = remote.name.clone();
        self.node.ask(|id| Question::Pair { id, from, words, asked_by_them: true })
    }

    fn accept_offer(&mut self, remote: &Remote, files: &[FileMeta]) -> bool {
        let total = files.iter().map(|f| f.size).sum();
        let files = files.iter().map(|f| FileView { name: f.name.clone(), size: f.size }).collect();
        let from = remote.name.clone();
        self.node.ask(|id| Question::Offer { id, from, files, total })
    }

    fn progress(&mut self, remote: &Remote, p: &Progress) {
        if self.last_progress.elapsed() < PROGRESS_EVERY && p.bytes_done < p.bytes_total {
            return;
        }
        self.last_progress = Instant::now();
        self.node.inner.ui.emit(
            "progress",
            to_json(&ProgressView { direction: "in", peer: remote.name.clone(), file: p.file_name.clone(), done: p.bytes_done, total: p.bytes_total }),
        );
    }
}

// ---------------------------------------------------------------- helpers

fn to_json<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn platform_name(p: Platform) -> &'static str {
    match p {
        Platform::Android => "android",
        Platform::Windows => "windows",
        Platform::Other => "other",
    }
}

fn dial(addr: SocketAddr) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(&addr, Duration::from_secs(8))
}

/// This device's addresses on local networks (Wi-Fi, hotspot, Ethernet), for "pair by IP".
fn local_addresses() -> Vec<String> {
    discovery::lan_interfaces().into_iter().map(|(ip, _)| ip.to_string()).collect()
}

/// Turn an error into something to show a person.
pub fn sentence(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            let s = e.to_string();
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str() + ".").unwrap_or(s)
        }
        io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused | io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            "Couldn't reach the other device. Check that Beam is open on it and both are on the same Wi-Fi or hotspot.".into()
        }
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
            "The connection dropped. Send again and it will pick up where it stopped.".into()
        }
        io::ErrorKind::NotFound => format!("A file couldn't be found: {e}"),
        _ => format!("Something went wrong: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;

    /// Records events and answers every question with `yes`.
    struct Robot {
        name: &'static str,
        node: Mutex<Option<Node>>,
        events: Mutex<Vec<(String, Value)>>,
        changed: Condvar,
        yes: bool,
    }

    impl Ui for Robot {
        fn emit(&self, event: &str, payload: Value) {
            if event == "ask" {
                let id = payload["id"].as_u64().unwrap();
                let node = self.node.lock().unwrap().clone().unwrap();
                let yes = self.yes;
                thread::spawn(move || node.answer(id, yes));
            }
            self.events.lock().unwrap().push((event.to_string(), payload));
            self.changed.notify_all();
        }
        fn file_received(&self, path: &Path, grabbed: bool) -> String {
            format!("{}:{}", if grabbed { "gallery" } else { "moved" }, path.display())
        }
    }

    impl Robot {
        fn wait_finished(&self, n: usize) -> Vec<Finished> {
            let mut ev = self.events.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let done: Vec<Finished> = ev
                    .iter()
                    .filter(|(e, _)| e == "finished")
                    .map(|(_, v)| Finished { ok: v["ok"].as_bool().unwrap(), message: v["message"].as_str().unwrap().into() })
                    .collect();
                if done.len() >= n {
                    return done;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "{}: timed out waiting for finished events: {:?}", self.name, *ev);
                ev = self.changed.wait_timeout(ev, left).unwrap().0;
            }
        }
    }

    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn device(name: &'static str, yes: bool) -> (Node, Arc<Robot>, PathBuf) {
        // Ports are picked free; this keeps parallel tests from racing for the same one.
        static PICK: Mutex<()> = Mutex::new(());
        let _g = PICK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("beam-node-{}-{name}-{}", std::process::id(), free_port()));
        let _ = std::fs::remove_dir_all(&dir);
        let robot = Arc::new(Robot { name, node: Mutex::new(None), events: Mutex::new(Vec::new()), changed: Condvar::new(), yes });
        let mut cfg = Config::new(dir.join("data"), dir.join("inbox"), name.into(), Platform::Other);
        cfg.port = free_port();
        cfg.discovery = false;
        let node = Node::start(cfg, robot.clone()).unwrap();
        *robot.node.lock().unwrap() = Some(node.clone());
        (node, robot, dir)
    }

    #[test]
    fn two_nodes_pair_by_address_then_send_both_ways() {
        let (pc, pc_ui, pc_dir) = device("PC", true);
        let (phone, phone_ui, phone_dir) = device("Phone", true);

        // The PC opens pairing; the phone pairs by typing the PC's address.
        pc.open_pairing();
        assert!(pc.state().pairing_seconds_left > 100);
        phone.pair_with(None, Some(&format!("127.0.0.1:{}", pc.inner.cfg.port))).unwrap();
        assert!(phone_ui.wait_finished(1)[0].ok);
        assert!(pc_ui.wait_finished(1)[0].ok);
        assert_eq!(pc.state().pairing_seconds_left, 0, "pairing closes once it worked");
        assert_eq!(phone.state().paired[0].name, "PC");
        assert_eq!(pc.state().paired[0].name, "Phone");

        // Phone → PC, with a display name that differs from the path (as on Android).
        std::fs::create_dir_all(&phone_dir).unwrap();
        let src = phone_dir.join("fd-123");
        std::fs::write(&src, b"lecture notes").unwrap();
        let pc_id = pc.fingerprint().to_hex();
        // The PC was reached on its real port during pairing; the phone remembers it.
        let file = std::fs::File::open(&src).unwrap();
        phone.send(&pc_id, vec![Source::Open { file, name: "Lecture 7.pdf".into() }]).unwrap();
        let f = phone_ui.wait_finished(2);
        assert!(f[1].ok, "{}", f[1].message);
        pc_ui.wait_finished(2);
        assert_eq!(std::fs::read(pc_dir.join("inbox").join("Lecture 7.pdf")).unwrap(), b"lecture notes");
        let received = pc.state().received;
        assert_eq!(received[0].name, "Lecture 7.pdf");
        assert_eq!(received[0].from, "Phone");
        assert!(received[0].path.starts_with("moved:"), "the app's file_received hook decides the path");

        // PC → phone needs the phone's port, which the PC only learns from discovery
        // (off in tests) or from the pairing connection's IP + the default port. So
        // tell it the way discovery would.
        pc.inner.last_addr.lock().unwrap().insert(phone.fingerprint(), SocketAddr::from(([127, 0, 0, 1], phone.inner.cfg.port)));
        let back = pc_dir.join("reply.txt");
        std::fs::write(&back, b"thanks").unwrap();
        pc.send(&phone.fingerprint().to_hex(), vec![Source::Path(back)]).unwrap();
        assert!(pc_ui.wait_finished(3)[2].ok);
        phone_ui.wait_finished(3);
        assert_eq!(std::fs::read(phone_dir.join("inbox").join("reply.txt")).unwrap(), b"thanks");
    }

    #[test]
    fn saying_no_to_the_words_pairs_nothing() {
        let (pc, pc_ui, _) = device("PC", false);
        let (phone, phone_ui, _) = device("Phone", true);
        pc.open_pairing();
        phone.pair_with(None, Some(&format!("127.0.0.1:{}", pc.inner.cfg.port))).unwrap();
        assert!(!phone_ui.wait_finished(1)[0].ok);
        assert!(!pc_ui.wait_finished(1)[0].ok);
        assert!(pc.state().paired.is_empty());
        assert!(phone.state().paired.is_empty());
    }

    #[test]
    fn sending_needs_a_paired_device() {
        let (phone, _, _) = device("Phone", true);
        let stranger = DeviceKey::generate().unwrap().fingerprint().to_hex();
        assert!(phone.send(&stranger, vec![]).unwrap_err().contains("isn't paired"));
        assert!(phone.pair_with(None, Some("not an address")).is_err());
    }

    /// Stands in for yt-dlp: "downloads" 500 KB, or fails for a "private" link.
    struct FakeGrabber;
    impl Grabber for FakeGrabber {
        fn grab(&self, link: &str, _q: Quality, dir: &Path, progress: &mut dyn FnMut(GrabProgress), _c: &AtomicBool) -> Result<PathBuf, String> {
            if link.contains("private") {
                return Err("This video is private.".into());
            }
            for k in 0..5u64 {
                progress(GrabProgress { done: k * 100_000, total: 500_000, speed: 2_000_000 });
                thread::sleep(Duration::from_millis(40));
            }
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let p = dir.join("Reel by someone [abc].mp4");
            std::fs::write(&p, vec![7u8; 500_000]).map_err(|e| e.to_string())?;
            Ok(p)
        }
    }

    impl Robot {
        fn wait_grab(&self, stage: &str, origin: &str) -> Value {
            let mut ev = self.events.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some((_, v)) = ev.iter().find(|(e, v)| e == "grab" && v["stage"] == stage && v["origin"] == origin) {
                    return v.clone();
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "{}: no grab {stage}/{origin}: {:?}", self.name, *ev);
                ev = self.changed.wait_timeout(ev, left).unwrap().0;
            }
        }
    }

    type TestDevice = (Node, Arc<Robot>, PathBuf);

    fn paired_pair() -> (TestDevice, TestDevice) {
        let pc = device("PC", true);
        let phone = device("Phone", true);
        pc.0.open_pairing();
        phone.0.pair_with(None, Some(&format!("127.0.0.1:{}", pc.0.inner.cfg.port))).unwrap();
        phone.1.wait_finished(1);
        pc.1.wait_finished(1);
        (pc, phone)
    }

    #[test]
    fn phone_asks_the_laptop_to_grab_and_gets_the_video() {
        let ((pc, pc_ui, pc_dir), (phone, phone_ui, phone_dir)) = paired_pair();
        pc.set_grabber(Arc::new(FakeGrabber));
        assert!(pc.can_grab() && !phone.can_grab());

        phone.grab_on(&pc.fingerprint().to_hex(), "https://www.instagram.com/reel/abc/?igsh=x", Quality::Hd).unwrap();
        let done = phone_ui.wait_grab("done", "remote");
        assert_eq!(done["site"], "instagram");
        assert_eq!(done["peer"], "PC");
        assert_eq!(done["size"], 500_000);
        assert!(done["path"].as_str().unwrap().starts_with("gallery:"), "grabbed videos go through the app's Gallery hook");
        assert_eq!(std::fs::read(phone_dir.join("inbox").join("Reel by someone [abc].mp4")).unwrap().len(), 500_000);
        phone_ui.wait_grab("download", "remote");
        phone_ui.wait_grab("transfer", "remote");
        assert_eq!(phone.state().received[0].from, "Grab · via PC");

        // The laptop showed its side and kept a copy.
        pc_ui.wait_grab("done", "for");
        assert!(pc_dir.join("inbox").join("Reel by someone [abc].mp4").exists());
    }

    #[test]
    fn a_failed_grab_tells_the_phone_why() {
        let ((pc, _, _), (phone, phone_ui, _)) = paired_pair();
        pc.set_grabber(Arc::new(FakeGrabber));
        phone.grab_on(&pc.fingerprint().to_hex(), "https://x.com/someone/status/1/private", Quality::Sd).unwrap();
        let err = phone_ui.wait_grab("error", "remote");
        assert!(err["message"].as_str().unwrap().contains("private"), "{err}");
    }

    #[test]
    fn a_laptop_without_grab_says_so() {
        let ((pc, _, _), (phone, phone_ui, _)) = paired_pair();
        phone.grab_on(&pc.fingerprint().to_hex(), "https://www.tiktok.com/@a/video/1", Quality::Hd).unwrap();
        let err = phone_ui.wait_grab("error", "remote");
        assert!(err["message"].as_str().unwrap().contains("can't grab"), "{err}");
    }

    #[test]
    fn grab_here_and_link_checks() {
        let (pc, pc_ui, pc_dir) = device("PC", true);
        assert!(pc.grab_here("https://www.instagram.com/reel/abc/", Quality::Hd).unwrap_err().contains("can't grab"));
        pc.set_grabber(Arc::new(FakeGrabber));
        assert!(pc.grab_here("https://www.youtube.com/watch?v=x", Quality::Hd).unwrap_err().contains("Instagram, TikTok"));
        assert!(pc.grab_here("http://192.168.1.1/", Quality::Hd).is_err());
        pc.grab_here("https://fb.watch/abc/", Quality::Audio).unwrap();
        let done = pc_ui.wait_grab("done", "here");
        assert_eq!(done["site"], "facebook");
        assert!(pc_dir.join("inbox").join("Reel by someone [abc].mp4").exists());
        assert_eq!(pc.state().received[0].from, "Grab · Facebook");
    }
}
