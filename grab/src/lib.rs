//! Grab on desktops: saves videos from links by running yt-dlp.
//!
//! yt-dlp (<https://github.com/yt-dlp/yt-dlp>) is what does the hard part: it knows
//! how Instagram, TikTok, X, Threads and Facebook serve their videos, and it's fixed
//! within days whenever one of them changes. Beam doesn't ship it inside the app;
//! [`YtDlp::ensure`] downloads the official release the first time Grab is used,
//! checks it against the SHA-256 list published with that release, and after that
//! lets it update itself once a week.
//!
//! [`YtDlp`] implements [`beam_node::grab::Grabber`], so plugging it into a node
//! lets this PC grab for itself and for a paired phone that asks.

use beam_core::sha256::{hex, Sha256};
use beam_node::grab::{GrabProgress, Grabber, Quality};
use serde_json::Value;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, Once};
use std::thread;
use std::time::{Duration, SystemTime};

const RELEASES: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
const UPDATE_EVERY: Duration = Duration::from_secs(7 * 24 * 3600);

/// The yt-dlp file for this computer, as named on the release page.
fn asset_name() -> &'static str {
    if cfg!(windows) {
        "yt-dlp.exe"
    } else if cfg!(target_os = "macos") {
        "yt-dlp_macos"
    } else if cfg!(target_arch = "aarch64") {
        "yt-dlp_linux_aarch64"
    } else {
        "yt-dlp_linux"
    }
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// What Grab shows before downloading.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Info {
    pub title: String,
    pub uploader: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    /// Rough sizes in bytes for each quality, when the site says.
    pub size_hd: Option<u64>,
    pub size_sd: Option<u64>,
    pub size_audio: Option<u64>,
    /// Tallest video available, e.g. 1080.
    pub height: Option<u64>,
}

/// yt-dlp, found or installed in `<data dir>/tools`.
pub struct YtDlp {
    tools: PathBuf,
    path: Mutex<Option<PathBuf>>,
    updating: Once,
}

impl YtDlp {
    pub fn new(data_dir: &Path) -> YtDlp {
        YtDlp { tools: data_dir.join("tools"), path: Mutex::new(None), updating: Once::new() }
    }

    /// Path to a working yt-dlp, installing it first if needed. `on_status` gets a
    /// sentence for the user while that happens ("Setting up Grab…").
    pub fn ensure(&self, on_status: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
        if let Some(p) = self.path.lock().unwrap().clone() {
            return Ok(p);
        }
        let found = self.find().map(Ok).unwrap_or_else(|| {
            on_status("Setting up Grab (first time only)…");
            self.install()
        })?;
        self.maybe_update(&found);
        *self.path.lock().unwrap() = Some(found.clone());
        Ok(found)
    }

    /// `BEAM_YTDLP`, then Beam's own copy, then one on the PATH.
    fn find(&self) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("BEAM_YTDLP").map(PathBuf::from).filter(|p| p.is_file()) {
            return Some(p);
        }
        let own = self.tools.join(exe_name("yt-dlp"));
        if own.is_file() {
            return Some(own);
        }
        let on_path = PathBuf::from(exe_name("yt-dlp"));
        command(&on_path).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().ok().filter(|s| s.success()).map(|_| on_path)
    }

    /// Download the official yt-dlp release and check it against the release's SHA-256 list.
    pub fn install(&self) -> Result<PathBuf, String> {
        let asset = asset_name();
        let sums = http_get(&format!("{RELEASES}/SHA2-256SUMS"), 1 << 20).map_err(|e| format!("Couldn't reach GitHub to set up Grab: {e}"))?;
        let sums = String::from_utf8_lossy(&sums);
        let want = sums
            .lines()
            .find_map(|l| {
                let mut parts = l.split_whitespace();
                let (hash, name) = (parts.next()?, parts.next()?);
                (name.trim_start_matches('*') == asset).then(|| hash.to_ascii_lowercase())
            })
            .ok_or_else(|| format!("The yt-dlp release lists no {asset}."))?;
        let bytes = http_get(&format!("{RELEASES}/{asset}"), 200 << 20).map_err(|e| format!("Couldn't download yt-dlp: {e}"))?;
        let mut h = Sha256::new();
        h.update(&bytes);
        if hex(&h.finalize()) != want {
            return Err("The downloaded yt-dlp didn't match its published fingerprint, so Beam didn't use it.".into());
        }
        fs::create_dir_all(&self.tools).map_err(|e| e.to_string())?;
        let dest = self.tools.join(exe_name("yt-dlp"));
        let tmp = dest.with_extension("download");
        {
            let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
            f.write_all(&bytes).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        Ok(dest)
    }

    /// Sites change often and yt-dlp keeps up, so let Beam's own copy update itself
    /// weekly, in the background. (yt-dlp checks its own update's signature.)
    fn maybe_update(&self, path: &Path) {
        if !path.starts_with(&self.tools) {
            return; // someone else's yt-dlp; not ours to update
        }
        let old = fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age > UPDATE_EVERY);
        if !old {
            return;
        }
        let path = path.to_path_buf();
        self.updating.call_once(|| {
            thread::spawn(move || {
                let _ = command(&path).arg("-U").stdout(Stdio::null()).stderr(Stdio::null()).status();
                // Touch it so we check again in a week even if it was already current.
                if let Ok(f) = fs::OpenOptions::new().append(true).open(&path) {
                    let _ = f.set_modified(SystemTime::now());
                }
            });
        });
    }

    fn ffmpeg(&self) -> Option<PathBuf> {
        let own = self.tools.join(exe_name("ffmpeg"));
        if own.is_file() {
            return Some(own);
        }
        let on_path = PathBuf::from(exe_name("ffmpeg"));
        command(&on_path).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().ok().filter(|s| s.success()).map(|_| on_path)
    }

    /// Look the video up without downloading it: title, thumbnail, sizes.
    pub fn probe(&self, link: &str) -> Result<Info, String> {
        let exe = self.ensure(&mut |_| {})?;
        let out = command(&exe)
            .args(["-J", "--no-playlist", "--no-warnings", "--skip-download", "--encoding", "utf-8", "--", link])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Couldn't run yt-dlp: {e}"))?;
        if !out.status.success() {
            return Err(friendly(&String::from_utf8_lossy(&out.stderr)));
        }
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| "yt-dlp gave an answer Beam couldn't read.".to_string())?;
        Ok(info_from(&v))
    }

    /// The preview image as a `data:` URL the window can show without loading
    /// anything from the internet itself. Best effort: `None` if it can't be fetched.
    pub fn thumbnail_data_url(url: &str) -> Option<String> {
        if !url.starts_with("https://") {
            return None;
        }
        let bytes = http_get(url, 4 << 20).ok()?;
        let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            "image/png"
        } else if bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
            "image/webp"
        } else {
            "image/jpeg"
        };
        Some(format!("data:{mime};base64,{}", base64(&bytes)))
    }
}

impl Grabber for YtDlp {
    fn grab(&self, link: &str, quality: Quality, dir: &Path, progress: &mut dyn FnMut(GrabProgress), cancel: &AtomicBool) -> Result<PathBuf, String> {
        let exe = self.ensure(&mut |_| {})?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let ffmpeg = self.ffmpeg();
        // Without ffmpeg, pick versions that come as one file (video and sound
        // together), which these sites all offer. With it, take the best and merge.
        let format = match (quality, ffmpeg.is_some()) {
            (Quality::Hd, true) => "bv*[height<=1080]+ba/b[height<=1080]/bv*+ba/b",
            (Quality::Sd, true) => "bv*[height<=720]+ba/b[height<=720]/bv*+ba/b",
            (Quality::Hd, false) => "b[height<=1080][ext=mp4]/b[height<=1080]/b[ext=mp4]/b",
            (Quality::Sd, false) => "b[height<=720][ext=mp4]/b[height<=720]/b[ext=mp4]/b",
            (Quality::Audio, _) => "ba[ext=m4a]/ba/b",
        };
        let template = dir.join("%(title).60B [%(id)s].%(ext)s");
        let mut cmd = command(&exe);
        cmd.args(["-f", format, "--no-playlist", "--no-warnings", "--newline", "--progress", "--encoding", "utf-8", "--windows-filenames", "--no-mtime"])
            .args(["--progress-template", "download:BEAMP %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(progress.speed)s"])
            .args(["--print", "after_move:BEAMF %(filepath)s"])
            .arg("-o")
            .arg(&template);
        if let Some(f) = &ffmpeg {
            cmd.args(["--merge-output-format", "mp4"]);
            if f.is_absolute() {
                cmd.arg("--ffmpeg-location").arg(f);
            }
        }
        // The link goes after `--`, so it can never be read as an option.
        cmd.arg("--").arg(link).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't run yt-dlp: {e}"))?;

        let (tx, rx) = mpsc::channel::<String>();
        let out = child.stdout.take().expect("piped");
        let out_tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if out_tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut err = child.stderr.take().expect("piped");
        let errors = thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        drop(tx);

        let mut saved: Option<PathBuf> = None;
        loop {
            if cancel.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Cancelled.".into());
            }
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    if let Some(rest) = line.strip_prefix("BEAMP ") {
                        let f: Vec<u64> = rest.split_whitespace().map(|x| x.parse::<f64>().map(|v| v as u64).unwrap_or(0)).collect();
                        if f.len() == 4 {
                            progress(GrabProgress { done: f[0], total: if f[1] > 0 { f[1] } else { f[2] }, speed: f[3] });
                        }
                    } else if let Some(rest) = line.strip_prefix("BEAMF ") {
                        saved = Some(PathBuf::from(rest.trim()));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        let stderr = errors.join().unwrap_or_default();
        match saved {
            Some(p) if status.success() && p.is_file() => Ok(p),
            _ => Err(friendly(&stderr)),
        }
    }
}

/// Turn yt-dlp's error output into a sentence for a person.
fn friendly(stderr: &str) -> String {
    let last = stderr.lines().rev().find(|l| l.contains("ERROR")).unwrap_or_else(|| stderr.lines().last().unwrap_or("")).to_string();
    let l = last.to_ascii_lowercase();
    if l.contains("private") {
        "This video is private, so Beam can't grab it.".into()
    } else if l.contains("login") || l.contains("log in") || l.contains("sign in") || l.contains("cookies") || l.contains("authentication") {
        "This video needs a login to watch, so Beam can't grab it.".into()
    } else if l.contains("not available") || l.contains("unavailable") || l.contains("404") || l.contains("removed") || l.contains("deleted") {
        "This video isn't available any more.".into()
    } else if l.contains("rate") && l.contains("limit") || l.contains("429") {
        "The site is limiting downloads right now. Try again in a few minutes.".into()
    } else if l.contains("no video") || l.contains("there is no video") {
        "That post doesn't have a video.".into()
    } else if l.contains("unable to download") || l.contains("timed out") || l.contains("connection") || l.contains("getaddrinfo") || l.contains("network") {
        "Couldn't reach the site. Check the internet connection and try again.".into()
    } else if last.is_empty() {
        "yt-dlp stopped without saying why.".into()
    } else {
        let msg = last.trim_start_matches("ERROR:").trim();
        format!("Couldn't grab it: {}", msg.chars().take(160).collect::<String>())
    }
}

fn info_from(v: &Value) -> Info {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let formats = v.get("formats").and_then(Value::as_array).cloned().unwrap_or_default();
    let size = |f: &Value| f.get("filesize").and_then(Value::as_u64).or_else(|| f.get("filesize_approx").and_then(Value::as_u64));
    let height = |f: &Value| f.get("height").and_then(Value::as_u64);
    let has = |f: &Value, k: &str| f.get(k).and_then(Value::as_str).is_some_and(|c| c != "none");
    let both = |f: &Value| has(f, "vcodec") && has(f, "acodec");
    let best_under = |max: u64| formats.iter().filter(|f| both(f) && height(f).is_some_and(|h| h <= max)).max_by_key(|f| height(f).unwrap_or(0)).and_then(size);
    let audio = formats.iter().filter(|f| has(f, "acodec") && !has(f, "vcodec")).filter_map(size).max();
    Info {
        title: s("title").or_else(|| s("description")).unwrap_or_else(|| "Video".into()).chars().take(140).collect(),
        uploader: s("uploader").or_else(|| s("channel")).or_else(|| s("uploader_id")),
        duration: v.get("duration").and_then(Value::as_f64),
        thumbnail: s("thumbnail"),
        size_hd: best_under(1080).or_else(|| v.get("filesize").and_then(Value::as_u64)).or_else(|| v.get("filesize_approx").and_then(Value::as_u64)),
        size_sd: best_under(720),
        size_audio: audio,
        height: formats.iter().filter_map(height).max().or_else(|| v.get("height").and_then(Value::as_u64)),
    }
}

/// A child process that never flashes a console window on Windows.
fn command(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn http_get(url: &str, limit: u64) -> io::Result<Vec<u8>> {
    static PROVIDER: Once = Once::new();
    PROVIDER.call_once(|| {
        // ring is deprecated in newer rustls only for lacking post-quantum key
        // exchange; Beam uses it because it builds on Windows and Android without extra tools.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into();
    let mut resp = agent
        .get(url)
        .header("User-Agent", concat!("Beam/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| io::Error::other(e.to_string()))?;
    resp.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| io::Error::other(e.to_string()))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn errors_become_sentences() {
        assert!(friendly("ERROR: [Instagram] abc: Requested content is not available, rate-limit reached or login required").contains("login"));
        assert!(friendly("ERROR: [TikTok] 123: This video is private").contains("private"));
        assert!(friendly("ERROR: [generic] Unable to download webpage: <urlopen error [Errno -2] Name or service not known> (caused by URLError(gaierror))").contains("Couldn't reach") || friendly("ERROR: Unable to download webpage").contains("Couldn't reach"));
        assert_eq!(friendly(""), "yt-dlp stopped without saying why.");
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn sizes_come_from_the_right_formats() {
        let v: Value = serde_json::from_str(r#"{"title":"Reel by someone","uploader":"someone","duration":42.0,"thumbnail":"https://x/t.jpg","formats":[
            {"format_id":"a","vcodec":"none","acodec":"mp4a","filesize":900000},
            {"format_id":"sd","vcodec":"avc1","acodec":"mp4a","height":720,"filesize":9000000},
            {"format_id":"hd","vcodec":"avc1","acodec":"mp4a","height":1080,"filesize_approx":18000000},
            {"format_id":"v4k","vcodec":"avc1","acodec":"none","height":2160,"filesize":90000000}]}"#).unwrap();
        let i = info_from(&v);
        assert_eq!(i.title, "Reel by someone");
        assert_eq!((i.size_hd, i.size_sd, i.size_audio, i.height), (Some(18_000_000), Some(9_000_000), Some(900_000), Some(2160)));
    }

    /// Serves one fake video over HTTP, as a site's video file would be served.
    fn serve_video(body: Vec<u8>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        thread::spawn(move || {
            for conn in l.incoming().take(8) {
                let Ok(mut c) = conn else { continue };
                let mut buf = [0u8; 4096];
                let n = c.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).starts_with("HEAD");
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                if !head {
                    let _ = c.write_all(&body);
                }
            }
        });
        format!("http://{addr}/Clip.mp4")
    }

    /// Runs the real yt-dlp against a local "site". Skipped when yt-dlp isn't
    /// installed here (CI installs it; on Windows CI the install test fetches it).
    #[test]
    fn grabs_a_video_with_real_ytdlp() {
        let dir = std::env::temp_dir().join(format!("beam-grab-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let y = YtDlp::new(&dir);
        if y.find().is_none() {
            eprintln!("yt-dlp not installed; skipping");
            return;
        }
        let body: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let url = serve_video(body.clone());
        let mut seen = Vec::new();
        let saved = y.grab(&url, Quality::Hd, &dir.join("out"), &mut |p| seen.push(p), &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(&saved).unwrap(), body);
        assert!(saved.file_name().unwrap().to_string_lossy().ends_with(".mp4"));
        assert!(seen.last().is_some_and(|p| p.done == 3_000_000), "progress reached the end: {:?}", seen.last());
    }

    /// Fetches the real yt-dlp release and checks its fingerprint. Needs the
    /// internet, so run it on purpose: `cargo test -p beam-grab -- --ignored`.
    #[test]
    #[ignore]
    fn installs_ytdlp_from_github() {
        let dir = std::env::temp_dir().join(format!("beam-grab-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let y = YtDlp::new(&dir);
        let exe = y.install().unwrap();
        let out = command(&exe).arg("--version").output().unwrap();
        assert!(out.status.success());
        eprintln!("installed yt-dlp {}", String::from_utf8_lossy(&out.stdout).trim());
        // And it works end to end from the installed copy.
        std::env::set_var("BEAM_YTDLP", &exe);
        let url = serve_video(vec![1u8; 1_000_000]);
        let saved = YtDlp::new(&dir).grab(&url, Quality::Sd, &dir.join("out"), &mut |_| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::metadata(saved).unwrap().len(), 1_000_000);
    }
}
