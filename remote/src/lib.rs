//! The PC side of remote control and clipboard sync.
//!
//! - [`Desktop`] is a [`beam_node::Controller`]: it moves the mouse, clicks,
//!   scrolls, types and presses keys for the phone (via `enigo`), and runs the
//!   lock / sleep / shut-down buttons.
//! - [`Screen`] is a [`beam_node::ScreenSource`]: it takes a picture of the main
//!   screen with the mouse pointer drawn in, shrinks it to fit the phone, and
//!   compresses it as a JPEG.
//! - [`watch_clipboard`] notices when the PC's clipboard changes and hands the
//!   text to the node, and [`ClipboardWriter`] puts text that came from the phone
//!   on the PC's clipboard (so Ctrl+V and Win+V have it).
//!
//! `enigo` and the clipboard both want to stay on one thread, so each lives on
//! its own worker thread and is fed through a channel.

use beam_core::remote::{mods, Button, InputEvent, Key, Power, Press, Shot};
use beam_node::{Controller, ScreenSource};
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

/// Drives this computer's mouse and keyboard.
pub struct Desktop {
    tx: Mutex<mpsc::Sender<InputEvent>>,
    /// Instead of moving anything, print each action (for tests and headless CI).
    pub dry_run: bool,
}

impl Desktop {
    pub fn new() -> Desktop {
        Desktop::with_log(None)
    }

    /// `log`, if set, gets a line per action instead of real input (dry run).
    pub fn with_log(log: Option<Box<dyn Fn(String) + Send>>) -> Desktop {
        let dry_run = log.is_some();
        let (tx, rx) = mpsc::channel::<InputEvent>();
        thread::Builder::new()
            .name("beam-input".into())
            .spawn(move || {
                if let Some(log) = log {
                    for ev in rx {
                        log(describe(&ev));
                    }
                    return;
                }
                let mut enigo = match enigo::Enigo::new(&enigo::Settings::default()) {
                    Ok(e) => e,
                    Err(e) => {
                        eprintln!("beam: remote control unavailable: {e}");
                        return;
                    }
                };
                for ev in rx {
                    if let Err(e) = apply(&mut enigo, &ev) {
                        eprintln!("beam: input {ev:?} failed: {e}");
                    }
                }
            })
            .expect("input thread");
        Desktop { tx: Mutex::new(tx), dry_run }
    }
}

impl Default for Desktop {
    fn default() -> Self {
        Desktop::new()
    }
}

impl Controller for Desktop {
    fn input(&self, event: &InputEvent) -> Result<(), String> {
        if let InputEvent::Power(p) = event {
            if !self.dry_run {
                return power(*p);
            }
        }
        self.tx.lock().unwrap().send(event.clone()).map_err(|_| "remote control isn't running".to_string())
    }
}

/// A one-line description of an action, for logs and tests.
pub fn describe(ev: &InputEvent) -> String {
    match ev {
        InputEvent::Text { text } => format!("type {text:?}"),
        other => format!("{other:?}"),
    }
}

fn apply(e: &mut enigo::Enigo, ev: &InputEvent) -> Result<(), enigo::InputError> {
    use enigo::{Axis, Coordinate, Direction, Keyboard, Mouse};
    match ev {
        InputEvent::Ping | InputEvent::Power(_) => Ok(()),
        InputEvent::Move { dx, dy } => e.move_mouse(*dx as i32, *dy as i32, Coordinate::Rel),
        InputEvent::MoveTo { x, y } => {
            let (w, h) = e.main_display()?;
            let px = (*x as i64 * (w as i64 - 1) / 65535) as i32;
            let py = (*y as i64 * (h as i64 - 1) / 65535) as i32;
            e.move_mouse(px, py, Coordinate::Abs)
        }
        InputEvent::Button { button, press } => {
            let b = match button {
                Button::Left => enigo::Button::Left,
                Button::Right => enigo::Button::Right,
                Button::Middle => enigo::Button::Middle,
            };
            match press {
                Press::Click => e.button(b, Direction::Click),
                Press::Down => e.button(b, Direction::Press),
                Press::Up => e.button(b, Direction::Release),
                Press::Double => {
                    e.button(b, Direction::Click)?;
                    e.button(b, Direction::Click)
                }
            }
        }
        InputEvent::Scroll { dx, dy } => {
            if *dy != 0 {
                e.scroll(*dy as i32, Axis::Vertical)?;
            }
            if *dx != 0 {
                e.scroll(*dx as i32, Axis::Horizontal)?;
            }
            Ok(())
        }
        InputEvent::Text { text } => e.text(text),
        InputEvent::Key { key, mods: m, ch } => {
            let k = match key {
                Key::Enter => enigo::Key::Return,
                Key::Backspace => enigo::Key::Backspace,
                Key::Tab => enigo::Key::Tab,
                Key::Escape => enigo::Key::Escape,
                Key::Left => enigo::Key::LeftArrow,
                Key::Right => enigo::Key::RightArrow,
                Key::Up => enigo::Key::UpArrow,
                Key::Down => enigo::Key::DownArrow,
                Key::Home => enigo::Key::Home,
                Key::End => enigo::Key::End,
                Key::PageUp => enigo::Key::PageUp,
                Key::PageDown => enigo::Key::PageDown,
                Key::Delete => enigo::Key::Delete,
                Key::Space => enigo::Key::Space,
                Key::Meta => enigo::Key::Meta,
                Key::F5 => enigo::Key::F5,
                Key::F11 => enigo::Key::F11,
                Key::VolumeUp => enigo::Key::VolumeUp,
                Key::VolumeDown => enigo::Key::VolumeDown,
                Key::VolumeMute => enigo::Key::VolumeMute,
                Key::PlayPause => enigo::Key::MediaPlayPause,
                Key::NextTrack => enigo::Key::MediaNextTrack,
                Key::PrevTrack => enigo::Key::MediaPrevTrack,
                Key::Char => enigo::Key::Unicode(ch.to_ascii_lowercase()),
            };
            let held: Vec<enigo::Key> = [(mods::CTRL, enigo::Key::Control), (mods::ALT, enigo::Key::Alt), (mods::SHIFT, enigo::Key::Shift), (mods::META, enigo::Key::Meta)]
                .into_iter()
                .filter(|(bit, _)| m & bit != 0)
                .map(|(_, k)| k)
                .collect();
            for h in &held {
                e.key(*h, Direction::Press)?;
            }
            let r = e.key(k, Direction::Click);
            for h in held.iter().rev() {
                let _ = e.key(*h, Direction::Release);
            }
            r
        }
    }
}

fn power(p: Power) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let (exe, args): (&str, Vec<&str>) = match p {
            Power::Lock => ("rundll32.exe", vec!["user32.dll,LockWorkStation"]),
            Power::Sleep => (
                "powershell.exe",
                vec!["-NoProfile", "-Command", "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Application]::SetSuspendState('Suspend', $false, $false)"],
            ),
            Power::ShutDown => ("shutdown.exe", vec!["/s", "/t", "0"]),
        };
        std::process::Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let (exe, args): (&str, &[&str]) = match p {
            Power::Lock => ("loginctl", &["lock-session"]),
            Power::Sleep => ("systemctl", &["suspend"]),
            Power::ShutDown => ("systemctl", &["poweroff"]),
        };
        std::process::Command::new(exe).args(args).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

// ------------------------------------------------------------------- screen

/// Pictures of this computer's main screen, for a phone to watch.
pub struct Screen {
    /// Draw a moving test picture instead (for tests and computers without a screen).
    pattern: bool,
    started: std::time::Instant,
}

impl Screen {
    pub fn new() -> Screen {
        Screen { pattern: false, started: std::time::Instant::now() }
    }

    /// A moving test picture instead of the real screen.
    pub fn test_pattern() -> Screen {
        Screen { pattern: true, started: std::time::Instant::now() }
    }
}

impl Default for Screen {
    fn default() -> Self {
        Screen::new()
    }
}

impl ScreenSource for Screen {
    fn capture(&self, max_width: u16) -> Result<Shot, String> {
        let (bgra, w, h) = if self.pattern { pattern(self.started.elapsed()) } else { grab_screen()? };
        Ok(encode(&bgra, w, h, max_width))
    }
}

/// Shrink a BGRA picture to at most `max_width` wide (averaging the pixels each
/// output pixel covers) and compress it.
pub fn encode(bgra: &[u8], w: usize, h: usize, max_width: u16) -> Shot {
    let tw = w.min(max_width.max(16) as usize).max(1);
    let th = (h * tw / w.max(1)).max(1);
    let mut rgb = vec![0u8; tw * th * 3];
    for oy in 0..th {
        let (y0, y1) = (oy * h / th, ((oy + 1) * h / th).max(oy * h / th + 1).min(h));
        for ox in 0..tw {
            let (x0, x1) = (ox * w / tw, ((ox + 1) * w / tw).max(ox * w / tw + 1).min(w));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for y in y0..y1 {
                let row = &bgra[(y * w + x0) * 4..(y * w + x1) * 4];
                for px in row.chunks_exact(4) {
                    b += px[0] as u32;
                    g += px[1] as u32;
                    r += px[2] as u32;
                    n += 1;
                }
            }
            let o = (oy * tw + ox) * 3;
            rgb[o] = (r / n) as u8;
            rgb[o + 1] = (g / n) as u8;
            rgb[o + 2] = (b / n) as u8;
        }
    }
    let mut jpeg = Vec::with_capacity(tw * th / 4);
    let enc = jpeg_encoder::Encoder::new(&mut jpeg, 62);
    enc.encode(&rgb, tw as u16, th as u16, jpeg_encoder::ColorType::Rgb).expect("JPEG into memory");
    Shot { width: tw as u16, height: th as u16, jpeg }
}

/// A 1280×720 test picture with a bar that moves, so every frame differs.
fn pattern(t: Duration) -> (Vec<u8>, usize, usize) {
    let (w, h) = (1280usize, 720usize);
    let mut px = vec![0u8; w * h * 4];
    let bar = (t.as_millis() as usize / 8) % w;
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            let on_bar = x >= bar && x < bar + 60;
            px[o] = if on_bar { 32 } else { (y * 255 / h) as u8 };
            px[o + 1] = if on_bar { 176 } else { 40 };
            px[o + 2] = if on_bar { 255 } else { (x * 255 / w) as u8 };
            px[o + 3] = 255;
        }
    }
    (px, w, h)
}

#[cfg(windows)]
fn grab_screen() -> Result<(Vec<u8>, usize, usize), String> {
    use std::mem::{size_of, zeroed};
    use std::ptr::null_mut;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // SAFETY: plain GDI calls on handles created and released here.
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        if w <= 0 || h <= 0 {
            return Err("No screen to share.".into());
        }
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err("Couldn't read the screen.".into());
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp);
        let copied = BitBlt(mem, 0, 0, w, h, screen, 0, 0, SRCCOPY) != 0;
        // Draw the mouse pointer in, where it is.
        let mut ci: CURSORINFO = zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) != 0 && ci.flags & CURSOR_SHOWING != 0 {
            let mut ii: ICONINFO = zeroed();
            if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                DrawIconEx(mem, ci.ptScreenPos.x - ii.xHotspot as i32, ci.ptScreenPos.y - ii.yHotspot as i32, ci.hCursor, 0, 0, 0, null_mut(), DI_NORMAL);
                if !ii.hbmMask.is_null() {
                    DeleteObject(ii.hbmMask);
                }
                if !ii.hbmColor.is_null() {
                    DeleteObject(ii.hbmColor);
                }
            }
        }
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h; // top-down rows
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let rows = GetDIBits(mem, bmp, 0, h as u32, buf.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        if !copied || rows == 0 {
            // The sign-in screen and UAC prompts can't be read by apps.
            return Err("Windows isn't letting Beam see the screen right now (a sign-in or admin prompt may be showing).".into());
        }
        Ok((buf, w as usize, h as usize))
    }
}

#[cfg(not(windows))]
fn grab_screen() -> Result<(Vec<u8>, usize, usize), String> {
    Err("Screen sharing works on Windows for now.".into())
}

// ------------------------------------------------------------------ clipboard

/// Puts text on this computer's clipboard (kept alive on its own thread, which
/// X11 needs and Windows doesn't mind).
pub struct ClipboardWriter {
    tx: Mutex<mpsc::Sender<String>>,
}

impl ClipboardWriter {
    pub fn new() -> ClipboardWriter {
        let (tx, rx) = mpsc::channel::<String>();
        thread::Builder::new()
            .name("beam-clip-write".into())
            .spawn(move || {
                let Ok(mut cb) = arboard::Clipboard::new() else { return };
                for text in rx {
                    let _ = cb.set_text(text);
                }
            })
            .expect("clipboard thread");
        ClipboardWriter { tx: Mutex::new(tx) }
    }

    pub fn set(&self, text: &str) {
        let _ = self.tx.lock().unwrap().send(text.to_string());
    }
}

impl Default for ClipboardWriter {
    fn default() -> Self {
        ClipboardWriter::new()
    }
}

/// Check the clipboard every `every`; call `changed` with new text. The text that
/// was there at start is not reported.
pub fn watch_clipboard(every: Duration, changed: impl Fn(String) + Send + 'static) {
    thread::Builder::new()
        .name("beam-clip-watch".into())
        .spawn(move || {
            let mut cb = loop {
                match arboard::Clipboard::new() {
                    Ok(c) => break c,
                    Err(_) => thread::sleep(Duration::from_secs(5)),
                }
            };
            let mut last = cb.get_text().unwrap_or_default();
            loop {
                thread::sleep(every);
                if let Ok(now) = cb.get_text() {
                    if now != last && !now.trim().is_empty() {
                        last = now.clone();
                        changed(now);
                    }
                }
            }
        })
        .expect("clipboard watcher");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn screen_pictures_shrink_to_fit_and_are_jpegs() {
        let s = Screen::test_pattern();
        let shot = s.capture(640).unwrap();
        assert_eq!((shot.width, shot.height), (640, 360));
        assert_eq!(&shot.jpeg[..2], &[0xFF, 0xD8]);
        assert!(shot.jpeg.len() < 60_000, "{} bytes", shot.jpeg.len());
        // Never wider than the screen itself.
        assert_eq!(s.capture(4000).unwrap().width, 1280);
        thread::sleep(Duration::from_millis(30));
        assert_ne!(s.capture(640).unwrap().jpeg, shot.jpeg, "the test picture moves");
        // An odd size still averages cleanly.
        let px = vec![200u8; 37 * 23 * 4];
        let small = encode(&px, 37, 23, 16);
        assert_eq!((small.width, small.height), (16, 9));
    }

    #[test]
    fn dry_run_logs_each_action() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let d = Desktop::with_log(Some(Box::new(move |l| s2.lock().unwrap().push(l))));
        d.input(&InputEvent::Move { dx: 3, dy: 4 }).unwrap();
        d.input(&InputEvent::Text { text: "hi".into() }).unwrap();
        d.input(&InputEvent::Power(Power::ShutDown)).unwrap(); // logged, not run
        for _ in 0..100 {
            if seen.lock().unwrap().len() == 3 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0], "Move { dx: 3, dy: 4 }");
        assert_eq!(seen[1], "type \"hi\"");
        assert!(seen[2].contains("ShutDown"));
    }
}

/// Needs a desktop (run with `-- --ignored` on a PC, or under Xvfb on Linux).
#[cfg(test)]
mod desktop_tests {
    use super::*;
    use enigo::Mouse;

    /// On Windows (CI runs it): a real picture of the screen.
    #[test]
    #[ignore]
    fn captures_the_real_screen() {
        let t = std::time::Instant::now();
        let shot = Screen::new().capture(1280).unwrap();
        println!("{}x{} in {} bytes, {:?}", shot.width, shot.height, shot.jpeg.len(), t.elapsed());
        assert!(shot.width >= 640 && shot.height >= 360);
        assert_eq!(&shot.jpeg[..2], &[0xFF, 0xD8]);
    }

    #[test]
    #[ignore]
    fn really_moves_the_pointer_and_uses_the_clipboard() {
        let mut probe = enigo::Enigo::new(&enigo::Settings::default()).unwrap();
        probe.move_mouse(200, 200, enigo::Coordinate::Abs).unwrap();
        thread::sleep(Duration::from_millis(100));
        let d = Desktop::new();
        d.input(&InputEvent::Move { dx: 37, dy: -20 }).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(probe.location().unwrap(), (237, 180));

        let w = ClipboardWriter::new();
        let (tx, rx) = mpsc::channel();
        watch_clipboard(Duration::from_millis(100), move |t| {
            let _ = tx.send(t);
        });
        thread::sleep(Duration::from_millis(400));
        w.set("from the phone ✅");
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), "from the phone ✅");
    }
}
