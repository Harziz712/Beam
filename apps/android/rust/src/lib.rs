//! The bridge between the Android app and `beam-node`.
//!
//! Kotlin side: `app/src/main/java/app/beam/android/BeamCore.kt`. Each `external fun`
//! there is one `Java_app_beam_android_BeamCore_*` function here. Arguments and
//! results are kept to strings, numbers and arrays; anything structured (the state,
//! questions, progress) crosses as JSON, exactly the events the Windows app gets.
//!
//! Calls back into Kotlin go through the `BeamListener` passed to `start`:
//! `onEvent(name, json)`, `onAttention()`, `onFileReceived(path, grabbed): String`,
//! `onClipboard(text)` (a paired PC shared its clipboard), and
//! `onScreenFrame(jpeg, width, height)` (a picture of the PC screen being watched).
//!
//! Remote control of the PC goes through `remoteConnect` / `remoteInput` /
//! `remoteDisconnect`; its progress arrives as `remote` events.
//!
//! Grab on the phone itself runs in Kotlin (yt-dlp embedded by youtubedl-android).
//! What comes through here is the link check shared with the PC, and asking the
//! laptop to grab ("Download on: Laptop").
//!
//! Files to send arrive as file descriptors that Kotlin opened from content URIs
//! and detached. They are read through those descriptors directly (reopening by
//! path can be refused on Android 11+) and closed here when the transfer ends.

// Unix-only (file descriptors); on Windows the crate is empty so `cargo build --workspace` still works there.
#![cfg(unix)]

use beam_core::discovery::Platform;
use beam_node::{Config, Node, Ui};
use jni::objects::{GlobalRef, JIntArray, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::{JNIEnv, JavaVM};
use serde_json::Value;
use beam_core::transfer::Source;
use std::os::fd::{FromRawFd, OwnedFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::fs::File;
use std::sync::OnceLock;

static NODE: OnceLock<Node> = OnceLock::new();

/// Sends node events to the Kotlin `BeamListener`.
struct KotlinUi {
    vm: JavaVM,
    listener: GlobalRef,
}

impl KotlinUi {
    fn with_env<R>(&self, f: impl FnOnce(&mut JNIEnv) -> jni::errors::Result<R>) -> Option<R> {
        // Node threads live as long as the app, so attach them once and keep them attached.
        let mut env = self.vm.attach_current_thread_permanently().ok()?;
        let r = f(&mut env);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
        r.ok()
    }
}

impl Ui for KotlinUi {
    fn emit(&self, event: &str, payload: Value) {
        self.with_env(|env| {
            let name = env.new_string(event)?;
            let json = env.new_string(payload.to_string())?;
            env.call_method(&self.listener, "onEvent", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&name), JValue::Object(&json)])?;
            env.delete_local_ref(name)?;
            env.delete_local_ref(json)?;
            Ok(())
        });
    }

    fn attention(&self) {
        self.with_env(|env| env.call_method(&self.listener, "onAttention", "()V", &[]).map(|_| ()));
    }

    fn file_received(&self, path: &Path, grabbed: bool) -> String {
        let fallback = path.display().to_string();
        self.with_env(|env| {
            let p = env.new_string(&fallback)?;
            let out = env
                .call_method(&self.listener, "onFileReceived", "(Ljava/lang/String;Z)Ljava/lang/String;", &[JValue::Object(&p), JValue::Bool(grabbed as u8)])?
                .l()?;
            let s: String = env.get_string(&JString::from(out))?.into();
            Ok(s)
        })
        .unwrap_or(fallback)
    }

    /// Decoding happens in Kotlin on this thread, so the next picture is only
    /// asked for once this one is ready to draw.
    fn screen_frame(&self, shot: &beam_core::remote::Shot) {
        self.with_env(|env| {
            let bytes = env.byte_array_from_slice(&shot.jpeg)?;
            env.call_method(
                &self.listener,
                "onScreenFrame",
                "([BII)V",
                &[JValue::Object(&bytes), JValue::Int(shot.width as i32), JValue::Int(shot.height as i32)],
            )?;
            env.delete_local_ref(bytes)?;
            Ok(())
        });
    }

    fn clipboard(&self, text: &str) {
        self.with_env(|env| {
            let t = env.new_string(text)?;
            env.call_method(&self.listener, "onClipboard", "(Ljava/lang/String;)V", &[JValue::Object(&t)])?;
            env.delete_local_ref(t)?;
            Ok(())
        });
    }
}

// ------------------------------------------------------------------ helpers

fn string(env: &mut JNIEnv, s: &JString) -> Option<String> {
    if s.is_null() {
        return None;
    }
    env.get_string(s).ok().map(Into::into)
}

/// `null` for success, or a sentence for the user.
fn result(env: &mut JNIEnv, r: Result<(), String>) -> jstring {
    match r {
        Ok(()) => std::ptr::null_mut(),
        Err(msg) => env.new_string(msg).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut()),
    }
}

fn node() -> Result<&'static Node, String> {
    NODE.get().ok_or_else(|| "Beam hasn't started yet.".to_string())
}

/// Run `f`, turning a Rust panic into an error message instead of killing the app.
fn guard<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("Beam hit an internal error.".to_string()))
}

// --------------------------------------------------------------- functions

/// `start(dataDir, inbox, deviceName, listener, grabAnyLink, discoveryPeers): String?`.
/// Safe to call again; later calls do nothing. `grabAnyLink` and `discoveryPeers`
/// ("ip:port,…") are test switches, set only by debug builds.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_start<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    data_dir: JString<'l>,
    inbox: JString<'l>,
    device_name: JString<'l>,
    listener: JObject<'l>,
    grab_any_link: jboolean,
    discovery_peers: JString<'l>,
) -> jstring {
    let r = (|| {
        if NODE.get().is_some() {
            return Ok(());
        }
        let data_dir = string(&mut env, &data_dir).ok_or("no data folder")?;
        let inbox = string(&mut env, &inbox).ok_or("no inbox folder")?;
        let name = string(&mut env, &device_name).unwrap_or_else(|| "Android phone".into());
        let peers = string(&mut env, &discovery_peers).unwrap_or_default();
        let vm = env.get_java_vm().map_err(|e| e.to_string())?;
        let listener = env.new_global_ref(listener).map_err(|e| e.to_string())?;
        guard(|| {
            let mut cfg = Config::new(PathBuf::from(data_dir), PathBuf::from(inbox), name, Platform::Android);
            cfg.grab_any_link = grab_any_link == JNI_TRUE;
            // Test builds: also announce straight to these addresses (the emulator's host).
            cfg.discovery_peers = peers.split(',').filter_map(|a| a.trim().parse().ok()).collect();
            let node = Node::start(cfg, std::sync::Arc::new(KotlinUi { vm, listener })).map_err(|e| format!("Beam couldn't start: {e}"))?;
            let _ = NODE.set(node);
            Ok(())
        })
    })();
    result(&mut env, r)
}

/// `state(): String` (JSON of `beam_node::StateView`, or `{}` before start).
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_state<'l>(env: JNIEnv<'l>, _this: JObject<'l>) -> jstring {
    let json = guard(|| Ok(node().map(|n| serde_json::to_string(&n.state()).unwrap_or_default()).unwrap_or_else(|_| "{}".into())))
        .unwrap_or_else(|_| "{}".into());
    env.new_string(json).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_answer<'l>(_env: JNIEnv<'l>, _this: JObject<'l>, id: jlong, yes: jboolean) {
    let _ = guard(|| node().map(|n| n.answer(id as u64, yes == JNI_TRUE)));
}

#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_openPairing<'l>(_env: JNIEnv<'l>, _this: JObject<'l>) {
    let _ = guard(|| node().map(|n| n.open_pairing()));
}

#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_closePairing<'l>(_env: JNIEnv<'l>, _this: JObject<'l>) {
    let _ = guard(|| node().map(|n| n.close_pairing()));
}

/// `pairWith(id: String?, address: String?): String?`
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_pairWith<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, id: JString<'l>, address: JString<'l>) -> jstring {
    let id = string(&mut env, &id);
    let address = string(&mut env, &address);
    let r = guard(|| node()?.pair_with(id.as_deref(), address.as_deref()));
    result(&mut env, r)
}

/// `sendTarget(id): String?`: why sending to this device can't start now, or null.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_sendTarget<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, id: JString<'l>) -> jstring {
    let id = string(&mut env, &id).unwrap_or_default();
    let r = guard(|| node()?.send_target(&id).map(|_| ()));
    result(&mut env, r)
}

/// `send(id, fds: IntArray, names: Array<String>): String?`. Takes ownership of the
/// descriptors (from `ParcelFileDescriptor.detachFd()`): they are closed when the
/// transfer ends, or right away on error.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_send<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    id: JString<'l>,
    fds: JIntArray<'l>,
    names: JObjectArray<'l>,
) -> jstring {
    let r = (|| {
        let id = string(&mut env, &id).ok_or("no device")?;
        let n = env.get_array_length(&fds).map_err(|e| e.to_string())? as usize;
        let mut raw = vec![0i32; n];
        env.get_int_array_region(&fds, 0, &mut raw).map_err(|e| e.to_string())?;
        // Own every descriptor from here on, so each path below closes them.
        let mut owned: Vec<Option<OwnedFd>> = raw.iter().map(|&fd| (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })).collect();
        let mut files = Vec::with_capacity(n);
        for (i, slot) in owned.iter_mut().enumerate() {
            let obj = env.get_object_array_element(&names, i as i32).map_err(|e| e.to_string())?;
            let name = string(&mut env, &JString::from(obj)).unwrap_or_else(|| format!("file-{i}"));
            let fd = slot.take().ok_or_else(|| format!("{name} couldn't be opened"))?;
            files.push(Source::Open { file: File::from(fd), name });
        }
        guard(move || node()?.send(&id, files))
    })();
    result(&mut env, r)
}

/// `forget(id): String?`
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_forget<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, id: JString<'l>) -> jstring {
    let id = string(&mut env, &id).unwrap_or_default();
    let r = guard(|| node()?.forget(&id));
    result(&mut env, r)
}

// -------------------------------------------------------------------- grab

/// `grabLink(text): String?`: the supported link inside some text, as
/// `{"link":"…","site":"instagram"}`, or null.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_grabLink<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, text: JString<'l>) -> jstring {
    let text = string(&mut env, &text).unwrap_or_default();
    let found = beam_node::grab::find_link(&text).and_then(|link| {
        let site = beam_node::grab::site_of(&link)?;
        Some(serde_json::json!({ "link": link, "site": site }).to_string())
    });
    match found {
        Some(json) => env.new_string(json).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

/// `grabOn(id, link, quality): String?`: ask a paired device to grab `link` and
/// Beam it here. `quality` is "hd", "sd" or "audio". Progress comes as `grab` events.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_grabOn<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    id: JString<'l>,
    link: JString<'l>,
    quality: JString<'l>,
) -> jstring {
    let id = string(&mut env, &id).unwrap_or_default();
    let link = string(&mut env, &link).unwrap_or_default();
    let quality = beam_node::grab::Quality::parse(&string(&mut env, &quality).unwrap_or_default());
    let r = guard(|| node()?.grab_on(&id, &link, quality).map(|_| ()));
    result(&mut env, r)
}

// ------------------------------------------------------------ settings, clipboard

/// `setSetting(name, on): String?`: "clip_sync" or "remote_allowed".
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_setSetting<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, name: JString<'l>, on: jboolean) -> jstring {
    let name = string(&mut env, &name).unwrap_or_default();
    let r = guard(|| node()?.set_setting(&name, on == JNI_TRUE));
    result(&mut env, r)
}

/// `shareClipboard(text, explicit): Int`: how many paired devices it was sent to.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_shareClipboard<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, text: JString<'l>, explicit: jboolean) -> jint {
    let text = string(&mut env, &text).unwrap_or_default();
    guard(|| Ok(node()?.share_clipboard(&text, explicit == JNI_TRUE) as jint)).unwrap_or(0)
}

// ------------------------------------------------------------------ remote

/// `remoteConnect(id): String?`. Progress comes as `remote` events.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_remoteConnect<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, id: JString<'l>) -> jstring {
    let id = string(&mut env, &id).unwrap_or_default();
    let r = guard(|| node()?.remote_connect(&id));
    result(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_remoteDisconnect<'l>(_env: JNIEnv<'l>, _this: JObject<'l>) {
    let _ = guard(|| node().map(|n| n.remote_disconnect()));
}

/// `remoteInput(kind, a, b, text): Boolean`, false if there is no open link.
///
/// | kind | action  | a                         | b                          | text |
/// | ---- | ------- | ------------------------- | -------------------------- | ---- |
/// | 1    | move    | dx                        | dy                         |      |
/// | 2    | button  | 0 left, 1 right, 2 middle | 0 click, 1 down, 2 up, 3 double |  |
/// | 3    | scroll  | dx notches                | dy notches (+ = down)      |      |
/// | 4    | type    |                           |                            | text |
/// | 5    | key     | key name, see below       | modifier bits (1 Ctrl, 2 Alt, 4 Shift, 8 Win) | key name, then the character for "char" |
/// | 6    | power   | 1 lock, 2 sleep, 3 shut down |                         |      |
/// | 7    | point   | x, 0..=65535 across the shared screen | y, 0..=65535 down |  |
///
/// For keys, `text` is "enter", "volume_up", … or "char:c" for a letter with modifiers.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_remoteInput<'l>(
    mut env: JNIEnv<'l>,
    _this: JObject<'l>,
    kind: jint,
    a: jint,
    b: jint,
    text: JString<'l>,
) -> jboolean {
    use beam_core::remote::{Button, InputEvent, Key, Power, Press};
    let text = string(&mut env, &text).unwrap_or_default();
    let clamp = |v: jint| v.clamp(i16::MIN as jint, i16::MAX as jint) as i16;
    let ev = match kind {
        1 => Some(InputEvent::Move { dx: clamp(a), dy: clamp(b) }),
        2 => Some(InputEvent::Button {
            button: match a {
                1 => Button::Right,
                2 => Button::Middle,
                _ => Button::Left,
            },
            press: match b {
                1 => Press::Down,
                2 => Press::Up,
                3 => Press::Double,
                _ => Press::Click,
            },
        }),
        3 => Some(InputEvent::Scroll { dx: clamp(a), dy: clamp(b) }),
        4 if !text.is_empty() => Some(InputEvent::Text { text }),
        5 => {
            let (name, ch) = match text.split_once(':') {
                Some((n, c)) => (n.to_string(), c.chars().next().unwrap_or('\0')),
                None => (text.clone(), '\0'),
            };
            Key::from_name(&name).map(|key| InputEvent::Key { key, mods: (b & 0xff) as u8, ch })
        }
        7 => Some(InputEvent::MoveTo { x: a.clamp(0, 65535) as u16, y: b.clamp(0, 65535) as u16 }),
        6 => match a {
            1 => Some(InputEvent::Power(Power::Lock)),
            2 => Some(InputEvent::Power(Power::Sleep)),
            3 => Some(InputEvent::Power(Power::ShutDown)),
            _ => None,
        },
        _ => None,
    };
    let sent = ev.and_then(|ev| guard(|| Ok(node()?.remote_input(ev))).ok()).unwrap_or(false);
    if sent { JNI_TRUE } else { JNI_FALSE }
}

/// `screenConnect(id, maxWidth): String?`. Pictures arrive at `onScreenFrame`;
/// progress as `screen` events.
#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_screenConnect<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, id: JString<'l>, max_width: jint) -> jstring {
    let id = string(&mut env, &id).unwrap_or_default();
    let r = guard(|| node()?.screen_connect(&id, max_width.clamp(320, 2560) as u16));
    result(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_app_beam_android_BeamCore_screenDisconnect<'l>(_env: JNIEnv<'l>, _this: JObject<'l>) {
    let _ = guard(|| node().map(|n| n.screen_disconnect()));
}
