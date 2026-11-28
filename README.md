# Beam

Your Android phone and Windows PC, one device. Files, clipboard, OTPs and laptop control, offline, on any Android.

## What's here (milestone 1: the engine)

| Folder | What it is |
| --- | --- |
| `core/` | `beam-core`, the protocol engine shared by the Windows app and the Android app: wire format, resumable file transfer with SHA-256 checks, LAN discovery, pairing words |
| `cli/` | `beam`, a command-line tool to test real transfers between two machines before the apps exist |

Coming next: TLS encryption, the Windows app (Tauri), the Android app (Kotlin + Jetpack Compose, calling `beam-core` through JNI).

> **Not secure yet.** Transfers run over plain TCP in this milestone. Only test on your own Wi-Fi or hotspot.

## Set up your Windows PC (once)

1. Install Rust: download and run `rustup-init.exe` from https://rustup.rs and accept the defaults. It will also ask you to install the Visual Studio C++ Build Tools; say yes.
2. Install Git from https://git-scm.com/download/win.
3. Open **PowerShell** and clone this repo:
   ```powershell
   git clone https://github.com/<you>/beam.git
   cd beam
   ```

## Run the tests

```powershell
cargo test
```

You should see `test result: ok. 14 passed`.

## Try a real transfer

Build once:

```powershell
cargo build --release
```

**Same PC, two windows:**

```powershell
# Window 1: wait for files
.\target\release\beam.exe receive --dir $HOME\BeamInbox

# Window 2: send files to it
.\target\release\beam.exe send 127.0.0.1 C:\path\to\some\file.pdf
```

**Two computers on the same Wi-Fi or hotspot:** run `receive` on one, then on the other:

```powershell
.\target\release\beam.exe discover        # lists Beam devices and the exact send command
.\target\release\beam.exe send 192.168.x.x C:\path\to\file.mp4
```

Windows Firewall will ask whether to allow `beam.exe` on private networks the first time you run `receive`. Click **Allow**.

**Test resume:** start sending a big file (1 GB+), close the sending window halfway, then send the same file again. It continues from where it stopped.

## Protocol in one paragraph

Both sides send `Hello`. The sender sends an `Offer` listing each file's name, size and SHA-256. The receiver answers `Accept` with how many bytes of each file it already has (0 for new files), or `Decline`. The sender streams 1 MiB `Chunk`s from those offsets and a `FileDone` per file; the receiver re-hashes the whole file, moves it into place (never overwriting: `photo (1).jpg`), and answers `FileAck`. Partial data waits in hidden `.beampart` files until the next attempt. Details: `core/src/frame.rs` and `core/src/transfer.rs`.
