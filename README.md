# Beam

Your Android phone and Windows PC, one device. Files, clipboard, OTPs and laptop control, offline, on any Android.

## What's here (milestone 4: Grab)

| Folder | What it is |
| --- | --- |
| `core/` | `beam-core`, the protocol engine: wire format, TLS 1.3 pinned to paired keys, pairing words, LAN discovery, resumable file transfer with SHA-256 checks |
| `node/` | `beam-node`, a running device on top of the engine: pairing window, nearby devices, questions for the user, sending and receiving. Both apps use it, so they behave the same |
| `apps/windows/` | Beam for Windows, a Tauri 2 tray app: pair a phone, drop files to send, accept incoming files |
| `apps/android/` | Beam for Android: Kotlin + Jetpack Compose screens over the same Rust engine (`apps/android/rust`, loaded through JNI) |
| `grab/` | `beam-grab`, the PC side of Grab: fetches the official yt-dlp release, checks its SHA-256, keeps it up to date, and turns its output into progress and plain-English errors |
| `cli/` | `beam`, a command-line tool for testing pairing and transfers between machines |

## Install Beam on your phone (itel A70 or any Android 8+)

GitHub builds the app every time the code changes.

1. On your phone, open the latest successful run on the repo's **Actions** tab (CI workflow), scroll to **Artifacts**, and download **beam-android-apk**. You need to be signed in to GitHub. It's a zip; open it in Files.
2. Inside are three APKs. Tap **app-armeabi-v7a-debug.apk** (right for the itel A70 and other Android Go phones; if it says "App not installed", use **app-universal-debug.apk**, which works on every phone).
3. Android asks to allow installing from Files (or Chrome): turn on **Allow from this source**, go back, tap **Install**.
4. Open Beam. Allow notifications. On the "Let Beam run in the background" card, tap **Open battery settings**, find Beam and choose **Don't optimise** (itel phones close background apps aggressively; without this your PC can't reach the phone when the screen is off).

Each new test build installs over the old one and keeps your pairing.

## Grab: save videos from links

Copy a link from Instagram, TikTok, X, Threads or Facebook, open Beam's **Grab** tab and tap **Paste** (on the phone you can also Share the post straight to Beam). Pick 1080p, 720p or audio and tap **Grab it**.

- **On the phone** the video goes to your Gallery under *Movies/Beam* (audio under *Music/Beam*).
- **Download on: Laptop** asks your paired PC to download it with its faster connection and Beam it to the phone. The PC keeps a copy in *Downloads\Beam*.
- **On the PC** the Grab tab saves to *Downloads\Beam*. The first grab downloads yt-dlp (about 18 MB) once.

Public videos only: private posts, stories and anything behind a login are refused with a clear message. Only those five sites are accepted. Because of the downloader, Beam is shared as an APK and isn't going on Google Play.

## Pair your phone and PC

1. Phone and PC on the same Wi-Fi, or the PC connected to the phone's hotspot. No mobile data is used either way.
2. On the PC, open Beam and click **Pair a phone**.
3. On the phone, your PC appears under **Pair with your PC**: tap **Pair**. (If it doesn't appear, type the IP address Beam on the PC shows under **Pair a new device**.)
4. Both screens show four words. If they match, confirm on both.

Then: **Photos** or **Files** on the phone sends to the PC (`Downloads\Beam`); **Send files** or drag-and-drop on the PC sends to the phone (Downloads › Beam). You can also share straight to Beam from Gallery, WhatsApp or Files.

**Every connection is encrypted.** Devices pair once by comparing four words; after that, each refuses any device whose key it hasn't paired with, before a single file byte moves.

## Set up your Windows PC (once)

1. Install Rust from https://rustup.rs (accept the defaults, and say yes to the Visual Studio C++ Build Tools). If you installed it for milestone 1, update it instead: `rustup update` (the Windows app needs Rust 1.90 or newer).
2. Install Git from https://git-scm.com/download/win.
3. Clone the repo in **PowerShell**:
   ```powershell
   git clone https://github.com/Harziz712/Beam.git
   cd Beam
   ```

Windows 10 and 11 already include WebView2, which the app uses to draw its window.

## Run the tests

```powershell
cargo test
```

You should see `test result: ok. 27 passed` (the engine), `10 passed` (`beam-node`: two devices pairing, sending and grabbing for each other) and `4 passed` (`beam-grab`; it also runs a real download if yt-dlp is installed). These include real TLS connections on your PC: paired devices transferring, strangers refused during the handshake, an impostor PC refused by the phone, pairing needing a "yes" on both screens, and a check that file names and contents never appear unencrypted on the wire.

Every push also builds the Android APK on GitHub and runs it in an Android emulator: the app pairs with the CLI (playing the PC), receives a file into Downloads/Beam, and shares it back to the PC through "Share → Beam", checking both copies are identical.

## Run the Windows app

```powershell
cargo run -p beam-windows --release
```

The first build takes several minutes; later ones are quick. The first time Beam starts, Windows Firewall asks whether to allow it on private networks: click **Allow**, or phones won't be able to reach it.

Beam lives in the tray. Closing the window hides it, so the PC can still receive; right-click the tray icon and choose **Quit Beam** to stop it. Received files go to `Downloads\Beam`.

## Try pairing and sending with the CLI as the "phone"

The Android app comes next, so for now the CLI plays the phone. With the Windows app running, open PowerShell in the `Beam` folder:

```powershell
cargo build --release -p beam

# A pretend phone with its own key (kept in .\phone-test), ready to pair:
.\target\release\beam.exe --home .\phone-test receive --pair --port 47900 --dir .\phone-inbox
```

1. In the Windows app, click **Pair a phone**. The pretend phone shows up under **Pair a new device**; click **Pair**. (If it doesn't appear within a few seconds, type `127.0.0.1:47900` in the IP box and click **Pair** there.)
2. The app and the PowerShell window show the same four words. Click **They match** in the app and type `y` in PowerShell.
3. **PC → phone:** click **Send files** (or drop files on the window). They land in `.\phone-inbox`.
4. **Phone → PC:** in a second PowerShell window:
   ```powershell
   .\target\release\beam.exe --home .\phone-test send 127.0.0.1 C:\path\to\file.pdf
   ```
   Click **Accept** in the app.
5. **A stranger is refused:** `.\target\release\beam.exe --home .\stranger send 127.0.0.1 C:\path\to\file.pdf` fails with "not paired", and the app shows nothing.

On two PCs on the same Wi-Fi or on your itel's hotspot, it's the same, without `--port 47900` and with the other PC's IP instead of `127.0.0.1` (`beam discover` lists it).

## CLI reference

```text
beam receive [--dir FOLDER] [--port N] [--yes] [--pair]   wait for files; --pair also lets one new device pair
beam pair <IP[:PORT]>                                     pair with a device that is open for pairing
beam send <IP[:PORT]> <FILE>...                           send files to a paired device
beam discover [--seconds N]                               list Beam devices on this network
beam devices                                              list paired devices
beam forget <ID>                                          unpair a device
beam id                                                   show this device's key fingerprint
beam grab <LINK> [--quality hd|sd|audio] [--dir FOLDER]  download a video from a supported link
beam grab --on <IP[:PORT]> <LINK>                         ask a paired device to grab it and send it here
--home FOLDER                                             (any command) where this device's key lives
```

The CLI and the Windows app on one PC share the same key (`%APPDATA%\Beam`), so they are the same device; use `--home` to make a separate one. They can't both listen on port 47820 at once.

**Test resume:** start sending a big file (1 GB+), close the sending window halfway, then send the same file again. It continues from where it stopped.

## How the security works

- **One key per device.** On first run each device makes an Ed25519 key and saves it (`device.key`). Its fingerprint, the SHA-256 of the public key, is the device's ID everywhere.
- **Pairing.** One device opens a two-minute pairing window; the other connects. Both screens show four words made from both keys. If someone on the network sat in the middle, the keys and therefore the words would differ. Only when both people confirm does each device save the other's fingerprint (`trusted.txt`).
- **Every connection after that** is TLS 1.3 with a certificate on both sides. Each side's check passes only for a paired fingerprint, so unknown devices are cut off during the handshake. While the pairing window is open, unknown devices may finish the handshake, but the only thing they can do is ask to pair. The `Hello` message must also carry the same fingerprint as the certificate.
- TLS comes from `rustls` with the `ring` crypto library (it builds on Windows and the Android NDK without extra tools). TLS 1.2 and session resumption are turned off.

## Protocol in one paragraph

After TLS, both sides send `Hello` (protocol v2). Then the connecting device sends either `PairRequest` (each side answers `PairResult`) or an `Offer` listing each file's name, size and SHA-256. The receiver answers `Accept` with how many bytes of each file it already has (0 for new files), or `Decline`. The sender streams 1 MiB `Chunk`s from those offsets and a `FileDone` per file; the receiver re-hashes the whole file, moves it into place (never overwriting: `photo (1).jpg`), and answers `FileAck`. Partial data waits in hidden `.beampart` files until the next attempt. Details: `core/src/frame.rs`, `core/src/session.rs` and `core/src/transfer.rs`.
