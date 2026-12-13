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
struct WindowUi(AppHandle);

impl Ui for WindowUi {
    fn emit(&self, event: &str, payload: Value) {
        let _ = self.0.emit(event, payload);
    }
    fn attention(&self) {
        show_window(&self.0);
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
    #[cfg(not(windows))]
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
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if select { path.parent().unwrap_or(path) } else { path });
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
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
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let data = beam_core::default_data_dir();
            let inbox = app.path().download_dir().unwrap_or_else(|_| data.clone()).join("Beam");
            let ytdlp = Arc::new(YtDlp::new(&data));
            let mut cfg = Config::new(data, inbox, computer_name(), Platform::Windows);
            cfg.grab_any_link = any_link();
            let node = Node::start(cfg, Arc::new(WindowUi(app.handle().clone())))?;
            // This PC can grab videos, for itself and for a paired phone that asks.
            node.set_grabber(ytdlp.clone());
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
            answer,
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
            grab_setup
        ])
        .run(tauri::generate_context!())
        .expect("Beam failed to start");
}
