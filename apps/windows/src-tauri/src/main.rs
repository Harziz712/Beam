//! Beam for Windows.
//!
//! A small window plus a tray icon. Everything that touches the network lives in
//! `beam-node` (shared with the Android app); this file only connects it to Tauri:
//! node events become window events (`state`, `ask`, `ask-closed`, `progress`,
//! `finished`, documented in `beam-node`), and the window's buttons call the
//! commands below. The window also gets `drag` and `dropped` for files dragged
//! onto it, and `grab` events for videos being grabbed (from the Grab tab, or for
//! the phone when it asks this PC to download).
//!
//! The window is a hub: Transfer, Remote and Grab, plus a radar of the devices
//! around. The phone can drive this PC (mouse, keyboard, media keys, lock, sleep,
//! shut down) through `beam-remote`, after the user allows it once here, and the
//! two clipboards stay in step while they're connected.
//!
//! Closing the window hides it to the tray, so the PC keeps receiving.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use beam_core::discovery::Platform;
use beam_core::transfer::Source;
use beam_grab::YtDlp;
use beam_node::grab::{self, Quality};
use beam_node::{Config, Node, StateView, Ui};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, State, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;

/// Node events go straight to the window.
struct WindowUi(AppHandle, beam_remote::ClipboardWriter);

impl Ui for WindowUi {
    fn emit(&self, event: &str, payload: Value) {
        let _ = self.0.emit(event, payload);
    }
    fn attention(&self) {
        show_window(&self.0);
    }
    /// Text copied on the phone: put it on this PC's clipboard (and Win+V history).
    fn clipboard(&self, text: &str) {
        self.1.set(text);
    }
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

// ----------------------------------------------------------- commands

#[tauri::command]
fn get_state(node: State<'_, Node>) -> StateView {
    node.state()
}

#[tauri::command]
fn answer(node: State<'_, Node>, id: u64, yes: bool) {
    node.answer(id, yes);
}

/// Stop sharing the screen with the phone watching it.
#[tauri::command]
fn stop_screen(node: State<'_, Node>) {
    node.stop_screen();
}

/// `clip_sync` or `remote_allowed`.
#[tauri::command]
fn set_setting(node: State<'_, Node>, name: String, on: bool) -> Result<(), String> {
    node.set_setting(&name, on)
}

#[tauri::command]
fn copy_text(app: AppHandle, text: String) -> Result<(), String> {
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_pairing(node: State<'_, Node>) {
    node.open_pairing();
}

#[tauri::command]
fn close_pairing(node: State<'_, Node>) {
    node.close_pairing();
}

#[tauri::command]
fn pair_with(node: State<'_, Node>, id: Option<String>, address: Option<String>) -> Result<(), String> {
    node.pair_with(id.as_deref(), address.as_deref())
}

/// Send files to a paired device. With no `paths`, a file picker opens first.
#[tauri::command]
fn send_files(app: AppHandle, node: State<'_, Node>, id: String, paths: Vec<String>) -> Result<(), String> {
    let name = node.send_target(&id)?;
    if paths.is_empty() {
        let node = node.inner().clone();
        app.dialog().file().set_title(format!("Send to {name}")).pick_files(move |picked| {
            let paths: Vec<PathBuf> = picked.unwrap_or_default().into_iter().filter_map(|p| p.into_path().ok()).collect();
            if !paths.is_empty() {
                if let Err(e) = node.send(&id, paths.into_iter().map(Source::Path).collect()) {
                    let _ = app.emit("finished", serde_json::json!({ "ok": false, "message": e }));
                }
            }
        });
        Ok(())
    } else {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).filter(|p| p.is_file()).collect();
        if paths.is_empty() {
            return Err("Only files can be sent for now, not folders.".into());
        }
        node.send(&id, paths.into_iter().map(Source::Path).collect())
    }
}

#[tauri::command]
fn forget(node: State<'_, Node>, id: String) -> Result<(), String> {
    node.forget(&id)
}

#[tauri::command]
fn open_inbox(node: State<'_, Node>) -> Result<(), String> {
    let inbox = PathBuf::from(node.state().inbox);
    std::fs::create_dir_all(&inbox).map_err(|e| e.to_string())?;
    reveal(&inbox, false)
}

#[tauri::command]
fn show_file(path: String) -> Result<(), String> {
    reveal(Path::new(&path), true)
}

// ----------------------------------------------------------------- grab

/// The link on the clipboard, if it's one Grab can take.
#[tauri::command]
fn grab_clipboard(app: AppHandle) -> Option<String> {
    let text = app.clipboard().read_text().ok()?;
    let link = grab::find_link(&text)?;
    grab::site_of(&link).map(|_| link)
}

#[derive(serde::Serialize)]
struct Preview {
    site: Option<grab::Site>,
    info: beam_grab::Info,
    /// The thumbnail as a data: URL, fetched here so the window never loads anything from the internet.
    image: Option<String>,
}

/// Look a link up before grabbing: title, picture, sizes. Takes a few seconds.
#[tauri::command]
async fn grab_preview(ytdlp: State<'_, Arc<YtDlp>>, link: String) -> Result<Preview, String> {
    let site = if any_link() { grab::site_of(&link) } else { Some(grab::check_link(&link)?) };
    let y = ytdlp.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let info = y.probe(&link)?;
        let image = info.thumbnail.as_deref().and_then(YtDlp::thumbnail_data_url);
        Ok(Preview { site, info, image })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Start grabbing on this PC. `grab` events follow.
#[tauri::command]
fn grab_start(node: State<'_, Node>, link: String, quality: String) -> Result<u64, String> {
    node.grab_here(&link, Quality::parse(&quality))
}

#[tauri::command]
fn grab_cancel(node: State<'_, Node>, job: u64) {
    node.cancel_grab(job);
}

/// Make sure yt-dlp is ready (downloads it the first time), so the first grab isn't
/// slow. Returns whether any link is allowed (a test switch; see `any_link`).
#[tauri::command]
async fn grab_setup(ytdlp: State<'_, Arc<YtDlp>>) -> Result<bool, String> {
    let y = ytdlp.inner().clone();
    tauri::async_runtime::spawn_blocking(move || y.ensure(&mut |_| {}).map(|_| any_link())).await.map_err(|e| e.to_string())?
}

/// Test switch: debug builds started with BEAM_GRAB_ANY_LINK=1 also grab from other
/// links (a local test server). Release builds never do.
fn any_link() -> bool {
    cfg!(debug_assertions) && std::env::var("BEAM_GRAB_ANY_LINK").is_ok_and(|v| v == "1")
}

#[tauri::command]
fn open_file(path: String) -> Result<(), String> {
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(&path).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&path).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&path).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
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
    #[cfg(target_os = "macos")]
    let mut cmd = {
        // Finder: open the folder, or select the file in it.
        let mut c = std::process::Command::new("open");
        if select {
            c.arg("-R");
        }
        c.arg(path);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if select { path.parent().unwrap_or(path) } else { path });
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// The name phones see. Windows' own PC name for now; a rename setting comes later.
fn computer_name() -> String {
    #[cfg(target_os = "macos")]
    {
        // "Abdulazeez's MacBook Pro", as set in System Settings › General › About.
        if let Ok(out) = std::process::Command::new("scutil").args(["--get", "ComputerName"]).output() {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "This computer".into())
}

fn this_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Mac
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Other
    }
}

/// "mac", "windows" or "linux": the window adjusts its wording and shows the Mac
/// permission card.
#[tauri::command]
fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

#[derive(serde::Serialize)]
struct MacPermissions {
    /// Move the mouse and type (Accessibility).
    control: bool,
    /// See the screen (Screen Recording).
    screen: bool,
}

/// What macOS lets Beam do. Elsewhere everything is allowed.
#[tauri::command]
fn mac_permissions() -> MacPermissions {
    #[cfg(target_os = "macos")]
    return MacPermissions { control: beam_remote::mac::accessibility_ok(), screen: beam_remote::mac::screen_ok() };
    #[cfg(not(target_os = "macos"))]
    MacPermissions { control: true, screen: true }
}

/// Open the right page of System Settings: "control" or "screen".
#[tauri::command]
fn mac_open_settings(which: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if which == "screen" {
            beam_remote::mac::request_screen(); // lists Beam there, the first time
        }
        let page = if which == "screen" { "Privacy_ScreenCapture" } else { "Privacy_Accessibility" };
        std::process::Command::new("open")
            .arg(format!("x-apple.systempreferences:com.apple.preference.security?{page}"))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = which;
        Ok(())
    }
}

// ----------------------------------------------------------------- main

/// Which build this is, shown at the bottom of the window. CI sets BEAM_BUILD
/// (date and commit); a local build says "dev".
fn build_label() -> String {
    format!("v{} · {}", env!("CARGO_PKG_VERSION"), option_env!("BEAM_BUILD").unwrap_or("dev"))
}

#[tauri::command]
fn build() -> String {
    build_label()
}

/// Opened with this flag by an older copy that is stepping aside for this one.
const TAKE_OVER: &str = "--take-over";

/// Another Beam.exe was opened while this one runs (usually in the tray). If it's
/// a different file (a newer download), it wins: this copy quits and starts that
/// one. Opening the same file again just shows this window.
fn second_launch(app: &AppHandle, args: Vec<String>, cwd: String) {
    let me = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let other = args.first().map(|a| {
        let p = std::path::PathBuf::from(a);
        if p.is_absolute() { p } else { std::path::PathBuf::from(&cwd).join(p) }
    });
    let other = other.and_then(|p| p.canonicalize().ok());
    match (me, other) {
        (Some(me), Some(other)) if me != other && !args.iter().any(|a| a == TAKE_OVER) => {
            if std::process::Command::new(&other).arg(TAKE_OVER).spawn().is_ok() {
                app.exit(0);
                return;
            }
            show_window(app);
        }
        _ => show_window(app),
    }
}

fn main() {
    // Started by an older copy that is quitting: give it a moment to let go of
    // Beam's ports and the one-copy lock.
    if std::env::args().any(|a| a == TAKE_OVER) {
        std::thread::sleep(std::time::Duration::from_millis(2500));
    }
    tauri::Builder::default()
        // Only one copy runs (two can't share the port). See `second_launch`.
        .plugin(tauri_plugin_single_instance::init(second_launch))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let data = beam_core::default_data_dir();
            let inbox = app.path().download_dir().unwrap_or_else(|_| data.clone()).join("Beam");
            let ytdlp = Arc::new(YtDlp::new(&data));
            let mut cfg = Config::new(data, inbox, computer_name(), this_platform());
            cfg.grab_any_link = any_link();
            // Test hook (debug builds): also announce to these addresses.
            if cfg!(debug_assertions) {
                if let Ok(peers) = std::env::var("BEAM_ANNOUNCE_TO") {
                    cfg.discovery_peers = peers.split(',').filter_map(|a| a.trim().parse().ok()).collect();
                }
            }
            let node = Node::start(cfg, Arc::new(WindowUi(app.handle().clone(), beam_remote::ClipboardWriter::new())))?;
            // This PC can grab videos, for itself and for a paired phone that asks.
            node.set_grabber(ytdlp.clone());
            // The phone can drive this PC once the user allows it.
            node.set_controller(Arc::new(beam_remote::Desktop::new()));
            // ...and watch this screen (same one-time Allow; a banner shows while it does).
            node.set_screen_source(Arc::new(beam_remote::Screen::new()));
            // Whatever is copied here goes to the phone (while sharing is on).
            let n = node.clone();
            beam_remote::watch_clipboard(std::time::Duration::from_millis(600), move |text| {
                n.share_clipboard(&text, false);
            });
            app.manage(node);
            app.manage(ytdlp);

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
            build,
            answer,
            set_setting,
            copy_text,
            stop_screen,
            open_pairing,
            close_pairing,
            pair_with,
            send_files,
            forget,
            open_inbox,
            show_file,
            open_file,
            grab_clipboard,
            grab_preview,
            grab_start,
            grab_cancel,
            grab_setup,
            platform,
            mac_permissions,
            mac_open_settings
        ])
        .build(tauri::generate_context!())
        .expect("Beam failed to start")
        .run(|_app, _event| {
            // Mac: clicking the Dock icon brings the (hidden) window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                show_window(_app);
            }
        });
}
