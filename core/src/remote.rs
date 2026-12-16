//! Remote control: what the phone sends to drive the PC.
//!
//! A remote session is one long TLS connection: the phone sends `RemoteOpen`, the
//! PC answers `RemoteReady` (after asking its user the first time), then the phone
//! streams `Input` messages until it closes. Each input is a few bytes, so a
//! touchpad at 60 moves a second costs nothing on Wi-Fi.

use crate::frame::bad;
use std::io;

/// Keys the remote can press, beyond typing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Key {
    Enter = 1,
    Backspace = 2,
    Tab = 3,
    Escape = 4,
    Left = 5,
    Right = 6,
    Up = 7,
    Down = 8,
    Home = 9,
    End = 10,
    PageUp = 11,
    PageDown = 12,
    Delete = 13,
    Space = 14,
    /// The Windows key.
    Meta = 15,
    F5 = 16,
    VolumeUp = 17,
    VolumeDown = 18,
    VolumeMute = 19,
    PlayPause = 20,
    NextTrack = 21,
    PrevTrack = 22,
    F11 = 23,
    /// A letter or symbol, given in [`InputEvent::Key::ch`]; for shortcuts like Ctrl+C.
    Char = 24,
}

impl Key {
    pub fn from_code(c: u8) -> Option<Key> {
        use Key::*;
        Some(match c {
            1 => Enter,
            2 => Backspace,
            3 => Tab,
            4 => Escape,
            5 => Left,
            6 => Right,
            7 => Up,
            8 => Down,
            9 => Home,
            10 => End,
            11 => PageUp,
            12 => PageDown,
            13 => Delete,
            14 => Space,
            15 => Meta,
            16 => F5,
            17 => VolumeUp,
            18 => VolumeDown,
            19 => VolumeMute,
            20 => PlayPause,
            21 => NextTrack,
            22 => PrevTrack,
            23 => F11,
            24 => Char,
            _ => return None,
        })
    }

    /// Names used by the apps ("enter", "volume_up", …).
    pub fn from_name(s: &str) -> Option<Key> {
        use Key::*;
        Some(match s {
            "enter" => Enter,
            "backspace" => Backspace,
            "tab" => Tab,
            "escape" => Escape,
            "left" => Left,
            "right" => Right,
            "up" => Up,
            "down" => Down,
            "home" => Home,
            "end" => End,
            "page_up" => PageUp,
            "page_down" => PageDown,
            "delete" => Delete,
            "space" => Space,
            "meta" => Meta,
            "f5" => F5,
            "f11" => F11,
            "volume_up" => VolumeUp,
            "volume_down" => VolumeDown,
            "volume_mute" => VolumeMute,
            "play_pause" => PlayPause,
            "next_track" => NextTrack,
            "prev_track" => PrevTrack,
            "char" => Char,
            _ => return None,
        })
    }
}

/// Modifier bits for [`InputEvent::Key`].
pub mod mods {
    pub const CTRL: u8 = 1;
    pub const ALT: u8 = 2;
    pub const SHIFT: u8 = 4;
    pub const META: u8 = 8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left = 0,
    Right = 1,
    Middle = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Click = 0,
    Down = 1,
    Up = 2,
    Double = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Lock = 1,
    Sleep = 2,
    ShutDown = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// Keeps the session alive when nothing else is happening.
    Ping,
    /// Move the pointer by this many pixels.
    Move { dx: i16, dy: i16 },
    Button { button: Button, press: Press },
    /// Scroll by this many notches (positive `dy` scrolls down, positive `dx` right).
    Scroll { dx: i16, dy: i16 },
    /// Type this text as if on a keyboard.
    Text { text: String },
    /// Press a key, with modifiers held. `ch` is the character for [`Key::Char`].
    Key { key: Key, mods: u8, ch: char },
    Power(Power),
    /// Put the pointer at a point on the shared screen: 0..=65535 across and down.
    MoveTo { x: u16, y: u16 },
}

/// One picture of the PC's screen (the pointer drawn in), as a JPEG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub width: u16,
    pub height: u16,
    pub jpeg: Vec<u8>,
}

impl InputEvent {
    pub fn encode(&self, p: &mut Vec<u8>) {
        match self {
            InputEvent::Ping => p.push(0),
            InputEvent::Move { dx, dy } => {
                p.push(1);
                p.extend_from_slice(&dx.to_be_bytes());
                p.extend_from_slice(&dy.to_be_bytes());
            }
            InputEvent::Button { button, press } => {
                p.push(2);
                p.push(*button as u8);
                p.push(*press as u8);
            }
            InputEvent::Scroll { dx, dy } => {
                p.push(3);
                p.extend_from_slice(&dx.to_be_bytes());
                p.extend_from_slice(&dy.to_be_bytes());
            }
            InputEvent::Text { text } => {
                p.push(4);
                let b = text.as_bytes();
                p.extend_from_slice(&(b.len() as u32).to_be_bytes());
                p.extend_from_slice(b);
            }
            InputEvent::Key { key, mods, ch } => {
                p.push(5);
                p.push(*key as u8);
                p.push(*mods);
                p.extend_from_slice(&(*ch as u32).to_be_bytes());
            }
            InputEvent::Power(a) => {
                p.push(6);
                p.push(*a as u8);
            }
            InputEvent::MoveTo { x, y } => {
                p.push(7);
                p.extend_from_slice(&x.to_be_bytes());
                p.extend_from_slice(&y.to_be_bytes());
            }
        }
    }

    pub fn decode(b: &[u8]) -> io::Result<InputEvent> {
        let get = |i: usize| b.get(i).copied().ok_or_else(|| bad("input too short"));
        let i16_at = |i: usize| -> io::Result<i16> { Ok(i16::from_be_bytes([get(i)?, get(i + 1)?])) };
        let (ev, used) = match get(0)? {
            0 => (InputEvent::Ping, 1),
            1 => (InputEvent::Move { dx: i16_at(1)?, dy: i16_at(3)? }, 5),
            2 => {
                let button = match get(1)? {
                    0 => Button::Left,
                    1 => Button::Right,
                    2 => Button::Middle,
                    _ => return Err(bad("unknown button")),
                };
                let press = match get(2)? {
                    0 => Press::Click,
                    1 => Press::Down,
                    2 => Press::Up,
                    3 => Press::Double,
                    _ => return Err(bad("unknown press")),
                };
                (InputEvent::Button { button, press }, 3)
            }
            3 => (InputEvent::Scroll { dx: i16_at(1)?, dy: i16_at(3)? }, 5),
            4 => {
                let n = u32::from_be_bytes([get(1)?, get(2)?, get(3)?, get(4)?]) as usize;
                let s = b.get(5..5usize.checked_add(n).ok_or_else(|| bad("bad length"))?).ok_or_else(|| bad("input too short"))?;
                if n > 64 * 1024 {
                    return Err(bad("text too long"));
                }
                (InputEvent::Text { text: String::from_utf8(s.to_vec()).map_err(|_| bad("text is not UTF-8"))? }, 5 + n)
            }
            5 => {
                let key = Key::from_code(get(1)?).ok_or_else(|| bad("unknown key"))?;
                let c = u32::from_be_bytes([get(3)?, get(4)?, get(5)?, get(6)?]);
                (InputEvent::Key { key, mods: get(2)?, ch: char::from_u32(c).unwrap_or('\0') }, 7)
            }
            6 => {
                let a = match get(1)? {
                    1 => Power::Lock,
                    2 => Power::Sleep,
                    3 => Power::ShutDown,
                    _ => return Err(bad("unknown power action")),
                };
                (InputEvent::Power(a), 2)
            }
            7 => (InputEvent::MoveTo { x: u16::from_be_bytes([get(1)?, get(2)?]), y: u16::from_be_bytes([get(3)?, get(4)?]) }, 5),
            t => return Err(bad(&format!("unknown input {t}"))),
        };
        if used != b.len() {
            return Err(bad("trailing bytes in input"));
        }
        Ok(ev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_roundtrip() {
        for ev in [
            InputEvent::Ping,
            InputEvent::Move { dx: -12, dy: 300 },
            InputEvent::Button { button: Button::Right, press: Press::Click },
            InputEvent::Scroll { dx: 0, dy: -3 },
            InputEvent::Text { text: "Hello, Lagos ✅".into() },
            InputEvent::Key { key: Key::Char, mods: mods::CTRL | mods::SHIFT, ch: 't' },
            InputEvent::Key { key: Key::VolumeUp, mods: 0, ch: '\0' },
            InputEvent::Power(Power::Lock),
            InputEvent::MoveTo { x: 0, y: 65535 },
        ] {
            let mut b = Vec::new();
            ev.encode(&mut b);
            assert_eq!(InputEvent::decode(&b).unwrap(), ev);
        }
        assert!(InputEvent::decode(&[9]).is_err());
        assert!(InputEvent::decode(&[1, 0]).is_err());
        assert!(InputEvent::decode(&[4, 255, 255, 255, 255]).is_err());
        assert!(InputEvent::decode(&[0, 0]).is_err());
    }
}
