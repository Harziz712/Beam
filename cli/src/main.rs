//! `beam` test CLI. Every connection is TLS 1.3, pinned to paired keys.
//!
//!   beam receive [--dir FOLDER] [--port N] [--yes] [--pair]   wait for files; --pair also lets one new device pair
//!   beam pair <IP[:PORT]>                                     pair with a device running `receive --pair`
//!   beam send <IP[:PORT]> <FILE>...                           send files to a paired device
//!   beam discover [--seconds N]                               list Beam devices on this network
//!   beam devices                                              list paired devices
//!   beam forget <ID>                                          unpair a device (ID as shown by `beam devices`)
//!   beam id                                                   show this device's name and key fingerprint
//!   beam grab <LINK> [--quality hd|sd|audio] [--dir FOLDER]   save a video from Instagram, TikTok, X, Threads or Facebook
//!   beam grab --on <IP[:PORT]> <LINK> [--quality …]           ask a paired device to grab it and send it here
//!
//! `beam receive` also grabs for a paired phone that asks ("Download on: Laptop").
//!
//! Add `--home FOLDER` to any command to keep this device's key somewhere else, for
//! example to run two separate "devices" on one PC.

use beam_core::discovery::{self, Announce, Platform, DISCOVERY_PORT};
use beam_core::frame::FileMeta;
use beam_core::secure::{DeviceKey, Fingerprint, Tls, TrustStore};
use beam_core::session::{self, Host, Remote, Served};
use beam_core::transfer::{self, Identity, Progress};
use beam_core::DEFAULT_PORT;
use beam_node::grab::{GrabProgress, Grabber, Quality};
use std::io::{self, BufRead, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USAGE: &str = "usage:
  beam receive [--dir FOLDER] [--port N] [--yes] [--pair]
  beam pair <IP[:PORT]>
  beam send <IP[:PORT]> <FILE>...
  beam discover [--seconds N]
  beam devices
  beam forget <ID>
  beam id
  beam grab <LINK> [--quality hd|sd|audio] [--dir FOLDER]
  beam grab --on <IP[:PORT]> <LINK> [--quality hd|sd|audio] [--dir FOLDER]
options for every command: --home FOLDER   where this device's key and paired list live";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let home = take_flag(&mut args, "--home").map(PathBuf::from).unwrap_or_else(beam_core::default_data_dir);
    let result = match args.first().map(String::as_str) {
        Some("receive") => setup(&home).and_then(|d| cmd_receive(&d, &home, &args[1..])),
        Some("pair") if args.len() == 2 => setup(&home).and_then(|d| cmd_pair(&d, &args[1])),
        Some("send") if args.len() >= 3 => setup(&home).and_then(|d| cmd_send(&d, &args[1..])),
        Some("discover") => cmd_discover(&args[1..]),
        Some("devices") => setup(&home).map(|d| cmd_devices(&d)),
        Some("forget") if args.len() == 2 => setup(&home).and_then(|d| cmd_forget(&d, &args[1])),
        Some("grab") if args.len() >= 2 => cmd_grab(&home, &args[1..]),
        Some("id") => setup(&home).map(|d| {
            println!("{}\nkey fingerprint {}\nstored in {}", d.me.device_name, d.tls.fingerprint().to_hex(), home.display());
        }),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("\nerror: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Device {
    tls: Tls,
    me: Identity,
}

fn setup(home: &std::path::Path) -> io::Result<Device> {
    let key = DeviceKey::load_or_create(home)?;
    let trust = TrustStore::load(home)?;
    let tls = Tls::new(key, trust)?;
    let name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "This computer".into());
    let me = Identity::new(tls.fingerprint(), name);
    Ok(Device { tls, me })
}

fn take_flag(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        return None;
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn with_port(addr: &str) -> String {
    if addr.contains(':') {
        addr.to_string()
    } else {
        format!("{addr}:{DEFAULT_PORT}")
    }
}

fn dial(addr: &str) -> io::Result<TcpStream> {
    let target = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("can't find {addr}")))?;
    TcpStream::connect_timeout(&target, Duration::from_secs(8)).map_err(|e| {
        io::Error::new(e.kind(), format!("can't reach {addr} ({e}). Is `beam receive` running there, on the same Wi-Fi or hotspot?"))
    })
}

/// Terminal answers for the receiving side.
struct Terminal {
    auto_yes: bool,
    meter: Meter,
    grabber: beam_grab::YtDlp,
}

impl Host for Terminal {
    fn confirm_pairing(&mut self, remote: &Remote, words: [&'static str; 4]) -> bool {
        println!("\n\"{}\" wants to pair with this device.", remote.name);
        println!("Check that the other screen shows the same four words:\n");
        println!("    {}\n", words.map(|w| w.to_uppercase()).join("  "));
        ask("Do the words match? [y/N] ")
    }

    fn accept_offer(&mut self, remote: &Remote, files: &[FileMeta]) -> bool {
        let total: u64 = files.iter().map(|f| f.size).sum();
        println!("\n{} wants to send {} file(s), {}:", remote.name, files.len(), human(total));
        for f in files {
            println!("  {}  {}", f.name, human(f.size));
        }
        self.meter = Meter::new();
        self.auto_yes || ask("Accept? [y/N] ")
    }

    fn progress(&mut self, _: &Remote, p: &Progress) {
        self.meter.show(p);
    }

    fn grab(&mut self, remote: &Remote, link: &str, quality: u8, status: &mut dyn FnMut(u8, u64, u64, u64)) -> Result<PathBuf, String> {
        check_link(link)?;
        println!("\n{} asked this computer to grab {link}", remote.name);
        status(0, 0, 0, 0);
        let mut meter = GrabMeter::default();
        let dir = std::env::temp_dir().join("beam-grabs");
        let saved = self.grabber.grab(link, Quality::from_code(quality), &dir, &mut |p| {
            meter.show(&p);
            status(1, p.done, p.total, p.speed);
        }, &AtomicBool::new(false));
        println!();
        match &saved {
            Ok(p) => println!("Grabbed {}. Sending it to {}…", p.display(), remote.name),
            Err(e) => println!("Couldn't grab it: {e}"),
        }
        saved
    }
}

/// Grab only takes the supported sites, unless `BEAM_GRAB_ANY_LINK=1` (for tests).
fn check_link(link: &str) -> Result<(), String> {
    if std::env::var("BEAM_GRAB_ANY_LINK").is_ok_and(|v| v == "1") && (link.starts_with("http://") || link.starts_with("https://")) {
        return Ok(());
    }
    beam_node::grab::check_link(link).map(|_| ())
}

#[derive(Default)]
struct GrabMeter {
    last: Option<Instant>,
}

impl GrabMeter {
    fn show(&mut self, p: &GrabProgress) {
        let end = p.total > 0 && p.done >= p.total;
        if !end && self.last.is_some_and(|t| t.elapsed() < Duration::from_millis(150)) {
            return;
        }
        self.last = Some(Instant::now());
        let pct = if p.total > 0 { format!("{:5.1}%", p.done as f64 * 100.0 / p.total as f64) } else { "  …  ".into() };
        print!("\r  {pct}  {}  {}/s            ", human(p.done), human(p.speed));
        let _ = io::stdout().flush();
    }
}

fn cmd_grab(home: &std::path::Path, args: &[String]) -> io::Result<()> {
    let quality = Quality::parse(flag(args, "--quality").unwrap_or("hd"));
    let dir = PathBuf::from(flag(args, "--dir").unwrap_or("BeamGrabs"));
    let on = flag(args, "--on").map(with_port);
    let skip: Vec<&str> = ["--quality", "--dir", "--on"].into_iter().filter_map(|f| flag(args, f)).collect();
    let link = args
        .iter()
        .find(|a| !a.starts_with("--") && !skip.contains(&a.as_str()))
        .and_then(|a| beam_node::grab::find_link(a))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "give a link, like  beam grab https://www.instagram.com/reel/…"))?;
    check_link(&link).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let site = beam_node::grab::site_of(&link).map(|s| s.label()).unwrap_or("that site");

    match on {
        None => {
            let y = beam_grab::YtDlp::new(home);
            y.ensure(&mut |m| println!("{m}")).map_err(io::Error::other)?;
            println!("Grabbing from {site}…");
            let mut meter = GrabMeter::default();
            let saved = y.grab(&link, quality, &dir, &mut |p| meter.show(&p), &AtomicBool::new(false)).map_err(io::Error::other)?;
            println!("\nSaved {}", saved.display());
        }
        Some(addr) => {
            let d = setup(home)?;
            let tcp = dial(&addr)?;
            println!("Asking {addr} to grab it from {site}…");
            let mut meter = GrabMeter::default();
            let mut transfer = Meter::new();
            let (remote, report) = session::request_grab(
                &d.tls,
                tcp,
                &d.me,
                &link,
                quality.code(),
                &dir,
                |stage, done, total, speed| {
                    if stage == 0 {
                        return;
                    }
                    meter.show(&GrabProgress { done, total, speed });
                },
                |p| transfer.show(p),
            )?;
            transfer.finish();
            for p in &report.saved {
                println!("{} grabbed it. Saved {}", remote.name, p.display());
            }
        }
    }
    Ok(())
}

fn cmd_receive(d: &Device, home: &std::path::Path, args: &[String]) -> io::Result<()> {
    let dir = PathBuf::from(flag(args, "--dir").unwrap_or("BeamInbox"));
    let port: u16 = flag(args, "--port").and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
    let mut host = Terminal { auto_yes: args.iter().any(|a| a == "--yes"), meter: Meter::new(), grabber: beam_grab::YtDlp::new(home) };
    d.tls.set_pairing_open(args.iter().any(|a| a == "--pair"));
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("Beam is ready as \"{}\" ({}) on port {port}. Files go to {}", d.me.device_name, d.tls.fingerprint(), dir.display());
    if d.tls.pairing_open() {
        println!("Pairing is open: on the other device run  beam pair <this PC's IP>");
    } else if d.tls.trust().list().is_empty() {
        println!("No devices are paired yet, so nobody can send. Run  beam receive --pair  to pair one.");
    }
    println!("Waiting. Press Ctrl+C to stop.");

    // Announce ourselves every 2 s so `beam discover` and the apps can find us.
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = running.clone();
        let a = Announce { device_id: d.me.device_id.clone(), device_name: d.me.device_name.clone(), port, platform: platform() };
        thread::spawn(move || {
            while running.load(Ordering::Relaxed) {
                let _ = discovery::announce(&a);
                thread::sleep(Duration::from_secs(2));
            }
        });
    }

    for conn in listener.incoming() {
        let tcp = match conn {
            Ok(s) => s,
            Err(e) => {
                eprintln!("connection failed: {e}");
                continue;
            }
        };
        let from = tcp.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        match session::serve(&d.tls, tcp, &d.me, &dir, &mut host) {
            Ok(Served::Paired(r)) => {
                println!("Paired with {} ({}). It can now send to this device.", r.name, r.key);
                d.tls.set_pairing_open(false);
                println!("Pairing is closed again.");
            }
            Ok(Served::PairingDeclined(r)) => println!("Not paired with {}: the words were not confirmed on both screens.", r.name),
            Ok(Served::Received(_, r)) if r.declined => println!("Declined."),
            Ok(Served::Received(_, r)) => {
                host.meter.finish();
                if r.bytes_resumed > 0 {
                    println!("Picked up {} from an earlier attempt.", human(r.bytes_resumed));
                }
                for p in &r.saved {
                    println!("Saved {}", p.display());
                }
            }
            Ok(Served::Grabbed(r, p)) => println!("Sent {} to {}.", p.display(), r.name),
            Ok(Served::GrabFailed(r, reason)) => println!("Told {} the grab didn't work: {reason}", r.name),
            Err(e) if beam_core::secure::is_not_paired(&e) => {
                eprintln!("{from}: refused a device that is not paired with this one.")
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                eprintln!("\nTransfer stopped: {from} disconnected. Send again to resume.")
            }
            Err(e) => eprintln!("\n{from}: {e}"),
        }
    }
    running.store(false, Ordering::Relaxed);
    Ok(())
}

fn cmd_pair(d: &Device, addr: &str) -> io::Result<()> {
    let addr = with_port(addr);
    let tcp = dial(&addr)?;
    let paired = session::pair(&d.tls, tcp, &d.me, |remote, words| {
        println!("Connected to \"{}\".", remote.name);
        println!("Check that its screen shows the same four words:\n");
        println!("    {}\n", words.map(|w| w.to_uppercase()).join("  "));
        ask("Do the words match? [y/N] ")
    })?;
    match paired {
        Some(r) => println!("Paired with {} ({}). Send with:  beam send {addr} <files>", r.name, r.key),
        None => println!("Not paired: the words were not confirmed on both screens."),
    }
    Ok(())
}

fn cmd_send(d: &Device, args: &[String]) -> io::Result<()> {
    let addr = with_port(&args[0]);
    let paths: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
    print!("Preparing {} file(s)… ", paths.len());
    io::stdout().flush()?;
    let files = transfer::prepare(&paths)?;
    println!("done");

    let tcp = dial(&addr)?;
    println!("Connecting securely and waiting for them to accept…");
    let id = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1);
    let mut meter = Meter::new();
    let (remote, r) = session::send(&d.tls, tcp, &d.me, id, &files, |p| meter.show(p))?;
    if r.declined {
        println!("{} declined.", remote.name);
    } else {
        meter.finish();
        if r.bytes_skipped > 0 {
            println!("Resumed: {} was already there, sent the remaining {}.", human(r.bytes_skipped), human(r.bytes_sent));
        }
        println!("Sent {} file(s) to {}.", files.len(), remote.name);
    }
    Ok(())
}

fn cmd_devices(d: &Device) {
    let peers = d.tls.trust().list();
    if peers.is_empty() {
        println!("No paired devices. Run  beam receive --pair  on one device and  beam pair <its IP>  on the other.");
    }
    for p in peers {
        println!("  {}  {}", p.fingerprint, p.name);
    }
}

fn cmd_forget(d: &Device, id: &str) -> io::Result<()> {
    let id = id.trim().to_lowercase();
    let matches: Vec<Fingerprint> = d
        .tls
        .trust()
        .list()
        .into_iter()
        .map(|p| p.fingerprint)
        .filter(|fp| fp.short() == id || fp.to_hex() == id || fp.to_hex().starts_with(&id.replace('-', "")))
        .collect();
    match matches.as_slice() {
        [fp] => {
            d.tls.trust().remove(fp)?;
            println!("Forgot {fp}. It can no longer connect to this device.");
            Ok(())
        }
        [] => Err(io::Error::new(io::ErrorKind::NotFound, format!("no paired device matches {id}; see  beam devices"))),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{id} matches more than one device; give more of the ID"))),
    }
}

fn cmd_discover(args: &[String]) -> io::Result<()> {
    let secs: u64 = flag(args, "--seconds").and_then(|s| s.parse().ok()).unwrap_or(4);
    println!("Looking for Beam devices for {secs} s…");
    let found = discovery::listen(DISCOVERY_PORT, Duration::from_secs(secs))?;
    if found.is_empty() {
        println!("None found. Is `beam receive` running on the other device, on the same Wi-Fi or hotspot?");
    }
    for (a, addr) in found {
        let id = Fingerprint::from_hex(&a.device_id).map(|f| f.short()).unwrap_or_else(|| "old version".into());
        println!("  {}  ({:?}, {id})  →  {}:{}", a.device_name, a.platform, addr.ip(), a.port);
    }
    Ok(())
}

fn platform() -> Platform {
    if cfg!(windows) {
        Platform::Windows
    } else if cfg!(target_os = "android") {
        Platform::Android
    } else {
        Platform::Other
    }
}

fn ask(q: &str) -> bool {
    print!("{q}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

fn human(b: u64) -> String {
    let f = b as f64;
    if f >= 1e9 {
        format!("{:.2} GB", f / 1e9)
    } else if f >= 1e6 {
        format!("{:.1} MB", f / 1e6)
    } else if f >= 1e3 {
        format!("{:.0} KB", f / 1e3)
    } else {
        format!("{b} B")
    }
}

/// One-line progress: percent, amount, speed.
struct Meter {
    start: Instant,
    first_done: Option<u64>,
    last_draw: Instant,
}

impl Meter {
    fn new() -> Self {
        Meter { start: Instant::now(), first_done: None, last_draw: Instant::now() - Duration::from_secs(1) }
    }
    fn show(&mut self, p: &Progress) {
        if self.first_done.is_none() {
            // Time from the first chunk, not from while the other side was deciding.
            self.start = Instant::now();
        }
        let base = *self.first_done.get_or_insert(p.bytes_done);
        if self.last_draw.elapsed() < Duration::from_millis(100) && p.bytes_done < p.bytes_total {
            return;
        }
        self.last_draw = Instant::now();
        let secs = self.start.elapsed().as_secs_f64().max(0.001);
        let speed = (p.bytes_done.saturating_sub(base)) as f64 / secs;
        let pct = if p.bytes_total == 0 { 100.0 } else { p.bytes_done as f64 * 100.0 / p.bytes_total as f64 };
        print!("\r  {pct:5.1}%  {} of {}  {}/s  {}            ", human(p.bytes_done), human(p.bytes_total), human(speed as u64), p.file_name);
        let _ = io::stdout().flush();
    }
    fn finish(&self) {
        println!();
    }
}
