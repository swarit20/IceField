# SignalField

**SignalField** (`v1.0.8` desktop · `v0.5.10` extension) is a local-first, high-speed download manager built with **Rust**, **Tauri v2**, **React**, and **SQLite (`WAL`)**, paired with a companion browser extension for **Chrome / Edge / Brave** and **Firefox / Zen**.

> **100% Local & Private:** SignalField runs completely on your device with zero accounts, zero telemetry, and zero tracking. See [PRIVACY.md](PRIVACY.md).

## Downloads

- **macOS (Apple Silicon):** [`SignalField-1.0.8-macOS-Apple-Silicon.dmg`](https://github.com/swarit20/SignalField/releases/download/v1.0.8/SignalField-1.0.8-macOS-Apple-Silicon.dmg)
- **Windows:** [`SignalField-1.0.8-Windows.exe`](https://github.com/swarit20/SignalField/releases/download/v1.0.8/SignalField-1.0.8-Windows.exe) ([Latest Release](https://github.com/swarit20/SignalField/releases/latest))
- **Companion Chrome Extension:** [SignalField on Chrome Web Store](https://chromewebstore.google.com/detail/signalfield/odomcleifglpabckcoimdofackljkcne)

---

## Screenshots

| | |
|:---:|:---:|
| ![Instant capture](store-assets/chrome/exports/screenshot-1-instant-capture-1280x800.png) | ![Speed and ping test](store-assets/chrome/exports/screenshot-2-speed-ping-test-1280x800.png) |
| **Instant Capture** | **Speed & Ping Test** |
| ![Built-in video and audio capture](store-assets/chrome/exports/screenshot-3-video-capture-1280x800.png) | ![Verified safe](store-assets/chrome/exports/screenshot-4-verified-safe-1280x800.png) |
| **Built-In Video & Audio Capture** | **Verified Safe** |

---

## Key Features

### Multi-Stream Rust Engine (`src-tauri/`)
- **Adaptive Multi-Stream Chunking:** Splits ranged downloads into parallel byte ranges (`4`, `8`, `16`, `32`, or adaptive `Auto`), dynamically steals trailing work from slower streams, and commits contiguous byte offsets atomically in `SQLite` (`WAL`, `FULL` sync).
- **Per-Host Connection Rules:** Built-in and customizable concurrency caps per domain (`1–64` connections, defaulting Pixeldrain `2`, DataNodes `1`, global `* -> 32`) managed from **Settings** (`Connection limits`) in the desktop queue header.
- **Refresh Expired Link:** Replace timed-out signed URLs on individual downloads or failed package parts. SignalField probes length and validators (`ETag`, `Last-Modified`, `SHA-256`) to resume saved byte ranges safely or offer a clean restart.
- **Multi-Part Archive Bundling:** Automatically groups pasted or multi-part archive sets (`.part01.rar`, `.001`, `.z01`, etc.) into a unified **Package Card** and **Package HUD** with per-part retries, folder actions, and automatic extraction.
- **Built-In Video & Audio Capture (`yt-dlp` & Parallel Range Engine):** Paste any video page URL to inspect available streams, choose `1080p`/`720p`/`480p` (`MP4` / `WebM`) or audio-only (`MP3` / `M4A` / `OPUS` / `WAV`), and accelerate progressive streams across multi-worker HTTP connections with automatic `ffmpeg -c copy` remuxing.
- **Built-In Filehost Resolvers:** Resolves direct downloads from **FuckingFast**, **DataNodes**, **FileKeeper**, **Pixeldrain**, **MediaFire**, **GoFile**, and **Dropbox**, with a browser-handoff option whenever a host requires interactive login or human verification.
- **Queue Completion Automation:** Antivirus scanning (Windows Defender / Kaspersky / custom scanner + optional local VirusTotal hash check), completion notifications, sound alerts, and optional **Sleep PC / Shut down PC** power actions after a 30-second countdown.

### Aero & Liquid Glass UI (`src/` & `installer/`)
- **Live SignalField Wave Telemetry:** Hardware-friendly `60 FPS` speed waveform with selectable `Field: Full` and `Field: Eco` glass modes, compact detached transfer HUDs, and zero `backdrop-filter: blur()` over animated canvas layers for low CPU usage.
- **Zero-Dependency Windows Installer:** Custom Aero `SignalField-Setup.exe` compiled with static VC++ runtime (`libcmt.lib` / `libvcruntime.lib`), portable `%TEMP%` WebView2 profile handling, automatic WebView2 Evergreen bootstrapping if missing, and clean browser native-host registration.

### Browser Companion Extension (`extension/` & `native-host/`)
- **Chrome / Edge / Brave (MV3)** and **Firefox / Zen (MV3 Gecko)** extensions with Liquid Glass popup controls.
- **Silent Auto-Queue & Smart Filters:** Filter by file extensions, minimum file size (MB), ignored domains, and excluded file types, or hold `Alt` while clicking a link to keep it in the browser.
- **Cold-Start Desktop Wake:** Communicates solely over local browser **Native Messaging** (`app.swiftfetch.ice`) and user-scoped Windows named pipes, launching `SignalField.exe` cleanly on demand (`DETACHED_PROCESS | CREATE_NO_WINDOW`).

---

## Development & Tests

Requirements: **Node.js 24.2+**, **Rust toolchain (MSVC on Windows)**, and **Tauri v2 prerequisites** (`WebView2` on Windows).

```sh
npm ci
npm run build
npm run test:schema
npm run test:browser
```

Run Rust & cold-start native-host tests (one `cargo` invocation at a time):

```sh
cargo test --manifest-path native-host/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml
node --test tests/native-host.test.mjs
```

Build the Windows desktop binary and standalone installer:

```sh
npm run build:extensions
npm run tauri build
```

For isolated testing, set `SWIFTFETCH_DATA_DIR` to an absolute writable directory before launching `SignalField.exe`.

### Native YouTube Sidecars (`src-tauri/bin/`)

SignalField bundles `yt-dlp` and `ffmpeg` via Tauri `externalBin` (`bin/yt-dlp` and `bin/ffmpeg`). Large sidecar binaries are ignored in `.gitignore` under `src-tauri/bin/`. Before running `npm run tauri dev` or `npm run tauri build`, place the matching target-triple executables in `src-tauri/bin/`:

- **Windows (`x86_64`):** `yt-dlp-x86_64-pc-windows-msvc.exe` and `ffmpeg-x86_64-pc-windows-msvc.exe`
- **macOS (Apple Silicon `aarch64`):** `yt-dlp-aarch64-apple-darwin` and `ffmpeg-aarch64-apple-darwin`
