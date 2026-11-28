//! LAN discovery over UDP broadcast.
//!
//! Each device that is ready to receive sends a small `Announce` packet to the
//! broadcast address every couple of seconds. This works on home Wi-Fi and on a
//! phone's hotspot, with no internet. (mDNS is added later as a second method for
//! routers that block broadcast; QR pairing is the final fallback.)

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

pub const DISCOVERY_PORT: u16 = 47821;
const MAGIC: &[u8; 4] = b"BEAM";
const VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Android,
    Windows,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    pub device_id: String,
    pub device_name: String,
    /// TCP port where this device accepts transfers.
    pub port: u16,
    pub platform: Platform,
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
            Platform::Other => 0,
        });
        p
    }

    /// Returns `None` for packets that are not ours or are malformed.
    pub fn decode(b: &[u8]) -> Option<Announce> {
        if b.len() < 5 || &b[..4] != MAGIC || b[4] != VERSION {
            return None;
        }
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
            _ => Platform::Other,
        };
        Some(Announce { device_id, device_name, port, platform })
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
        Announce { device_id: "a1b2".into(), device_name: "Ada's HP Laptop".into(), port: 47820, platform: Platform::Windows }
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
