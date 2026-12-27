//! Whole conversations between two devices, over TLS: what the apps call.
//!
//! - [`serve`]: the receiving side of one connection. It handles both kinds of
//!   visitor: a paired device sending files, or a new device asking to pair while the
//!   pairing window is open.
//! - [`pair`]: start pairing with a device whose pairing window is open.
//! - [`send`]: send files to a paired device.
//!
//! In every case the `Hello` must carry the same fingerprint as the certificate the
//! device proved it holds, so a device cannot claim to be someone else at the Beam
//! layer either.

use crate::frame::{bad, read_msg, write_msg, FileMeta, Message};
use crate::pairing::confirmation_words;
use crate::remote::{InputEvent, Shot};
use crate::secure::{is_not_paired, BeamStream, Connect, Fingerprint, Tls};
use crate::transfer::{self, Identity, OutgoingFile, Progress, ReceiveReport, SendReport};
use std::io;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The device at the other end, as proved by TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub key: Fingerprint,
    /// The name it gave in `Hello`, e.g. "Ada's itel A70".
    pub name: String,
}

/// The receiving app's side of a conversation: where questions go to the user.
pub trait Host {
    /// A new device asks to pair. Show `words` and ask "Do these match your phone?"
    fn confirm_pairing(&mut self, remote: &Remote, words: [&'static str; 4]) -> bool;
    /// A paired device offers files. Return whether to accept.
    fn accept_offer(&mut self, remote: &Remote, files: &[FileMeta]) -> bool;
    /// Called after each chunk arrives.
    fn progress(&mut self, _remote: &Remote, _p: &Progress) {}
    /// A paired device asks this one to download a video (Grab) and send it back.
    /// Report progress through `status(stage, done, total, speed)`; return the saved
    /// file, or a sentence for the other device's user.
    fn grab(&mut self, _remote: &Remote, _link: &str, _quality: u8, _status: &mut dyn FnMut(u8, u64, u64, u64)) -> Result<PathBuf, String> {
        Err("That device can't grab videos.".into())
    }
    /// Called while sending a grabbed video back.
    fn sent_progress(&mut self, _remote: &Remote, _p: &Progress) {}
    /// A paired device shared its clipboard.
    fn clipboard(&mut self, _remote: &Remote, _text: &str) {}
    /// A paired device wants to control this one. `Err` is the sentence it sees.
    fn allow_remote(&mut self, _remote: &Remote) -> Result<(), String> {
        Err("That device can't be controlled.".into())
    }
    /// One remote-control action from the device allowed above.
    fn input(&mut self, _remote: &Remote, _event: &InputEvent) {}
    /// A paired device wants to watch this screen. `Err` is the sentence it sees.
    fn allow_screen(&mut self, _remote: &Remote) -> Result<(), String> {
        Err("That device can't share its screen.".into())
    }
    /// One picture of the screen, at most `max_width` wide.
    fn capture(&mut self, _remote: &Remote, _max_width: u16) -> Result<Shot, String> {
        Err("That device can't share its screen.".into())
    }
    /// This device's user pressed Stop. Checked between frames.
    fn screen_stopped(&mut self, _remote: &Remote) -> bool {
        false
    }
    /// The watching ended, for whatever reason.
    fn screen_ended(&mut self, _remote: &Remote) {}
}

/// What one [`serve`] call ended with.
#[derive(Debug)]
pub enum Served {
    /// Pairing finished on both sides; the device is now in the trust store.
    Paired(Remote),
    /// Someone said the words did not match (or declined).
    PairingDeclined(Remote),
    Received(Remote, ReceiveReport),
    /// Grabbed a video for the other device and sent it over.
    Grabbed(Remote, PathBuf),
    /// A grab for the other device didn't work; they were told why.
    GrabFailed(Remote, String),
    /// The other device shared its clipboard.
    Clipboard(Remote),
    /// A remote-control session ended (or was refused, with the reason).
    RemoteEnded(Remote, Option<String>),
    /// Screen sharing ended (or was refused, with the reason).
    ScreenEnded(Remote, Option<String>),
}

/// Serve one accepted TCP connection to the end.
pub fn serve(tls: &Tls, tcp: TcpStream, me: &Identity, inbox: &Path, host: &mut impl Host) -> io::Result<Served> {
    let (mut s, remote) = open(tls, tls.accept(tcp), me)?;
    let result = (|| match read_msg(&mut s)? {
        Message::PairRequest => {
            if !tls.pairing_open() {
                write_msg(&mut s, &Message::PairResult { ok: false })?;
                return Err(denied("a device asked to pair, but pairing is not open on this device"));
            }
            let words = confirmation_words(&tls.fingerprint().0, &remote.key.0);
            if exchange_pair_results(&mut s, host.confirm_pairing(&remote, words))? {
                tls.trust().add(remote.key, &remote.name)?;
                Ok(Served::Paired(remote.clone()))
            } else {
                Ok(Served::PairingDeclined(remote.clone()))
            }
        }
        Message::Offer { transfer_id, files } => {
            // The pairing window lets unknown keys through the handshake, but only to pair.
            if !tls.trust().is_trusted(&remote.key) {
                let _ = write_msg(&mut s, &Message::Cancel { reason: "not paired".into() });
                return Err(denied(&format!("{} tried to send files without pairing first", remote.name)));
            }
            // Both callbacks need the host; they never run at the same time.
            let host = std::cell::RefCell::new(&mut *host);
            let r = transfer::receive_offer(
                &mut s,
                transfer_id,
                files,
                inbox,
                |f| host.borrow_mut().accept_offer(&remote, f),
                |p| host.borrow_mut().progress(&remote, p),
            )?;
            Ok(Served::Received(remote.clone(), r))
        }
        Message::GrabRequest { url, quality } => {
            if !tls.trust().is_trusted(&remote.key) {
                let _ = write_msg(&mut s, &Message::GrabFailed { reason: "not paired".into() });
                return Err(denied(&format!("{} asked for a grab without pairing first", remote.name)));
            }
            let grabbed = {
                let s = &mut s;
                host.grab(&remote, &url, quality, &mut |stage, done, total, speed| {
                    let _ = write_msg(s, &Message::GrabStatus { stage, done, total, speed });
                })
            };
            match grabbed {
                Ok(path) => {
                    let files = transfer::prepare(std::slice::from_ref(&path))?;
                    let id = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1);
                    let host = std::cell::RefCell::new(&mut *host);
                    transfer::send(&mut s, id, &files, |p| host.borrow_mut().sent_progress(&remote, p))?;
                    Ok(Served::Grabbed(remote.clone(), path))
                }
                Err(reason) => {
                    write_msg(&mut s, &Message::GrabFailed { reason: reason.clone() })?;
                    Ok(Served::GrabFailed(remote.clone(), reason))
                }
            }
        }
        Message::Clipboard { text } => {
            if !tls.trust().is_trusted(&remote.key) {
                return Err(denied(&format!("{} shared a clipboard without pairing first", remote.name)));
            }
            host.clipboard(&remote, &text);
            write_msg(&mut s, &Message::Done)?;
            Ok(Served::Clipboard(remote.clone()))
        }
        Message::RemoteOpen => {
            if !tls.trust().is_trusted(&remote.key) {
                let _ = write_msg(&mut s, &Message::RemoteReady { ok: false, reason: "not paired".into() });
                return Err(denied(&format!("{} asked for remote control without pairing first", remote.name)));
            }
            if let Err(reason) = host.allow_remote(&remote) {
                write_msg(&mut s, &Message::RemoteReady { ok: false, reason: reason.clone() })?;
                return Ok(Served::RemoteEnded(remote.clone(), Some(reason)));
            }
            write_msg(&mut s, &Message::RemoteReady { ok: true, reason: String::new() })?;
            // The phone pings every few seconds; silence this long means it's gone.
            let _ = s.tcp().set_read_timeout(Some(std::time::Duration::from_secs(20)));
            loop {
                match read_msg(&mut s) {
                    Ok(Message::Input { event }) => host.input(&remote, &event),
                    Ok(other) => return Err(bad(&format!("expected Input, got {other:?}"))),
                    Err(_) => return Ok(Served::RemoteEnded(remote.clone(), None)),
                }
            }
        }
        Message::ScreenOpen { max_width } => {
            if !tls.trust().is_trusted(&remote.key) {
                let _ = write_msg(&mut s, &Message::RemoteReady { ok: false, reason: "not paired".into() });
                return Err(denied(&format!("{} asked to see the screen without pairing first", remote.name)));
            }
            if let Err(reason) = host.allow_screen(&remote) {
                write_msg(&mut s, &Message::RemoteReady { ok: false, reason: reason.clone() })?;
                return Ok(Served::ScreenEnded(remote.clone(), Some(reason)));
            }
            write_msg(&mut s, &Message::RemoteReady { ok: true, reason: String::new() })?;
            let why = stream_screen(&mut s, host, &remote, max_width.clamp(160, 3840));
            host.screen_ended(&remote);
            Ok(Served::ScreenEnded(remote.clone(), why))
        }
        other => Err(bad(&format!("expected PairRequest, Offer, GrabRequest, Clipboard, RemoteOpen or ScreenOpen, got {other:?}"))),
    })();
    s.close();
    result
}

/// Ask a paired device to download a video (Grab) and send it here. `on_status`
/// gets `(stage, done, total, speed)` while it downloads (stage 0 = finding the
/// video, 1 = downloading); `on_progress` while the video comes over. The video is
/// accepted automatically, since this device asked for it.
#[allow(clippy::too_many_arguments)]
pub fn request_grab(
    tls: &Tls,
    tcp: TcpStream,
    me: &Identity,
    link: &str,
    quality: u8,
    inbox: &Path,
    mut on_status: impl FnMut(u8, u64, u64, u64),
    on_progress: impl FnMut(&Progress),
) -> io::Result<(Remote, ReceiveReport)> {
    let (mut s, remote) = open(tls, tls.connect(tcp, Connect::Paired), me).map_err(|e| {
        if is_not_paired(&e) {
            denied("this device and that one are not paired. Pair them first")
        } else {
            e
        }
    })?;
    let result = (|| {
        write_msg(&mut s, &Message::GrabRequest { url: link.to_string(), quality })?;
        loop {
            match read_msg(&mut s)? {
                Message::GrabStatus { stage, done, total, speed } => on_status(stage, done, total, speed),
                Message::GrabFailed { reason } => return Err(io::Error::other(reason)),
                Message::Offer { transfer_id, files } => {
                    return transfer::receive_offer(&mut s, transfer_id, files, inbox, |_| true, on_progress);
                }
                other => return Err(bad(&format!("expected GrabStatus or Offer, got {other:?}"))),
            }
        }
    })();
    s.close();
    result.map(|r| (remote, r))
}

/// Put `text` on a paired device's clipboard.
pub fn send_clipboard(tls: &Tls, tcp: TcpStream, me: &Identity, text: &str) -> io::Result<Remote> {
    let (mut s, remote) = open(tls, tls.connect(tcp, Connect::Paired), me).map_err(not_paired)?;
    let result = write_msg(&mut s, &Message::Clipboard { text: text.to_string() }).and_then(|_| match read_msg(&mut s)? {
        Message::Done => Ok(()),
        other => Err(bad(&format!("expected Done, got {other:?}"))),
    });
    s.close();
    result.map(|_| remote)
}

/// An open remote-control session: send inputs, then drop or [`RemoteLink::close`].
pub struct RemoteLink {
    s: BeamStream,
    pub remote: Remote,
}

impl RemoteLink {
    pub fn send(&mut self, event: InputEvent) -> io::Result<()> {
        write_msg(&mut self.s, &Message::Input { event })
    }
    pub fn close(mut self) {
        self.s.close();
    }
}

/// Send screen pictures until the watcher leaves or this side stops. A picture is
/// only sent when the screen changed (or every 2 s, so a gone watcher is noticed),
/// at most ~15 a second, and never before the last one was shown.
fn stream_screen(s: &mut BeamStream, host: &mut dyn Host, remote: &Remote, max_width: u16) -> Option<String> {
    use std::time::{Duration, Instant};
    let _ = s.tcp().set_read_timeout(Some(Duration::from_secs(15)));
    let mut last: Option<[u8; 32]> = None;
    let mut sent = Instant::now() - Duration::from_secs(10);
    loop {
        if host.screen_stopped(remote) {
            let _ = write_msg(s, &Message::RemoteReady { ok: false, reason: "stopped".into() });
            return Some("stopped".into());
        }
        let started = Instant::now();
        let shot = match host.capture(remote, max_width) {
            Ok(shot) => shot,
            Err(e) => {
                let _ = write_msg(s, &Message::RemoteReady { ok: false, reason: e.clone() });
                return Some(e);
            }
        };
        let digest = crate::sha256::sha256(&shot.jpeg);
        if last == Some(digest) && sent.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(90));
            continue;
        }
        if write_msg(s, &Message::ScreenFrame { width: shot.width, height: shot.height, jpeg: shot.jpeg }).is_err() {
            return None;
        }
        match read_msg(s) {
            Ok(Message::ScreenAck) => {}
            _ => return None,
        }
        last = Some(digest);
        sent = Instant::now();
        let spent = started.elapsed();
        if spent < Duration::from_millis(66) {
            std::thread::sleep(Duration::from_millis(66) - spent);
        }
    }
}

/// Watching another device's screen: call [`ScreenLink::next_shot`] for each picture.
pub struct ScreenLink {
    s: BeamStream,
    pub remote: Remote,
}

impl ScreenLink {
    /// The next picture. Acknowledge it with [`ScreenLink::shown`] once drawn.
    /// `Err` with kind `ConnectionAborted` carries the other side's reason for stopping.
    pub fn next_shot(&mut self) -> io::Result<Shot> {
        match read_msg(&mut self.s)? {
            Message::ScreenFrame { width, height, jpeg } => Ok(Shot { width, height, jpeg }),
            Message::RemoteReady { ok: false, reason } => Err(io::Error::new(io::ErrorKind::ConnectionAborted, reason)),
            other => Err(bad(&format!("expected ScreenFrame, got {other:?}"))),
        }
    }
    pub fn shown(&mut self) -> io::Result<()> {
        write_msg(&mut self.s, &Message::ScreenAck)
    }
    pub fn close(mut self) {
        self.s.close();
    }
}

/// Ask a paired device to share its screen, pictures at most `max_width` wide.
pub fn open_screen(tls: &Tls, tcp: TcpStream, me: &Identity, max_width: u16) -> io::Result<ScreenLink> {
    let (mut s, remote) = open(tls, tls.connect(tcp, Connect::Paired), me).map_err(not_paired)?;
    let answer = write_msg(&mut s, &Message::ScreenOpen { max_width }).and_then(|_| read_msg(&mut s));
    match answer {
        Ok(Message::RemoteReady { ok: true, .. }) => {
            let _ = s.tcp().set_read_timeout(Some(std::time::Duration::from_secs(15)));
            Ok(ScreenLink { s, remote })
        }
        Ok(Message::RemoteReady { ok: false, reason }) => {
            s.close();
            Err(denied(&reason))
        }
        Ok(other) => {
            s.close();
            Err(bad(&format!("expected RemoteReady, got {other:?}")))
        }
        Err(e) => {
            s.close();
            Err(e)
        }
    }
}

/// Ask a paired device to let this one control it. Waits while the other device's
/// user answers (the first time). `Err` with kind `PermissionDenied` carries their reason.
pub fn open_remote(tls: &Tls, tcp: TcpStream, me: &Identity) -> io::Result<RemoteLink> {
    let (mut s, remote) = open(tls, tls.connect(tcp, Connect::Paired), me).map_err(not_paired)?;
    let answer = write_msg(&mut s, &Message::RemoteOpen).and_then(|_| read_msg(&mut s));
    match answer {
        Ok(Message::RemoteReady { ok: true, .. }) => Ok(RemoteLink { s, remote }),
        Ok(Message::RemoteReady { ok: false, reason }) => {
            s.close();
            Err(denied(&reason))
        }
        Ok(other) => {
            s.close();
            Err(bad(&format!("expected RemoteReady, got {other:?}")))
        }
        Err(e) => {
            s.close();
            Err(e)
        }
    }
}

fn not_paired(e: io::Error) -> io::Error {
    if is_not_paired(&e) {
        denied("this device and that one are not paired. Pair them first")
    } else {
        e
    }
}

/// Pair with a device whose pairing window is open. `confirm` shows the four words
/// and returns the user's answer. Returns the device if both sides said yes; it is
/// then saved in our trust store (and we in theirs).
pub fn pair(
    tls: &Tls,
    tcp: TcpStream,
    me: &Identity,
    confirm: impl FnOnce(&Remote, [&'static str; 4]) -> bool,
) -> io::Result<Option<Remote>> {
    let (mut s, remote) = open(tls, tls.connect(tcp, Connect::Pairing), me).map_err(|e| {
        if is_not_paired(&e) {
            denied("that device is not ready to pair. Open pairing on it first (\"Pair new device\" in the app, or `beam receive --pair`), then try again")
        } else {
            e
        }
    })?;
    let result = (|| {
        write_msg(&mut s, &Message::PairRequest)?;
        let words = confirmation_words(&tls.fingerprint().0, &remote.key.0);
        let ok = exchange_pair_results(&mut s, confirm(&remote, words))?;
        if ok {
            tls.trust().add(remote.key, &remote.name)?;
        }
        Ok(ok.then(|| remote.clone()))
    })();
    s.close();
    result
}

/// Send files to a paired device. Fails before anything is sent if either side
/// does not trust the other.
pub fn send(
    tls: &Tls,
    tcp: TcpStream,
    me: &Identity,
    transfer_id: u64,
    files: &[OutgoingFile],
    on_progress: impl FnMut(&Progress),
) -> io::Result<(Remote, SendReport)> {
    let (mut s, remote) = open(tls, tls.connect(tcp, Connect::Paired), me).map_err(|e| {
        if is_not_paired(&e) {
            denied("this device and that one are not paired. Pair them first")
        } else {
            e
        }
    })?;
    let result = transfer::send(&mut s, transfer_id, files, on_progress);
    s.close();
    match result {
        Ok(r) => Ok((remote, r)),
        Err(e) if e.kind() == io::ErrorKind::Interrupted && e.to_string() == "not paired" => {
            Err(denied("that device no longer trusts this one. Pair them again"))
        }
        Err(e) => Err(e),
    }
}

/// Finish TLS, swap `Hello`s and check the `Hello` matches the certificate.
fn open(tls: &Tls, conn: io::Result<(BeamStream, Fingerprint)>, me: &Identity) -> io::Result<(BeamStream, Remote)> {
    let (mut s, key) = conn?;
    debug_assert_eq!(me.device_id, tls.fingerprint().to_hex(), "Identity must be made with Identity::new(tls.fingerprint(), …)");
    let peer = match transfer::handshake(&mut s, me) {
        Ok(p) => p,
        Err(e) => {
            s.close();
            return Err(e);
        }
    };
    if Fingerprint::from_hex(&peer.device_id) != Some(key) {
        s.close();
        return Err(denied("the other device's Hello does not match its key; refusing"));
    }
    Ok((s, Remote { key, name: peer.device_name }))
}

/// Both sides send their own answer, then read the other's. Pairing succeeds only
/// if both said yes.
fn exchange_pair_results(s: &mut BeamStream, mine: bool) -> io::Result<bool> {
    write_msg(s, &Message::PairResult { ok: mine })?;
    match read_msg(s)? {
        Message::PairResult { ok } => Ok(mine && ok),
        other => Err(bad(&format!("expected PairResult, got {other:?}"))),
    }
}

fn denied(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secure::{DeviceKey, TrustStore};
    use std::fs;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    static N: AtomicU32 = AtomicU32::new(0);

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("beam-session-{}-{tag}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    struct Device {
        tls: Tls,
        me: Identity,
    }

    fn device(name: &str) -> Device {
        let tls = Tls::new(DeviceKey::generate().unwrap(), TrustStore::in_memory()).unwrap();
        let me = Identity::new(tls.fingerprint(), name);
        Device { tls, me }
    }

    fn trust_each_other(a: &Device, b: &Device) {
        a.tls.trust().add(b.tls.fingerprint(), &b.me.device_name).unwrap();
        b.tls.trust().add(a.tls.fingerprint(), &a.me.device_name).unwrap();
    }

    /// Answers every question with fixed values and remembers the words it saw.
    struct Answers {
        pair: bool,
        accept: bool,
        words: Option<[&'static str; 4]>,
    }
    impl Host for Answers {
        fn confirm_pairing(&mut self, _: &Remote, words: [&'static str; 4]) -> bool {
            self.words = Some(words);
            self.pair
        }
        fn accept_offer(&mut self, _: &Remote, _: &[FileMeta]) -> bool {
            self.accept
        }
    }

    /// Start a one-connection server on localhost; returns its port and the result.
    fn serve_once(pc: Device, inbox: PathBuf, answers: Answers) -> (u16, thread::JoinHandle<(io::Result<Served>, Answers)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let mut answers = answers;
            let (tcp, _) = listener.accept().unwrap();
            let r = serve(&pc.tls, tcp, &pc.me, &inbox, &mut answers);
            (r, answers)
        });
        (port, h)
    }

    fn one_file(dir: &Path) -> (PathBuf, Vec<u8>) {
        let data: Vec<u8> = (0..(transfer::CHUNK_SIZE * 2 + 999)).map(|i| (i * 31 % 251) as u8).collect();
        let p = dir.join("Lecture 7 – Thermodynamics.pdf");
        fs::write(&p, &data).unwrap();
        (p, data)
    }

    fn connect(port: u16) -> TcpStream {
        TcpStream::connect(("127.0.0.1", port)).unwrap()
    }

    #[test]
    fn paired_devices_transfer_over_tls() {
        let (phone, pc) = (device("Ada's itel A70"), device("Ada's HP Laptop"));
        trust_each_other(&phone, &pc);
        let (src, inbox) = (tmpdir("src"), tmpdir("inbox"));
        let (path, data) = one_file(&src);
        let files = transfer::prepare(&[path]).unwrap();
        let pc_key = pc.tls.fingerprint();
        let (port, h) = serve_once(pc, inbox, Answers { pair: false, accept: true, words: None });

        let (remote, report) = send(&phone.tls, connect(port), &phone.me, 1, &files, |_| {}).unwrap();
        assert_eq!(remote.key, pc_key);
        assert_eq!(remote.name, "Ada's HP Laptop");
        assert!(!report.declined);

        match h.join().unwrap().0.unwrap() {
            Served::Received(from, r) => {
                assert_eq!(from.key, phone.tls.fingerprint());
                assert_eq!(fs::read(&r.saved[0]).unwrap(), data);
            }
            other => panic!("expected Received, got {other:?}"),
        }
    }

    #[test]
    fn stranger_is_refused_during_the_handshake() {
        let (stranger, pc) = (device("Unknown phone"), device("PC"));
        // The stranger trusts the PC (say it saw a copied fingerprint), but the PC does not trust it.
        stranger.tls.trust().add(pc.tls.fingerprint(), "PC").unwrap();
        let (src, inbox) = (tmpdir("src"), tmpdir("inbox"));
        let files = transfer::prepare(&[one_file(&src).0]).unwrap();
        let (port, h) = serve_once(pc, inbox.clone(), Answers { pair: true, accept: true, words: None });

        let err = send(&stranger.tls, connect(port), &stranger.me, 1, &files, |_| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        assert!(h.join().unwrap().0.is_err());
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0, "nothing may be written");
    }

    #[test]
    fn sender_refuses_a_receiver_it_has_not_paired_with() {
        // The phone has paired with the real PC; an impostor at the same address has its own key.
        let (phone, real_pc, impostor) = (device("Phone"), device("PC"), device("PC"));
        trust_each_other(&phone, &real_pc);
        impostor.tls.trust().add(phone.tls.fingerprint(), "Phone").unwrap();
        let (src, inbox) = (tmpdir("src"), tmpdir("inbox"));
        let files = transfer::prepare(&[one_file(&src).0]).unwrap();
        let (port, h) = serve_once(impostor, inbox.clone(), Answers { pair: true, accept: true, words: None });

        let err = send(&phone.tls, connect(port), &phone.me, 1, &files, |_| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        let _ = h.join();
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);
    }

    #[test]
    fn pairing_shows_the_same_words_and_then_transfers_work() {
        let (phone, pc) = (device("Phone"), device("PC"));
        pc.tls.set_pairing_open(true);
        let pc_tls = pc.tls.clone();
        let (port, h) = serve_once(pc, tmpdir("inbox"), Answers { pair: true, accept: true, words: None });

        let mut phone_words = None;
        let paired = pair(&phone.tls, connect(port), &phone.me, |remote, w| {
            assert_eq!(remote.name, "PC");
            phone_words = Some(w);
            true
        })
        .unwrap();
        assert_eq!(paired.map(|r| r.key), Some(pc_tls.fingerprint()));

        let (served, pc_answers) = h.join().unwrap();
        assert!(matches!(served.unwrap(), Served::Paired(r) if r.key == phone.tls.fingerprint()));
        assert_eq!(pc_answers.words, phone_words, "both screens show the same four words");
        assert!(phone.tls.trust().is_trusted(&pc_tls.fingerprint()));
        assert!(pc_tls.trust().is_trusted(&phone.tls.fingerprint()));
        assert_eq!(pc_tls.trust().get(&phone.tls.fingerprint()).unwrap().name, "Phone");
    }

    #[test]
    fn pairing_needs_a_yes_on_both_screens() {
        for (phone_says, pc_says) in [(true, false), (false, true)] {
            let (phone, pc) = (device("Phone"), device("PC"));
            pc.tls.set_pairing_open(true);
            let pc_tls = pc.tls.clone();
            let (port, h) = serve_once(pc, tmpdir("inbox"), Answers { pair: pc_says, accept: true, words: None });
            let paired = pair(&phone.tls, connect(port), &phone.me, |_, _| phone_says).unwrap();
            assert_eq!(paired, None);
            assert!(matches!(h.join().unwrap().0.unwrap(), Served::PairingDeclined(_)));
            assert!(phone.tls.trust().list().is_empty());
            assert!(pc_tls.trust().list().is_empty());
        }
    }

    #[test]
    fn pairing_is_refused_when_the_window_is_closed() {
        let (phone, pc) = (device("Phone"), device("PC"));
        let (port, h) = serve_once(pc, tmpdir("inbox"), Answers { pair: true, accept: true, words: None });
        let err = pair(&phone.tls, connect(port), &phone.me, |_, _| true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        assert!(h.join().unwrap().0.is_err());
        assert!(phone.tls.trust().list().is_empty());
    }

    #[test]
    fn open_pairing_window_does_not_let_strangers_send_files() {
        let (stranger, pc) = (device("Stranger"), device("PC"));
        pc.tls.set_pairing_open(true);
        stranger.tls.trust().add(pc.tls.fingerprint(), "PC").unwrap();
        let (src, inbox) = (tmpdir("src"), tmpdir("inbox"));
        let files = transfer::prepare(&[one_file(&src).0]).unwrap();
        let (port, h) = serve_once(pc, inbox.clone(), Answers { pair: true, accept: true, words: None });

        let err = send(&stranger.tls, connect(port), &stranger.me, 1, &files, |_| {}).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        assert_eq!(h.join().unwrap().0.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);
    }

    /// Forwards one TCP connection to `port`, keeping a copy of every byte sent.
    fn recording_proxy(port: u16) -> (u16, thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let (client, _) = listener.accept().unwrap();
            let server = connect(port);
            // Never hang the test if one side doesn't hang up.
            for sock in [&client, &server] {
                sock.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            }
            let (mut c2, mut s2) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            let back = thread::spawn(move || {
                let _ = io::copy(&mut s2, &mut c2);
                let _ = c2.shutdown(std::net::Shutdown::Write);
            });
            let mut seen = Vec::new();
            let mut buf = [0u8; 64 * 1024];
            let (mut client, mut server) = (client, server);
            loop {
                match io::Read::read(&mut client, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        seen.extend_from_slice(&buf[..n]);
                        if io::Write::write_all(&mut server, &buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = server.shutdown(std::net::Shutdown::Write);
            let _ = back.join();
            seen
        });
        (proxy_port, h)
    }

    #[test]
    fn wire_is_tls13_and_shows_no_file_names_or_contents() {
        let (phone, pc) = (device("Phone"), device("PC"));
        trust_each_other(&phone, &pc);
        let (src, inbox) = (tmpdir("src"), tmpdir("inbox"));
        let (path, data) = one_file(&src);
        let files = transfer::prepare(&[path]).unwrap();
        let (port, h) = serve_once(pc, inbox, Answers { pair: false, accept: true, words: None });
        let (proxy, wire) = recording_proxy(port);

        let (mut s, _) = phone.tls.connect(connect(proxy), Connect::Paired).unwrap();
        assert_eq!(s.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
        transfer::handshake(&mut s, &phone.me).unwrap();
        transfer::send(&mut s, 1, &files, |_| {}).unwrap();
        s.close();
        assert!(matches!(h.join().unwrap().0.unwrap(), Served::Received(..)));

        let wire = wire.join().unwrap();
        assert!(wire.len() > data.len(), "the whole file went through the proxy");
        let has = |needle: &[u8]| wire.windows(needle.len()).any(|w| w == needle);
        assert!(!has(b"Thermodynamics"), "file name visible on the wire");
        assert!(!has(b"Phone"), "device name visible on the wire");
        assert!(!has(&data[1000..1032]), "file contents visible on the wire");
    }

    /// Records clipboard and inputs; allows remote control if `allow`.
    #[derive(Default)]
    struct Controlled {
        allow: bool,
        clip: Option<String>,
        inputs: Vec<InputEvent>,
    }
    impl Host for Controlled {
        fn confirm_pairing(&mut self, _: &Remote, _: [&'static str; 4]) -> bool {
            false
        }
        fn accept_offer(&mut self, _: &Remote, _: &[FileMeta]) -> bool {
            false
        }
        fn clipboard(&mut self, _: &Remote, text: &str) {
            self.clip = Some(text.into());
        }
        fn allow_remote(&mut self, _: &Remote) -> Result<(), String> {
            if self.allow { Ok(()) } else { Err("Remote control is off on this PC.".into()) }
        }
        fn input(&mut self, _: &Remote, e: &InputEvent) {
            self.inputs.push(e.clone());
        }
    }

    fn serve_controlled(pc: Device, host: Controlled) -> (u16, thread::JoinHandle<(io::Result<Served>, Controlled)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let inbox = tmpdir("inbox");
        let h = thread::spawn(move || {
            let mut host = host;
            let (tcp, _) = listener.accept().unwrap();
            (serve(&pc.tls, tcp, &pc.me, &inbox, &mut host), host)
        });
        (port, h)
    }

    #[test]
    fn clipboard_and_remote_control_between_paired_devices() {
        use crate::remote::{Button, Press};
        let (phone, pc) = (device("Phone"), device("PC"));
        trust_each_other(&phone, &pc);
        let pc2 = Device { tls: pc.tls.clone(), me: pc.me.clone() };
        let pc3 = Device { tls: pc.tls.clone(), me: pc.me.clone() };

        let (port, h) = serve_controlled(pc, Controlled::default());
        send_clipboard(&phone.tls, connect(port), &phone.me, "OTP 482913").unwrap();
        let (r, host) = h.join().unwrap();
        assert!(matches!(r.unwrap(), Served::Clipboard(_)));
        assert_eq!(host.clip.as_deref(), Some("OTP 482913"));

        let (port, h) = serve_controlled(pc2, Controlled { allow: true, ..Default::default() });
        let mut link = open_remote(&phone.tls, connect(port), &phone.me).unwrap();
        assert_eq!(link.remote.name, "PC");
        link.send(InputEvent::Move { dx: 5, dy: -7 }).unwrap();
        link.send(InputEvent::Button { button: Button::Left, press: Press::Click }).unwrap();
        link.send(InputEvent::Text { text: "hi".into() }).unwrap();
        link.close();
        let (r, host) = h.join().unwrap();
        assert!(matches!(r.unwrap(), Served::RemoteEnded(_, None)));
        assert_eq!(host.inputs.len(), 3);
        assert_eq!(host.inputs[0], InputEvent::Move { dx: 5, dy: -7 });

        let (port, h) = serve_controlled(pc3, Controlled::default());
        let err = open_remote(&phone.tls, connect(port), &phone.me).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("off on this PC"));
        let _ = h.join();
    }

    /// Shares a screen: a different picture each time, until `stop_after` frames.
    struct Screen {
        n: u16,
        stop_after: u16,
        ended: bool,
    }
    impl Host for Screen {
        fn confirm_pairing(&mut self, _: &Remote, _: [&'static str; 4]) -> bool {
            false
        }
        fn accept_offer(&mut self, _: &Remote, _: &[FileMeta]) -> bool {
            false
        }
        fn allow_screen(&mut self, _: &Remote) -> Result<(), String> {
            Ok(())
        }
        fn capture(&mut self, _: &Remote, max_width: u16) -> Result<Shot, String> {
            self.n += 1;
            Ok(Shot { width: max_width, height: 9, jpeg: vec![0xFF, 0xD8, self.n as u8] })
        }
        fn screen_stopped(&mut self, _: &Remote) -> bool {
            self.n >= self.stop_after
        }
        fn screen_ended(&mut self, _: &Remote) {
            self.ended = true;
        }
    }

    #[test]
    fn screen_pictures_flow_until_the_pc_stops() {
        let (phone, pc) = (device("Phone"), device("PC"));
        trust_each_other(&phone, &pc);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let mut host = Screen { n: 0, stop_after: 3, ended: false };
            let r = serve(&pc.tls, tcp, &pc.me, &tmpdir("inbox"), &mut host);
            (r, host.ended)
        });
        let mut link = open_screen(&phone.tls, connect(port), &phone.me, 640).unwrap();
        for i in 1..=3u8 {
            let shot = link.next_shot().unwrap();
            assert_eq!((shot.width, shot.jpeg[2]), (640, i));
            link.shown().unwrap();
        }
        let end = link.next_shot().err().unwrap();
        assert_eq!(end.kind(), io::ErrorKind::ConnectionAborted);
        assert_eq!(end.to_string(), "stopped");
        let (r, ended) = h.join().unwrap();
        assert!(matches!(r.unwrap(), Served::ScreenEnded(_, Some(_))));
        assert!(ended);
    }

    #[test]
    fn strangers_cannot_control_or_share_clipboards() {
        let (stranger, pc) = (device("Stranger"), device("PC"));
        pc.tls.set_pairing_open(true); // even while pairing is allowed
        stranger.tls.trust().add(pc.tls.fingerprint(), "PC").unwrap();
        let (port, h) = serve_controlled(pc, Controlled { allow: true, ..Default::default() });
        assert!(open_remote(&stranger.tls, connect(port), &stranger.me).is_err());
        let (r, host) = h.join().unwrap();
        assert!(r.is_err());
        assert!(host.inputs.is_empty());
    }

    #[test]
    fn hello_must_match_the_certificate() {
        let (phone, pc) = (device("Phone"), device("PC"));
        trust_each_other(&phone, &pc);
        let (port, h) = serve_once(pc, tmpdir("inbox"), Answers { pair: false, accept: true, words: None });
        // A device that proves key A but claims to be device B in Hello.
        let liar = Identity { device_id: "ab".repeat(32), device_name: "Phone".into() };
        let (mut s, _) = phone.tls.connect(connect(port), Connect::Paired).unwrap();
        let _ = transfer::handshake(&mut s, &liar);
        let err = h.join().unwrap().0.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
    }
}
