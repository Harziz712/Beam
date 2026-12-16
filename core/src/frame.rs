//! Wire format.
//!
//! Every message is one frame: `[u32 length, big-endian][u8 type][payload]`,
//! where `length` counts the type byte plus the payload. Integers are big-endian;
//! strings and byte blobs are prefixed with a u32 length.

use crate::remote::InputEvent;
use std::io::{self, Read, Write};

/// Protocol version sent in `Hello`. Bump on any breaking change.
/// v2: runs inside TLS 1.3; `device_id` is the key fingerprint; adds pairing messages.
/// (Grab messages were added within v2: an older device answers them by closing the connection.)
pub const PROTOCOL_VERSION: u16 = 2;
/// Largest frame we will accept (a 1 MiB chunk plus headroom).
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    pub name: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// First message from both sides after connecting.
    Hello { version: u16, device_id: String, device_name: String },
    /// Sender proposes a set of files.
    Offer { transfer_id: u64, files: Vec<FileMeta> },
    /// Receiver accepts; `offsets[i]` is how many bytes of file `i` it already has.
    Accept { transfer_id: u64, offsets: Vec<u64> },
    Decline { transfer_id: u64 },
    Chunk { file_index: u32, offset: u64, data: Vec<u8> },
    /// Sender has sent every byte of a file.
    FileDone { file_index: u32 },
    /// Receiver checked the file's SHA-256: `ok == false` means it was corrupt and discarded.
    FileAck { file_index: u32, ok: bool },
    Clipboard { text: String },
    Cancel { reason: String },
    /// First message after `Hello` when a device wants to pair instead of send.
    PairRequest,
    /// Each side's answer to "do these four words match?". Both must say yes.
    PairResult { ok: bool },
    /// "Please download this video and send it to me." Only from a paired device.
    /// `quality`: 1 = up to 1080p, 2 = up to 720p, 3 = audio only.
    GrabRequest { url: String, quality: u8 },
    /// Progress of a requested grab. `stage`: 0 = finding the video, 1 = downloading.
    /// `total` is 0 while unknown. `speed` is bytes per second.
    GrabStatus { stage: u8, done: u64, total: u64, speed: u64 },
    /// The grab didn't work; a sentence for the user. On success the grabbing
    /// device sends a normal `Offer` with the video instead.
    GrabFailed { reason: String },
    /// "Let me control your mouse and keyboard." Only from a paired device.
    RemoteOpen,
    /// The answer to `RemoteOpen`. If `ok`, `Input`s may follow until the phone closes.
    RemoteReady { ok: bool, reason: String },
    /// One remote-control action. See [`crate::remote`].
    Input { event: InputEvent },
    /// Generic "done" for one-shot requests such as `Clipboard`.
    Done,
    /// "Show me your screen, at most this wide." Only from a paired device; answered
    /// with `RemoteReady`, then `ScreenFrame`s, each acknowledged with `ScreenAck`.
    /// A later `RemoteReady { ok: false }` ends it, with the reason.
    ScreenOpen { max_width: u16 },
    ScreenFrame { width: u16, height: u16, jpeg: Vec<u8> },
    /// "Shown; send the next." Keeps a slow network from piling frames up.
    ScreenAck,
}

impl Message {
    fn tag(&self) -> u8 {
        match self {
            Message::Hello { .. } => 1,
            Message::Offer { .. } => 2,
            Message::Accept { .. } => 3,
            Message::Decline { .. } => 4,
            Message::Chunk { .. } => 5,
            Message::FileDone { .. } => 6,
            Message::FileAck { .. } => 7,
            Message::Clipboard { .. } => 8,
            Message::Cancel { .. } => 9,
            Message::PairRequest => 10,
            Message::PairResult { .. } => 11,
            Message::GrabRequest { .. } => 12,
            Message::GrabStatus { .. } => 13,
            Message::GrabFailed { .. } => 14,
            Message::RemoteOpen => 15,
            Message::RemoteReady { .. } => 16,
            Message::Input { .. } => 17,
            Message::Done => 18,
            Message::ScreenOpen { .. } => 19,
            Message::ScreenFrame { .. } => 20,
            Message::ScreenAck => 21,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::new();
        match self {
            Message::Hello { version, device_id, device_name } => {
                p.extend_from_slice(&version.to_be_bytes());
                put_str(&mut p, device_id);
                put_str(&mut p, device_name);
            }
            Message::Offer { transfer_id, files } => {
                p.extend_from_slice(&transfer_id.to_be_bytes());
                p.extend_from_slice(&(files.len() as u32).to_be_bytes());
                for f in files {
                    put_str(&mut p, &f.name);
                    p.extend_from_slice(&f.size.to_be_bytes());
                    p.extend_from_slice(&f.sha256);
                }
            }
            Message::Accept { transfer_id, offsets } => {
                p.extend_from_slice(&transfer_id.to_be_bytes());
                p.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
                for o in offsets {
                    p.extend_from_slice(&o.to_be_bytes());
                }
            }
            Message::Decline { transfer_id } => p.extend_from_slice(&transfer_id.to_be_bytes()),
            Message::Chunk { file_index, offset, data } => {
                p.extend_from_slice(&file_index.to_be_bytes());
                p.extend_from_slice(&offset.to_be_bytes());
                put_bytes(&mut p, data);
            }
            Message::FileDone { file_index } => p.extend_from_slice(&file_index.to_be_bytes()),
            Message::FileAck { file_index, ok } => {
                p.extend_from_slice(&file_index.to_be_bytes());
                p.push(*ok as u8);
            }
            Message::Clipboard { text } => put_str(&mut p, text),
            Message::Cancel { reason } => put_str(&mut p, reason),
            Message::PairRequest => {}
            Message::PairResult { ok } => p.push(*ok as u8),
            Message::GrabRequest { url, quality } => {
                put_str(&mut p, url);
                p.push(*quality);
            }
            Message::GrabStatus { stage, done, total, speed } => {
                p.push(*stage);
                p.extend_from_slice(&done.to_be_bytes());
                p.extend_from_slice(&total.to_be_bytes());
                p.extend_from_slice(&speed.to_be_bytes());
            }
            Message::GrabFailed { reason } => put_str(&mut p, reason),
            Message::RemoteOpen | Message::Done | Message::ScreenAck => {}
            Message::ScreenOpen { max_width } => p.extend_from_slice(&max_width.to_be_bytes()),
            Message::ScreenFrame { width, height, jpeg } => {
                p.extend_from_slice(&width.to_be_bytes());
                p.extend_from_slice(&height.to_be_bytes());
                put_bytes(&mut p, jpeg);
            }
            Message::RemoteReady { ok, reason } => {
                p.push(*ok as u8);
                put_str(&mut p, reason);
            }
            Message::Input { event } => event.encode(&mut p),
        }
        let mut out = Vec::with_capacity(p.len() + 5);
        out.extend_from_slice(&((p.len() + 1) as u32).to_be_bytes());
        out.push(self.tag());
        out.extend_from_slice(&p);
        out
    }

    pub fn decode(tag: u8, payload: &[u8]) -> io::Result<Message> {
        let mut r = Cursor { buf: payload, pos: 0 };
        let msg = match tag {
            1 => Message::Hello { version: r.u16()?, device_id: r.string()?, device_name: r.string()? },
            2 => {
                let transfer_id = r.u64()?;
                let n = r.count(8 + 4 + 32)?;
                let mut files = Vec::with_capacity(n);
                for _ in 0..n {
                    files.push(FileMeta { name: r.string()?, size: r.u64()?, sha256: r.array32()? });
                }
                Message::Offer { transfer_id, files }
            }
            3 => {
                let transfer_id = r.u64()?;
                let n = r.count(8)?;
                let mut offsets = Vec::with_capacity(n);
                for _ in 0..n {
                    offsets.push(r.u64()?);
                }
                Message::Accept { transfer_id, offsets }
            }
            4 => Message::Decline { transfer_id: r.u64()? },
            5 => Message::Chunk { file_index: r.u32()?, offset: r.u64()?, data: r.bytes()?.to_vec() },
            6 => Message::FileDone { file_index: r.u32()? },
            7 => Message::FileAck { file_index: r.u32()?, ok: r.u8()? != 0 },
            8 => Message::Clipboard { text: r.string()? },
            9 => Message::Cancel { reason: r.string()? },
            10 => Message::PairRequest,
            11 => Message::PairResult { ok: r.u8()? != 0 },
            12 => Message::GrabRequest { url: r.string()?, quality: r.u8()? },
            13 => Message::GrabStatus { stage: r.u8()?, done: r.u64()?, total: r.u64()?, speed: r.u64()? },
            14 => Message::GrabFailed { reason: r.string()? },
            15 => Message::RemoteOpen,
            16 => Message::RemoteReady { ok: r.u8()? != 0, reason: r.string()? },
            17 => {
                let event = InputEvent::decode(&payload[r.pos..])?;
                r.pos = payload.len();
                Message::Input { event }
            }
            18 => Message::Done,
            19 => Message::ScreenOpen { max_width: r.u16()? },
            20 => Message::ScreenFrame { width: r.u16()?, height: r.u16()?, jpeg: r.bytes()?.to_vec() },
            21 => Message::ScreenAck,
            t => return Err(bad(&format!("unknown message type {t}"))),
        };
        if r.pos != payload.len() {
            return Err(bad("trailing bytes in frame"));
        }
        Ok(msg)
    }
}

/// Write one message and flush.
pub fn write_msg<W: Write>(w: &mut W, msg: &Message) -> io::Result<()> {
    w.write_all(&msg.encode())?;
    w.flush()
}

/// Read one message. A clean close before the first byte is `UnexpectedEof`.
pub fn read_msg<R: Read>(r: &mut R) -> io::Result<Message> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(bad(&format!("frame length {len} out of range")));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Message::decode(body[0], &body[1..])
}

fn put_str(p: &mut Vec<u8>, s: &str) {
    put_bytes(p, s.as_bytes());
}

fn put_bytes(p: &mut Vec<u8>, b: &[u8]) {
    p.extend_from_slice(&(b.len() as u32).to_be_bytes());
    p.extend_from_slice(b);
}

pub(crate) fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len()).ok_or_else(|| bad("frame too short"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn array32(&mut self) -> io::Result<[u8; 32]> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    fn bytes(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| bad("string is not UTF-8"))
    }
    /// Read an element count, rejecting counts that could not fit in the rest of the frame.
    fn count(&mut self, min_elem_size: usize) -> io::Result<usize> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min_elem_size) > self.buf.len() - self.pos {
            return Err(bad("element count larger than frame"));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: Message) {
        let bytes = m.encode();
        let back = read_msg(&mut &bytes[..]).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn every_message_roundtrips() {
        roundtrip(Message::Hello { version: 1, device_id: "abc".into(), device_name: "Ada's itel".into() });
        roundtrip(Message::Offer {
            transfer_id: 42,
            files: vec![FileMeta { name: "Lecture 7.pdf".into(), size: 4_200_000, sha256: [7; 32] }],
        });
        roundtrip(Message::Accept { transfer_id: 42, offsets: vec![0, 1024] });
        roundtrip(Message::Decline { transfer_id: 9 });
        roundtrip(Message::Chunk { file_index: 1, offset: 5, data: vec![1, 2, 3] });
        roundtrip(Message::FileDone { file_index: 3 });
        roundtrip(Message::FileAck { file_index: 3, ok: true });
        roundtrip(Message::Clipboard { text: "Meet at 4pm ✅".into() });
        roundtrip(Message::Cancel { reason: "user cancelled".into() });
        roundtrip(Message::PairRequest);
        roundtrip(Message::PairResult { ok: true });
        roundtrip(Message::PairResult { ok: false });
        roundtrip(Message::GrabRequest { url: "https://www.instagram.com/reel/abc/".into(), quality: 1 });
        roundtrip(Message::GrabStatus { stage: 1, done: 5_000_000, total: 18_000_000, speed: 6_400_000 });
        roundtrip(Message::GrabFailed { reason: "private video".into() });
        roundtrip(Message::RemoteOpen);
        roundtrip(Message::RemoteReady { ok: false, reason: "Not allowed".into() });
        roundtrip(Message::Input { event: InputEvent::Move { dx: 3, dy: -4 } });
        roundtrip(Message::Done);
        roundtrip(Message::ScreenOpen { max_width: 1280 });
        roundtrip(Message::ScreenFrame { width: 1280, height: 720, jpeg: vec![0xFF, 0xD8, 1, 2, 3] });
        roundtrip(Message::ScreenAck);
    }

    #[test]
    fn rejects_garbage() {
        assert!(read_msg(&mut &[0u8, 0, 0, 0][..]).is_err()); // zero length
        assert!(read_msg(&mut &[0xff, 0xff, 0xff, 0xff][..]).is_err()); // too long
        assert!(read_msg(&mut &[0, 0, 0, 1, 99][..]).is_err()); // unknown type
        // Offer claiming 1 billion files in a tiny frame must not allocate.
        let mut f = vec![0, 0, 0, 13, 2];
        f.extend_from_slice(&42u64.to_be_bytes());
        f.extend_from_slice(&1_000_000_000u32.to_be_bytes());
        assert!(read_msg(&mut &f[..]).is_err());
    }
}
