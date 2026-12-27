//! LAN discovery over UDP broadcast.
//!
//! Each device sends a small `Announce` packet to the broadcast address every
//! second, from one socket on [`DISCOVERY_PORT`]. Whoever hears it answers straight
//! back to that socket with its own `Announce` (marked as a reply). Windows
//! Firewall lets such answers in even when Beam isn't allowed to receive anything
//! else, so a PC always sees the phones near it.
//!
//! A device that can't connect to another (because that PC's firewall drops
//! incoming connections) puts a [`CallMe`] in its answer: the PC then connects
//! out to it instead, which firewalls allow. See `beam_node` for that part.
//!
//! Works on home Wi-Fi and on a phone's hotspot, with no internet.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

pub const DISCOVERY_PORT: u16 = 47821;
const MAGIC: &[u8; 4] = b"BEAM";
const VERSION: u8 = 2;
const FLAG_REPLY: u8 = 1;
const FLAG_CALL: u8 = 2;

/// "Please connect to me on my announced port and open with this token."
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallMe {
    /// Fingerprint (hex) of the device that should connect.
    pub target: String,
    pub token: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Android,
    Windows,
    Mac,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    pub device_id: String,
    pub device_name: String,
    /// TCP port where this device accepts transfers.
    pub port: u16,
    pub platform: Platform,
    /// An answer to someone else's broadcast (don't answer it back).
    pub reply: bool,
    pub call: Option<CallMe>,
}

impl Announce {
    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::with_capacity(64);
        p.extend_from_slice(MAGIC);
        p.push(VERSION);
        for s in [&self.device_id, &self.device_name] {
            let b = s.as_bytes();
            let n = b.len().min(255);
            p.push(n as u8);
            p.extend_from_slice(&b[..n]);
        }
        p.extend_from_slice(&self.port.to_be_bytes());
        p.push(match self.platform {
            Platform::Android => 1,
            Platform::Windows => 2,
            Platform::Mac => 3,
            Platform::Other => 0,
        });
        p.push(if self.reply { FLAG_REPLY } else { 0 } | if self.call.is_some() { FLAG_CALL } else { 0 });
        if let Some(c) = &self.call {
            let b = c.target.as_bytes();
            p.push(b.len().min(255) as u8);
            p.extend_from_slice(&b[..b.len().min(255)]);
            p.extend_from_slice(&c.token);
        }
        p
    }

    /// Returns `None` for packets that are not ours or are malformed.
    pub fn decode(b: &[u8]) -> Option<Announce> {
        if b.len() < 5 || &b[..4] != MAGIC || !(1..=VERSION).contains(&b[4]) {
            return None;
        }
        let v1 = b[4] == 1;
        let mut pos = 5;
        let mut field = || -> Option<String> {
            let n = *b.get(pos)? as usize;
            let s = b.get(pos + 1..pos + 1 + n)?;
            pos += 1 + n;
            String::from_utf8(s.to_vec()).ok()
        };
        let device_id = field()?;
        let device_name = field()?;
        let rest = b.get(pos..pos + 3)?;
        let port = u16::from_be_bytes([rest[0], rest[1]]);
        let platform = match rest[2] {
            1 => Platform::Android,
            2 => Platform::Windows,
            3 => Platform::Mac,
            _ => Platform::Other,
        };
        pos += 3;
        if v1 {
            return (pos == b.len()).then_some(Announce { device_id, device_name, port, platform, reply: false, call: None });
        }
        let flags = *b.get(pos)?;
        pos += 1;
        let call = if flags & FLAG_CALL != 0 {
            let n = *b.get(pos)? as usize;
            let target = String::from_utf8(b.get(pos + 1..pos + 1 + n)?.to_vec()).ok()?;
            pos += 1 + n;
            let token: [u8; 16] = b.get(pos..pos + 16)?.try_into().ok()?;
            pos += 16;
            Some(CallMe { target, token })
        } else {
            None
        };
        (pos == b.len()).then_some(Announce { device_id, device_name, port, platform, reply: flags & FLAG_REPLY != 0, call })
    }
}

/// One UDP socket for both sending and hearing announcements, so answers to our
/// broadcasts come back to the socket that sent them (which is what lets them
/// through Windows Firewall).
pub struct Beacon {
    sock: UdpSocket,
    /// Extra unicast destinations for announcements (tests use loopback).
    pub peers: Vec<SocketAddr>,
    /// Also send to the broadcast addresses. Off in tests.
    pub broadcast: bool,
}

impl Beacon {
    /// Bind on all interfaces at `port` ([`DISCOVERY_PORT`] normally).
    pub fn bind(port: u16) -> io::Result<Beacon> {
        Beacon::bind_addr(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
    }

    pub fn bind_addr(addr: SocketAddr) -> io::Result<Beacon> {
        let sock = UdpSocket::bind(addr)?;
        sock.set_broadcast(true)?;
        Ok(Beacon { sock, peers: Vec::new(), broadcast: true })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    /// Broadcast on every local network (and to `peers`). Ok if any send worked.
    pub fn announce(&self, a: &Announce) -> io::Result<()> {
        let packet = a.encode();
        let mut last = Ok(0);
        let mut any = false;
        let mut targets: Vec<SocketAddr> = self.peers.clone();
        if self.broadcast {
            targets.push(SocketAddrV4::new(Ipv4Addr::BROADCAST, DISCOVERY_PORT).into());
            for (_, b) in lan_interfaces() {
                targets.push(SocketAddrV4::new(b, DISCOVERY_PORT).into());
            }
        }
        for t in targets {
            last = self.sock.send_to(&packet, t);
            any |= last.is_ok();
        }
        if any {
            Ok(())
        } else {
            last.map(|_| ())
        }
    }

    /// Send to one address (an answer, or a call-me request).
    pub fn send_to(&self, a: &Announce, to: SocketAddr) -> io::Result<()> {
        self.sock.send_to(&a.encode(), to).map(|_| ())
    }

    /// Wait up to `wait` for one announcement. Returns it with the exact address it
    /// came from (answer there, not to the announced TCP port).
    pub fn recv(&self, wait: Duration) -> io::Result<Option<(Announce, SocketAddr)>> {
        let deadline = Instant::now() + wait;
        let mut buf = [0u8; 1024];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.sock.set_read_timeout(Some(left))?;
            match self.sock.recv_from(&mut buf) {
                Ok((n, from)) => {
                    if let Some(a) = Announce::decode(&buf[..n]) {
                        return Ok(Some((a, from)));
                    }
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                // Windows reports an earlier send's "port unreachable" on the next recv.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

/// Send one announcement to the LAN broadcast address.
pub fn announce(a: &Announce) -> io::Result<()> {
    let packet = a.encode();
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;
    let first = sock.send_to(&packet, SocketAddrV4::new(Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    // 255.255.255.255 leaves through the default route only. On a phone sharing its
    // hotspot that is mobile data, so the PC on the hotspot would never hear it.
    // Also send to each local network's own broadcast address.
    let mut any = first.is_ok();
    for (ip, broadcast) in lan_interfaces() {
        if let Ok(s) = UdpSocket::bind((ip, 0)) {
            if s.set_broadcast(true).is_ok() && s.send_to(&packet, SocketAddrV4::new(broadcast, DISCOVERY_PORT)).is_ok() {
                any = true;
            }
        }
    }
    if any {
        Ok(())
    } else {
        first.map(|_| ())
    }
}

/// Each IPv4 address on this device that is on a local network, with that
/// network's broadcast address. Loopback and point-to-point links (VPNs, mobile
/// data) are left out.
pub fn lan_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else { return Vec::new() };
    let mut out = Vec::new();
    for i in ifaces {
        if i.is_p2p {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = &i.addr {
            if v4.ip.is_loopback() || v4.ip.is_link_local() || !v4.ip.is_private() {
                continue;
            }
            let broadcast = v4.broadcast.unwrap_or_else(|| Ipv4Addr::from(u32::from(v4.ip) | !u32::from(v4.netmask)));
            if !out.iter().any(|(ip, _)| *ip == v4.ip) {
                out.push((v4.ip, broadcast));
            }
        }
    }
    out
}

/// Listen on `port` for `wait`, returning each distinct device heard (latest packet wins).
pub fn listen(port: u16, wait: Duration) -> io::Result<Vec<(Announce, SocketAddr)>> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
    collect(&sock, wait)
}

pub(crate) fn collect(sock: &UdpSocket, wait: Duration) -> io::Result<Vec<(Announce, SocketAddr)>> {
    let deadline = Instant::now() + wait;
    let mut found: Vec<(Announce, SocketAddr)> = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(found);
        }
        sock.set_read_timeout(Some(left))?;
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if let Some(a) = Announce::decode(&buf[..n]) {
                    // Reply goes to the sender's IP but the announced TCP port.
                    let addr = SocketAddr::new(from.ip(), a.port);
                    found.retain(|(x, _)| x.device_id != a.device_id);
                    found.push((a, addr));
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(found),
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Announce {
        Announce { device_id: "a1b2".into(), device_name: "Ada's HP Laptop".into(), port: 47820, platform: Platform::Windows, reply: false, call: None }
    }

    #[test]
    fn replies_and_call_requests_roundtrip_and_v1_still_decodes() {
        let mut a = sample();
        a.reply = true;
        a.call = Some(CallMe { target: "ff".repeat(32), token: [9; 16] });
        assert_eq!(Announce::decode(&a.encode()), Some(a.clone()));
        // A v1 packet (no flags byte) from an older Beam.
        let mut v1 = sample().encode();
        v1[4] = 1;
        v1.pop();
        assert_eq!(Announce::decode(&v1), Some(sample()));
        let mut long = a.encode();
        long.push(0);
        assert_eq!(Announce::decode(&long), None);
    }

    #[test]
    fn beacons_hear_each_other_and_answer_back() {
        let a = Beacon::bind_addr("127.0.0.1:0".parse().unwrap()).unwrap();
        let mut b = Beacon::bind_addr("127.0.0.1:0".parse().unwrap()).unwrap();
        b.broadcast = false;
        b.peers = vec![a.local_addr().unwrap()];
        b.announce(&sample()).unwrap();
        let (heard, from) = a.recv(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(heard, sample());
        assert_eq!(from, b.local_addr().unwrap(), "the answer must go to the sending socket");
        let mut answer = sample();
        answer.reply = true;
        a.send_to(&answer, from).unwrap();
        assert!(b.recv(Duration::from_secs(2)).unwrap().unwrap().0.reply);
    }

    #[test]
    fn roundtrip_and_reject_foreign_packets() {
        assert_eq!(Announce::decode(&sample().encode()), Some(sample()));
        assert_eq!(Announce::decode(b"HTTP/1.1 200 OK"), None);
        let mut cut = sample().encode();
        cut.truncate(cut.len() - 2);
        assert_eq!(Announce::decode(&cut), None);
    }

    #[test]
    fn heard_over_real_udp() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = rx.local_addr().unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.send_to(&sample().encode(), to).unwrap();
        tx.send_to(b"noise", to).unwrap();
        tx.send_to(&sample().encode(), to).unwrap(); // duplicate is merged
        let found = collect(&rx, Duration::from_millis(300)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, sample());
        assert_eq!(found[0].1.port(), 47820);
    }
}
