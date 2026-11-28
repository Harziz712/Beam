//! beam-core: the protocol engine shared by the Beam Windows app (Tauri) and the
//! Android app (via JNI/UniFFI). One implementation, tested once, used everywhere.
//!
//! - [`frame`]: the wire format
//! - [`transfer`]: sending and receiving files, with resume and SHA-256 checks
//! - [`discovery`]: finding devices on the same Wi-Fi or hotspot
//! - [`pairing`]: the four confirmation words shown during pairing
//!
//! Security note: this milestone runs over plain TCP. TLS 1.3 pinned to paired keys
//! wraps the same streams in the next milestone; do not use on untrusted networks yet.

pub mod discovery;
pub mod frame;
pub mod pairing;
pub mod sha256;
pub mod transfer;

/// Default TCP port a device listens on for transfers.
pub const DEFAULT_PORT: u16 = 47820;
