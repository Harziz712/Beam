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
//! | `remote`     | `{state, peer, message}`: this device's remote-control link     |
//! | `clip`       | [`ClipView`]: a clipboard shared in either direction            |
//! | `screen`     | `{state, peer, message}`: watching a screen, or being watched   |
//!
//! **Finding each other.** Devices announce themselves on the network every second
//! and answer each other's announcements (see `beam_core::discovery`). Any device
//! heard shows up in `nearby`, so the apps can draw it on the radar and pair with
//! one tap; both screens then show the four words.
//!
//! **Firewalls.** A PC whose firewall drops incoming connections can still be
//! reached: when connecting straight to it fails, this device asks it (in a
//! discovery answer, which firewalls let through) to connect out to us instead.
//!
//! Questions block the connection that asked them until [`Node::answer`] is
//! called, or until [`ASK_TIMEOUT`] passes, which counts as "no".

pub mod grab;

use beam_core::discovery::{self, Announce, Beacon, CallMe, Platform, DISCOVERY_PORT};
use beam_core::remote::{InputEvent, Shot};
use beam_core::frame::FileMeta;
use beam_core::secure::{is_not_paired, DeviceKey, Fingerprint, Tls, TrustStore};
use beam_core::session::{self, Host, Remote, Served};
use beam_core::transfer::{self, Identity, Progress, Source};
use grab::{GrabEvent, GrabProgress, Grabber, Quality, Site};
use beam_core::DEFAULT_PORT;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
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
/// How long to try connecting straight to a device before asking it to call back.
const DIRECT_TIMEOUT: Duration = Duration::from_millis(2500);
/// After a direct connection failed, go straight to call-back for this long.
const BLOCKED_FOR: Duration = Duration::from_secs(300);
/// How long to wait for a device to call back.
const CALLBACK_WAIT: Duration = Duration::from_secs(7);
/// First bytes of a call-back connection, before the token and TLS.
const CALLBACK_MAGIC: &[u8; 4] = b"BMCB";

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
    /// The discovery socket's address (all interfaces, port 47821, normally).
    pub discovery_bind: SocketAddr,
    /// Also announce to these addresses. Tests use loopback.
    pub discovery_peers: Vec<SocketAddr>,
    /// Broadcast on the local networks. Off in tests.
    pub broadcast: bool,
    /// Listen for incoming TCP connections. Tests turn it off to play a PC whose
    /// firewall drops them.
    pub accept_incoming: bool,
}

impl Config {
    pub fn new(data_dir: PathBuf, inbox: PathBuf, device_name: String, platform: Platform) -> Config {
        Config {
            data_dir,
            inbox,
            device_name,
            platform,
            port: DEFAULT_PORT,
            discovery: true,
            grab_any_link: false,
            discovery_bind: SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT)),
            discovery_peers: Vec::new(),
            broadcast: true,
            accept_incoming: true,
        }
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
    /// A paired device shared its clipboard: put `text` on this device's clipboard.
    fn clipboard(&self, _text: &str) {}
    /// A picture of the screen being watched (see [`Node::screen_connect`]). The
    /// next one is asked for when this returns, so draw (or decode) it here.
    fn screen_frame(&self, _shot: &Shot) {}
}

/// Takes pictures of this device's screen for a phone to watch (the PC app sets one).
pub trait ScreenSource: Send + Sync {
    fn capture(&self, max_width: u16) -> Result<Shot, String>;
}

/// Drives this device's mouse and keyboard for remote control (the PC app sets one).
pub trait Controller: Send + Sync {
    fn input(&self, event: &InputEvent) -> Result<(), String>;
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
    /// Clipboards are shared with paired devices.
    pub clip_sync: bool,
    /// Paired phones may control this device (after a first "Allow").
    pub remote_allowed: bool,
    /// Can this device be controlled at all (the app set a [`Controller`]).
    pub can_be_controlled: bool,
    /// The device controlling this one right now.
    pub controlled_by: Option<String>,
    /// The device watching this screen right now.
    pub screen_viewer: Option<String>,
    /// The latest clipboard shared either way.
    pub last_clip: Option<ClipView>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ClipView {
    pub text: String,
    /// "in" (arrived here) or "out" (sent from here).
    pub direction: &'static str,
    pub peer: String,
    pub at: u64,
}

#[derive(Serialize, serde::Deserialize, Clone, Debug)]
struct Settings {
    clip_sync: bool,
    remote_allowed: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { clip_sync: true, remote_allowed: true }
    }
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
    /// A paired device wants to control this one for the first time.
    Remote { id: u64, from: String },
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
    /// Where its discovery packets come from: answers and call-me requests go here.
    beacon: SocketAddr,
}

/// Waiting for a device to connect back to us.
struct Call {
    target: Fingerprint,
    tx: mpsc::Sender<TcpStream>,
    sent: Instant,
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
    beacon: Mutex<Option<Arc<Beacon>>>,
    calls: Mutex<HashMap<[u8; 16], Call>>,
    /// Tokens already called back, so one request isn't dialled twice.
    called: Mutex<HashMap<[u8; 16], Instant>>,
    /// Devices a direct connection to failed, and when.
    blocked: Mutex<HashMap<Fingerprint, Instant>>,
    answered: Mutex<HashMap<SocketAddr, Instant>>,
    settings: Mutex<Settings>,
    /// Devices allowed to control this one.
    remote_ok: Mutex<HashSet<Fingerprint>>,
    controller: Mutex<Option<Arc<dyn Controller>>>,
    controlled_by: Mutex<Option<String>>,
    screen_source: Mutex<Option<Arc<dyn ScreenSource>>>,
    screen_viewer: Mutex<Option<String>>,
    /// The user pressed Stop on screen sharing.
    screen_stop: AtomicBool,
    /// This device's open screen watch, by id; a different id means "stop".
    screen_watch: AtomicU64,
    /// This device's open remote link: its id, and where inputs go.
    remote_tx: Mutex<Option<(u64, mpsc::Sender<InputEvent>)>>,
    last_clip: Mutex<Option<ClipView>>,
    /// The last text that arrived or was sent, so the app's clipboard watcher
    /// doesn't send it straight back.
    clip_seen: Mutex<String>,
    pair_asking: AtomicBool,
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
                beacon: Mutex::new(None),
                calls: Mutex::new(HashMap::new()),
                called: Mutex::new(HashMap::new()),
                blocked: Mutex::new(HashMap::new()),
                answered: Mutex::new(HashMap::new()),
                settings: Mutex::new(Settings::default()),
                remote_ok: Mutex::new(HashSet::new()),
                controller: Mutex::new(None),
                controlled_by: Mutex::new(None),
                screen_source: Mutex::new(None),
                screen_viewer: Mutex::new(None),
                screen_stop: AtomicBool::new(false),
                screen_watch: AtomicU64::new(0),
                remote_tx: Mutex::new(None),
                last_clip: Mutex::new(None),
                clip_seen: Mutex::new(String::new()),
                pair_asking: AtomicBool::new(false),
            }),
        };
        node.load_settings();
        // Any nearby device may ask to pair at any time; the user still has to say
        // yes and compare the four words, and strangers can do nothing else.
        node.inner.tls.set_pairing_open(true);
        if node.inner.cfg.accept_incoming {
            node.start_listener();
        }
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
        let settings = i.settings.lock().unwrap().clone();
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
            clip_sync: settings.clip_sync,
            remote_allowed: settings.remote_allowed,
            can_be_controlled: i.controller.lock().unwrap().is_some(),
            controlled_by: i.controlled_by.lock().unwrap().clone(),
            screen_viewer: i.screen_viewer.lock().unwrap().clone(),
            last_clip: i.last_clip.lock().unwrap().clone(),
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
        let fp = id.and_then(Fingerprint::from_hex);
        let node = self.clone();
        thread::spawn(move || {
            let i = &node.inner;
            let tcp = match fp {
                Some(fp) => node.connect_to(&fp, addr),
                None => dial(addr),
            };
            let result = tcp.and_then(|tcp| {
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

    // ------------------------------------------------------------ settings

    /// Turn a setting on or off: `clip_sync` or `remote_allowed`.
    pub fn set_setting(&self, name: &str, on: bool) -> Result<(), String> {
        {
            let mut s = self.inner.settings.lock().unwrap();
            match name {
                "clip_sync" => s.clip_sync = on,
                "remote_allowed" => s.remote_allowed = on,
                _ => return Err(format!("unknown setting {name}")),
            }
            let _ = std::fs::create_dir_all(&self.inner.cfg.data_dir);
            let _ = std::fs::write(self.inner.cfg.data_dir.join("settings.json"), serde_json::to_vec_pretty(&*s).unwrap_or_default());
        }
        self.push_state();
        Ok(())
    }

    fn load_settings(&self) {
        let i = &self.inner;
        if let Ok(b) = std::fs::read(i.cfg.data_dir.join("settings.json")) {
            if let Ok(s) = serde_json::from_slice::<Settings>(&b) {
                *i.settings.lock().unwrap() = s;
            }
        }
        if let Ok(t) = std::fs::read_to_string(i.cfg.data_dir.join("remote-allowed.txt")) {
            *i.remote_ok.lock().unwrap() = t.lines().filter_map(|l| Fingerprint::from_hex(l.trim())).collect();
        }
    }

    fn save_remote_ok(&self) {
        let list: Vec<String> = self.inner.remote_ok.lock().unwrap().iter().map(|f| f.to_hex()).collect();
        let _ = std::fs::write(self.inner.cfg.data_dir.join("remote-allowed.txt"), list.join("\n"));
    }

    // ------------------------------------------------------------ clipboard

    /// The app's clipboard changed (or the user tapped "Send clipboard": `explicit`).
    /// Sends `text` to every paired device on the network. Returns how many.
    pub fn share_clipboard(&self, text: &str, explicit: bool) -> usize {
        let i = &self.inner;
        if text.trim().is_empty() || text.len() > 64 * 1024 {
            return 0;
        }
        if !explicit && (!i.settings.lock().unwrap().clip_sync || *i.clip_seen.lock().unwrap() == text) {
            return 0;
        }
        *i.clip_seen.lock().unwrap() = text.to_string();
        let targets: Vec<(Fingerprint, String)> = self.state().paired.iter().filter(|d| d.nearby).filter_map(|d| Some((Fingerprint::from_hex(&d.id)?, d.name.clone()))).collect();
        for (fp, name) in &targets {
            let node = self.clone();
            let (fp, name, text) = (*fp, name.clone(), text.to_string());
            thread::spawn(move || {
                let i = &node.inner;
                let Some(addr) = node.address_of(&fp) else { return };
                match node.connect_to(&fp, addr).and_then(|tcp| session::send_clipboard(&i.tls, tcp, &i.me, &text)) {
                    Ok(_) => node.clip_event(text, "out", name),
                    Err(e) if explicit => node.finished(false, format!("Couldn't send your clipboard to {name}. {}", sentence(&e))),
                    Err(_) => {}
                }
            });
        }
        targets.len()
    }

    fn clip_event(&self, text: String, direction: &'static str, peer: String) {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let view = ClipView { text, direction, peer, at };
        *self.inner.last_clip.lock().unwrap() = Some(view.clone());
        self.inner.ui.emit("clip", to_json(&view));
        self.push_state();
    }

    // ------------------------------------------------------- remote control

    /// Let paired devices control this one (after the user allows each, once).
    pub fn set_controller(&self, c: Arc<dyn Controller>) {
        *self.inner.controller.lock().unwrap() = Some(c);
    }

    /// Start controlling a paired device. Returns at once; `remote` events follow
    /// (`connecting`, then `ready`, `denied` or `closed`).
    pub fn remote_connect(&self, id: &str) -> Result<(), String> {
        let (name, fp) = self.resolve_send(id)?;
        let session = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel::<InputEvent>();
        *self.inner.remote_tx.lock().unwrap() = Some((session, tx));
        let node = self.clone();
        thread::spawn(move || {
            let i = &node.inner;
            let emit = |state: &str, message: Option<String>| i.ui.emit("remote", json!({ "state": state, "peer": name, "id": fp.to_hex(), "message": message }));
            emit("connecting", None);
            let link = node.address_of(&fp).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "gone")).and_then(|addr| {
                let tcp = node.connect_to(&fp, addr)?;
                session::open_remote(&i.tls, tcp, &i.me)
            });
            let mut link = match link {
                Ok(l) => l,
                Err(e) => {
                    node.end_remote(session);
                    return if e.kind() == io::ErrorKind::PermissionDenied {
                        emit("denied", Some(e.to_string()))
                    } else {
                        emit("closed", Some(sentence(&e)))
                    };
                }
            };
            emit("ready", None);
            let why = loop {
                let ev = match rx.recv_timeout(Duration::from_secs(4)) {
                    Ok(ev) => ev,
                    Err(mpsc::RecvTimeoutError::Timeout) => InputEvent::Ping,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                };
                if link.send(ev).is_err() {
                    break Some(format!("Lost the connection to {name}."));
                }
            };
            link.close();
            node.end_remote(session);
            emit("closed", why);
        });
        Ok(())
    }

    /// Let paired devices watch this screen (after the same one-time "Allow").
    pub fn set_screen_source(&self, s: Arc<dyn ScreenSource>) {
        *self.inner.screen_source.lock().unwrap() = Some(s);
    }

    /// Stop sharing this screen with whoever is watching.
    pub fn stop_screen(&self) {
        self.inner.screen_stop.store(true, Ordering::SeqCst);
    }

    /// Watch a paired device's screen; pictures go to [`Ui::screen_frame`], at most
    /// `max_width` wide. `screen` events report connecting/ready/denied/closed.
    pub fn screen_connect(&self, id: &str, max_width: u16) -> Result<(), String> {
        let (name, fp) = self.resolve_send(id)?;
        let watch = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        self.inner.screen_watch.store(watch, Ordering::SeqCst);
        let node = self.clone();
        thread::spawn(move || {
            let i = &node.inner;
            let emit = |state: &str, message: Option<String>| i.ui.emit("screen", json!({ "state": state, "peer": name, "id": fp.to_hex(), "message": message }));
            emit("connecting", None);
            let mut link = match node.reach(&fp).and_then(|tcp| session::open_screen(&i.tls, tcp, &i.me, max_width)) {
                Ok(l) => l,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return emit("denied", Some(e.to_string())),
                Err(e) => return emit("closed", Some(sentence(&e))),
            };
            emit("ready", None);
            let why = loop {
                if i.screen_watch.load(Ordering::SeqCst) != watch {
                    break None;
                }
                match link.next_shot() {
                    Ok(shot) => {
                        i.ui.screen_frame(&shot);
                        if link.shown().is_err() {
                            break Some(format!("Lost the connection to {name}."));
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => {
                        break Some(if e.to_string() == "stopped" { format!("{name} stopped sharing its screen.") } else { e.to_string() });
                    }
                    Err(_) => break Some(format!("Lost the connection to {name}.")),
                }
            };
            link.close();
            emit("closed", why);
        });
        Ok(())
    }

    pub fn screen_disconnect(&self) {
        self.inner.screen_watch.fetch_add(1, Ordering::SeqCst);
    }

    /// Send one action over the open remote link. False if there is none.
    pub fn remote_input(&self, ev: InputEvent) -> bool {
        match &*self.inner.remote_tx.lock().unwrap() {
            Some((_, tx)) => tx.send(ev).is_ok(),
            None => false,
        }
    }

    pub fn remote_disconnect(&self) {
        self.inner.remote_tx.lock().unwrap().take();
    }

    fn end_remote(&self, session: u64) {
        let mut tx = self.inner.remote_tx.lock().unwrap();
        if tx.as_ref().map(|(s, _)| *s) == Some(session) {
            *tx = None;
        }
    }

    /// The name of a paired device that can be sent to right now, or why not.
    pub fn send_target(&self, id: &str) -> Result<String, String> {
        self.resolve_send(id).map(|(name, _)| name)
    }

    fn reach(&self, fp: &Fingerprint) -> io::Result<TcpStream> {
        let addr = self.address_of(fp).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "That device isn't on this network right now."))?;
        self.connect_to(fp, addr)
    }

    /// Send files to a paired device. Returns at once; progress and the outcome
    /// arrive as events. Open files in `files` are closed when the transfer ends.
    pub fn send(&self, id: &str, files: Vec<Source>) -> Result<(), String> {
        let (name, fp) = self.resolve_send(id)?;
        if files.is_empty() {
            return Err("Pick at least one file.".into());
        }
        let node = self.clone();
        thread::spawn(move || {
            let i = &node.inner;
            i.ui.emit("progress", to_json(&ProgressView { direction: "prep", peer: name.clone(), file: String::new(), done: 0, total: 0 }));
            let result = transfer::prepare_sources(files).and_then(|prepared| {
                let tcp = node.reach(&fp)?;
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
        if self.inner.remote_ok.lock().unwrap().remove(&fp) {
            self.save_remote_ok();
        }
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
        let (name, fp) = self.resolve_send(id)?;
        let (job, _) = self.new_grab_job();
        let node = self.clone();
        let link = link.to_string();
        thread::spawn(move || {
            let i = &node.inner;
            let peer = Some(name.clone());
            node.emit_grab(GrabEvent::new(job, "remote", peer.clone(), site, "fetch"));
            let mut last = Instant::now() - PROGRESS_EVERY;
            let mut last_in = Instant::now() - PROGRESS_EVERY;
            let result = node.reach(&fp).and_then(|tcp| {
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
        // Pairing requests are always allowed now (see `start`); the timed window
        // only remains for the CLI's `receive --pair` habits.
        *self.inner.pairing_until.lock().unwrap() = open.then(|| Instant::now() + PAIRING_WINDOW);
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

    fn resolve_send(&self, id: &str) -> Result<(String, Fingerprint), String> {
        let fp = Fingerprint::from_hex(id).ok_or("unknown device")?;
        let name = self.inner.tls.trust().get(&fp).map(|p| p.name).ok_or("That device isn't paired with this one.")?;
        self.address_of(&fp)
            .ok_or_else(|| format!("{name} isn't on this network right now. Open Beam on it, on the same Wi-Fi or hotspot."))?;
        Ok((name, fp))
    }

    /// Connect to `fp` at `addr`; if that fails (a firewall on the other side),
    /// ask it to connect back to us through discovery.
    fn connect_to(&self, fp: &Fingerprint, addr: SocketAddr) -> io::Result<TcpStream> {
        let i = &self.inner;
        let blocked = i.blocked.lock().unwrap().get(fp).is_some_and(|t| t.elapsed() < BLOCKED_FOR);
        let mut first_err = None;
        if !blocked {
            match TcpStream::connect_timeout(&addr, DIRECT_TIMEOUT) {
                Ok(tcp) => {
                    i.blocked.lock().unwrap().remove(fp);
                    return Ok(tcp);
                }
                Err(e) => {
                    i.blocked.lock().unwrap().insert(*fp, Instant::now());
                    first_err = Some(e);
                }
            }
        }
        let fail = |e: Option<io::Error>| e.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "no answer"));
        let Some(beacon) = i.beacon.lock().unwrap().clone() else { return Err(fail(first_err)) };
        let beacon_addr = i.nearby.lock().unwrap().get(fp).map(|n| n.beacon);
        let Some(beacon_addr) = beacon_addr else { return Err(fail(first_err)) };

        let token = new_token(fp);
        let (tx, rx) = mpsc::channel();
        i.calls.lock().unwrap().insert(token, Call { target: *fp, tx, sent: Instant::now() });
        // Ask now; the discovery thread asks again each time it hears that device,
        // which is when its firewall will let the request in.
        let _ = beacon.send_to(&self.announcement(true, Some(CallMe { target: fp.to_hex(), token })), beacon_addr);
        let got = rx.recv_timeout(CALLBACK_WAIT);
        i.calls.lock().unwrap().remove(&token);
        match got {
            Ok(tcp) => {
                if blocked {
                    // Try the direct way again later in case the firewall was opened.
                    let mut b = i.blocked.lock().unwrap();
                    if b.get(fp).is_some_and(|t| t.elapsed() > BLOCKED_FOR / 2) {
                        b.remove(fp);
                    }
                }
                Ok(tcp)
            }
            Err(_) => Err(fail(first_err)),
        }
    }

    fn announcement(&self, reply: bool, call: Option<CallMe>) -> Announce {
        let i = &self.inner;
        Announce { device_id: i.me.device_id.clone(), device_name: i.me.device_name.clone(), port: i.cfg.port, platform: i.cfg.platform, reply, call }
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
                thread::spawn(move || node.incoming(tcp));
            }
        });
    }

    /// A connection arrived: either a device calling us back (see [`Node::connect_to`])
    /// or a normal TLS connection.
    fn incoming(&self, mut tcp: TcpStream) {
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
        let mut head = [0u8; 4];
        let mut seen = 0;
        for _ in 0..50 {
            match tcp.peek(&mut head) {
                Ok(n) if n >= 4 => {
                    seen = n;
                    break;
                }
                Ok(0) => return,
                Ok(n) => {
                    seen = n;
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return,
            }
        }
        if seen >= 4 && &head == CALLBACK_MAGIC {
            let mut buf = [0u8; 20];
            if tcp.read_exact(&mut buf).is_err() {
                return;
            }
            let token: [u8; 16] = buf[4..].try_into().unwrap();
            let call = self.inner.calls.lock().unwrap().remove(&token);
            if let Some(call) = call {
                let _ = tcp.set_read_timeout(None);
                let _ = call.tx.send(tcp);
            }
            return;
        }
        self.serve_one(tcp);
    }

    /// Another device asked us to connect to it: do, and serve it as if it had
    /// connected to us.
    fn call_back(&self, a: &Announce, from: SocketAddr, call: &CallMe) {
        let i = &self.inner;
        if call.target != i.me.device_id || !(is_lan(from.ip())) {
            return;
        }
        {
            let mut called = i.called.lock().unwrap();
            called.retain(|_, t| t.elapsed() < Duration::from_secs(30));
            if called.len() > 64 || called.insert(call.token, Instant::now()).is_some() {
                return;
            }
        }
        let node = self.clone();
        let (addr, token) = (SocketAddr::new(from.ip(), a.port), call.token);
        thread::spawn(move || {
            let Ok(mut tcp) = TcpStream::connect_timeout(&addr, Duration::from_secs(4)) else { return };
            let mut head = CALLBACK_MAGIC.to_vec();
            head.extend_from_slice(&token);
            if tcp.write_all(&head).is_ok() {
                node.serve_one(tcp);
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
            Ok(Served::Clipboard(_)) => {}
            Ok(Served::ScreenEnded(_, _)) => {}
            Ok(Served::RemoteEnded(r, _)) => {
                let mut by = i.controlled_by.lock().unwrap();
                if by.as_deref() == Some(r.name.as_str()) {
                    *by = None;
                }
            }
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
        let beacon = match Beacon::bind_addr(i.cfg.discovery_bind) {
            Ok(mut b) => {
                b.peers = i.cfg.discovery_peers.clone();
                b.broadcast = i.cfg.broadcast;
                Arc::new(b)
            }
            Err(_) => {
                // Port taken (another Beam?): announce only, from a spare socket.
                let me = self.announcement(false, None);
                let node = self.clone();
                thread::spawn(move || {
                    while !node.inner.stopped.load(Ordering::SeqCst) {
                        let _ = discovery::announce(&me);
                        thread::sleep(Duration::from_secs(2));
                    }
                });
                return;
            }
        };
        *i.beacon.lock().unwrap() = Some(beacon.clone());
        let node = self.clone();
        thread::spawn(move || {
            let mut next = Instant::now();
            let mut tidy = Instant::now();
            while !node.inner.stopped.load(Ordering::SeqCst) {
                if Instant::now() >= next {
                    let _ = beacon.announce(&node.announcement(false, None));
                    next = Instant::now() + Duration::from_secs(1);
                }
                match beacon.recv(next.saturating_duration_since(Instant::now()).max(Duration::from_millis(10))) {
                    Ok(Some((a, from))) => node.heard(&beacon, a, from),
                    Ok(None) => {}
                    Err(_) => thread::sleep(Duration::from_millis(200)),
                }
                if tidy.elapsed() > Duration::from_secs(2) {
                    tidy = Instant::now();
                    let gone = {
                        let mut nearby = node.inner.nearby.lock().unwrap();
                        let before = nearby.values().filter(|n| n.seen.elapsed() < NEARBY_TTL).count();
                        nearby.retain(|_, n| n.seen.elapsed() < NEARBY_TTL * 3);
                        before != nearby.values().filter(|n| n.seen.elapsed() < NEARBY_TTL).count()
                    };
                    if gone {
                        node.push_state();
                    }
                }
            }
        });
    }

    /// One announcement arrived from `from`.
    fn heard(&self, beacon: &Beacon, a: Announce, from: SocketAddr) {
        let i = &self.inner;
        let Some(fp) = Fingerprint::from_hex(&a.device_id) else { return };
        if fp == i.tls.fingerprint() {
            return;
        }
        if let Some(call) = &a.call {
            self.call_back(&a, from, call);
        }
        let addr = SocketAddr::new(from.ip(), a.port);
        let changed = {
            let mut nearby = i.nearby.lock().unwrap();
            let entry = Nearby { name: a.device_name.clone(), addr, platform: a.platform, seen: Instant::now(), beacon: from };
            nearby.insert(fp, entry).is_none_or(|old| old.addr != addr || old.name != a.device_name || old.seen.elapsed() >= NEARBY_TTL)
        };
        if i.tls.trust().is_trusted(&fp) {
            i.last_addr.lock().unwrap().insert(fp, addr);
        }
        // Answer broadcasts (not answers), at most twice a second per sender.
        if !a.reply {
            let mut answered = i.answered.lock().unwrap();
            if answered.get(&from).is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                answered.insert(from, Instant::now());
                answered.retain(|_, t| t.elapsed() < Duration::from_secs(10));
                let _ = beacon.send_to(&self.announcement(true, None), from);
            }
        }
        // Waiting for this device to call us back? Ask again now: its firewall lets
        // packets in right after it has sent one to us.
        let waiting: Vec<[u8; 16]> = {
            let mut calls = i.calls.lock().unwrap();
            calls
                .iter_mut()
                .filter(|(_, c)| c.target == fp && c.sent.elapsed() > Duration::from_millis(250))
                .map(|(t, c)| {
                    c.sent = Instant::now();
                    *t
                })
                .collect()
        };
        for token in waiting {
            let _ = beacon.send_to(&self.announcement(true, Some(CallMe { target: a.device_id.clone(), token })), from);
        }
        if changed {
            self.push_state();
        }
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

impl NodeHost {
    /// Remote control and screen sharing: switched on here, and allowed for this device once.
    fn permit(&mut self, remote: &Remote) -> Result<(), String> {
        let node = self.node.clone();
        let i = &node.inner;
        if !i.settings.lock().unwrap().remote_allowed {
            return Err(format!("Remote control is turned off on {}. Turn it on in Beam there.", i.me.device_name));
        }
        if !i.remote_ok.lock().unwrap().contains(&remote.key) {
            let from = remote.name.clone();
            if !node.ask(|id| Question::Remote { id, from }) {
                return Err(format!("{} said no.", i.me.device_name));
            }
            i.remote_ok.lock().unwrap().insert(remote.key);
            node.save_remote_ok();
        }
        Ok(())
    }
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
        // One pairing question at a time, so a stranger can't flood the screen.
        let asking = &self.node.inner.pair_asking;
        if asking.swap(true, Ordering::SeqCst) {
            return false;
        }
        let from = remote.name.clone();
        let yes = self.node.ask(|id| Question::Pair { id, from, words, asked_by_them: true });
        asking.store(false, Ordering::SeqCst);
        yes
    }

    fn clipboard(&mut self, remote: &Remote, text: &str) {
        let i = &self.node.inner;
        if !i.settings.lock().unwrap().clip_sync {
            return;
        }
        *i.clip_seen.lock().unwrap() = text.to_string();
        i.ui.clipboard(text);
        self.node.clip_event(text.to_string(), "in", remote.name.clone());
    }

    fn allow_remote(&mut self, remote: &Remote) -> Result<(), String> {
        let node = self.node.clone();
        let i = &node.inner;
        if i.controller.lock().unwrap().is_none() {
            return Err(format!("{} can't be controlled.", i.me.device_name));
        }
        self.permit(remote)?;
        *i.controlled_by.lock().unwrap() = Some(remote.name.clone());
        i.ui.emit("remote", json!({ "state": "controlled", "peer": remote.name }));
        node.push_state();
        Ok(())
    }

    fn allow_screen(&mut self, remote: &Remote) -> Result<(), String> {
        let node = self.node.clone();
        let i = &node.inner;
        if i.screen_source.lock().unwrap().is_none() {
            return Err(format!("{} can't share its screen.", i.me.device_name));
        }
        self.permit(remote)?;
        i.screen_stop.store(false, Ordering::SeqCst);
        *i.screen_viewer.lock().unwrap() = Some(remote.name.clone());
        i.ui.emit("screen", json!({ "state": "viewed", "peer": remote.name }));
        node.push_state();
        Ok(())
    }

    fn capture(&mut self, _remote: &Remote, max_width: u16) -> Result<Shot, String> {
        let src = self.node.inner.screen_source.lock().unwrap().clone();
        src.ok_or_else(|| "This device can't share its screen.".to_string())?.capture(max_width)
    }

    fn screen_stopped(&mut self, _remote: &Remote) -> bool {
        let i = &self.node.inner;
        i.screen_stop.load(Ordering::SeqCst) || !i.settings.lock().unwrap().remote_allowed
    }

    fn screen_ended(&mut self, remote: &Remote) {
        let i = &self.node.inner;
        {
            let mut v = i.screen_viewer.lock().unwrap();
            if v.as_deref() == Some(remote.name.as_str()) {
                *v = None;
            }
        }
        i.ui.emit("screen", json!({ "state": "ended", "peer": remote.name }));
        self.node.push_state();
    }

    fn input(&mut self, _remote: &Remote, event: &InputEvent) {
        if matches!(event, InputEvent::Ping) {
            return;
        }
        let c = self.node.inner.controller.lock().unwrap().clone();
        if let Some(c) = c {
            let _ = c.input(event);
        }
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
        Platform::Mac => "mac",
        Platform::Other => "other",
    }
}

fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// A fresh token for a call-back request. It only has to be unique: whoever
/// answers must still prove the right key in the TLS handshake.
fn new_token(fp: &Fingerprint) -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut seed = Vec::new();
    seed.extend_from_slice(&fp.0);
    seed.extend_from_slice(&COUNTER.fetch_add(1, Ordering::SeqCst).to_be_bytes());
    seed.extend_from_slice(&SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0).to_be_bytes());
    seed.extend_from_slice(&std::process::id().to_be_bytes());
    beam_core::sha256::sha256(&seed)[..16].try_into().unwrap()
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
        fn clipboard(&self, text: &str) {
            self.events.lock().unwrap().push(("set-clipboard".into(), json!(text)));
            self.changed.notify_all();
        }
        fn screen_frame(&self, shot: &Shot) {
            self.events.lock().unwrap().push(("frame".into(), json!({ "w": shot.width, "n": shot.jpeg[2] })));
            self.changed.notify_all();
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

    impl Robot {
        fn wait_event(&self, name: &str, pred: impl Fn(&Value) -> bool) -> Value {
            let mut ev = self.events.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(25);
            loop {
                if let Some((_, v)) = ev.iter().find(|(e, v)| e == name && pred(v)) {
                    return v.clone();
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "{}: no {name} event: {:?}", self.name, *ev);
                ev = self.changed.wait_timeout(ev, left).unwrap().0;
            }
        }
    }

    fn free_udp() -> SocketAddr {
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap()
    }

    /// Two devices that find each other through discovery on loopback. The PC
    /// accepts no incoming connections at all, like a PC behind Windows Firewall.
    fn on_the_same_network() -> (TestDevice, TestDevice) {
        static PICK: Mutex<()> = Mutex::new(());
        let _g = PICK.lock().unwrap();
        let (pc_udp, phone_udp) = (free_udp(), free_udp());
        let make = |name: &'static str, udp: SocketAddr, peer: SocketAddr, incoming: bool| {
            let dir = std::env::temp_dir().join(format!("beam-node-{}-{name}-{}", std::process::id(), udp.port()));
            let _ = std::fs::remove_dir_all(&dir);
            let robot = Arc::new(Robot { name, node: Mutex::new(None), events: Mutex::new(Vec::new()), changed: Condvar::new(), yes: true });
            let mut cfg = Config::new(dir.join("data"), dir.join("inbox"), name.into(), Platform::Other);
            cfg.port = free_port();
            cfg.discovery_bind = udp;
            cfg.discovery_peers = vec![peer];
            cfg.broadcast = false;
            cfg.accept_incoming = incoming;
            let node = Node::start(cfg, robot.clone()).unwrap();
            *robot.node.lock().unwrap() = Some(node.clone());
            (node, robot, dir)
        };
        (make("PC", pc_udp, phone_udp, false), make("Phone", phone_udp, pc_udp, true))
    }

    struct Recorder(Mutex<Vec<InputEvent>>);
    impl Controller for Recorder {
        fn input(&self, e: &InputEvent) -> Result<(), String> {
            self.0.lock().unwrap().push(e.clone());
            Ok(())
        }
    }

    #[test]
    fn firewalled_pc_is_found_paired_sent_to_and_controlled() {
        let ((pc, pc_ui, pc_dir), (phone, phone_ui, phone_dir)) = on_the_same_network();
        let pc_id = pc.fingerprint().to_hex();

        // Both see each other on the radar within a few seconds.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(phone.state().nearby.iter().any(|d| d.id == pc_id) && pc.state().nearby.iter().any(|d| d.name == "Phone")) {
            assert!(Instant::now() < deadline, "not found: phone sees {:?}, pc sees {:?}", phone.state().nearby, pc.state().nearby);
            thread::sleep(Duration::from_millis(100));
        }

        // Tap to pair. The PC can't be connected to, so it calls the phone back.
        phone.pair_with(Some(&pc_id), None).unwrap();
        let f = phone_ui.wait_finished(1);
        assert!(f[0].ok, "{}", f[0].message);
        assert!(pc_ui.wait_finished(1)[0].ok);
        assert_eq!(pc.state().paired[0].name, "Phone");
        assert!(phone.state().paired[0].nearby);

        // A file, phone → PC.
        std::fs::create_dir_all(&phone_dir).unwrap();
        let src = phone_dir.join("notes.txt");
        std::fs::write(&src, b"through the firewall").unwrap();
        phone.send(&pc_id, vec![Source::Path(src)]).unwrap();
        let f = phone_ui.wait_finished(2);
        assert!(f[1].ok, "{}", f[1].message);
        assert_eq!(std::fs::read(pc_dir.join("inbox").join("notes.txt")).unwrap(), b"through the firewall");

        // Clipboard, phone → PC, and not echoed back when the PC's watcher sees it.
        assert_eq!(phone.share_clipboard("OTP 482913", false), 1);
        assert_eq!(pc_ui.wait_event("set-clipboard", |_| true), json!("OTP 482913"));
        assert_eq!(pc.share_clipboard("OTP 482913", false), 0, "no echo");
        assert_eq!(pc.state().last_clip.unwrap().direction, "in");
        // PC → phone (the PC connects out, which its firewall allows).
        assert_eq!(pc.share_clipboard("https://maps.app/xyz", false), 1);
        assert_eq!(phone_ui.wait_event("set-clipboard", |_| true), json!("https://maps.app/xyz"));

        // Remote control: refused without a controller, then allowed once and used.
        phone.remote_connect(&pc_id).unwrap();
        let denied = phone_ui.wait_event("remote", |v| v["state"] == "denied");
        assert!(denied["message"].as_str().unwrap().contains("can't be controlled"), "{denied}");
        let rec = Arc::new(Recorder(Mutex::new(Vec::new())));
        pc.set_controller(rec.clone());
        phone.remote_connect(&pc_id).unwrap();
        phone_ui.wait_event("remote", |v| v["state"] == "ready");
        pc_ui.wait_event("ask", |v| v["kind"] == "remote");
        assert!(phone.remote_input(InputEvent::Move { dx: 10, dy: 4 }));
        assert!(phone.remote_input(InputEvent::Text { text: "hello".into() }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while rec.0.lock().unwrap().len() < 2 {
            assert!(Instant::now() < deadline, "inputs didn't arrive");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(rec.0.lock().unwrap()[0], InputEvent::Move { dx: 10, dy: 4 });
        assert_eq!(pc.state().controlled_by.as_deref(), Some("Phone"));
        phone.remote_disconnect();
        phone_ui.wait_event("remote", |v| v["state"] == "closed");
        let deadline = Instant::now() + Duration::from_secs(5);
        while pc.state().controlled_by.is_some() {
            assert!(Instant::now() < deadline, "PC still shows it is controlled");
            thread::sleep(Duration::from_millis(50));
        }

        // Turning remote control off on the PC refuses the next attempt.
        pc.set_setting("remote_allowed", false).unwrap();
        phone.remote_connect(&pc_id).unwrap();
        let n = phone_ui.events.lock().unwrap().iter().filter(|(e, v)| e == "remote" && v["state"] == "denied").count();
        let deadline = Instant::now() + Duration::from_secs(15);
        while phone_ui.events.lock().unwrap().iter().filter(|(e, v)| e == "remote" && v["state"] == "denied").count() == n {
            assert!(Instant::now() < deadline, "not refused");
            thread::sleep(Duration::from_millis(50));
        }
        // Settings stick.
        assert!(std::fs::read_to_string(pc_dir.join("data").join("settings.json")).unwrap().contains("\"remote_allowed\": false"));
    }

    fn paired_pair() -> (TestDevice, TestDevice) {
        let pc = device("PC", true);
        let phone = device("Phone", true);
        pc.0.open_pairing();
        phone.0.pair_with(None, Some(&format!("127.0.0.1:{}", pc.0.inner.cfg.port))).unwrap();
        phone.1.wait_finished(1);
        pc.1.wait_finished(1);
        (pc, phone)
    }

    /// A screen whose picture changes every time.
    struct Moving(AtomicU64);
    impl ScreenSource for Moving {
        fn capture(&self, max_width: u16) -> Result<Shot, String> {
            let n = self.0.fetch_add(1, Ordering::SeqCst) as u8;
            Ok(Shot { width: max_width, height: 10, jpeg: vec![0xFF, 0xD8, n] })
        }
    }

    #[test]
    fn phone_watches_the_pc_screen_until_the_pc_stops() {
        let ((pc, pc_ui, _), (phone, phone_ui, _)) = paired_pair();
        let pc_id = pc.fingerprint().to_hex();
        phone.screen_connect(&pc_id, 800).unwrap();
        let denied = phone_ui.wait_event("screen", |v| v["state"] == "denied");
        assert!(denied["message"].as_str().unwrap().contains("can't share its screen"), "{denied}");

        pc.set_screen_source(Arc::new(Moving(AtomicU64::new(0))));
        phone.screen_connect(&pc_id, 800).unwrap();
        pc_ui.wait_event("ask", |v| v["kind"] == "remote"); // the one-time Allow
        phone_ui.wait_event("screen", |v| v["state"] == "ready");
        phone_ui.wait_event("frame", |v| v["n"] == 3);
        assert_eq!(phone_ui.wait_event("frame", |_| true)["w"], 800);
        pc_ui.wait_event("screen", |v| v["state"] == "viewed");
        assert_eq!(pc.state().screen_viewer.as_deref(), Some("Phone"));

        pc.stop_screen();
        let closed = phone_ui.wait_event("screen", |v| v["state"] == "closed");
        assert_eq!(closed["message"], "PC stopped sharing its screen.");
        pc_ui.wait_event("screen", |v| v["state"] == "ended");
        assert_eq!(pc.state().screen_viewer, None);

        // Allowed once: watching again needs no question, and the phone can leave.
        let asks = pc_ui.events.lock().unwrap().iter().filter(|(e, _)| e == "ask").count();
        phone.screen_connect(&pc_id, 640).unwrap();
        phone_ui.wait_event("frame", |v| v["w"] == 640);
        phone.screen_disconnect();
        let deadline = Instant::now() + Duration::from_secs(20);
        while pc.state().screen_viewer.is_some() {
            assert!(Instant::now() < deadline, "PC still thinks it is watched");
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(pc_ui.events.lock().unwrap().iter().filter(|(e, _)| e == "ask").count(), asks);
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
