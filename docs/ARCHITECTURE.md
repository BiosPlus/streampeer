# StreamPeer System Architecture

StreamPeer is a zero-knowledge, password-protected, peer-to-peer live streaming architecture designed so that neither the static frontend host nor public WebTorrent trackers can read the stream URL, passphrase, or media content, while the broadcaster's origin IP and disk remain protected.

---

## 1. End-to-End Topology

```mermaid
flowchart LR
    subgraph Broadcaster["Broadcaster Host (RAM-Only + VPN Killswitch)"]
        OBS["OBS Studio"]
        RTMP["Local RTMP Ingest (127.0.0.1:1935)"]
        FFMPEG["FFmpeg (-c copy, AES-128 HLS)"]
        SHM["RAM Disk (/dev/shm/streampeer)"]
        ORIGIN["Rate-Limited HTTP Origin (127.0.0.1:8080)"]
        GLUETUN["Gluetun VPN Killswitch (WireGuard / OpenVPN)"]
        TUNNEL["Egress Tunnel (quicktunnel / zrok / custom)"]

        OBS -->|"RTMP (localhost)"| RTMP
        RTMP --> FFMPEG
        FFMPEG -->|"2s encrypted .ts + .m3u8"| SHM
        SHM --> ORIGIN
        ORIGIN --> GLUETUN
        GLUETUN --> TUNNEL
    end

    subgraph Hosting["Zero-Knowledge Static Host"]
        PAGES["Cloudflare Pages (web/ static bundle)"]
    end

    subgraph Swarm["Viewer Mesh (Browser)"]
        V1["Viewer A (WebCrypto + hls.js + p2p-media-loader v5)"]
        V2["Viewer B (WebCrypto + hls.js + p2p-media-loader v5)"]
        TRACKERS["Public WebTorrent WS Trackers (opaque swarm-id)"]

        V1 <-->|"WebRTC DataChannels (tit-for-tat choking)"| V2
        V1 -.->|"Announce / SDP signaling"| TRACKERS
        V2 -.->|"Announce / SDP signaling"| TRACKERS
    end

    PAGES -->|"Static HTML/JS/CSS only (#fragment never sent)"| V1
    TUNNEL -->|"HTTPS (strict per-IP segment rate limit)"| V1
```

---

## 2. Broadcaster Pipeline (`host/`)

1. **RTMP Ingest:** OBS connects to `rtmp://127.0.0.1:1935` exposed only on loopback by the `gluetun` network namespace.
2. **Zero-Transcode AES-128 Remuxing:** `streampeer-host` derives the 16-byte `hls-media-key` from the session passphrase and salt, writes the key and FFmpeg `key_info` file into `HLS_DIR` (`/dev/shm/streampeer`, mounted as `tmpfs`), and runs `ffmpeg -c copy` to emit 2-second AES-128 encrypted HLS segments whose manifest references `URI="streampeer://local"`.
3. **Rate-Limited HTTP Origin:** Serves `.m3u8` manifests (`no-cache, no-store`) and encrypted segments (`public, max-age=60`) with CORS headers (`*`) and a strict per-IP token-bucket rate limiter (`429 Too Many Requests` on abuse) so leeching viewers cannot bypass the P2P swarm.
4. **VPN Killswitch & Egress:** `streampeer-host` shares `network_mode: service:gluetun`, preventing any non-VPN outbound traffic. `entrypoint.sh` launches `quicktunnel` (`cloudflared`), `zrok`, or a `custom` HTTPS reverse proxy, encrypts `${PUBLIC_BASE_URL}/stream.m3u8` with `invite-key`, and outputs the ready-to-share `${VIEWER_BASE_URL}/#<fragment>` invite link.
5. **Clean Shutdown:** Trapping `SIGINT`/`SIGTERM` wipes `HLS_DIR` from RAM.

---

## 3. Zero-Knowledge Invite Flow

```mermaid
sequenceDiagram
    participant B as Broadcaster (streampeer-host)
    participant P as Cloudflare Pages (Static)
    participant V as Viewer Browser

    B->>B: Generate 16B salt + 12B IV
    B->>B: Derive masterKey -> invite-key, hls-media-key, swarm-id
    B->>B: AES-256-GCM encrypt origin .m3u8 URL into #fragment
    B-->>V: Out-of-band invite: https://streampeer.pages.dev/#<base64url>

    V->>P: GET / (browser omits #fragment from HTTP request)
    P-->>V: Static HTML + JS + CSS
    V->>V: User enters passphrase in memory
    V->>V: WebCrypto PBKDF2 + HKDF -> decrypt .m3u8 URL
    V->>V: Intercept streampeer://local with 16B hls-media-key
```

---

## 4. Viewer P2P Mesh & Anti-Leeching (`web/`)

1. **Client-Side Unlock:** On load, the viewer parses `window.location.hash`, prompts for the passphrase, derives `invite-key`, `hls-media-key`, and `swarm-id` in memory via WebCrypto, and decrypts the `.m3u8` URL.
2. **Local Key Loader:** A custom `hls.js` loader wrapper intercepts any key request for `streampeer://local` and resolves it immediately with the in-memory 16-byte `hls-media-key` `ArrayBuffer`. No key request ever touches the network.
3. **P2P Swarm (`p2p-media-loader` v5):** Configures `core.swarmId` with the derived 64-char hex `swarm-id`, connects to public WebTorrent WebSocket trackers (`wss://tracker.webtorrent.dev`, `wss://tracker.openwebtorrent.com`, `wss://tracker.novage.com.ua`), and sits slightly behind the live edge (`liveSyncDurationCount: 4`, `liveMaxLatencyDurationCount: 8`) to maximize peer segment availability.
4. **Tit-for-Tat Peer Choking:**
   - **Bootstrap Grace:** Newly connected peers receive a 30-second grace window.
   - **Optimistic Unchoke:** 1 optimistic slot rotates every 15 seconds.
   - **Choking:** Outside grace and optimistic slots, peers pulling `> 2 MB` with `0` bytes uploaded (or falling below the minimum share ratio, default `0.25`) are choked and refused segment transfers.
   - **NAT Diagnostics:** Viewers connected `> 45s` with `0` bytes uploaded and `> 2` peers receive a non-intrusive HUD warning about strict symmetric NAT/firewalls.

---

## 5. Threat Model & Security Boundaries

| Component / Adversary | What They Can Observe | What Remains Protected |
| :--- | :--- | :--- |
| **Cloudflare Pages (Static Host)** | Static asset requests (`GET /`), viewer IPs accessing the site | `#fragment`, origin `.m3u8` URL, passphrase, `swarm-id`, media segments |
| **Public WebTorrent Trackers** | Opaque 32-byte hex `swarm-id`, peer WebRTC SDP offers/answers, viewer IPs | Passphrase, origin `.m3u8` URL, plaintext media (segments are AES-128 encrypted) |
| **Tunnel / Origin ISP** | VPN exit traffic (from `gluetun`) and encrypted HLS `.ts`/`.m4s` bytes | Broadcaster's real residential IP (blocked by VPN killswitch), plaintext media |
| **Eavesdropper with Intercepted Invite Link** | Public `#<base64url>` blob (version, 16B salt, 12B IV, ciphertext) | Origin `.m3u8` URL, `hls-media-key`, `swarm-id` (requires passphrase) |
| **Compromised / Leeching Viewer** | Plaintext playback after entering valid passphrase | Choked by tit-for-tat peers and throttled (`429`) by the origin rate limiter |
| **Broadcaster Disk Forensics** | Container binaries and config only | Live stream segments (stored exclusively on `tmpfs` `/dev/shm/streampeer` and wiped on exit) |
