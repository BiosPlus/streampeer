# StreamPeer

**StreamPeer** is a zero-knowledge, password-protected, peer-to-peer (P2P-first) live streaming platform.

Broadcasters run the native Linux/macOS desktop app (`streampeer-desktop`, built with Rust + Tauri v2) or the headless Docker/Go stack (`host/`), packaging Screencast, OBS/FFmpeg RTMP, or `yt-dlp` streams into AES-128 encrypted HLS segments strictly in RAM (`/dev/shm` on Linux, `hdiutil` RAM disk on macOS) behind an optional built-in VPN & fail-closed killswitch. Streams are shared via a zero-knowledge **Invite v2** link (`https://streampeer.pages.dev/#<base64url>`) whose `#fragment` never leaves the viewer's browser. Viewers unlock the stream client-side via WebCrypto, verify Ed25519-signed playlists, and distribute segments over WebRTC (`streampeer-p2p-v1` Direct P2P Peer #0 or `p2p-media-loader` v5) with tit-for-tat anti-leeching.

## Architecture Highlights

- **Native Desktop Broadcaster (`desktop/`):** Rust + Tauri v2 + Axum + React 19 app with **Direct P2P (Tunnel-Free) WebRTC Peer #0**, **Cloudflare Quick Tunnel**, and **Custom URL** egress; **Screencast**, **Pipe-In RTMP**, and **`yt-dlp`** (Dual-Pipe HD / Single-Pipe / Direct URL) sources; **Live Host Preview**; **Built-in VPN & Fail-Closed Killswitch** (WireGuard, OpenVPN, SOCKS5/HTTP proxy); and interactive **Terminal View**.
- **Zero-Knowledge Static Viewer (`web/`):** Hosted on Cloudflare Pages as 100% static assets (React + shadcn/ui). Never proxies, stores, inspects, or logs video traffic, origin URLs, or passphrases. Scrubs `#fragment` from browser history immediately upon load.
- **3-Way Verified Cryptography (Rust ↔ Go ↔ TypeScript):** A single passphrase derives the AES-256-GCM invite key, HLS AES-128 media key (`streampeer://local`), and opaque 64-char hex `swarm-id` via `PBKDF2-HMAC-SHA256` (310,000 iterations) + `HKDF-SHA256`, paired with per-session **Ed25519** manifest signing (`Invite v2`).
- **P2P-First Delivery & Anti-Leeching:** 10-second segments and a 120-second rolling DVR window, qBittorrent-style piece availability timeline and speed graph, configurable in-RAM cache (default 512 MB), P2P-only back-scrubbing, and tit-for-tat peer choking.
- **RAM-Only Media & VPN Killswitch:** Zero disk writes on both Linux (`/dev/shm/streampeer-desktop`) and macOS (`/Volumes/StreamPeerRAM`), with automatic cleanup and key zeroization on stop or exit.

---

## Documentation

| Guide / Reference | Description |
| :--- | :--- |
| [Desktop Broadcaster Guide](docs/BROADCASTER_GUIDE.md) | End-to-end guide for `streampeer-desktop`: install, Direct P2P vs. Cloudflare Tunnel vs. Custom URL, Screencast / RTMP / `yt-dlp`, VPN & Killswitch, Live Preview, Stats & Keys, Terminal commands, and OPSEC |
| [Viewer Guide](docs/VIEWER_GUIDE.md) | Watching on `https://streampeer.pages.dev`: Invite Links, zero-knowledge unlock, keyboard shortcuts, Piece Availability Timeline colors, Speed Graph, RAM Cache tuning, P2P-only back-scrubbing, and NAT/firewall troubleshooting |
| [System Architecture & Protocol Deep-Dive](docs/ARCHITECTURE.md) | End-to-end topology, Invite v2 binary layout, native Rust WebRTC Peer #0 & `streampeer-p2p-v1` DataChannel framing, app-scoped VPN/killswitch, RAM-only lifecycle, and threat model |
| [Canonical Cryptographic Specification](docs/CRYPTO_SPEC.md) | Invite v1/v2 binary formats, PBKDF2 + HKDF + AES-256-GCM + Ed25519 manifest signing, security rules, and cross-language test vectors |
| [Desktop App Developer README](desktop/README.md) | Building, testing, and running `streampeer-desktop` (Rust + Tauri v2) locally |
| [macOS Packaging & Usage](packaging/macos/README.md) | Universal `.dmg` builds (`arm64` + `x86_64`), Gatekeeper `xattr -cr`, macOS RAM disk, TCC permissions, and optional Apple notarization |
| [Headless Go & Docker Broadcaster](host/README.md) | Containerized `streampeer-host` + Gluetun VPN killswitch stack for OBS RTMP workflows |
| [Legal & Static-Host Disclaimer](DISCLAIMER.md) | Neutral static client-side software notice and broadcaster/viewer responsibilities |

---

## Development Commands

### Root Task Runner & Workspace Tooling

The repository uses npm workspaces (`packages/ui`, `packages/player-shared`, `web`, `desktop`), a root `Makefile`, `biome.json`, `.editorconfig`, and `rust-toolchain.toml`.

```bash
make help        # List all targets
make check       # Typecheck, lint, test, and verify version consistency across web, desktop, and host
make test        # Run web Vitest, desktop Vitest, host Go (-race), and desktop Rust tests
make lint        # Run cargo fmt/clippy, gofmt/go vet, shellcheck, and Biome (if installed)
make fmt         # Format Go, Rust, and TS/TSX/JSON sources
make build       # Build web, desktop frontend, desktop Rust binary, and host Go binary
```

### Desktop Broadcaster (`desktop/`)

```bash
npm --prefix desktop install
npm --prefix desktop run typecheck
npm --prefix desktop test
npm --prefix desktop run build
cargo test --manifest-path desktop/src-tauri/Cargo.toml
```

### Web Viewer (`web/`)

```bash
cd web
npm install
npm run typecheck
npm test
npm run build
```

### Go Broadcaster (`host/`)

```bash
cd host
go vet ./...
go test -race ./...
```

---

## Legal & Static-Host Disclaimer

`streampeer.pages.dev` (and any static deployment of `web/`) is a **100% static client-side HTML/JS application**—neutral playback and WebRTC client software analogous to open-source BitTorrent clients, VLC, or `hls.js`. The static host and this repository store, index, proxy, or transmit **zero video, zero streams, zero directories, zero trackers, zero user accounts, and zero decryption keys**, and have zero technical visibility into or control over what peers exchange over WebRTC or private broadcaster origins.

Broadcasters and operators are solely responsible for ensuring they hold all necessary rights, licenses, and permissions for any content they transmit and for complying with all applicable laws. Viewers connect at their own discretion and responsibility. See [DISCLAIMER.md](DISCLAIMER.md) for the full legal and technical notice.
