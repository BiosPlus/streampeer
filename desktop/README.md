# StreamPeer Desktop Broadcaster (Rust + Tauri v2)

Native cross-platform (Linux & macOS) desktop broadcaster built with **Rust**, **Tauri v2**, **Axum**, **React 19**, and **Tailwind CSS v4**.

## Features
- **3-Way Verified Crypto (Rust ↔ Go ↔ TypeScript):** PBKDF2-HMAC-SHA256 (310,000 iterations), HKDF-SHA256 domain separation, AES-256-GCM Invite v2, and in-RAM Ed25519 manifest signing (`X-StreamPeer-Sig`).
- **Built-In Cloudflare Quick Tunnel:** Spawns `cloudflared` automatically and publishes your zero-knowledge `https://streampeer.pages.dev/#<fragment>` invite link (plus optional `custom` HTTPS origin mode).
- **3 Broadcast Input Modes:**
  1. **Screencast (Screen / Window / Tab):** Native Linux Wayland/PipeWire & X11 capture via `getDisplayMedia` piped over local WebSocket directly into `ffmpeg` → AES-128 HLS on `/dev/shm/streampeer-desktop`.
  2. **Pipe-In (OBS / FFmpeg RTMP):** Configurable local RTMP listener with optional username & password credentials and copyable OBS/FFmpeg commands.
  3. **yt-dlp Media Link:** Paste any YouTube/Twitch/video URL with optional start timestamp (`-ss`) to broadcast directly.
- **Stats & Keys Dashboard:** Live active pulling clients/peers, upload speed (B/s), total data out, segments/manifests served, 429 rate-limited count, RAM disk usage, Swarm ID, Ed25519 fingerprint, and one-click Invite Link copy.
- **Interactive Terminal View:** Live color-coded `cloudflared`, `ffmpeg`, `yt-dlp`, `screencast`, and `host` logs plus an interactive `streampeer>` CLI (`status`, `invite`, `env`, `stop`, `clear`, `help`).

## Prerequisites (Linux & macOS)
- Rust toolchain (`rustc`, `cargo`) + Node.js 22+
- **Linux:** Tauri v2 system libraries (`webkit2gtk-4.1`, `gtk3`)
- **macOS:** Xcode Command Line Tools (`xcode-select --install`); see [packaging/macos/README.md](../packaging/macos/README.md) for Universal `.dmg` builds, Gatekeeper `xattr -cr` instructions, RAM-disk details, and optional Apple notarization
- Runtime media/tunnel tools (`ffmpeg`, `cloudflared`, `yt-dlp`) in `PATH`, Homebrew (`/opt/homebrew/bin`, `/usr/local/bin`), or bundled sidecars

## Run in Development
```bash
# Terminal 1: start the Vite frontend on http://localhost:1420
npm --prefix desktop install
npm --prefix desktop run dev

# Terminal 2: run the Rust + Tauri v2 desktop app
cargo run --manifest-path desktop/src-tauri/Cargo.toml
```

## Build & Test
```bash
npm --prefix desktop run typecheck
npm --prefix desktop run build
cargo test --manifest-path desktop/src-tauri/Cargo.toml
cargo build --release --manifest-path desktop/src-tauri/Cargo.toml
```
