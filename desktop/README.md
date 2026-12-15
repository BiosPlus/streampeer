# StreamPeer Desktop Broadcaster (Rust + Tauri v2)

Native cross-platform (Linux & macOS) desktop broadcaster built with **Rust**, **Tauri v2**, **Axum**, **React 19**, and **Tailwind CSS v4**.

## Features
- **3-Way Verified Crypto (Rust ↔ Go ↔ TypeScript):** PBKDF2-HMAC-SHA256 (310,000 iterations), HKDF-SHA256 domain separation, AES-256-GCM Invite v3 (embedding the Ed25519 manifest public key), and in-RAM Ed25519 manifest signing (`X-StreamPeer-Sig`).
- **3 Egress Modes (including Tunnel-Free Direct P2P):**
  1. **Direct P2P (Peer #0):** Native Rust WebRTC DataChannel seeder (`webrtc`) that distributes Ed25519-signed manifests and AES-128 encrypted HLS segments directly to viewers—zero `cloudflared` tunnel or origin HTTP rate-limit bottlenecks.
  2. **Cloudflare Quick Tunnel:** Spawns `cloudflared` automatically to publish a zero-knowledge `https://streampeer.pages.dev/#<fragment>` invite link.
  3. **Custom HTTPS Origin:** Bring your own reverse proxy or tunnel URL.
- **Built-In VPN & Fail-Closed Killswitch:**
  - **Linux (`WireGuard` / `OpenVPN`):** Import or paste `.conf` / `.ovpn` profiles, store transient credentials exclusively on RAM disk (`/dev/shm/streampeer-desktop-vpn`), pin P2P WebRTC ICE to the tunnel interface, and enforce a fail-closed killswitch that immediately stops Peer #0 WebRTC, `yt-dlp`, and `cloudflared` if the VPN tunnel drops.
  - **Cross-Platform (`Manual Proxy`):** Unprivileged SOCKS5 / HTTP proxy routing (with optional username/password authentication) on both Linux and macOS without root privileges.
- **3 Broadcast Input Modes:**
  1. **Screencast (Screen / Window / Tab):** Native capture via `getDisplayMedia` piped over a loopback WebSocket into `ffmpeg` → AES-128 HLS on RAM disk (`/dev/shm/streampeer-desktop` on Linux, mounted 256 MiB `/Volumes/StreamPeerRAM` RAM disk on macOS).
  2. **RTMP Ingest (OBS / FFmpeg):** Loopback-only (`127.0.0.1`) RTMP listener with automatic re-arming so OBS or FFmpeg can stop and reconnect without restarting the broadcast session.
  3. **yt-dlp Media Link:** Broadcast any YouTube/Twitch/video URL with quality presets (`360p`–`1440p`, `best`, `custom`), pipe mode (`dual-pipe`, `single-pipe`, `direct-url`), bitrate selection (`copy` or CBR encode), optional start timestamp (`-ss`), and extra arguments.
- **Live Host Stream Preview:** In-app encrypted HLS preview player (`HostPreviewCard`) that decodes the live local stream using the in-memory AES-128 key (`get_preview_key`) and displays real-time resolution, FPS, latency, segment duration, and bitrate telemetry.
- **Stats & Keys Dashboard:** Live active pulling peers, upload speed, total data out, manifests/segments served, 429 rate-limited count, RAM-disk usage, Swarm ID, Ed25519 fingerprint, and one-click Invite Link copy.
- **Interactive Terminal & Opt-In Update Checker:** Live color-coded `host`, `cloudflared`, `ffmpeg`, `yt-dlp`, and `screencast` logs with an interactive `streampeer>` CLI (`status`, `invite`, `env`, `stop`, `clear`, `help`), plus an opt-in **Check Updates** button in **Settings** (`check_for_updates`, queries GitHub Releases `latest.json` only when clicked).

## Prerequisites (Linux & macOS)
- Rust toolchain (`rustc`, `cargo`) + Node.js 22+
- **Linux:** Tauri v2 system libraries (`webkit2gtk-4.1`, `gtk3`)
- **macOS:** Xcode Command Line Tools (`xcode-select --install`); see [packaging/macos/README.md](../packaging/macos/README.md) for Universal `.dmg` builds, Gatekeeper `xattr -cr` instructions, RAM-disk details, and optional Apple notarization
- **Runtime tools:** `ffmpeg` (required); optional `cloudflared` (Quick Tunnel egress), `yt-dlp` (URL media mode), and `openvpn` / `wireguard-tools` (Linux built-in VPN & killswitch) discovered in `PATH`, Homebrew (`/opt/homebrew/bin`, `/usr/local/bin`), `~/.local/bin`, or bundled sidecars

## Run in Development
```bash
npm --prefix desktop install
npm --prefix desktop run tauri dev
```
*(Or from inside `desktop/`: `npm run tauri dev`.)*

## Build & Test
```bash
npm --prefix desktop run typecheck
npm --prefix desktop test
npm --prefix desktop run build
npm --prefix desktop run tauri build
cargo test --manifest-path desktop/src-tauri/Cargo.toml
```
