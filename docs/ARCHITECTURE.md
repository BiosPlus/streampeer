# StreamPeer System Architecture

StreamPeer is a zero-knowledge, password-protected, peer-to-peer live streaming platform designed so that neither the static frontend host nor public WebTorrent trackers can observe the stream origin URL, passphrase, or plaintext video, while the broadcaster's disk and residential IP remain protected.

---

## 1. End-to-End Topology

```mermaid
flowchart LR
    subgraph Desktop["Desktop Broadcaster (streampeer-desktop · Rust + Tauri v2)"]
        SRC["Input Sources\nScreencast WS · RTMP · yt-dlp"]
        FFMPEG["FFmpeg HLS Packager\n(10s AES-128 .ts, 120s window)"]
        RAM["RAM Disk\nLinux: /dev/shm/streampeer-desktop\nmacOS: /Volumes/StreamPeerRAM"]
        ORIGIN["Axum Local HTTP Origin\n(127.0.0.1:8080 · Ed25519 X-StreamPeer-Sig · 429 RL)"]
        PEER0["Native Rust WebRTC Peer #0\n(p2p_seeder.rs · streampeer-p2p-v1)"]
        VPN["App-Scoped VPN & Killswitch\n(vpn.rs · WireGuard / OpenVPN / SOCKS5)"]
        TUNNEL["Optional Egress\n(Cloudflare Tunnel / Custom URL)"]
        PREVIEW["Live Host Preview\n(Loopback hls.js + IPC Key)"]

        SRC --> FFMPEG
        FFMPEG -->|"Encrypted seg_%05d.ts + stream.m3u8"| RAM
        RAM --> ORIGIN
        RAM --> PEER0
        ORIGIN -->|"Direct loopback (exempt from RL)"| PREVIEW
        ORIGIN --> TUNNEL
        PEER0 --> VPN
        TUNNEL --> VPN
    end

    subgraph Hosting["Zero-Knowledge Static Host"]
        PAGES["Cloudflare Pages\n(web/ static HTML/JS/CSS)"]
    end

    subgraph Swarm["Viewer Mesh (Browser · WebCrypto + hls.js)"]
        V1["Viewer A\n(Direct P2P / p2p-media-loader v5)"]
        V2["Viewer B\n(Direct P2P / p2p-media-loader v5)"]
        TRACKERS["Public WebTorrent WS Trackers\n(opaque 20B info_hash)"]

        V1 <-->|"WebRTC DataChannels\n(streampeer-p2p-v1 / tit-for-tat)"| V2
        PEER0 <-->|"WebRTC DataChannels\n(Ed25519 manifests + 16 KiB chunks)"| V1
        PEER0 -.->|"Announce / SDP"| TRACKERS
        V1 -.->|"Announce / SDP"| TRACKERS
        V2 -.->|"Announce / SDP"| TRACKERS
    end

    PAGES -->|"Static assets only (#fragment never sent)"| V1
    TUNNEL -.->|"HTTPS live-edge fallback (<= 2 segs behind)"| V1
```

> StreamPeer also includes a headless Docker + Gluetun Go broadcaster (`host/`) for server/OBS workflows; see [host/README.md](../host/README.md).

---

## 2. Invite v2 Binary Format & Cryptography

Full canonical specification and cross-language test vectors (verified 3-way across Rust `desktop/src-tauri/src/crypto.rs`, Go `host/internal/crypto/crypto.go`, and TypeScript `web/src/crypto.ts`) live in [CRYPTO_SPEC.md](CRYPTO_SPEC.md).

### Invite v2 Binary Layout (`#<base64url>`)

The broadcaster shares `https://streampeer.pages.dev/#<unpadded-base64url>`. Because browsers omit URL `#fragment`s from HTTP requests, Cloudflare Pages never observes the payload.

```text
+---------+------------+----------+------------------------+--------------------+------------+
| Version |    Salt    |    IV    |    Ed25519 PubKey      |     Ciphertext     |  GCM Tag   |
|  0x02   |  16 bytes  | 12 bytes |       32 bytes         |      N bytes       |  16 bytes  |
+---------+------------+----------+------------------------+--------------------+------------+
  offset 0   offset 1    offset 17        offset 29              offset 61         end - 16
```

- **Minimum valid v2 payload:** `1 + 16 + 12 + 32 + 16 = 77` bytes (`78+` bytes for a non-empty URL).
- **Backward compatibility:** Viewers also decode Invite v1 (`0x01 || Salt (16B) || IV (12B) || Ciphertext || Tag (16B)`), which omits the 32-byte Ed25519 public key.
- **Direct P2P sentinel URL:** In tunnel-free Direct P2P mode, the encrypted plaintext URL is `https://p2p.streampeer.invalid/stream.m3u8`, instructing the viewer to mount `P2PDirectSwarm` instead of fetching over HTTP.

### Key Hierarchy & Manifest Authentication

1. **Master Key:** `PBKDF2-HMAC-SHA256(passphrase, salt, 310_000 iterations, 32 bytes)`.
2. **HKDF-SHA256 Subkeys** (`ikm = masterKey`, `salt = salt`):
   - `invite-key` (32 bytes, info `"streampeer-v1-invite"`): `AES-256-GCM` key for the `#fragment` origin URL (empty AAD, 128-bit tag).
   - `hls-media-key` (16 bytes, info `"streampeer-v1-hls-aes128"`): Raw HLS `AES-128` key resolved strictly in-memory via `URI="streampeer://local"`.
   - `swarm-id` (32 bytes, info `"streampeer-v1-swarm-id"`): Formatted as 64-char lowercase hex; first 20 bytes become the WebTorrent `info_hash`.
3. **Ed25519 Manifest Signing:**
   - Each desktop broadcast session generates an ephemeral Ed25519 signing keypair in RAM (`ed25519-dalek`).
   - Every `.m3u8` playlist is signed over its raw UTF-8 bytes; the 64-byte signature is encoded as unpadded Base64URL and delivered via:
     - HTTP response header `X-StreamPeer-Sig` (in Tunnel / Custom URL modes), or
     - JSON `manifest` control messages over `streampeer-p2p-v1` DataChannels (in Direct P2P mode).
   - Viewers verify every signature against the 32-byte public key embedded in the Invite v2 fragment and enforce monotonic `#EXT-X-MEDIA-SEQUENCE` progression (rejecting forged or regressed playlists).

---

## 3. Zero-Knowledge Invite & History Scrubbing Flow

```mermaid
sequenceDiagram
    participant B as Broadcaster (streampeer-desktop)
    participant P as Cloudflare Pages (Static)
    participant V as Viewer Browser (WebCrypto)

    B->>B: Generate 16B salt, 12B IV, Ed25519 keypair
    B->>B: PBKDF2 + HKDF -> invite-key, hls-media-key, swarm-id
    B->>B: Encrypt origin URL -> Invite v2 #fragment
    B-->>V: Out-of-band: https://streampeer.pages.dev/#<base64url> + passphrase

    V->>P: GET / (browser strips #fragment from HTTP request)
    P-->>V: Static HTML + JS + CSS
    V->>V: Read #fragment into RAM & scrub address bar (history.replaceState)
    V->>V: User enters passphrase -> WebCrypto PBKDF2 + HKDF -> decrypt URL
    V->>V: Verify Ed25519 signature on .m3u8 & intercept streampeer://local key
    V->>V: Zeroize keys & salt on pagehide / hashchange / lock
```

---

## 4. Native Rust WebRTC Peer #0 & `streampeer-p2p-v1` Protocol

In **Direct P2P (No Tunnel)** mode, `desktop/src-tauri/src/p2p_seeder.rs` runs a native Rust WebRTC seeder (**Peer #0**) using `webrtc-rs`, eliminating any requirement for Cloudflare Tunnels, reverse proxies, or port forwarding.

### Peer #0 Signaling & Privacy Hardening
- **Anonymous Peer ID:** Generates a fully random 20-character alphanumeric `peer_id` with **no broadcaster-identifying prefix** so trackers and observers cannot distinguish Peer #0 from ordinary viewers.
- **Trackers & STUN:** Connects over WebSocket to `wss://tracker.webtorrent.dev`, `wss://tracker.openwebtorrent.com`, and `wss://tracker.novage.com.ua` (proxied via `connect_tcp_via_proxy` when a SOCKS5/HTTP proxy is active), using STUN servers (`stun.cloudflare.com:3478`, `stun.l.google.com:19302`, `global.stun.twilio.com:3478`, `stun.nextcloud.com:443`).
- **ICE Interface Pinning:** When an in-app WireGuard/OpenVPN TUN interface (e.g., `spwg0`) is active, Peer #0 pins ICE strictly to that interface via `SettingEngine::set_interface_filter`.
- **SDP Sanitization (`sanitize_local_sdp`):** Strips all mDNS (`.local`) ICE candidates unconditionally, and strips private RFC1918 / loopback / ULA / link-local `typ host` candidates whenever VPN/proxy routing is active so local LAN topology never leaks to trackers or peers.
- **Offer Lifecycle:** Announces batches of 2 offers every 25s (max 6 pending, 35s TTL, 2.5s ICE gather timeout).

### `streampeer-p2p-v1` DataChannel Wire Protocol

Peer #0 and browser viewers (`web/src/p2p/directSwarm.ts`) communicate over a WebRTC DataChannel labeled **`streampeer-p2p-v1`**.

#### Control Messages (UTF-8 JSON text frames)

| `t` | Direction | Fields | Purpose |
| :--- | :--- | :--- | :--- |
| `"hello"` | Both | `role: "seeder" \| "viewer"`, `have: string[]` | Initial handshake advertising peer role and cached segment filenames |
| `"manifest"` | Peer #0 → Viewers (gossiped) | `seq: u64`, `text: string`, `sig: string` | Pushes Ed25519-signed `.m3u8` playlists every 1.5s on change (and immediately on DataChannel open) |
| `"have"` | Viewer ↔ Viewer | `file: string` | Announces newly cached segment filename to connected peers |
| `"get"` | Requester → Responder | `reqId: u32`, `file: string` | Requests a segment file (dotfiles and path separators are rejected) |
| `"start"` | Responder → Requester | `reqId: u32`, `file: string`, `size: usize` | Signals start of binary transfer and expected total byte length |
| `"end"` | Responder → Requester | `reqId: u32` | Signals transfer completion |
| `"err"` | Responder → Requester | `reqId: u32`, `msg: string` | Reports missing file or invalid filename |

#### Binary Chunk Framing (ArrayBuffer / Bytes frames)

Between `"start"` and `"end"`, file data is sliced into **16 KiB (`16,384` bytes)** SCTP-safe chunks prefixed with a 4-byte little-endian `reqId`:

```text
+-----------------------+------------------------------------------+
|    reqId (u32 LE)     |       Encrypted Segment Payload          |
|        4 bytes        |           1 .. 16,384 bytes              |
+-----------------------+------------------------------------------+
```

- **Backpressure:** Senders pause (`10 ms` poll) whenever `buffered_amount > 262,144` bytes (256 KiB high-water mark) to prevent SCTP queue overflow.

### Viewer Mesh, Manifest Gossip & Anti-Leeching (`web/`)

- **Direct P2P Mode:** `P2PDirectSwarm` + `directHlsLoaders.ts` feed verified manifests and P2P-fetched `.ts` segments directly into `hls.js` with zero HTTP origin traffic.
- **HTTP / Tunnel Mode:** Uses `hls.js` + `p2p-media-loader` v5 with:
  - **Signed Manifest Gossip (`ManifestGossipBus`):** Verifies `X-StreamPeer-Sig` on HTTP fetches and gossips verified playlists over `BroadcastChannel` (`GOSSIP_FRESHNESS_MS = 3000`) to cut redundant origin polling.
  - **P2P-Only Back-Scrubbing:** Only live-edge segments (`<= 2` segments behind the newest segment, `ORIGIN_HTTP_MAX_AGE_SEGMENTS = 2`) may fall back to HTTP. All older segments in the 120s rolling DVR window are strictly P2P-only (`shouldBlockOldOriginHttpRequest`).
  - **Tit-for-Tat Peer Choking (`choking.ts`):** 30-second bootstrap grace window, 1 rotating optimistic unchoke slot every 15s; peers downloading `> 2 MB` with `0` bytes uploaded or falling below the minimum share ratio (`0.25`) are choked.
  - **NAT Diagnostics (`diagnostics.ts`):** Alerts viewers connected `> 45s` with `0` bytes uploaded and `> 2` peers about strict symmetric NAT or UDP firewall blocks.
  - **In-Memory RAM Cache:** Configurable `64 MB`–`4096 MB` (default `512 MB`), strictly in browser RAM.

---

## 5. App-Scoped VPN & Fail-Closed Killswitch (`vpn.rs`)

`desktop/src-tauri/src/vpn.rs` provides built-in broadcaster anonymity without affecting local loopback (`127.0.0.1`) ingest:

- **WireGuard (`spwg0`):** Parses & validates `[Interface]`/`[Peer]` keys, writes an ephemeral `0600` config into `/dev/shm/streampeer-desktop-vpn/spwg0.conf`, invokes `wg-quick up` (via `pkexec` if available), pins WebRTC ICE to `spwg0`, and monitors `/sys/class/net/spwg0` every 10s.
- **OpenVPN (`tun_sp0`):** Validates `.ovpn` directives, writes ephemeral `0600` config and optional `auth.txt` into `/dev/shm/streampeer-desktop-vpn/`, spawns `openvpn --dev tun_sp0`, waits for `Initialization Sequence Completed`, and watches for unexpected process exit.
- **Manual Proxy (SOCKS5 / HTTP CONNECT):** Unprivileged (no root). Uses RFC 1928/1929 SOCKS5 with domain-name connect (`0x03` / `socks5h://`) so DNS resolves at the proxy (zero local DNS leaks). Routes tracker WebSockets, `yt-dlp`, and `cloudflared`, and monitors exit IP via `api.ipify.org` every 20s.
- **Fail-Closed Killswitch:**
  - Pre-flight `require_vpn` blocks `start_broadcast` unless a VPN session is connected.
  - If any VPN health watchdog fails while live, the killswitch immediately aborts Peer #0, `yt-dlp`, `ffmpeg`, and `cloudflared`, wipes the RAM disk, disconnects the VPN, and emits `killswitch_tripped`.
  - All in-memory configs, usernames, and passwords implement `Drop` with `zeroize`, and `/dev/shm/streampeer-desktop-vpn` files are zero-overwritten before unlinking.

---

## 6. RAM-Only Segment Lifecycle

StreamPeer ensures encrypted media segments and transient HLS key files never touch persistent storage:

| Platform | Mount / Path | Setup & Cleanup |
| :--- | :--- | :--- |
| **Linux** | `/dev/shm/streampeer-desktop` (`tmpfs`, mode `0700`) | Created on broadcast start; `.streampeer.key` and `.streampeer.keyinfo` written with mode `0600`. On stop or window close, `.streampeer.key` is overwritten with `[0u8; 16]` and the directory is wiped. |
| **macOS** | `/Volumes/StreamPeerRAM/streampeer-desktop` | Automatically allocates a 256 MiB RAM disk via `hdiutil attach -nomount ram://524288` and formats it via `diskutil erasevolume APFS` (fallback `HFS+`). Protected by an RAII `RamDiskGuard` that runs `hdiutil detach -force` on stop, startup error, or app exit. |

- **Rolling Eviction:** FFmpeg runs with `-hls_time 10 -hls_list_size 12 -hls_flags delete_segments+independent_segments` (default 120s window), continuously pruning expired `.ts` segments from RAM.
- **Dotfile Isolation:** The Axum HTTP origin (`origin.rs`) and Peer #0 (`p2p_seeder.rs`) reject any request starting with `.` or containing `/` / `\` (`404` / `err`), ensuring `.streampeer.key` and `.streampeer.keyinfo` can never be served.
- **Metadata Stripping:** FFmpeg strips container/stream metadata (`-map_metadata -1 -fflags +bitexact -metadata service_provider= -metadata service_name=`).
- **Host Preview Isolation:** Direct loopback requests from the Tauri WebView (`tauri://localhost`, `http(s)://tauri.localhost`, `http://localhost:1420`) without proxy forwarding headers bypass `OriginMetrics` and rate limits so local monitoring never inflates peer stats or trips `429`s.

---

## 7. Threat Model & Security Boundaries

| Component / Adversary | What They Can Observe | What Remains Protected |
| :--- | :--- | :--- |
| **Cloudflare Pages (Static Host)** | Static asset requests (`GET /`), viewer IPs loading the page | `#fragment`, origin `.m3u8` URL, passphrase, `swarm-id`, Ed25519 pubkey, media segments |
| **Public WebTorrent Trackers** | Opaque 20-byte `info_hash`, anonymous random `peer_id`s, sanitized SDP offers/answers, egress IPs | Passphrase, origin URL, LAN/mDNS addresses, plaintext media, which peer is Peer #0 |
| **VPN Exit / Tunnel ISP** | Encrypted HLS `.ts` bytes and/or Cloudflare Tunnel TLS traffic | Broadcaster's real residential IP (protected by VPN + killswitch), plaintext media |
| **Eavesdropper with Invite Link** | Public `#<base64url>` blob (version, salt, IV, Ed25519 pubkey, ciphertext) | Origin `.m3u8` URL, `hls-media-key`, `swarm-id` (requires passphrase) |
| **Malicious Peer in Swarm** | Encrypted segments and signed `.m3u8` manifests | Cannot forge or roll back playlists (Ed25519 + monotonic sequence check); leechers are choked by tit-for-tat and rate-limited (`429`) on HTTP |
| **Broadcaster Disk Forensics** | App binary and OS files only | Live segments, AES-128 key, and VPN credentials (kept in `/dev/shm` or macOS RAM disk and zeroized/detached on exit) |

---

## 8. Broadcaster Parity Boundary: Desktop (Rust) vs Headless Host (Go)

StreamPeer maintains two broadcaster implementations: the **Desktop Broadcaster** ([`desktop/src-tauri/`](../desktop/src-tauri)) in Rust + Tauri v2, and the **Headless Host** ([`host/`](../host)) in Go. To prevent silent security or protocol drift while allowing each target to serve its deployment model cleanly, features are governed by the explicit parity boundary below.

> **Change Policy:** Any modification to a **Must-Match** row MUST update both `desktop/src-tauri/` and `host/` (and `web/`, where viewer-facing) in lockstep, accompanied by canonical test vectors in [`docs/crypto-vectors.json`](./crypto-vectors.json) or [`docs/p2p-protocol-vectors.json`](./p2p-protocol-vectors.json).

### Parity Matrix

| Category | Feature / Invariant | Desktop (`desktop/src-tauri/`) | Headless Host (`host/`) | Enforcement / Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Must-Match** | **Invite v3 AES-GCM AAD** | `crypto.rs` (`VERSION_V3`) | `internal/crypto/crypto.go` | 61-byte header `bytes[0..61]` (`version \|\| salt \|\| iv \|\| manifest_pub_key`) authenticated as AAD; v1/v2 decode compatibility retained. Verified via [`crypto-vectors.json`](./crypto-vectors.json). |
| **Must-Match** | **PBKDF2 / HKDF Key Derivation** | `crypto.rs::derive_keys` | `internal/crypto/crypto.go` | `PBKDF2-HMAC-SHA256` (`310_000` iterations) + `HKDF-SHA256` (`streampeer-v1-invite`, `streampeer-v1-hls-aes128`, `streampeer-v1-swarm-id`). |
| **Must-Match** | **Ed25519 Manifest Signing (`X-StreamPeer-Sig`)** | `crypto.rs` + `origin.rs` | `internal/crypto/ed25519.go` + `internal/server/server.go` | Ephemeral RAM-only Ed25519 keypair; unpadded Base64URL signature over raw `.m3u8` UTF-8 bytes in `X-StreamPeer-Sig`. |
| **Must-Match** | **UTF-8 Validation & Key Zeroization** | `crypto.rs`, `session.rs`, `vpn/` (`zeroize`) | `internal/crypto/crypto.go` (`utf8.Valid`, `Zeroize`) | Reject empty or non-UTF-8 invite plaintexts; zeroize key buffers, passphrases, and VPN/HLS secrets on drop/cleanup. |
| **Must-Match** | **Loopback-Only Proxy IP Trust** | `origin.rs::extract_client_ip` | `internal/server/server.go::ExtractClientIP*` | Honor `CF-Connecting-IP` / `X-Forwarded-For` only when the TCP peer is loopback (or an explicitly configured `TRUSTED_PROXIES` CIDR in `host/`). |
| **Must-Match** | **CORS & Private Network Access (PNA)** | `origin.rs::apply_cors_headers` | `internal/server/server.go::setCORSHeaders` | `Access-Control-Allow-Origin: *`, `Access-Control-Allow-Private-Network: true`, `Access-Control-Expose-Headers: Content-Length, Content-Range, X-StreamPeer-Sig`, `OPTIONS` → `204`. |
| **Must-Match** | **Per-IP Rate-Limiting Defaults** | `origin.rs::OriginMetrics` | `internal/server/server.go` | Separate manifest bucket (`1.5 req/s`, burst `4`) and configurable per-IP segment token bucket; returns `429 Too Many Requests` + `Retry-After: 10`. |
| **Must-Match** | **HTTP `Range` Support** | `origin.rs::parse_byte_range` | `internal/server/server.go` (`http.ServeFile`) | `Accept-Ranges: bytes`, `206 Partial Content` + `Content-Range` for valid ranges, `416 Range Not Satisfiable` for invalid ranges on `.ts`/`.m4s`/`.mp4`. |
| **Must-Match** | **FFmpeg Metadata Scrubbing** | `pipeline/ffmpeg.rs::common_hls_output_args` | `internal/rtmp/remuxer.go::BuildFFmpegArgs` | `-map_metadata -1 -fflags +bitexact -metadata service_provider= -metadata service_name=`. |
| **Must-Match** | **RAM-Disk & Atomic `0o600` Key Storage** | `pipeline/mod.rs::write_secret_file` + `pipeline/ramdisk.rs` | `internal/hls/keyinfo.go` | `0o700` dir, `0o600` `.streampeer.key` / `.streampeer.keyinfo` (`URI="streampeer://local"`), `404` on dotfiles/traversal, zero-overwrite + wipe on stop. |
| **Must-Match** | **RTMP Auto-Rearm** | `pipeline/ffmpeg.rs::spawn_rtmp_rearm_loop` | `internal/rtmp/remuxer.go::Remuxer.Run` | Automatically restarts FFmpeg `-listen 1` after OBS disconnects so broadcasters can reconnect without restarting the session or rotating invites. |
| **Desktop-Only** | **Direct P2P Peer #0 (`streampeer-p2p-v1`)** | `p2p_seeder.rs` (`webrtc-rs`) | — | Native WebRTC seeder, tracker WebSocket announce/SDP sanitization, 16 KiB `reqId` LE DataChannel framing ([`p2p-protocol-vectors.json`](./p2p-protocol-vectors.json)). |
| **Desktop-Only** | **`yt-dlp` Ingestion** | `pipeline/ytdlp.rs` | — | `dual-pipe`, `single-pipe`, and `direct-url` modes with URL validation, blocked-flag sanitization, and proxy forwarding. |
| **Desktop-Only** | **Browser / Screen Capture (`/_screencast`)** | `origin.rs::ws_screencast_handler` + `pipeline/ffmpeg.rs` | — | Loopback-only, origin-checked, session-token-authenticated WebSocket ingest piping `getDisplayMedia` WebM/H.264 into FFmpeg. |
| **Desktop-Only** | **Built-In VPN & Fail-Closed Killswitch** | `vpn/` (`wireguard.rs`, `openvpn.rs`, `proxy.rs`) + `session.rs` | — | App-scoped WireGuard (`spwg0`), OpenVPN (`tun_sp0`), SOCKS5/HTTP CONNECT proxy, `/dev/shm` / macOS RAM disk, pre-flight `require_vpn`, and automatic session teardown. |
| **Desktop-Only** | **Opt-In Update Check & Tauri GUI** | `updater.rs`, `lib.rs`, `desktop/src/` | — | HTTPS GitHub Releases `latest.json` version check, Tauri WebView live preview (`tauri://localhost` RL/metric exemption), and integrated IPC terminal. |
| **Headless-Only** | **Docker / Gluetun VPN Container Stack** | — | `host/compose.yaml`, `host/Dockerfile` | Runs `streampeer-host` inside `network_mode: "service:gluetun"` with read-only rootfs, `/dev/shm/streampeer` `tmpfs`, and Gluetun firewall killswitch. |
| **Headless-Only** | **`zrok` Egress Mode** | — | `host/entrypoint.sh` (`EGRESS_MODE=zrok`) | Headless `zrok share public` alongside `quicktunnel` and `custom`. |
| **Headless-Only** | **Multi-Arch GHCR Image Publishing** | — | `.github/workflows/` + `host/Dockerfile` | Automated `linux/amd64` and `linux/arm64` container builds published to GHCR. |
| **Headless-Only** | **Headless CLI / systemd Operation** | — | `host/cmd/streampeer-host`, `host/internal/config/` | CLI flags + env vars (`STREAM_PASSWORD`, `AUTO_GENERATE_PASSWORD`, `TRUSTED_PROXIES`, etc.) for unattended server/container deployments. |
