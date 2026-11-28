//! Sending and receiving files.
//!
//! Flow (sender → receiver):
//! 1. both sides exchange `Hello` ([`handshake`])
//! 2. sender: `Offer` with each file's name, size and SHA-256
//! 3. receiver: `Accept` with how many bytes of each file it already has (resume), or `Decline`
//! 4. sender: `Chunk`s from that offset, then `FileDone`
//! 5. receiver: re-hashes the whole file, renames it into place, replies `FileAck`
//!
//! Partial files are kept as hidden `.name.<hash>.beampart` files, so a transfer cut
//! at 80% continues from 80% the next time the same file is sent.

use crate::frame::{bad, read_msg, write_msg, FileMeta, Message, PROTOCOL_VERSION};
use crate::sha256::{hex, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Bytes per `Chunk` message.
pub const CHUNK_SIZE: usize = 1024 * 1024;

/// Who we are, sent in `Hello`. Over TLS, `device_id` is our key fingerprint
/// in hex ([`Identity::new`]), and the other side checks it against our certificate.
#[derive(Debug, Clone)]
pub struct Identity {
    pub device_id: String,
    pub device_name: String,
}

impl Identity {
    pub fn new(fingerprint: crate::secure::Fingerprint, device_name: impl Into<String>) -> Identity {
        Identity { device_id: fingerprint.to_hex(), device_name: device_name.into() }
    }
}

/// What we learned about the other device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub device_id: String,
    pub device_name: String,
    pub version: u16,
}

/// Progress across the whole transfer, reported after every chunk.
#[derive(Debug, Clone)]
pub struct Progress {
    pub file_index: usize,
    pub file_name: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Exchange `Hello` messages. Both sides call this right after connecting.
pub fn handshake<S: Read + Write>(s: &mut S, me: &Identity) -> io::Result<Peer> {
    write_msg(
        s,
        &Message::Hello { version: PROTOCOL_VERSION, device_id: me.device_id.clone(), device_name: me.device_name.clone() },
    )?;
    match read_msg(s)? {
        Message::Hello { version, device_id, device_name } => {
            if version != PROTOCOL_VERSION {
                return Err(bad(&format!("other device speaks protocol v{version}, we speak v{PROTOCOL_VERSION}; update Beam")));
            }
            Ok(Peer { device_id, device_name, version })
        }
        other => Err(bad(&format!("expected Hello, got {other:?}"))),
    }
}

// ---------------------------------------------------------------- sending

/// A file ready to send: its path plus the metadata that goes in the `Offer`.
#[derive(Debug, Clone)]
pub struct OutgoingFile {
    pub path: PathBuf,
    pub meta: FileMeta,
    /// Already-open file to read instead of opening `path` (see [`Source::Open`]).
    pub open: Option<std::sync::Arc<File>>,
}

/// Something to send.
#[derive(Debug)]
pub enum Source {
    /// A file on disk, sent under its own file name.
    Path(PathBuf),
    /// A file someone else opened for us, sent as `name`. Android uses this: a
    /// picked photo or document arrives as an open descriptor from the system, and
    /// reopening it by path can be refused.
    Open { file: File, name: String },
}

/// Hash every source, ready to [`send`]. Done before connecting so the offer is instant.
pub fn prepare_sources(sources: Vec<Source>) -> io::Result<Vec<OutgoingFile>> {
    sources
        .into_iter()
        .map(|src| match src {
            Source::Path(p) => prepare(std::slice::from_ref(&p)).map(|mut v| v.remove(0)),
            Source::Open { file, name } => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(bad("a picked file has no usable name"));
                }
                let mut f = &file;
                f.seek(SeekFrom::Start(0))?;
                let (size, sha256) = hash_reader(&mut f)?;
                Ok(OutgoingFile {
                    path: PathBuf::from(format!("<open file {name}>")),
                    meta: FileMeta { name, size, sha256 },
                    open: Some(std::sync::Arc::new(file)),
                })
            }
        })
        .collect()
}

/// Read and hash each file. Done before connecting so the offer is instant.
pub fn prepare(paths: &[PathBuf]) -> io::Result<Vec<OutgoingFile>> {
    paths
        .iter()
        .map(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| bad(&format!("{} has no usable file name", p.display())))?
                .to_string();
            let (size, sha256) = hash_file(p)?;
            Ok(OutgoingFile { path: p.clone(), meta: FileMeta { name, size, sha256 }, open: None })
        })
        .collect()
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SendReport {
    pub declined: bool,
    /// Bytes actually put on the wire this time.
    pub bytes_sent: u64,
    /// Bytes the receiver already had from an earlier, interrupted transfer.
    pub bytes_skipped: u64,
}

pub fn send<S: Read + Write>(
    s: &mut S,
    transfer_id: u64,
    files: &[OutgoingFile],
    mut on_progress: impl FnMut(&Progress),
) -> io::Result<SendReport> {
    write_msg(s, &Message::Offer { transfer_id, files: files.iter().map(|f| f.meta.clone()).collect() })?;
    let offsets = match read_msg(s)? {
        Message::Accept { transfer_id: t, offsets } if t == transfer_id && offsets.len() == files.len() => offsets,
        Message::Decline { .. } => return Ok(SendReport { declined: true, ..Default::default() }),
        Message::Cancel { reason } => return Err(io::Error::new(io::ErrorKind::Interrupted, reason)),
        other => return Err(bad(&format!("expected Accept, got {other:?}"))),
    };

    let total: u64 = files.iter().map(|f| f.meta.size).sum();
    let mut report = SendReport::default();
    let mut done: u64 = 0;
    let mut buf = vec![0u8; CHUNK_SIZE];

    for (i, f) in files.iter().enumerate() {
        let start = offsets[i].min(f.meta.size);
        report.bytes_skipped += start;
        done += start;
        let mut file = match &f.open {
            Some(open) => open.try_clone()?,
            None => File::open(&f.path)?,
        };
        file.seek(SeekFrom::Start(start))?;
        let mut offset = start;
        while offset < f.meta.size {
            let want = ((f.meta.size - offset) as usize).min(CHUNK_SIZE);
            file.read_exact(&mut buf[..want])?;
            write_msg(s, &Message::Chunk { file_index: i as u32, offset, data: buf[..want].to_vec() })?;
            offset += want as u64;
            done += want as u64;
            report.bytes_sent += want as u64;
            on_progress(&Progress { file_index: i, file_name: f.meta.name.clone(), bytes_done: done, bytes_total: total });
        }
        write_msg(s, &Message::FileDone { file_index: i as u32 })?;
        match read_msg(s)? {
            Message::FileAck { file_index, ok: true } if file_index == i as u32 => {}
            Message::FileAck { ok: false, .. } => {
                return Err(bad(&format!("{} was corrupted on the way; send it again", f.meta.name)))
            }
            other => return Err(bad(&format!("expected FileAck, got {other:?}"))),
        }
    }
    Ok(report)
}

// -------------------------------------------------------------- receiving

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReceiveReport {
    pub declined: bool,
    /// Final paths of the saved files, in offer order.
    pub saved: Vec<PathBuf>,
    /// Bytes we already had from an earlier attempt.
    pub bytes_resumed: u64,
}

/// Receive one offer into `dir`. `decide` sees the offered files and returns
/// whether to accept (this is where the app shows Accept / Decline).
pub fn receive<S: Read + Write>(
    s: &mut S,
    dir: &Path,
    decide: impl FnOnce(&[FileMeta]) -> bool,
    on_progress: impl FnMut(&Progress),
) -> io::Result<ReceiveReport> {
    let (transfer_id, files) = match read_msg(s)? {
        Message::Offer { transfer_id, files } => (transfer_id, files),
        other => return Err(bad(&format!("expected Offer, got {other:?}"))),
    };
    receive_offer(s, transfer_id, files, dir, decide, on_progress)
}

/// Like [`receive`], for when the `Offer` has already been read (see
/// [`crate::session::serve`], which reads the first message to decide between
/// pairing and receiving).
pub fn receive_offer<S: Read + Write>(
    s: &mut S,
    transfer_id: u64,
    files: Vec<FileMeta>,
    dir: &Path,
    decide: impl FnOnce(&[FileMeta]) -> bool,
    mut on_progress: impl FnMut(&Progress),
) -> io::Result<ReceiveReport> {
    if !decide(&files) {
        write_msg(s, &Message::Decline { transfer_id })?;
        return Ok(ReceiveReport { declined: true, ..Default::default() });
    }
    fs::create_dir_all(dir)?;

    let mut report = ReceiveReport::default();
    let parts: Vec<PathBuf> = files.iter().map(|f| part_path(dir, f)).collect();
    let mut offsets = Vec::with_capacity(files.len());
    for (f, part) in files.iter().zip(&parts) {
        let have = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
        let have = if have <= f.size { have } else { 0 };
        offsets.push(have);
    }
    write_msg(s, &Message::Accept { transfer_id, offsets: offsets.clone() })?;

    let total: u64 = files.iter().map(|f| f.size).sum();
    let mut done: u64 = offsets.iter().sum();
    report.bytes_resumed = done;

    for (i, f) in files.iter().enumerate() {
        let mut out = OpenOptions::new().create(true).write(true).truncate(false).open(&parts[i])?;
        out.set_len(offsets[i])?;
        out.seek(SeekFrom::Start(offsets[i]))?;
        let mut have = offsets[i];
        loop {
            match read_msg(s)? {
                Message::Chunk { file_index, offset, data } => {
                    if file_index as usize != i || offset != have || have + data.len() as u64 > f.size {
                        return Err(bad("chunk out of order or past end of file"));
                    }
                    out.write_all(&data)?;
                    have += data.len() as u64;
                    done += data.len() as u64;
                    on_progress(&Progress { file_index: i, file_name: f.name.clone(), bytes_done: done, bytes_total: total });
                }
                Message::FileDone { file_index } if file_index as usize == i => break,
                Message::Cancel { reason } => return Err(io::Error::new(io::ErrorKind::Interrupted, reason)),
                other => return Err(bad(&format!("expected Chunk or FileDone, got {other:?}"))),
            }
        }
        out.flush()?;
        drop(out);
        let (size, sha) = hash_file(&parts[i])?;
        let ok = size == f.size && sha == f.sha256;
        if ok {
            let final_path = unique_path(&dir.join(sanitize_name(&f.name)));
            fs::rename(&parts[i], &final_path)?;
            report.saved.push(final_path);
        } else {
            let _ = fs::remove_file(&parts[i]);
        }
        write_msg(s, &Message::FileAck { file_index: i as u32, ok })?;
        if !ok {
            return Err(bad(&format!("{} failed its integrity check and was discarded", f.name)));
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------- helpers

fn hash_file(p: &Path) -> io::Result<(u64, [u8; 32])> {
    hash_reader(&mut File::open(p)?)
}

fn hash_reader(f: &mut impl Read) -> io::Result<(u64, [u8; 32])> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, h.finalize()))
}

/// Hidden partial file, keyed by the content hash so a different file with the
/// same name never resumes into the wrong bytes.
fn part_path(dir: &Path, f: &FileMeta) -> PathBuf {
    dir.join(format!(".{}.{}.beampart", sanitize_name(&f.name), &hex(&f.sha256)[..16]))
}

/// Make a sender-supplied name safe on Windows and Android: no folders, no
/// reserved characters or device names, nothing hidden.
pub fn sanitize_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    s = s.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if s.chars().count() > 200 {
        s = s.chars().take(200).collect();
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if s.is_empty() {
        s = "file".into();
    } else if reserved {
        s = format!("_{s}");
    }
    s
}

/// `photo.jpg` → `photo (1).jpg` → `photo (2).jpg` … so nothing is overwritten.
fn unique_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());
    for n in 1.. {
        let name = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let cand = p.with_file_name(name);
        if !cand.exists() {
            return cand;
        }
    }
    unreachable!()
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    static N: AtomicU32 = AtomicU32::new(0);

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("beam-test-{}-{}-{}", std::process::id(), tag, N.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn pseudo_random(len: usize, seed: u32) -> Vec<u8> {
        let mut x = seed.wrapping_mul(2654435761) | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    fn me(name: &str) -> Identity {
        Identity { device_id: name.to_lowercase(), device_name: name.into() }
    }

    /// Fails every write once `budget` bytes have gone out: simulates Wi-Fi dropping.
    struct CutAfter {
        inner: TcpStream,
        budget: usize,
    }
    impl Read for CutAfter {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.inner.read(b)
        }
    }
    impl Write for CutAfter {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.budget == 0 {
                return Err(io::Error::new(io::ErrorKind::ConnectionReset, "simulated drop"));
            }
            let n = b.len().min(self.budget);
            let n = self.inner.write(&b[..n])?;
            self.budget -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    /// Run one transfer over real TCP on localhost. `cut` limits the sender's bytes.
    fn run(files: &[OutgoingFile], inbox: &Path, cut: Option<usize>, accept: bool) -> (io::Result<SendReport>, io::Result<ReceiveReport>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let inbox = inbox.to_path_buf();
        let rx = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let peer = handshake(&mut s, &me("Laptop"))?;
            assert_eq!(peer.device_name, "Phone");
            receive(&mut s, &inbox, |_| accept, |_| {})
        });
        let tcp = TcpStream::connect(addr).unwrap();
        let sent = (|| {
            let mut s = CutAfter { inner: tcp, budget: cut.unwrap_or(usize::MAX) };
            handshake(&mut s, &me("Phone"))?;
            let r = send(&mut s, 7, files, |_| {});
            let _ = s.inner.shutdown(std::net::Shutdown::Both);
            r
        })();
        (sent, rx.join().unwrap())
    }

    fn make_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let specs = [("empty.txt", 0usize), ("note.txt", 10), ("Lecture 7.pdf", 3 * CHUNK_SIZE + 12345)];
        specs
            .iter()
            .enumerate()
            .map(|(i, (name, len))| {
                let data = pseudo_random(*len, i as u32 + 1);
                let p = dir.join(name);
                fs::write(&p, &data).unwrap();
                (p, data)
            })
            .collect()
    }

    #[test]
    fn sends_an_already_open_file_under_its_given_name() {
        let src = std::env::temp_dir().join(format!("beam-open-{}", std::process::id()));
        fs::write(&src, b"opened elsewhere").unwrap();
        let file = File::open(&src).unwrap();
        let prepared = prepare_sources(vec![Source::Open { file, name: "IMG_2041.jpg".into() }]).unwrap();
        fs::remove_file(&src).unwrap(); // gone by path: only the open file is left
        assert_eq!(prepared[0].meta.name, "IMG_2041.jpg");
        assert_eq!(prepared[0].meta.size, 16);
        let mut wire = Vec::new();
        let f = &prepared[0];
        let mut file = f.open.as_ref().unwrap().try_clone().unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        file.read_to_end(&mut wire).unwrap();
        assert_eq!(wire, b"opened elsewhere");
    }

    #[test]
    fn sends_files_intact() {
        let src = tmpdir("src");
        let inbox = tmpdir("inbox");
        let made = make_files(&src);
        let files = prepare(&made.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>()).unwrap();
        let (sent, got) = run(&files, &inbox, None, true);
        let sent = sent.unwrap();
        let got = got.unwrap();
        assert_eq!(sent.bytes_skipped, 0);
        assert_eq!(got.saved.len(), 3);
        for ((_, data), saved) in made.iter().zip(&got.saved) {
            assert_eq!(&fs::read(saved).unwrap(), data);
        }
    }

    #[test]
    fn cut_transfer_resumes_where_it_stopped() {
        let src = tmpdir("src");
        let inbox = tmpdir("inbox");
        let made = make_files(&src);
        let files = prepare(&made.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>()).unwrap();
        let total: u64 = files.iter().map(|f| f.meta.size).sum();

        // First attempt: connection drops about 2.5 MB in.
        let (sent, got) = run(&files, &inbox, Some(2 * CHUNK_SIZE + CHUNK_SIZE / 2), true);
        assert!(sent.is_err(), "sender should see the drop");
        assert!(got.is_err(), "receiver should see the drop");

        // Second attempt picks up the partial file instead of starting over.
        let (sent, got) = run(&files, &inbox, None, true);
        let sent = sent.unwrap();
        let got = got.unwrap();
        assert!(got.bytes_resumed >= CHUNK_SIZE as u64, "resumed only {} bytes", got.bytes_resumed);
        assert_eq!(sent.bytes_sent + sent.bytes_skipped, total);
        assert!(sent.bytes_sent < total);
        for ((_, data), saved) in made.iter().zip(&got.saved) {
            assert_eq!(&fs::read(saved).unwrap(), data);
        }
        // No leftover partial files.
        let leftovers = fs::read_dir(&inbox).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".beampart")).count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn decline_saves_nothing() {
        let src = tmpdir("src");
        let inbox = tmpdir("inbox");
        let made = make_files(&src);
        let files = prepare(&made.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>()).unwrap();
        let (sent, got) = run(&files, &inbox, None, false);
        assert!(sent.unwrap().declined);
        assert!(got.unwrap().declined);
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);
    }

    #[test]
    fn corrupted_file_is_rejected_and_removed() {
        let src = tmpdir("src");
        let inbox = tmpdir("inbox");
        let made = make_files(&src);
        let mut files = prepare(&[made[1].0.clone()]).unwrap();
        files[0].meta.sha256[0] ^= 0xff; // offer promises different bytes than it sends
        let (sent, got) = run(&files, &inbox, None, true);
        assert!(sent.is_err());
        assert!(got.is_err());
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0);
    }

    #[test]
    fn same_name_does_not_overwrite() {
        let src = tmpdir("src");
        let inbox = tmpdir("inbox");
        let made = make_files(&src);
        let files = prepare(&[made[1].0.clone()]).unwrap();
        run(&files, &inbox, None, true).1.unwrap();
        let second = run(&files, &inbox, None, true).1.unwrap();
        assert_eq!(second.saved[0].file_name().unwrap(), "note (1).txt");
    }

    #[test]
    fn hostile_names_are_made_safe() {
        assert_eq!(sanitize_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_name("..\\..\\Windows\\win.ini"), "win.ini");
        assert_eq!(sanitize_name("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_name("com1"), "_com1");
        assert_eq!(sanitize_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(sanitize_name(".hidden"), "hidden");
        assert_eq!(sanitize_name(".."), "file");
        assert_eq!(sanitize_name("Lecture 7.pdf"), "Lecture 7.pdf");
    }
}
