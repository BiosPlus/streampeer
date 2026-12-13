# StreamPeer Desktop Broadcaster Guide

This guide covers installing, configuring, and operating **StreamPeer Broadcaster** (`streampeer-desktop`), the native Linux and macOS desktop app built with Rust, Tauri v2, Axum, React 19, and Tailwind CSS v4.

> Looking for the headless Docker + Gluetun Go broadcaster instead? See [host/README.md](../host/README.md).

---

## 1. Installing & Running

### Pre-built Releases (Recommended)

Download the latest release for your platform from GitHub Releases:

- **Linux:** `.AppImage`, `.deb`, or `.rpm`
- **macOS (12.0+ Universal `arm64` + `x86_64`):** `.dmg` disk image — see [packaging/macos/README.md](../packaging/macos/README.md) for checksum verification, Gatekeeper `xattr -cr` for unsigned/ad-hoc builds, and macOS Screen Recording (TCC) permissions.

### Runtime Dependencies

StreamPeer discovers external runtime binaries automatically in this order:
1. Bundled sidecars next to the executable (including `.app/Contents/MacOS/` on macOS)
2. `~/.local/bin`
3. System `$PATH`
4. Homebrew directories on macOS (`/opt/homebrew/bin`, `/usr/local/bin`)

| Binary | Required For | Install Example |
| :--- | :--- | :--- |
| `ffmpeg` | **All broadcast modes** (HLS packaging, AES-128 encryption, RTMP/Screencast/yt-dlp) | `sudo apt install ffmpeg` / `sudo pacman -S ffmpeg` / `brew install ffmpeg` |
| `cloudflared` | **Cloudflare Tunnel** egress mode (not needed for Direct P2P) | [Cloudflare Downloads](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/) / `brew install cloudflared` |
| `yt-dlp` | **yt-dlp Media Link** source mode | `pipx install yt-dlp` / `sudo pacman -S yt-dlp` / `brew install yt-dlp` |
| `wg-quick` | In-app **WireGuard** VPN mode | `sudo apt install wireguard-tools` / `sudo pacman -S wireguard-tools` |
| `openvpn` | In-app **OpenVPN** VPN mode | `sudo apt install openvpn` / `sudo pacman -S openvpn` |

Check binary detection at any time in the top status bar, the **Network & Limits** tab, or by typing `env` in **Terminal View**.

### Running from Source (Development)

Prerequisites: Rust toolchain (`rustc`, `cargo`), Node.js 22+, Linux WebKitGTK (`webkit2gtk-4.1`, `gtk3`) or macOS Xcode Command Line Tools.

```bash
# Terminal 1: start the Vite frontend on http://localhost:1420
npm --prefix desktop install
npm --prefix desktop run dev

# Terminal 2: run the Rust + Tauri v2 desktop app
cargo run --manifest-path desktop/src-tauri/Cargo.toml
```

---

## 2. Egress Modes

Configure egress in the **Broadcast & Source** tab under **Zero-Knowledge Key & Egress**.

| Mode | How It Works | Pros | Trade-offs / Best For |
| :--- | :--- | :--- | :--- |
| **Direct P2P (No Tunnel)** *(Default)* | Starts the native Rust **WebRTC Peer #0** seeder (`p2p_seeder.rs`). Announces to public WebTorrent trackers using the derived opaque `swarm-id`, pushes Ed25519-signed `.m3u8` manifests, and serves AES-128 `.ts` segments directly over `streampeer-p2p-v1` DataChannels. Encodes the sentinel URL `https://p2p.streampeer.invalid/stream.m3u8` in the Invite v2 fragment. | Zero tunnel setup, zero Cloudflare 429 rate limits, no public HTTP origin exposed. | Exposes your egress IP to connected peers/trackers unless you connect a VPN first. Peers behind strict symmetric NATs may struggle without a TURN path. |
| **Cloudflare Tunnel** | Spawns `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:<port>` to obtain an ephemeral `https://<id>.trycloudflare.com` HTTPS origin. Viewers pull the live edge over HTTPS and share segments over WebRTC (`p2p-media-loader` v5). | Works through strict corporate/symmetric NATs; hides broadcaster IP behind Cloudflare edge; no account needed. | Cloudflare Quick Tunnels can return HTTP `429` if restarted repeatedly (app displays a 3-minute cooldown timer). |
| **Custom URL** | Skips spawning a built-in tunnel and encrypts your supplied **Public Base URL** (e.g., `https://stream.example.com`) into the Invite v2 fragment. | Full control with Caddy, Nginx, or a Named Cloudflare Tunnel; no Quick Tunnel rate limits. | Requires you to route HTTPS traffic to `http://127.0.0.1:<httpPort>` yourself. |

---

## 3. Passphrase & HLS Tuning

### Stream Passphrase
- A 24-character cryptographically random passphrase is generated automatically on launch (click **Generate** to rotate it).
- Minimum length: 8 characters.
- From this passphrase + a fresh 16-byte salt, StreamPeer derives the AES-256-GCM invite key, the AES-128 HLS media key, and the 64-char hex `swarm-id` via `PBKDF2-HMAC-SHA256` (310,000 iterations) + `HKDF-SHA256`.
- A fresh in-RAM **Ed25519** signing keypair is generated per broadcast session; its 32-byte public key is embedded in the Invite v2 `#fragment` so viewers cryptographically verify every `.m3u8` playlist.

### HLS Segment & Buffer Tuning
- **Segment Size (sec):** Default `10` seconds (range `2`–`30`s). Larger 10s chunks reduce tracker/signaling overhead and improve P2P throughput.
- **Playlist Size (segments):** Default `12` segments (range `3`–`60`). At `10s × 12`, viewers get a **120-second rolling DVR window** stored strictly in RAM.
- All segments are encrypted with HLS `AES-128` (`URI="streampeer://local"`), with metadata stripped (`-map_metadata -1 -fflags +bitexact`).

---

## 4. Video Input Sources

Select one of three sources in the **Broadcast & Source** tab:

### A. Screencast (Screen / Window / Tab)
Captures a screen, application window, or tab directly from the desktop app at 30 fps with optional system/tab audio via `getDisplayMedia`.

1. Click **Select Screen / Window** (or click **Start Broadcast** directly to be prompted).
2. The WebView encodes 1-second `MediaRecorder` WebM binary chunks (~3.5 Mbps) and streams them over an authenticated loopback WebSocket (`ws://127.0.0.1:<port>/_screencast?token=<session-token>`) into FFmpeg (`libx264`, `-preset veryfast`, `-tune zerolatency`, `yuv420p` BT.709, AAC 128k).
3. **Linux Wayland:** Ensure `xdg-desktop-portal` and PipeWire are running.
4. **macOS:** Grant **Screen & System Audio Recording** permission in System Settings if prompted.

### B. Pipe-In (OBS Studio / FFmpeg RTMP)
Runs FFmpeg as a local loopback RTMP listener (`-listen 1 -c copy` — zero transcoding).

1. Configure **Local RTMP Port** (default `11935`) and optional **Username** / **Password**.
2. Click **Start Broadcast**, then copy the **OBS / RTMP Ingest URL** (`rtmp://[user:pass@]127.0.0.1:11935/live/stream`) or the **FFmpeg Pipe One-Liner**.
3. **Recommended OBS Studio Settings (`Settings → Output → Advanced`):**
   - **Video Encoder:** H.264 (`x264`, NVENC H.264, or VAAPI/VideoToolbox H.264)
   - **Rate Control:** `CBR`
   - **Keyframe Interval:** Half your HLS segment size (e.g., `2 s` or `5 s` for 10s segments — **do not leave on Auto/0** so FFmpeg can cut clean independent segments)
   - **Profile:** `main` or `high`
   - **Audio:** `AAC` at `128–160 kbps`

### C. `yt-dlp` Media Link Relay
Restreams any YouTube, Twitch, or `yt-dlp`-supported media URL directly into your encrypted RAM-disk HLS swarm.

- **Media / Stream URL:** Paste any public video or live stream URL.
- **Start Timestamp (optional):** Start playback from an offset (e.g., `4688` or `1:18:08`), passed via `--download-sections *<ts>-inf` (or FFmpeg `-ss` in Direct URL mode).
- **Max Resolution / Format:** `360p`, `480p`, `720p` *(recommended)*, `1080p`, `1440p`, `Best Available`, or **Custom `-f` selector** (e.g., `bv*[height<=1080][ext=webm]/b`).
- **Piping Method:**
  - **Dual-Pipe HD (`dual-pipe`, default):** Spawns two parallel `yt-dlp -o -` processes (video + audio) bridged over ephemeral `127.0.0.1` TCP sockets into FFmpeg. Unlocks true 720p/1080p/1440p DASH streams on YouTube with zero HTTP 403s and zero disk writes.
  - **Single-Pipe Fast (`single-pipe`):** Streams a single pre-muxed format via `stdin` (`pipe:0`). Fastest startup for Twitch, live streams, and direct hosts (note: YouTube pre-muxed streams cap at 360p).
  - **Direct URL (`direct-url`):** Resolves a URL via `yt-dlp -g` and passes it straight to `ffmpeg -re -i <url>`. Best for direct MP4/HLS hosts that do not enforce session-bound 403s.
- **FFmpeg Video Bitrate:** `1 Mbps` (`1000k`), `2 Mbps` (`2000k`, default), `3.5 Mbps` (`3500k`), `5 Mbps` (`5000k`), `8 Mbps` (`8000k`), or **Stream Copy (`-c copy`, zero CPU)** (selects H.264 `avc1` + AAC `mp4a` for browser MSE compatibility).
- **Extra `yt-dlp` Flags (optional):** Pass additional CLI arguments such as `--cookies-from-browser firefox --live-from-start`.

---

## 5. VPN & Fail-Closed Killswitch

Open the **VPN & Killswitch** tab to protect your broadcaster IP before going live. All VPN configs and credentials remain strictly in RAM (or `0600` ephemeral files inside `/dev/shm/streampeer-desktop-vpn`) and are zeroized and wiped on disconnect or app exit. Local `127.0.0.1` ingest is never interrupted.

### Supported Modes

1. **WireGuard (`.conf`)**
   - Import or paste a standard WireGuard `.conf` profile (`[Interface]` PrivateKey + Address, `[Peer]` PublicKey + Endpoint).
   - Brings up interface `spwg0` via `wg-quick` (using `pkexec` if available).
   - **WebRTC ICE pinning:** Native Rust Peer #0 pins ICE strictly to `spwg0` (`SettingEngine::set_interface_filter`) and strips mDNS (`.local`) and private RFC1918/link-local `typ host` candidates from SDP.
   - Health watchdog checks `/sys/class/net/spwg0` every 10 seconds.

2. **OpenVPN (`.ovpn`)**
   - Import or paste an `.ovpn` profile plus optional username/password credentials.
   - Launches `openvpn --dev tun_sp0` (via `pkexec` if available) and waits for `Initialization Sequence Completed`.
   - Health watchdog triggers immediately if the `openvpn` process exits unexpectedly.

3. **Manual Proxy / Auth (Unprivileged — No Root Required)**
   - Supports **SOCKS5** (`socks5h://` — DNS resolves at the proxy, preventing local DNS leaks) and **HTTP CONNECT** proxies with optional username/password auth.
   - Routes WebTorrent tracker WebSockets, `yt-dlp` (`--proxy`), and `cloudflared` (`HTTPS_PROXY` / `ALL_PROXY`) through the proxy.
   - Probes and displays your verified exit IP (`api.ipify.org`) and re-checks every 20 seconds.
   - *Note:* Pure TCP proxies do not tunnel UDP WebRTC media sockets; for full WebRTC UDP anonymity in Direct P2P mode, use WireGuard, OpenVPN, or a system-level TUN VPN.

4. **Disabled**
   - Uses the system default route or an external system-level VPN (e.g., Mullvad, ProtonVPN, Tailscale Exit Node).

### Fail-Closed Killswitch Controls

- **Auto-abort broadcast if VPN drops (Killswitch):** When checked, any failed VPN health check immediately stops Peer #0 WebRTC, `yt-dlp`, `ffmpeg`, and `cloudflared`, wipes the RAM disk, and transitions status to `killswitch tripped`. Manually clicking **Disconnect VPN** while live also stops the broadcast first.
- **Block Start Broadcast unless VPN is connected:** Pre-flight guard that refuses to start a broadcast unless the in-app VPN is connected — prevents accidentally starting Direct P2P on your residential IP.

---

## 6. Live Host Preview

Once a broadcast is running, the **Host Stream Preview** card appears at the top of **Broadcast & Source**:

- Plays the exact FFmpeg-encoded, AES-128 encrypted HLS output viewers receive by loading `http://127.0.0.1:<httpPort>/stream.m3u8` directly over loopback.
- Fetches the 16-byte AES-128 media key over Tauri IPC (`get_preview_key`) strictly into memory and zeroes it on disable/stop.
- **Exempt from metrics & rate limits:** Direct loopback requests from the Tauri desktop WebView do not count toward **Active Pulling Peers**, **Total Data Out**, or HTTP `429` rate limits.
- **Controls:** Muted by default (to prevent audio feedback), volume slider, **Stats** telemetry overlay (decoded resolution, FPS, estimated bitrate, live-edge latency, and **Jump to Live Edge** button when >25s behind), and **Disable Preview** (tears down `hls.js` for 0% decode CPU).

---

## 7. Stats & Keys Dashboard

Open **Stats & Keys** to monitor your live session and copy viewer credentials:

- **Live Broadcaster Telemetry:**
  - **Active Pulling Peers:** Combined count of active HTTP origin clients (seen in last 30s) and connected native WebRTC Peer #0 viewers.
  - **Upload Speed & Total Data Out:** Real-time egress rate (B/s) and cumulative bytes served across HTTP origin and Peer #0 DataChannels.
  - **Segments Served & 429 Rate-Limited:** Segment/manifest request counts and blocked abuse bursts.
  - **RAM Disk Usage:** Live byte size and segment file count in `/dev/shm/streampeer-desktop` (Linux) or `/Volumes/StreamPeerRAM/streampeer-desktop` (macOS).
  - **Broadcast Uptime:** Elapsed session time.
- **Share & Cryptographic Keys:**
  - One-click copy for **Viewer Invite Link** (`https://streampeer.pages.dev/#<base64url>`), **Passphrase** (masked by default), **Public Tunnel URL**, **Swarm ID Prefix**, and **Ed25519 Manifest PubKey Fingerprint**.

---

## 8. Terminal View & CLI Commands

The **Terminal View** tab (`streampeer-host-console`) displays live color-coded logs from all subprocesses (`host`, `cloudflared`, `ffmpeg`, `yt-dlp`, `screencast`) with up to 1,000 buffered entries.

- **Toolbar:** Filter by source pill (`All`, `host`, `cloudflared`, `ffmpeg`, `yt-dlp`, `screencast`), toggle **Follow** auto-scroll, **Copy Logs**, or **Clear**.
- **Interactive Prompt (`streampeer>`):** Supports `↑` / `↓` command history and quick-command chips.

| Command | Description |
| :--- | :--- |
| `help` | List all available CLI commands |
| `status` | Show live broadcast status (`RUNNING`/`IDLE`), source mode, uptime, active peers, bytes out, upload rate, segment count, 429 count, and swarm ID prefix |
| `invite` | Print the current zero-knowledge Viewer Invite Link |
| `env` | Check availability of `ffmpeg`, `cloudflared`, `yt-dlp`, and print the active RAM disk path |
| `stop` | Stop the active broadcast and wipe the RAM disk |
| `clear` | Clear the terminal log output |

---

## 9. Network & Limits Tab

- **Viewer Base URL:** Base URL prepended to `#<fragment>` when generating invites (default `https://streampeer.pages.dev`). Change this if you self-host `web/`.
- **Local HTTP Port:** Loopback origin port (default `8080`).
- **Rate Limit (req / min) & Burst Allowance:** Per-IP token-bucket limit on the HTTP origin (default `120` req/min, burst `30`). Protects your tunnel from segment floods by returning HTTP `429 Too Many Requests` (`Retry-After: 10`).
- **Environment Check:** Verifies `ffmpeg`, `cloudflared`, `yt-dlp`, and displays the active RAM disk path.

---

## 10. Broadcaster OPSEC Best Practices

1. **Always verify VPN egress before Direct P2P:** Enable **Block Start Broadcast unless VPN is connected** and **Auto-abort broadcast if VPN drops** in the **VPN & Killswitch** tab. Verify the displayed **Exit IP** is your VPN IP, not your residential IP.
2. **Share Invite Links and Passphrases out-of-band:** Send the `https://streampeer.pages.dev/#...` link and the passphrase over separate channels (or encrypted messaging like Signal) so an intercepted link alone cannot reveal your origin URL, media key, or swarm ID.
3. **Confirm RAM-only storage:** On Linux, check that the active HLS directory is `/dev/shm/streampeer-desktop`. On macOS, check `/Volumes/StreamPeerRAM/streampeer-desktop`. If the logs display a `SECURITY WARNING` about falling back to a disk-backed directory, fix `/dev/shm` or `hdiutil` permissions before broadcasting sensitive content.
4. **Never log or screenshot the Passphrase or RTMP auth URL:** StreamPeer redacts query parameters and embedded credentials from `yt-dlp`, `ffmpeg`, and proxy logs automatically, and never writes passphrases to disk.
5. **Avoid restarting Quick Tunnels rapidly:** Repeatedly stopping/starting Cloudflare Quick Tunnel within a few minutes triggers Cloudflare's HTTP 429 cooldown. Use **Direct P2P** or **Custom URL** for frequent restarts.
