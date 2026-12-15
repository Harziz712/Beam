//! beam-core: the protocol engine shared by the Beam Windows app (Tauri) and the
//! Android app (via JNI). One implementation, tested once, used everywhere.
//!
//! - [`frame`]: the wire format
//! - [`transfer`]: sending and receiving files, with resume and SHA-256 checks
//! - [`discovery`]: finding devices on the same Wi-Fi or hotspot
//! - [`pairing`]: the four confirmation words shown during pairing
//! - [`secure`]: device keys, the trust store, and TLS 1.3 pinned to paired keys
//! - [`remote`]: remote-control input events (touchpad, keys, media, power)
//! - [`session`]: pair, send, control and serve over TLS; this is what the apps call
//!
//! Every connection is TLS 1.3 with a certificate on both sides, and is refused
//! during the handshake unless the other device's key was paired with this one.

pub mod discovery;
pub mod frame;
pub mod pairing;
pub mod remote;
pub mod secure;
pub mod session;
pub mod sha256;
pub mod transfer;

/// Default TCP port a device listens on for transfers.
pub const DEFAULT_PORT: u16 = 47820;

/// Where a desktop device keeps its key and trust store when nothing else is
/// configured: `%APPDATA%\Beam` on Windows, `~/.config/beam` elsewhere.
/// `BEAM_HOME` overrides it. (Android passes its app files folder instead.)
pub fn default_data_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Some(dir) = std::env::var_os("BEAM_HOME") {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Beam");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("beam");
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join(".config").join("beam");
    }
    PathBuf::from(".beam")
}
