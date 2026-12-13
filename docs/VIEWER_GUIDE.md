# StreamPeer Viewer Guide

This guide explains how to watch private, zero-knowledge P2P live streams using the StreamPeer static web viewer at **`https://streampeer.pages.dev`** (or any self-hosted deployment of `web/`).

---

## 1. Opening an Invite Link

StreamPeer requires **no account, no login, and no browser extension**.

1. **Direct Link:** Click the invite link shared by the broadcaster:
   ```text
   https://streampeer.pages.dev/#<base64url-payload>
   ```
   The viewer automatically detects the encrypted `#fragment`, loads it into memory, and opens the **Unlock Live Stream** dialog.
2. **Manual Paste:** Alternatively, visit `https://streampeer.pages.dev`, paste either the full invite URL or the raw `#fragment` into **Open a Stream Invite**, and click **Continue**.

### Supported Browsers
Any modern desktop or mobile browser with **WebCrypto (`SubtleCrypto`)**, **MediaSource Extensions (MSE)**, and **WebRTC (`RTCPeerConnection`)**:
- Chrome, Chromium, Brave, Edge, Vivaldi (recommended)
- Firefox
- Safari 16+ (macOS / iOS)

---

## 2. Zero-Knowledge Passphrase Unlock

When you enter the broadcaster's passphrase and click **Unlock Stream**:

1. **Fragment Never Leaves Your Browser:** By the HTTP specification, browsers never transmit the URL `#fragment` to web servers. Cloudflare Pages serves only static HTML, JS, and CSS—it never sees your invite payload, origin URL, swarm ID, or passphrase.
2. **Immediate History Scrubbing:** As soon as StreamPeer reads the `#fragment` into RAM, it immediately removes it from your address bar and browser history via `window.history.replaceState(...)`.
3. **Client-Side Key Derivation (WebCrypto):** Your browser runs `PBKDF2-HMAC-SHA256` (310,000 iterations) + `HKDF-SHA256` locally in RAM to derive:
   - `invite-key` (32 bytes) — decrypts the AES-256-GCM origin `.m3u8` URL
   - `hls-media-key` (16 bytes) — decrypts HLS `AES-128` video segments locally via a custom `streampeer://local` key interceptor (zero network key requests)
   - `swarm-id` (64-char hex) — joins the private WebRTC P2P swarm
4. **Ed25519 Manifest Verification (Invite v2):** For Invite v2 links (all desktop broadcaster sessions), your browser extracts the broadcaster's 32-byte Ed25519 public key from the fragment and verifies the cryptographic signature (`X-StreamPeer-Sig` header or WebRTC `manifest` signature) on every `.m3u8` playlist before accepting it. Forged or regressed playlists are rejected.
5. **Non-Leaky Errors & RAM Zeroization:** A wrong passphrase or tampered link displays a generic *"Invalid passphrase or corrupted invite link."* error. When you close the tab, navigate away (`pagehide`), or click **Use Different Invite**, all derived keys and salts are overwritten with zeros (`fill(0)`) in memory.

---

## 3. Playback Controls & Keyboard Shortcuts

The player uses a custom dark-mode control bar over the video viewport:

- **Click video:** Play / Pause
- **Double-click video:** Toggle Fullscreen
- **LIVE badge:** Shows `LIVE` (green pulsing dot) when within 12 seconds of the live edge, or `-Xs • Live` (amber) when behind; click it at any time to jump back to the live edge.
- **Window indicator:** Displays the current seekable DVR window (up to 120 seconds by default).
- **Piece-colored scrubber bar:** Hover to preview the time offset (e.g., `-45s`) and piece source; click anywhere in the seekable range to scrub back.
- **Buttons:** Play/Pause, Mute/Volume slider, Theater Mode, Picture-in-Picture (PiP), and Fullscreen.

### Keyboard Shortcuts

*(Active whenever focus is not inside a text input)*

| Key | Action |
| :--- | :--- |
| `Space` or `K` | Play / Pause |
| `M` | Mute / Unmute |
| `F` | Toggle Fullscreen |
| `T` | Toggle Theater Mode |

---

## 4. Reading the Piece Availability Timeline

Both the **video scrubber bar** and the **Piece Source** bar inside the collapsible **Swarm Inspector, Piece Timeline & Config** drawer show every encrypted HLS segment in the rolling window as a single horizontal line of colored slices:

| Color | Label | Meaning |
| :--- | :--- | :--- |
| **Emerald Green** | **From Peers (P2P)** | Segment was downloaded from another viewer or Peer #0 over WebRTC DataChannels. |
| **Amber** | **Direct from Host (HTTP)** | Segment was fetched directly from the broadcaster's HTTP origin (used only at the live edge in HTTP/Tunnel modes). |
| **Pulsing Sky Blue** | **Downloading** | Segment is currently in flight over P2P or HTTP. |
| **Grey** | **In Playlist** | Segment is listed in the `.m3u8` playlist and available to load, but not yet cached in your browser. Click the scrubber to fetch it. |
| **Black** | **Unavailable** | Time slot before the broadcast started (does not exist on the host or swarm). |
| **Rose Red** | **Failed** | Segment failed to load (e.g., peer disconnected or back-scrubbed segment unavailable in swarm). Click to retry. |

- A **white vertical marker** indicates your current playhead position.
- Hover over any slice in the **Piece Source** bar to inspect its sequence number (`Segment #N`), fetch source, byte size, and approximate age.
- The percentage on the right shows your session **P2P offload ratio** (percentage of total bytes received via WebRTC P2P).

---

## 5. Speed & Piece History Graph and Swarm Inspector

Below the video player, click **Swarm Inspector, Piece Timeline & Config** to expand or collapse the qBittorrent-inspired telemetry panel.

### Speed & Piece-Horizon Graph
- **Total Download (Green line & fill):** Live combined download throughput (P2P + HTTP).
- **Total Upload (Blue line & fill):** Live WebRTC upload throughput seeded to other viewers.
- **Piece Depth (Cyan shaded band):** Shows how many seconds of stream history (`-Xs`) are currently held in your browser's RAM cache.
- Toggle any series on/off by clicking its legend pill, and switch the time axis **Window** between `Video` (auto-fitted to timeline), `1m`, `5m`, and `15m`.

### Inspector Tabs
1. **Transfer:** 3-column summary showing Time Active, Piece History depth, Connections (and choked count), Downloaded (total & P2P), Uploaded, HTTP Fallback bytes, Download/Upload Speed (live & average), RAM Cache usage, Share Ratio, Swarm Hash prefix, and `ICE / Tracker Fails`.
2. **Peers:** Live table of connected WebRTC peers with truncated Peer ID, status badge (**Active**, **Grace**, **Optimistic**, or **Choked**), bytes downloaded/uploaded per peer, peer ratio, and connection age.
3. **Config & Share:** Copy the zero-knowledge invite link (note: passphrase is never included in the URL) and tune the **RAM Seeding Cache Limit**.
4. **Swarm Log:** Timestamped live log of tracker announces, WebRTC peer connections, Ed25519 manifest verifications, and choking/error events.

---

## 6. Tuning the RAM Cache

In **Config & Share → RAM Seeding Cache Limit**:

- **Default:** `512 MB`
- **Range:** `64 MB` to `4096 MB` (`64 MB` increments), with quick presets for `128 MB`, `256 MB`, `512 MB`, `1 GB`, and `2 GB`.
- Click **Apply** after adjusting the slider or numeric input to re-mount the P2P cache with the new budget.

### How to Choose a Limit
- **Higher limit (512 MB – 2 GB):** Keeps more recent encrypted segments in RAM so you can scrub further back smoothly and seed older chunks to other viewers (improving your **Share Ratio** and preventing tit-for-tat choking).
- **Lower limit (128 MB – 256 MB):** Recommended on memory-constrained laptops, mobile devices, or when running many browser tabs.
- Everything is stored strictly in browser RAM—nothing is written to disk, IndexedDB, or `localStorage`.

---

## 7. Why Back-Scrubbing is P2P-Only

By default, StreamPeer uses **10-second segments** and a **12-segment playlist** (a **120-second rolling DVR window**).

In HTTP/Tunnel egress modes, **only the live edge** (at most **2 segments** behind the newest live segment) is allowed to fall back to the broadcaster's HTTP origin. Any older segment you scrub back to is **strictly P2P-only**—your browser intentionally blocks HTTP origin requests for back-scrubbed segments.

**Why?**
- A single broadcaster's home upload or Cloudflare Tunnel cannot sustain dozens of viewers simultaneously re-downloading older DVR segments.
- By serving the live edge via HTTP fallback (when needed) and serving all back-scrubbed history exclusively from peer RAM caches, the swarm absorbs DVR seeking without overwhelming the host or triggering HTTP `429` rate limits.
- If you scrub back to a grey slice when no connected peer still holds that segment in RAM, it will show as **Failed (Red)**; click the **LIVE** button to return to the live edge.

---

## 8. Troubleshooting NAT, VPNs & Firewalls

> **P2P Privacy Notice:** WebRTC peer-to-peer streaming exposes your IP address to connected swarm peers and public signaling trackers. If you require network anonymity as a viewer, connect through a trusted VPN before opening an invite link.

### Common Issues & Fixes

| Symptom | Likely Cause | What to Do |
| :--- | :--- | :--- |
| **NAT Warning Banner** (*connected > 45s with 0 bytes uploaded and > 2 peers*) | Symmetric NAT, strict corporate/university firewall, or UDP port blocking preventing inbound WebRTC DataChannels. | Check **Transfer → ICE / Tracker Fails**. Try switching networks, disabling strict firewall UDP blocks, or using a VPN provider that supports UDP/NAT traversal. |
| **0 Connected Peers / High Tracker Fails** | Browser extension blocking WebRTC or WebSockets (e.g., *WebRTC Leak Prevent*, strict uBlock/Brave Shields, or corporate proxy blocking `wss://`). | Allow WebRTC and WebSocket connections for `streampeer.pages.dev` in your browser/extension settings, then reload. |
| **Direct P2P stream stays on "connecting to P2P swarm…"** | Broadcaster's Peer #0 is behind a symmetric NAT or offline, or your network blocks UDP STUN. | Confirm the broadcaster is live. If either side is behind a strict symmetric NAT, ask the broadcaster to switch Egress Mode to **Cloudflare Tunnel** or **Custom URL**. |
| **Choked by Peers (`Choked` badge or low P2P %)** | Tit-for-tat anti-leeching choked your connection because your upload ratio fell below `0.25` after the 30-second grace window and >2 MB downloaded. | Ensure your browser tab stays active (background tab throttling can stall WebRTC uploads), keep your RAM Cache at ≥256 MB so you have segments to seed, and verify UDP upload isn't blocked. |
| **HTTP `429` / Frequent Buffering** | Too many requests hitting the broadcaster's HTTP origin while P2P peers are unavailable. | Wait a few seconds for WebRTC peers to connect, avoid rapid scrubbing, or ask the broadcaster to verify their swarm / rate-limit settings. |
| **"Invalid passphrase or corrupted invite link."** | Typo in passphrase, extra spaces, or truncated `#fragment` when copied from chat. | Re-copy the entire invite URL (everything after `#`) and re-enter the passphrase carefully (passphrases are case-sensitive). |
