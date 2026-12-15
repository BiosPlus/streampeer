# StreamPeer Direct P2P Protocol (`streampeer-p2p-v1`)

This document specifies the tunnel-free WebRTC DataChannel protocol shared between the Rust desktop broadcaster (`desktop/src-tauri/src/p2p_seeder.rs`, Peer #0) and the Web browser viewer/swarm (`web/src/p2p/directSwarm.ts`).

Canonical machine-readable test vectors live in [`docs/p2p-protocol-vectors.json`](./p2p-protocol-vectors.json) and are asserted in both `cargo test` and `vitest`.

---

## 1. Virtual Origin & Discovery

- **Virtual Origin URL:** `https://p2p.streampeer.invalid/stream.m3u8` (host: `p2p.streampeer.invalid`)
- **WebTorrent Tracker `info_hash`:** First 20 bytes of the 32-byte (`64`-char hex) `swarmId` (derived via HKDF from the invite passphrase/salt), decoded byte-for-byte into a 20-byte binary/Latin-1 string (zero-padded to 20 bytes if shorter).
- **Default WebTorrent WebSocket Trackers:**
  1. `wss://tracker.webtorrent.dev`
  2. `wss://tracker.openwebtorrent.com`
  3. `wss://tracker.novage.com.ua`
- **Default STUN Servers:**
  1. `stun:stun.cloudflare.com:3478`
  2. `stun:stun.l.google.com:19302`
  3. `stun:global.stun.twilio.com:3478`
  4. `stun:stun.nextcloud.com:443`

---

## 2. WebRTC DataChannel

- **Label:** `"streampeer-p2p-v1"`
- **Delivery:** Ordered, reliable (`ordered: true`)
- **Binary type (Web):** `"arraybuffer"`
- **Chunking & Backpressure:**
  - Maximum binary payload per frame: `16384` bytes (`16 KiB`)
  - High-water mark (`bufferedAmount`): `262144` bytes (`256 KiB`)

---

## 3. JSON Control Messages (UTF-8 Text Frames)

All control messages are UTF-8 JSON objects discriminated by `"t"`:

### `hello`
Sent immediately upon DataChannel open.
```json
{
  "t": "hello",
  "role": "seeder",
  "have": ["seg_00001.ts"]
}
```
- `role`: `"seeder"` | `"viewer"`
- `have`: array of cached segment filenames (`string[]`)

### `manifest`
Pushed by Peer #0 whenever `stream.m3u8` updates (and on peer connect if available).
```json
{
  "t": "manifest",
  "seq": 42,
  "text": "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\n...",
  "sig": "<base64url Ed25519 signature over raw UTF-8 text>"
}
```

### `have`
Sent by viewer peers after caching a verified segment.
```json
{
  "t": "have",
  "file": "seg_00001.ts"
}
```

### `get`
Sent by a requester to fetch an encrypted segment (or file) from a peer.
```json
{
  "t": "get",
  "reqId": 1,
  "file": "seg_00001.ts"
}
```
- `reqId`: unsigned 32-bit integer (`u32`) unique per peer connection

### `start`
Sent by the responder before streaming binary chunk frames for `reqId`.
```json
{
  "t": "start",
  "reqId": 1,
  "file": "seg_00001.ts",
  "size": 65536
}
```

### `end`
Sent by the responder after all binary chunk frames for `reqId` have been sent.
```json
{
  "t": "end",
  "reqId": 1
}
```

### `err`
Sent by the responder when the request fails (invalid filename, missing segment, etc.).
```json
{
  "t": "err",
  "reqId": 1,
  "msg": "Not found: seg_00001.ts"
}
```

---

## 4. Binary Chunk Framing (Binary Frames)

Each binary DataChannel message carries one chunk for an active `get` transfer:

```text
+-------------------+-----------------------------------+
| reqId (4 bytes)   | payload (0..=16384 bytes)         |
| uint32 little-end | raw file / encrypted .ts bytes    |
+-------------------+-----------------------------------+
```

- **Bytes `0..4`:** `reqId` encoded as unsigned 32-bit **little-endian** integer (`u32::to_le_bytes` / `DataView.setUint32(0, reqId, true)`).
- **Bytes `4..`:** Raw segment slice. Frames shorter than 4 bytes are invalid and ignored.

---

## 5. Security Invariants

1. **Filename validation:** Responders must reject filenames starting with `.` or containing `/` or `\` (`"Invalid filename"`).
2. **Manifest integrity:** Viewers must verify the Ed25519 `sig` over the UTF-8 `text` against the public key embedded in the v3 invite fragment before accepting any `manifest` message.
3. **Host LAN privacy (Peer #0):** When VPN/proxy routing is active, Peer #0 strips `.local` mDNS candidates and private RFC1918/link-local `typ host` ICE candidates before sending SDP offers/answers to trackers.
