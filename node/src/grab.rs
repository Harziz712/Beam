//! Grab: save a video from an Instagram, TikTok, X, Threads or Facebook link.
//!
//! The actual downloading is done by yt-dlp, which each app provides its own way
//! (the PC runs the yt-dlp program, Android uses a library that embeds it). This
//! module holds what both share: which links are accepted, the quality choices, the
//! [`Grabber`] an app plugs in, and the events the UI animates from.
//!
//! A device can grab for itself ([`crate::Node::grab_here`]) or ask a paired device to
//! grab and Beam the result back ([`crate::Node::grab_on`]): "Download on: Laptop".

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// The sites Grab accepts. Anything else is refused before yt-dlp is started, so a
/// paired device can't make this one fetch arbitrary addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Site {
    Instagram,
    TikTok,
    X,
    Threads,
    Facebook,
}

impl Site {
    pub fn label(self) -> &'static str {
        match self {
            Site::Instagram => "Instagram",
            Site::TikTok => "TikTok",
            Site::X => "X",
            Site::Threads => "Threads",
            Site::Facebook => "Facebook",
        }
    }
}

/// What to save.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    /// The best version up to 1080p.
    Hd,
    /// Up to 720p: smaller files.
    Sd,
    /// Just the sound.
    Audio,
}

impl Quality {
    pub fn code(self) -> u8 {
        match self {
            Quality::Hd => 1,
            Quality::Sd => 2,
            Quality::Audio => 3,
        }
    }
    pub fn from_code(c: u8) -> Quality {
        match c {
            2 => Quality::Sd,
            3 => Quality::Audio,
            _ => Quality::Hd,
        }
    }
    pub fn parse(s: &str) -> Quality {
        match s.trim().to_ascii_lowercase().as_str() {
            "sd" | "720" | "720p" => Quality::Sd,
            "audio" | "mp3" | "m4a" => Quality::Audio,
            _ => Quality::Hd,
        }
    }
}

/// Which supported site a link belongs to, or `None`. Accepts what the share buttons
/// of these apps actually produce, including short links (vm.tiktok.com, fb.watch).
pub fn site_of(link: &str) -> Option<Site> {
    let host = host_of(link)?;
    let host = ["www.", "m.", "mobile.", "web.", "vm.", "vt."].iter().fold(host.as_str(), |h, p| h.strip_prefix(p).unwrap_or(h));
    let is = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    if is("instagram.com") || is("instagr.am") {
        Some(Site::Instagram)
    } else if is("tiktok.com") {
        Some(Site::TikTok)
    } else if is("x.com") || is("twitter.com") {
        Some(Site::X)
    } else if is("threads.net") || is("threads.com") {
        Some(Site::Threads)
    } else if is("facebook.com") || is("fb.watch") || is("fb.com") {
        Some(Site::Facebook)
    } else {
        None
    }
}

/// The first link in some pasted text (people often paste "Check this out https://…").
pub fn find_link(text: &str) -> Option<String> {
    let start = text.find("https://").or_else(|| text.find("http://"))?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || c == '"' || c == '<' || c == '>').unwrap_or(rest.len());
    Some(rest[..end].trim_end_matches(['.', ',', ')', '!']).to_string())
}

fn host_of(link: &str) -> Option<String> {
    let link = link.trim();
    let rest = link.strip_prefix("https://").or_else(|| link.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.contains('@') {
        return None; // user:pass@host tricks
    }
    let host = authority.split(':').next()?.to_ascii_lowercase();
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return None;
    }
    Some(host)
}

/// Check a link before handing it to yt-dlp. Returns the site, or a sentence for the user.
pub fn check_link(link: &str) -> Result<Site, String> {
    if link.len() > 2048 {
        return Err("That link is too long.".into());
    }
    site_of(link).ok_or_else(|| "Grab works with Instagram, TikTok, X, Threads and Facebook links.".to_string())
}

/// Download progress from a [`Grabber`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GrabProgress {
    pub done: u64,
    /// 0 while unknown.
    pub total: u64,
    /// Bytes per second.
    pub speed: u64,
}

/// What an app provides so its device can grab: yt-dlp, run its own way.
pub trait Grabber: Send + Sync + 'static {
    /// Download `link` into `dir` and return the saved file. Call `progress` as bytes
    /// arrive; stop early (returning an error) once `cancel` is set.
    fn grab(&self, link: &str, quality: Quality, dir: &Path, progress: &mut dyn FnMut(GrabProgress), cancel: &AtomicBool) -> Result<PathBuf, String>;
}

/// The `grab` event the UI animates from.
#[derive(Debug, Clone, Serialize)]
pub struct GrabEvent {
    pub job: u64,
    /// "here": this device is grabbing for itself. "remote": another device is grabbing
    /// for this one. "for": this device is grabbing for another device.
    pub origin: &'static str,
    /// The other device's name for "remote" and "for".
    pub peer: Option<String>,
    pub site: Option<Site>,
    /// "fetch" (finding the video), "download", "transfer" (beaming it over), "done", "error".
    pub stage: &'static str,
    pub done: u64,
    pub total: u64,
    pub speed: u64,
    /// When done: the file's name, where it is now, and its size.
    pub name: Option<String>,
    pub path: Option<String>,
    pub size: u64,
    /// When failed: a sentence for the user.
    pub message: Option<String>,
}

impl GrabEvent {
    pub fn new(job: u64, origin: &'static str, peer: Option<String>, site: Option<Site>, stage: &'static str) -> GrabEvent {
        GrabEvent { job, origin, peer, site, stage, done: 0, total: 0, speed: 0, name: None, path: None, size: 0, message: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_the_links_people_actually_share() {
        let ok = [
            ("https://www.instagram.com/reel/C9xYzAbCdEf/?igsh=MWQ1ZGUxMzBkMA==", Site::Instagram),
            ("https://instagram.com/p/abc/", Site::Instagram),
            ("https://www.tiktok.com/@someone/video/7312345678901234567", Site::TikTok),
            ("https://vm.tiktok.com/ZMabcdef/", Site::TikTok),
            ("https://x.com/someone/status/1790000000000000000", Site::X),
            ("https://twitter.com/someone/status/1790000000000000000/video/1", Site::X),
            ("https://www.threads.net/@someone/post/C9abc", Site::Threads),
            ("https://www.threads.com/@someone/post/C9abc", Site::Threads),
            ("https://www.facebook.com/watch/?v=123456789", Site::Facebook),
            ("https://fb.watch/abcDEF/", Site::Facebook),
            ("https://m.facebook.com/reel/123", Site::Facebook),
        ];
        for (link, site) in ok {
            assert_eq!(site_of(link), Some(site), "{link}");
        }
    }

    #[test]
    fn refuses_everything_else() {
        for link in [
            "https://evil-instagram.com/reel/x",
            "https://instagram.com.evil.net/reel/x",
            "https://user@instagram.com@evil.net/",
            "http://192.168.1.1/admin",
            "file:///etc/passwd",
            "instagram.com/reel/x",
            "https://www.youtube.com/watch?v=x",
            "",
        ] {
            assert_eq!(site_of(link), None, "{link}");
        }
    }

    #[test]
    fn finds_the_link_inside_shared_text() {
        assert_eq!(
            find_link("Watch this 😂 https://vm.tiktok.com/ZMabc/ via TikTok").as_deref(),
            Some("https://vm.tiktok.com/ZMabc/")
        );
        assert_eq!(find_link("no link here"), None);
    }
}
