//! `beam` test CLI.
//!
//!   beam receive [--dir FOLDER] [--port N] [--yes]   wait for files (also announces itself)
//!   beam send <IP[:PORT]> <FILE>...                  send files to a receiver
//!   beam discover [--seconds N]                      list Beam devices on this network
//!   beam words <KEY_A> <KEY_B>                       show pairing words for two keys

use beam_core::discovery::{self, Announce, Platform, DISCOVERY_PORT};
use beam_core::transfer::{self, Identity, Progress};
use beam_core::{pairing, DEFAULT_PORT};
use std::io::{self, BufRead, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("receive") => cmd_receive(&args[1..]),
        Some("send") => cmd_send(&args[1..]),
        Some("discover") => cmd_discover(&args[1..]),
        Some("words") if args.len() == 3 => {
            println!("{}", pairing::confirmation_words(args[1].as_bytes(), args[2].as_bytes()).join(" "));
            Ok(())
        }
        _ => {
            eprintln!("usage:\n  beam receive [--dir FOLDER] [--port N] [--yes]\n  beam send <IP[:PORT]> <FILE>...\n  beam discover [--seconds N]\n  beam words <KEY_A> <KEY_B>");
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

fn identity() -> Identity {
    let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "This computer".into());
    let id = format!("{:x}", SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0) & 0xffff_ffff_ffff);
    Identity { device_id: id, device_name: host }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn cmd_receive(args: &[String]) -> io::Result<()> {
    let dir = PathBuf::from(flag(args, "--dir").unwrap_or("BeamInbox"));
    let port: u16 = flag(args, "--port").and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
    let auto_yes = args.iter().any(|a| a == "--yes");
    let me = identity();
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    println!("Beam is ready as \"{}\" on port {port}. Files go to {}", me.device_name, dir.display());
    println!("Waiting for a sender. Press Ctrl+C to stop.");

    // Announce ourselves every 2 s so `beam discover` and the apps can find us.
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = running.clone();
        let a = Announce { device_id: me.device_id.clone(), device_name: me.device_name.clone(), port, platform: platform() };
        thread::spawn(move || {
            while running.load(Ordering::Relaxed) {
                let _ = discovery::announce(&a);
                thread::sleep(Duration::from_secs(2));
            }
        });
    }

    for conn in listener.incoming() {
        let mut s = match conn {
            Ok(s) => s,
            Err(e) => {
                eprintln!("connection failed: {e}");
                continue;
            }
        };
        let from = s.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let peer = match transfer::handshake(&mut s, &me) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{from}: handshake failed: {e}");
                continue;
            }
        };
        let mut meter = Meter::new();
        let result = transfer::receive(
            &mut s,
            &dir,
            |files| {
                let total: u64 = files.iter().map(|f| f.size).sum();
                println!("\n{} ({from}) wants to send {} file(s), {}:", peer.device_name, files.len(), human(total));
                for f in files {
                    println!("  {}  {}", f.name, human(f.size));
                }
                auto_yes || ask("Accept? [y/N] ")
            },
            |p| meter.show(p),
        );
        match result {
            Ok(r) if r.declined => println!("Declined."),
            Ok(r) => {
                meter.finish();
                if r.bytes_resumed > 0 {
                    println!("Picked up {} from an earlier attempt.", human(r.bytes_resumed));
                }
                for p in &r.saved {
                    println!("Saved {}", p.display());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                eprintln!("\nTransfer stopped: {} disconnected. Send again to resume.", peer.device_name)
            }
            Err(e) => eprintln!("\nTransfer stopped: {e}. Send again to resume."),
        }
    }
    running.store(false, Ordering::Relaxed);
    Ok(())
}

fn cmd_send(args: &[String]) -> io::Result<()> {
    if args.len() < 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "usage: beam send <IP[:PORT]> <FILE>..."));
    }
    let addr = if args[0].contains(':') { args[0].clone() } else { format!("{}:{DEFAULT_PORT}", args[0]) };
    let paths: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
    print!("Preparing {} file(s)… ", paths.len());
    io::stdout().flush()?;
    let files = transfer::prepare(&paths)?;
    println!("done");

    let mut s = TcpStream::connect(&addr)?;
    s.set_nodelay(true)?;
    let peer = transfer::handshake(&mut s, &identity())?;
    println!("Connected to {}. Waiting for them to accept…", peer.device_name);
    let id = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1);
    let mut meter = Meter::new();
    let r = transfer::send(&mut s, id, &files, |p| meter.show(p))?;
    if r.declined {
        println!("{} declined.", peer.device_name);
    } else {
        meter.finish();
        if r.bytes_skipped > 0 {
            println!("Resumed: {} was already there, sent the remaining {}.", human(r.bytes_skipped), human(r.bytes_sent));
        }
        println!("Sent {} file(s) to {}.", files.len(), peer.device_name);
    }
    Ok(())
}

fn cmd_discover(args: &[String]) -> io::Result<()> {
    let secs: u64 = flag(args, "--seconds").and_then(|s| s.parse().ok()).unwrap_or(4);
    println!("Looking for Beam devices for {secs} s…");
    let found = discovery::listen(DISCOVERY_PORT, Duration::from_secs(secs))?;
    if found.is_empty() {
        println!("None found. Is `beam receive` running on the other device, on the same Wi-Fi or hotspot?");
    }
    for (a, addr) in found {
        println!("  {}  ({:?})  →  beam send {addr} <files>", a.device_name, a.platform);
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
