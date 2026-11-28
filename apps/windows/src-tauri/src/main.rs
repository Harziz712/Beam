//! Beam for Windows.
//!
//! A small window plus a tray icon. The Rust side owns everything that touches the
//! network (all of it through `beam-core`); the web UI in `../ui` only shows state
//! and asks the user questions. They talk through Tauri commands (UI → Rust) and
//! events (Rust → UI):
//!
//! | Event       | When                                                                  |
//! | ----------- | --------------------------------------------------------------------- |
//! | `state`     | paired devices, nearby devices or the pairing window changed          |
//! | `ask`       | a question for the user: pairing words, or an incoming file offer     |
//! | `ask-closed`| that question was answered or timed out                               |
//! | `progress`  | bytes moved in a transfer                                             |
//! | `finished`  | a transfer or pairing ended, with a sentence to show                  |
//! | `drag`      | files are being dragged over the window (true / false)                |
//! | `dropped`   | files were dropped on the window                                      |
//!
//! Closing the window hides it to the tray, so the PC keeps receiving.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use beam_core::discovery::{self, Announce, Platform, DISCOVERY_PORT};
use beam_core::frame::FileMeta;
use beam_core::secure::{is_not_paired, DeviceKey, Fingerprint, Tls, TrustStore};
use beam_core::session::{self, Host, Remote, Served};
use beam_core::transfer::{self, Identity, Progress};
use beam_core::DEFAULT_PORT;
use serde::Serialize;
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, State, WindowEvent};
use tauri_plugin_dialog::DialogExt;

/// How long the pairing window stays open after "Pair new device".
const PAIRING_WINDOW: Duration = Duration::from_secs(120);
/// How long a question waits for the user before it counts as "no".
const ASK_TIMEOUT: Duration = Duration::from_secs(90);
/// A device not heard from for this long is no longer "nearby".
const NEARBY_TTL: Duration = Duration::from_secs(8);

// ------------------------------------------------------------------ state

struct Nearby {
    name: String,
    addr: SocketAddr,
    platform: Platform,
    seen: Instant,
}

struct Beam {
    tls: Tls,
    me: Identity,
    inbox: PathBuf,
    /// Set when the listening port could not be opened.
    listen_error: Mutex<Option<String>>,
    nearby: Mutex<HashMap<Fingerprint, Nearby>>,
    /// Last address each device was reached at, for devices not currently announcing.
    last_addr: Mutex<HashMap<Fingerprint, SocketAddr>>,
    pairing_until: Mutex<Option<Instant>>,
    questions: Mutex<HashMap<u64, mpsc::Sender<bool>>>,
    next_id: AtomicU64,
    received: Mutex<Vec<ReceivedView>>,
}

type Shared = Arc<Beam>;

// --------------------------------------------------------- what the UI sees

#[derive(Serialize, Clone)]
struct DeviceView {
    id: String,
    short: String,
    name: String,
    platform: &'static str,
    paired: bool,
    /// "192.168.43.1:47820" when it is on this network right now.
    address: Option<String>,
}

#[derive(Serialize, Clone)]
struct StateView {
    me: String,
    short: String,
    inbox: String,
    port: u16,
    listen_error: Option<String>,
    pairing_seconds_left: u64,
    paired: Vec<DeviceView>,
    /// Devices on this network that are not paired yet.
    nearby: Vec<DeviceView>,
    received: Vec<ReceivedView>,
}

#[derive(Serialize, Clone)]
struct ReceivedView {
    name: String,
    path: String,
    size: u64,
    from: String,
    at: u64,
}

#[derive(Serialize, Clone)]
struct FileView {
    name: String,
    size: u64,
}

#[derive(Serialize, Clone)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Question {
    /// `asked_by_them`: the other device started pairing (else this PC did).
    Pair { id: u64, from: String, words: [&'static str; 4], asked_by_them: bool },
    Offer { id: u64, from: String, files: Vec<FileView>, total: u64 },
}

#[derive(Serialize, Clone)]
struct ProgressView {
    direction: &'static str,
    peer: String,
    file: String,
    done: u64,
    total: u64,
}

#[derive(Serialize, Clone)]
struct Finished {
    ok: bool,
    message: String,
}

impl Beam {
    fn view(&self) -> StateView {
        let now = Instant::now();
        let nearby = self.nearby.lock().unwrap();
        let last = self.last_addr.lock().unwrap();
        let fresh = |fp: &Fingerprint| nearby.get(fp).filter(|n| now.duration_since(n.seen) < NEARBY_TTL);
        let paired = self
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
                    platform: n.map(|n| platform_name(n.platform)).unwrap_or("android"),
                    paired: true,
                    address: n.map(|n| n.addr.to_string()).or_else(|| last.get(&p.fingerprint).map(|a| a.to_string())),
                }
            })
            .collect();
        let mut unpaired: Vec<DeviceView> = nearby
            .iter()
            .filter(|(fp, n)| now.duration_since(n.seen) < NEARBY_TTL && !self.tls.trust().is_trusted(fp))
            .map(|(fp, n)| DeviceView {
                id: fp.to_hex(),
                short: fp.short(),
                name: n.name.clone(),
                platform: platform_name(n.platform),
                paired: false,
                address: Some(n.addr.to_string()),
            })
            .collect();
        unpaired.sort_by(|a, b| a.name.cmp(&b.name));
        let left = self.pairing_until.lock().unwrap().map(|t| t.saturating_duration_since(now).as_secs()).unwrap_or(0);
        StateView {
            me: self.me.device_name.clone(),
            short: self.tls.fingerprint().short(),
            inbox: self.inbox.display().to_string(),
            port: DEFAULT_PORT,
            listen_error: self.listen_error.lock().unwrap().clone(),
            pairing_seconds_left: left,
            paired,
            nearby: unpaired,
            received: self.received.lock().unwrap().clone(),
        }
    }

    fn address_of(&self, fp: &Fingerprint) -> Option<SocketAddr> {
        let nearby = self.nearby.lock().unwrap();
        if let Some(n) = nearby.get(fp).filter(|n| n.seen.elapsed() < NEARBY_TTL) {
            return Some(n.addr);
        }
        self.last_addr.lock().unwrap().get(fp).copied()
    }

    fn set_pairing(&self, open: bool) {
        *self.pairing_until.lock().unwrap() = open.then(|| Instant::now() + PAIRING_WINDOW);
        self.tls.set_pairing_open(open);
    }
}

fn platform_name(p: Platform) -> &'static str {
    match p {
        Platform::Android => "android",
        Platform::Windows => "windows",
        Platform::Other => "other",
    }
}

fn push_state(app: &AppHandle) {
    let beam = app.state::<Shared>();
    let _ = app.emit("state", beam.view());
}

fn finished(app: &AppHandle, ok: bool, message: impl Into<String>) {
    let _ = app.emit("finished", Finished { ok, message: message.into() });
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Put a question on screen and wait for the answer (or the timeout, which is "no").
fn ask(app: &AppHandle, make: impl FnOnce(u64) -> Question) -> bool {
    let beam = app.state::<Shared>();
    let id = beam.next_id.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    beam.questions.lock().unwrap().insert(id, tx);
    show_window(app);
    let _ = app.emit("ask", make(id));
    let answer = rx.recv_timeout(ASK_TIMEOUT).unwrap_or(false);
    beam.questions.lock().unwrap().remove(&id);
    let _ = app.emit("ask-closed", id);
    answer
}

fn files_view(files: &[FileMeta]) -> (Vec<FileView>, u64) {
    let total = files.iter().map(|f| f.size).sum();
    (files.iter().map(|f| FileView { name: f.name.clone(), size: f.size }).collect(), total)
}

// ------------------------------------------------------- receiving (server)

/// The receiving side's questions go to the window.
struct WindowHost {
    app: AppHandle,
    last_progress: Instant,
}

impl Host for WindowHost {
    fn confirm_pairing(&mut self, remote: &Remote, words: [&'static str; 4]) -> bool {
        let from = remote.name.clone();
        ask(&self.app, |id| Question::Pair { id, from, words, asked_by_them: true })
    }

    fn accept_offer(&mut self, remote: &Remote, files: &[FileMeta]) -> bool {
        let (files, total) = files_view(files);
        let from = remote.name.clone();
        ask(&self.app, |id| Question::Offer { id, from, files, total })
    }

    fn progress(&mut self, remote: &Remote, p: &Progress) {
        if self.last_progress.elapsed() < Duration::from_millis(100) && p.bytes_done < p.bytes_total {
            return;
        }
        self.last_progress = Instant::now();
        let _ = self.app.emit(
            "progress",
            ProgressView { direction: "in", peer: remote.name.clone(), file: p.file_name.clone(), done: p.bytes_done, total: p.bytes_total },
        );
    }
}

fn start_listener(app: AppHandle) {
    let listener = match TcpListener::bind(("0.0.0.0", DEFAULT_PORT)) {
        Ok(l) => l,
        Err(e) => {
            let msg = format!(
                "Can't receive: port {DEFAULT_PORT} is in use ({e}). Close `beam receive` or another copy of Beam, then restart Beam."
            );
            *app.state::<Shared>().listen_error.lock().unwrap() = Some(msg);
            push_state(&app);
            return;
        }
    };
    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(tcp) = conn else { continue };
            let app = app.clone();
            thread::spawn(move || serve_one(app, tcp));
        }
    });
}

fn serve_one(app: AppHandle, tcp: TcpStream) {
    let beam = app.state::<Shared>().inner().clone();
    let ip = tcp.peer_addr().ok();
    let mut host = WindowHost { app: app.clone(), last_progress: Instant::now() };
    match session::serve(&beam.tls, tcp, &beam.me, &beam.inbox, &mut host) {
        Ok(Served::Paired(r)) => {
            if let Some(ip) = ip {
                beam.last_addr.lock().unwrap().insert(r.key, SocketAddr::new(ip.ip(), DEFAULT_PORT));
            }
            beam.set_pairing(false);
            finished(&app, true, format!("Paired with {}. You can send files both ways now.", r.name));
        }
        Ok(Served::PairingDeclined(r)) => finished(&app, false, format!("Not paired with {}: the words weren't confirmed on both screens.", r.name)),
        Ok(Served::Received(r, report)) if report.declined => finished(&app, false, format!("Declined files from {}.", r.name)),
        Ok(Served::Received(r, report)) => {
            let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let mut list = beam.received.lock().unwrap();
            for p in &report.saved {
                let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                list.insert(0, ReceivedView { name, path: p.display().to_string(), size, from: r.name.clone(), at });
            }
            list.truncate(30);
            drop(list);
            let n = report.saved.len();
            finished(&app, true, format!("Received {n} file{} from {}.", if n == 1 { "" } else { "s" }, r.name));
        }
        // Strangers knocking are refused quietly; there is nothing for the user to do.
        Err(e) if is_not_paired(&e) || e.kind() == io::ErrorKind::PermissionDenied => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof || e.kind() == io::ErrorKind::ConnectionReset => {
            finished(&app, false, "The transfer stopped because the phone disconnected. Send again and it will pick up where it stopped.")
        }
        Err(e) => finished(&app, false, format!("Something went wrong: {e}")),
    }
    push_state(&app);
}

// ---------------------------------------------- discovery (both directions)

fn start_discovery(app: AppHandle) {
    let beam = app.state::<Shared>().inner().clone();
    // Tell the network we are here.
    let me = Announce { device_id: beam.me.device_id.clone(), device_name: beam.me.device_name.clone(), port: DEFAULT_PORT, platform: Platform::Windows };
    thread::spawn(move || loop {
        let _ = discovery::announce(&me);
        thread::sleep(Duration::from_secs(2));
    });

    // Listen for everyone else, and close the pairing window when it runs out.
    thread::spawn(move || loop {
        let heard = discovery::listen(DISCOVERY_PORT, Duration::from_secs(2)).unwrap_or_else(|_| {
            thread::sleep(Duration::from_secs(2));
            Vec::new()
        });
        let mut changed = false;
        {
            let mut nearby = beam.nearby.lock().unwrap();
            for (a, from) in heard {
                let Some(fp) = Fingerprint::from_hex(&a.device_id) else { continue };
                if fp == beam.tls.fingerprint() {
                    continue;
                }
                let addr = SocketAddr::new(from.ip(), a.port);
                let entry = Nearby { name: a.device_name, addr, platform: a.platform, seen: Instant::now() };
                changed |= nearby.insert(fp, entry).is_none_or(|old| old.addr != addr || old.seen.elapsed() >= NEARBY_TTL);
                if beam.tls.trust().is_trusted(&fp) {
                    beam.last_addr.lock().unwrap().insert(fp, addr);
                }
            }
            let before = nearby.len();
            nearby.retain(|_, n| n.seen.elapsed() < NEARBY_TTL * 3);
            changed |= nearby.len() != before;
        }
        let expired = beam.pairing_until.lock().unwrap().is_some_and(|t| Instant::now() >= t);
        if expired {
            beam.set_pairing(false);
        }
        if changed || expired || beam.tls.pairing_open() {
            push_state(&app);
        }
    });
}

// ----------------------------------------------------------- commands

#[tauri::command]
fn get_state(beam: State<'_, Shared>) -> StateView {
    beam.view()
}

#[tauri::command]
fn answer(beam: State<'_, Shared>, id: u64, yes: bool) {
    if let Some(tx) = beam.questions.lock().unwrap().remove(&id) {
        let _ = tx.send(yes);
    }
}

/// Let a new phone pair with this PC for the next two minutes.
#[tauri::command]
fn open_pairing(app: AppHandle, beam: State<'_, Shared>) {
    beam.set_pairing(true);
    push_state(&app);
}

#[tauri::command]
fn close_pairing(app: AppHandle, beam: State<'_, Shared>) {
    beam.set_pairing(false);
    push_state(&app);
}

/// Pair with a nearby device (`id`) or with an address typed by the user.
#[tauri::command]
fn pair_with(app: AppHandle, beam: State<'_, Shared>, id: Option<String>, address: Option<String>) -> Result<(), String> {
    let addr = target(&beam, id.as_deref(), address.as_deref())?;
    let beam = beam.inner().clone();
    thread::spawn(move || {
        let result = dial(addr).and_then(|tcp| {
            session::pair(&beam.tls, tcp, &beam.me, |remote, words| {
                let from = remote.name.clone();
                ask(&app, |id| Question::Pair { id, from, words, asked_by_them: false })
            })
        });
        match result {
            Ok(Some(r)) => {
                beam.last_addr.lock().unwrap().insert(r.key, addr);
                beam.set_pairing(false);
                finished(&app, true, format!("Paired with {}. You can send files both ways now.", r.name));
            }
            Ok(None) => finished(&app, false, "Not paired: the words weren't confirmed on both screens."),
            Err(e) => finished(&app, false, sentence(&e)),
        }
        push_state(&app);
    });
    Ok(())
}

/// Send files to a paired device. With no `paths`, a file picker opens first.
#[tauri::command]
fn send_files(app: AppHandle, beam: State<'_, Shared>, id: String, paths: Vec<String>) -> Result<(), String> {
    let fp = Fingerprint::from_hex(&id).ok_or("unknown device")?;
    let name = beam.tls.trust().get(&fp).map(|p| p.name).ok_or("That device isn't paired with this PC.")?;
    let addr = beam
        .address_of(&fp)
        .ok_or_else(|| format!("{name} isn't on this network right now. Open Beam on it, on the same Wi-Fi or hotspot."))?;
    if paths.is_empty() {
        let picker_app = app.clone();
        app.dialog().file().set_title(format!("Send to {name}")).pick_files(move |picked| {
            let paths: Vec<PathBuf> = picked.unwrap_or_default().into_iter().filter_map(|p| p.into_path().ok()).collect();
            if !paths.is_empty() {
                spawn_send(picker_app, addr, name, paths);
            }
        });
    } else {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).filter(|p| p.is_file()).collect();
        if paths.is_empty() {
            return Err("Only files can be sent for now, not folders.".into());
        }
        spawn_send(app, addr, name, paths);
    }
    Ok(())
}

fn spawn_send(app: AppHandle, addr: SocketAddr, name: String, paths: Vec<PathBuf>) {
    let beam = app.state::<Shared>().inner().clone();
    thread::spawn(move || {
        let _ = app.emit("progress", ProgressView { direction: "prep", peer: name.clone(), file: String::new(), done: 0, total: 0 });
        let result = transfer::prepare(&paths).and_then(|files| {
            let tcp = dial(addr)?;
            let id = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1);
            let mut last = Instant::now();
            let peer = name.clone();
            session::send(&beam.tls, tcp, &beam.me, id, &files, |p| {
                if last.elapsed() >= Duration::from_millis(100) || p.bytes_done == p.bytes_total {
                    last = Instant::now();
                    let _ = app.emit(
                        "progress",
                        ProgressView { direction: "out", peer: peer.clone(), file: p.file_name.clone(), done: p.bytes_done, total: p.bytes_total },
                    );
                }
            })
            .map(|(remote, report)| (remote, report, files.len()))
        });
        match result {
            Ok((r, report, _)) if report.declined => finished(&app, false, format!("{} declined the files.", r.name)),
            Ok((r, _, n)) => finished(&app, true, format!("Sent {n} file{} to {}.", if n == 1 { "" } else { "s" }, r.name)),
            Err(e) => finished(&app, false, sentence(&e)),
        }
    });
}

#[tauri::command]
fn forget(app: AppHandle, beam: State<'_, Shared>, id: String) -> Result<(), String> {
    let fp = Fingerprint::from_hex(&id).ok_or("unknown device")?;
    beam.tls.trust().remove(&fp).map_err(|e| e.to_string())?;
    beam.last_addr.lock().unwrap().remove(&fp);
    push_state(&app);
    Ok(())
}

#[tauri::command]
fn open_inbox(beam: State<'_, Shared>) -> Result<(), String> {
    std::fs::create_dir_all(&beam.inbox).map_err(|e| e.to_string())?;
    reveal(&beam.inbox, false)
}

#[tauri::command]
fn show_file(path: String) -> Result<(), String> {
    reveal(Path::new(&path), true)
}

/// Open a folder in Explorer, or select a file in its folder.
fn reveal(path: &Path, select: bool) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("explorer");
        if select {
            // Explorer wants /select,"C:\path with spaces\file" exactly: pass it unescaped.
            c.raw_arg(format!("/select,\"{}\"", path.display()));
        } else {
            c.arg(path);
        }
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if select { path.parent().unwrap_or(path) } else { path });
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

// ----------------------------------------------------------- helpers

fn target(beam: &Beam, id: Option<&str>, address: Option<&str>) -> Result<SocketAddr, String> {
    if let Some(fp) = id.and_then(Fingerprint::from_hex) {
        return beam.address_of(&fp).ok_or_else(|| "That device isn't on this network any more.".to_string());
    }
    let typed = address.map(str::trim).filter(|a| !a.is_empty()).ok_or("Type the phone's IP address, like 192.168.43.1")?;
    if let Ok(ip) = typed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT));
    }
    typed
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .ok_or_else(|| format!("\"{typed}\" isn't an address Beam understands. Use the IP shown in Beam on the phone."))
}

fn dial(addr: SocketAddr) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(&addr, Duration::from_secs(8))
}

/// Turn an error into something to show a person.
fn sentence(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::PermissionDenied => {
            let s = e.to_string();
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str() + ".").unwrap_or(s)
        }
        io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused | io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            "Couldn't reach the phone. Check that Beam is open on it and both are on the same Wi-Fi or hotspot.".into()
        }
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted => {
            "The connection dropped. Send again and it will pick up where it stopped.".into()
        }
        io::ErrorKind::NotFound => format!("A file couldn't be found: {e}"),
        _ => format!("Something went wrong: {e}"),
    }
}

/// The name phones see. Windows' own PC name for now; a rename setting comes later.
fn computer_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "This PC".into())
}

// ----------------------------------------------------------------- main

fn main() {
    tauri::Builder::default()
        // A second launch just brings the first window forward (two copies can't share the port).
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_window(app)))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data = beam_core::default_data_dir();
            let key = DeviceKey::load_or_create(&data)?;
            let trust = TrustStore::load(&data)?;
            let tls = Tls::new(key, trust)?;
            let me = Identity::new(tls.fingerprint(), computer_name());
            let inbox = app.path().download_dir().unwrap_or_else(|_| data.clone()).join("Beam");
            app.manage(Arc::new(Beam {
                tls,
                me,
                inbox,
                listen_error: Mutex::new(None),
                nearby: Mutex::new(HashMap::new()),
                last_addr: Mutex::new(HashMap::new()),
                pairing_until: Mutex::new(None),
                questions: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                received: Mutex::new(Vec::new()),
            }) as Shared);

            let open = MenuItem::with_id(app, "open", "Open Beam", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit Beam", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let mut tray = TrayIconBuilder::with_id("beam").tooltip("Beam").menu(&menu).show_menu_on_left_click(false);
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.on_menu_event(|app, event| match event.id.as_ref() {
                "open" => show_window(app),
                "quit" => app.exit(0),
                _ => {}
            })
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    show_window(tray.app_handle());
                }
            })
            .build(app)?;

            start_listener(app.handle().clone());
            start_discovery(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Keep running in the tray so the phone can still send.
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            WindowEvent::DragDrop(DragDropEvent::Enter { .. }) => {
                let _ = window.emit("drag", true);
            }
            WindowEvent::DragDrop(DragDropEvent::Leave) => {
                let _ = window.emit("drag", false);
            }
            WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                let _ = window.emit("drag", false);
                let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                let _ = window.emit("dropped", paths);
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            answer,
            open_pairing,
            close_pairing,
            pair_with,
            send_files,
            forget,
            open_inbox,
            show_file
        ])
        .run(tauri::generate_context!())
        .expect("Beam failed to start");
}
