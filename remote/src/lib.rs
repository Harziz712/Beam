//! The PC side of remote control and clipboard sync.
//!
//! - [`Desktop`] is a [`beam_node::Controller`]: it moves the mouse, clicks,
//!   scrolls, types and presses keys for the phone (via `enigo`), and runs the
//!   lock / sleep / shut-down buttons.
//! - [`watch_clipboard`] notices when the PC's clipboard changes and hands the
//!   text to the node, and [`ClipboardWriter`] puts text that came from the phone
//!   on the PC's clipboard (so Ctrl+V and Win+V have it).
//!
//! `enigo` and the clipboard both want to stay on one thread, so each lives on
//! its own worker thread and is fed through a channel.

use beam_core::remote::{mods, Button, InputEvent, Key, Power, Press};
use beam_node::Controller;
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
