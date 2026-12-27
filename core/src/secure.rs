//! TLS 1.3 between paired devices.
//!
//! Every device has one long-term Ed25519 key, made on first run and kept on disk.
//! Its *fingerprint* is the SHA-256 of the public key (the certificate's
//! SubjectPublicKeyInfo), and that fingerprint is the device's identity: the
//! `device_id` in `Hello` and in discovery packets.
//!
//! Certificates are self-signed and carry no meaning of their own. Instead of a
//! certificate authority, each side keeps a [`TrustStore`] of fingerprints it has
//! paired with, and the TLS handshake fails unless the other side's key is in it.
//! Both sides present a certificate (mutual TLS), so the PC knows the phone and the
//! phone knows the PC before a single Beam message is read.
//!
//! The one exception is pairing. A receiver can open a short *pairing window*
//! ([`Tls::set_pairing_open`]), during which it lets unknown keys finish the
//! handshake; the only thing such a device may then do is ask to pair, which shows
//! four words on both screens ([`crate::pairing`]). A device starting a pairing
//! connects with [`Connect::Pairing`], which accepts the other side's key so its
//! words can be shown. In both cases the handshake signature is still checked, so
//! the other side really holds the private key behind the fingerprint the words are
//! made from.

use crate::sha256::{hex, sha256};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, ServerConfig, ServerConnection,
    SignatureScheme, StreamOwned,
};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// Name put in every certificate and asked for by every client. It is never
/// checked: trust comes from the pinned key, not the name.
const CERT_NAME: &str = "beam.device";
/// How long a silent connection may hold up a handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

// ------------------------------------------------------------ fingerprints

/// SHA-256 of a device's public key. This is what gets pinned.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    pub fn of_spki(spki_der: &[u8]) -> Fingerprint {
        Fingerprint(sha256(spki_der))
    }

    /// Fingerprint of the key inside a DER certificate.
    pub fn of_cert(cert_der: &[u8]) -> io::Result<Fingerprint> {
        let der = CertificateDer::from(cert_der);
        let ee = webpki::EndEntityCert::try_from(&der).map_err(|e| bad(format!("unreadable certificate: {e:?}")))?;
        Ok(Fingerprint::of_spki(ee.subject_public_key_info().as_ref()))
    }

    /// 64 lowercase hex characters.
    pub fn to_hex(&self) -> String {
        hex(&self.0)
    }

    pub fn from_hex(s: &str) -> Option<Fingerprint> {
        let s = s.trim();
        if s.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(Fingerprint(out))
    }

    /// Short form for screens and logs, e.g. `3f9a-c2e1-07bd`.
    pub fn short(&self) -> String {
        let h = self.to_hex();
        format!("{}-{}-{}", &h[0..4], &h[4..8], &h[8..12])
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({})", self.short())
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.short())
    }
}

// ------------------------------------------------------------- device key

/// This device's long-term key and the self-signed certificate made from it.
pub struct DeviceKey {
    pkcs8: Vec<u8>,
    cert: CertificateDer<'static>,
    fingerprint: Fingerprint,
}

impl DeviceKey {
    /// Make a brand-new key.
    pub fn generate() -> io::Result<DeviceKey> {
        let kp = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(rc)?;
        DeviceKey::from_pkcs8(&kp.serialize_der())
    }

    /// Rebuild from a stored PKCS#8 private key. The certificate is made fresh each
    /// time; that is fine because peers pin the key, not the certificate.
    pub fn from_pkcs8(pkcs8: &[u8]) -> io::Result<DeviceKey> {
        let kp = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&PrivatePkcs8KeyDer::from(pkcs8), &rcgen::PKCS_ED25519)
            .map_err(rc)?;
        let mut params = rcgen::CertificateParams::new(vec![CERT_NAME.to_string()]).map_err(rc)?;
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(4000, 1, 1);
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(rcgen::DnType::CommonName, "Beam device");
        let cert = params.self_signed(&kp).map_err(rc)?;
        let fingerprint = Fingerprint::of_spki(&rcgen::PublicKeyData::subject_public_key_info(&kp));
        Ok(DeviceKey { pkcs8: pkcs8.to_vec(), cert: cert.der().clone(), fingerprint })
    }

    /// Load `device.key` from `dir`, or make and save one if there is none yet.
    pub fn load_or_create(dir: &Path) -> io::Result<DeviceKey> {
        let path = dir.join("device.key");
        match fs::read(&path) {
            Ok(bytes) => DeviceKey::from_pkcs8(&bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(dir)?;
                let key = DeviceKey::generate()?;
                write_atomic(&path, &key.pkcs8)?;
                Ok(key)
            }
            Err(e) => Err(e),
        }
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    pub fn cert_der(&self) -> &[u8] {
        self.cert.as_ref()
    }

    fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8.clone()))
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the private key.
        write!(f, "DeviceKey({})", self.fingerprint.short())
    }
}

// ------------------------------------------------------------ trust store

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedPeer {
    pub fingerprint: Fingerprint,
    pub name: String,
}

/// The devices this device has paired with. Saved as `trusted.txt`, one
/// `<fingerprint hex><TAB><name>` per line, rewritten whole on every change.
#[derive(Debug)]
pub struct TrustStore {
    path: Option<PathBuf>,
    peers: RwLock<Vec<TrustedPeer>>,
}

impl TrustStore {
    /// A store that lives only in memory (tests, or a throwaway session).
    pub fn in_memory() -> TrustStore {
        TrustStore { path: None, peers: RwLock::new(Vec::new()) }
    }

    /// Load `trusted.txt` from `dir`; a missing file means nothing is paired yet.
    pub fn load(dir: &Path) -> io::Result<TrustStore> {
        let path = dir.join("trusted.txt");
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let peers = text
            .lines()
            .filter_map(|line| {
                let (fp, name) = line.split_once('\t').unwrap_or((line, ""));
                Some(TrustedPeer { fingerprint: Fingerprint::from_hex(fp)?, name: name.trim().to_string() })
            })
            .collect();
        Ok(TrustStore { path: Some(path), peers: RwLock::new(peers) })
    }

    pub fn is_trusted(&self, fp: &Fingerprint) -> bool {
        self.read().iter().any(|p| &p.fingerprint == fp)
    }

    pub fn get(&self, fp: &Fingerprint) -> Option<TrustedPeer> {
        self.read().iter().find(|p| &p.fingerprint == fp).cloned()
    }

    pub fn list(&self) -> Vec<TrustedPeer> {
        self.read().clone()
    }

    /// Add a device, or update its name if it is already there.
    pub fn add(&self, fp: Fingerprint, name: &str) -> io::Result<()> {
        let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let name = name.trim().to_string();
        {
            let mut peers = self.peers.write().unwrap_or_else(|e| e.into_inner());
            match peers.iter_mut().find(|p| p.fingerprint == fp) {
                Some(p) => p.name = name,
                None => peers.push(TrustedPeer { fingerprint: fp, name }),
            }
        }
        self.save()
    }

    /// Forget a device. Returns whether it was there.
    pub fn remove(&self, fp: &Fingerprint) -> io::Result<bool> {
        let removed = {
            let mut peers = self.peers.write().unwrap_or_else(|e| e.into_inner());
            let before = peers.len();
            peers.retain(|p| &p.fingerprint != fp);
            peers.len() != before
        };
        self.save()?;
        Ok(removed)
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Vec<TrustedPeer>> {
        self.peers.read().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let mut text = String::new();
        for p in self.read().iter() {
            text.push_str(&p.fingerprint.to_hex());
            text.push('\t');
            text.push_str(&p.name);
            text.push('\n');
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_atomic(path, text.as_bytes())
    }
}

// -------------------------------------------------------------- TLS setup

/// How a connecting device treats the other side's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connect {
    /// Only a device in the trust store. Every normal connection.
    Paired,
    /// Any key, so the pairing words can be compared. Use only to pair.
    Pairing,
}

/// Everything needed to make and accept TLS connections as this device.
/// Cheap to clone; clones share the trust store and the pairing switch.
#[derive(Clone)]
pub struct Tls {
    key: Arc<DeviceKey>,
    trust: Arc<TrustStore>,
    pairing_open: Arc<AtomicBool>,
    server: Arc<ServerConfig>,
    client_paired: Arc<ClientConfig>,
    client_pairing: Arc<ClientConfig>,
}

impl Tls {
    pub fn new(key: DeviceKey, trust: TrustStore) -> io::Result<Tls> {
        let key = Arc::new(key);
        let trust = Arc::new(trust);
        let pairing_open = Arc::new(AtomicBool::new(false));
        // Deprecated in rustls 0.23.48+ only for lacking post-quantum key exchange.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let algs = provider.signature_verification_algorithms;

        let client_verifier = Arc::new(PinnedClients { trust: trust.clone(), pairing_open: pairing_open.clone(), algs });
        let mut server = ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(tls)?
            .with_client_cert_verifier(client_verifier)
            .with_single_cert(vec![key.cert.clone()], key.private_key())
            .map_err(tls)?;
        server.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        server.send_tls13_tickets = 0;

        let client = |mode: Connect| -> io::Result<Arc<ClientConfig>> {
            let verifier = Arc::new(PinnedServer { trust: trust.clone(), mode, algs });
            let mut c = ClientConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(&[&rustls::version::TLS13])
                .map_err(tls)?
                .dangerous()
                .with_custom_certificate_verifier(verifier)
                .with_client_auth_cert(vec![key.cert.clone()], key.private_key())
                .map_err(tls)?;
            // No session resumption: every connection proves its key afresh.
            c.resumption = rustls::client::Resumption::disabled();
            Ok(Arc::new(c))
        };
        let client_paired = client(Connect::Paired)?;
        let client_pairing = client(Connect::Pairing)?;
        Ok(Tls { key, trust, pairing_open, server: Arc::new(server), client_paired, client_pairing })
    }

    pub fn fingerprint(&self) -> Fingerprint {
        self.key.fingerprint
    }

    pub fn trust(&self) -> &TrustStore {
        &self.trust
    }

    /// While open, devices we have not paired with may finish the handshake, but
    /// only to ask to pair. Close it again as soon as pairing is done.
    pub fn set_pairing_open(&self, open: bool) {
        self.pairing_open.store(open, Ordering::SeqCst);
    }

    pub fn pairing_open(&self) -> bool {
        self.pairing_open.load(Ordering::SeqCst)
    }

    /// Run the server side of the handshake on an accepted TCP connection.
    pub fn accept(&self, mut tcp: TcpStream) -> io::Result<(BeamStream, Fingerprint)> {
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        tcp.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let mut conn = ServerConnection::new(self.server.clone()).map_err(tls)?;
        while conn.is_handshaking() {
            if let Err(e) = conn.complete_io(&mut tcp) {
                refuse_gently(&mut conn, &mut tcp);
                return Err(e);
            }
        }
        let fp = peer_fingerprint(conn.peer_certificates())?;
        tcp.set_read_timeout(None)?;
        tcp.set_write_timeout(None)?;
        Ok((BeamStream::Server(Box::new(StreamOwned::new(conn, tcp))), fp))
    }

    /// Run the client side of the handshake on a fresh TCP connection.
    ///
    /// With [`Connect::Paired`] this fails unless the other side's key is trusted.
    /// Note that in TLS 1.3 the server checks *our* certificate last, so a server
    /// that does not trust us shows up as an error on the first read or write.
    pub fn connect(&self, mut tcp: TcpStream, mode: Connect) -> io::Result<(BeamStream, Fingerprint)> {
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        tcp.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let cfg = match mode {
            Connect::Paired => self.client_paired.clone(),
            Connect::Pairing => self.client_pairing.clone(),
        };
        let name = ServerName::try_from(CERT_NAME).map_err(|e| bad(e.to_string()))?;
        let mut conn = ClientConnection::new(cfg, name).map_err(tls)?;
        while conn.is_handshaking() {
            conn.complete_io(&mut tcp)?;
        }
        let fp = peer_fingerprint(conn.peer_certificates())?;
        tcp.set_read_timeout(None)?;
        tcp.set_write_timeout(None)?;
        Ok((BeamStream::Client(Box::new(StreamOwned::new(conn, tcp))), fp))
    }
}

/// The handshake failed (usually: a device we're not paired with). Make sure the
/// TLS alert saying so reaches it: send it, stop writing, and read what it already
/// sent before closing. Closing with unread data makes Windows reset the
/// connection, which throws the alert away and leaves only "connection aborted".
fn refuse_gently(conn: &mut ServerConnection, tcp: &mut TcpStream) {
    use std::io::Read;
    while conn.wants_write() {
        if conn.write_tls(tcp).is_err() {
            break;
        }
    }
    let _ = tcp.shutdown(std::net::Shutdown::Write);
    let _ = tcp.set_read_timeout(Some(std::time::Duration::from_millis(500)));
    let mut sink = [0u8; 4096];
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(1) {
        match tcp.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

impl fmt::Debug for Tls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tls({}, pairing_open: {})", self.key.fingerprint.short(), self.pairing_open())
    }
}

/// An encrypted connection to another Beam device.
pub enum BeamStream {
    Client(Box<StreamOwned<ClientConnection, TcpStream>>),
    Server(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl BeamStream {
    pub fn tcp(&self) -> &TcpStream {
        match self {
            BeamStream::Client(s) => s.get_ref(),
            BeamStream::Server(s) => s.get_ref(),
        }
    }

    /// Negotiated TLS version; always TLS 1.3 for Beam.
    pub fn protocol_version(&self) -> Option<rustls::ProtocolVersion> {
        match self {
            BeamStream::Client(s) => s.conn.protocol_version(),
            BeamStream::Server(s) => s.conn.protocol_version(),
        }
    }

    /// Send TLS close_notify and shut the socket.
    pub fn close(&mut self) {
        // Say goodbye, but never wait long for the other side's (macOS can keep a
        // half-closed socket waiting forever).
        let _ = self.tcp().set_read_timeout(Some(std::time::Duration::from_secs(2)));
        let _ = self.tcp().set_write_timeout(Some(std::time::Duration::from_secs(2)));
        match self {
            BeamStream::Client(s) => {
                s.conn.send_close_notify();
                let _ = s.conn.complete_io(&mut s.sock);
            }
            BeamStream::Server(s) => {
                s.conn.send_close_notify();
                let _ = s.conn.complete_io(&mut s.sock);
            }
        }
        let _ = self.tcp().shutdown(std::net::Shutdown::Both);
    }
}

impl Read for BeamStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            BeamStream::Client(s) => s.read(buf),
            BeamStream::Server(s) => s.read(buf),
        }
    }
}

impl Write for BeamStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            BeamStream::Client(s) => s.write(buf),
            BeamStream::Server(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            BeamStream::Client(s) => s.flush(),
            BeamStream::Server(s) => s.flush(),
        }
    }
}

// --------------------------------------------------------------- verifiers

/// Client side: accept the server only if its key is pinned (or we are pairing).
#[derive(Debug)]
struct PinnedServer {
    trust: Arc<TrustStore>,
    mode: Connect,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = Fingerprint::of_cert(end_entity).map_err(|_| bad_cert())?;
        match self.mode {
            Connect::Pairing => Ok(ServerCertVerified::assertion()),
            Connect::Paired if self.trust.is_trusted(&fp) => Ok(ServerCertVerified::assertion()),
            Connect::Paired => Err(not_paired()),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // TLS 1.2 is compiled out; this is never reached.
        Err(rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls13RequiredForQuic))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// Server side: require a certificate from every client, and accept it only if
/// its key is pinned, or the pairing window is open.
#[derive(Debug)]
struct PinnedClients {
    trust: Arc<TrustStore>,
    pairing_open: Arc<AtomicBool>,
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for PinnedClients {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        let fp = Fingerprint::of_cert(end_entity).map_err(|_| bad_cert())?;
        if self.trust.is_trusted(&fp) || self.pairing_open.load(Ordering::SeqCst) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(not_paired())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls13RequiredForQuic))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

// ---------------------------------------------------------------- helpers

fn peer_fingerprint(certs: Option<&[CertificateDer<'_>]>) -> io::Result<Fingerprint> {
    let cert = certs.and_then(|c| c.first()).ok_or_else(|| bad("the other device sent no certificate"))?;
    Fingerprint::of_cert(cert.as_ref())
}

fn not_paired() -> rustls::Error {
    rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure)
}

fn bad_cert() -> rustls::Error {
    rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
}

/// True when an error means "the other device is not paired with us", from
/// either side: our check failed, or the other side's check failed and it told us.
pub fn is_not_paired(e: &io::Error) -> bool {
    use rustls::{AlertDescription as A, CertificateError as C, Error as E};
    matches!(
        e.get_ref().and_then(|inner| inner.downcast_ref::<E>()),
        Some(E::InvalidCertificate(C::ApplicationVerificationFailure))
            | Some(E::AlertReceived(A::AccessDenied | A::CertificateUnknown | A::BadCertificate))
    )
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn tls(e: rustls::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

fn rc(e: rcgen::Error) -> io::Error {
    io::Error::other(format!("key error: {e}"))
}

/// Write to a temp file then rename, so a crash never leaves half a key on disk.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("beam-secure-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn key_survives_a_restart_with_the_same_fingerprint() {
        let dir = tmpdir("key");
        let a = DeviceKey::load_or_create(&dir).unwrap();
        let b = DeviceKey::load_or_create(&dir).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        // The certificate is rebuilt, but the fingerprint read back out of it matches.
        assert_eq!(Fingerprint::of_cert(b.cert_der()).unwrap(), a.fingerprint());
        assert_ne!(DeviceKey::generate().unwrap().fingerprint(), a.fingerprint());
    }

    #[test]
    fn fingerprint_hex_round_trips() {
        let fp = DeviceKey::generate().unwrap().fingerprint();
        assert_eq!(Fingerprint::from_hex(&fp.to_hex()), Some(fp));
        assert_eq!(Fingerprint::from_hex("nothex"), None);
        assert_eq!(fp.short().len(), 14);
    }

    #[test]
    fn trust_store_is_saved_and_reloaded() {
        let dir = tmpdir("trust");
        let a = DeviceKey::generate().unwrap().fingerprint();
        let b = DeviceKey::generate().unwrap().fingerprint();
        let store = TrustStore::load(&dir).unwrap();
        store.add(a, "Ada's itel A70").unwrap();
        store.add(b, "Old phone\tname\n").unwrap();
        store.add(a, "Ada's itel").unwrap(); // rename, not a duplicate
        assert!(store.remove(&b).unwrap());

        let again = TrustStore::load(&dir).unwrap();
        assert_eq!(again.list(), vec![TrustedPeer { fingerprint: a, name: "Ada's itel".into() }]);
        assert!(again.is_trusted(&a));
        assert!(!again.is_trusted(&b));
    }
}
