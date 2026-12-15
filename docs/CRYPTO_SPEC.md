# StreamPeer Cryptographic Specification (v1, v2 & v3)

This document defines the canonical cryptographic protocol for **StreamPeer**. All three implementations—TypeScript viewer (`web/src/crypto.ts`, WebCrypto API), Rust desktop broadcaster (`desktop/src-tauri/src/crypto.rs`, `aes-gcm` + `ed25519-dalek` + `pbkdf2` + `hkdf`), and Go headless broadcaster (`host/internal/crypto/crypto.go`, `crypto/aes`, `crypto/cipher`, `golang.org/x/crypto/pbkdf2`, `hkdf`)—**MUST** implement this specification identically and pass the same cross-language test vectors.

---

## 1. Invite Fragment Payload (`#<base64url>`)

The broadcaster shares an invite URL of the form:

```text
https://streampeer.pages.dev/#<base64url>
```

Because browsers never transmit the URL `#fragment` in HTTP requests, the hosting provider never observes the encrypted payload, Ed25519 public key, or origin URL.

### Invite v1 Binary Layout (`version = 0x01`)

| Offset | Length (bytes) | Field | Description |
| :--- | :--- | :--- | :--- |
| `0` | `1` | `version` | Protocol version byte: `0x01` |
| `1` | `16` | `salt` | CSPRNG random salt generated once per broadcast session |
| `17` | `12` | `iv` | CSPRNG random AES-256-GCM nonce |
| `29` | `N + 16` | `ciphertext` | AES-256-GCM ciphertext of UTF-8 origin `.m3u8` URL, followed by the 16-byte GCM authentication tag |

Minimum valid v1 payload length: `1 + 16 + 12 + 16 = 45` bytes (`46+` bytes for a non-empty URL).

### Invite v2 Binary Layout (`version = 0x02`, Deprecated)

> **Deprecated:** Invite v2 leaves the 61-byte unencrypted header (including `manifest_pub_key`) unauthenticated by AES-GCM AAD, allowing an intercepting relay to swap `manifest_pub_key` without knowing the passphrase. Broadcasters **MUST** emit Invite v3 (`0x03`). Decoders retain v2 support only for backwards compatibility with legacy invite links.

Invite v2 embeds the broadcaster's 32-byte Ed25519 public key so viewers can cryptographically authenticate every `.m3u8` manifest (over HTTP `X-StreamPeer-Sig` or WebRTC `streampeer-p2p-v1` DataChannels).

| Offset | Length (bytes) | Field | Description |
| :--- | :--- | :--- | :--- |
| `0` | `1` | `version` | Protocol version byte: `0x02` |
| `1` | `16` | `salt` | CSPRNG random salt generated once per broadcast session |
| `17` | `12` | `iv` | CSPRNG random AES-256-GCM nonce |
| `29` | `32` | `manifest_pub_key` | Raw 32-byte Ed25519 verifying (public) key for `.m3u8` manifest signatures |
| `61` | `N + 16` | `ciphertext` | AES-256-GCM ciphertext of UTF-8 origin `.m3u8` URL (or `https://p2p.streampeer.invalid/stream.m3u8` in Direct P2P mode), followed by the 16-byte GCM authentication tag (empty AAD) |

Minimum valid v2 payload length: `1 + 16 + 12 + 32 + 16 = 77` bytes (`78+` bytes for a non-empty URL).

### Invite v3 Binary Layout (`version = 0x03`, Current)

Invite v3 preserves the 61-byte header layout of v2 and binds the **entire 61-byte unencrypted header** (`bytes[0..61]`) into AES-256-GCM Additional Authenticated Data (AAD), cryptographically preventing tampering with `version`, `salt`, `iv`, or `manifest_pub_key`.

| Offset | Length (bytes) | Field | Description |
| :--- | :--- | :--- | :--- |
| `0` | `1` | `version` | Protocol version byte: `0x03` |
| `1` | `16` | `salt` | CSPRNG random salt generated once per broadcast session |
| `17` | `12` | `iv` | CSPRNG random AES-256-GCM nonce |
| `29` | `32` | `manifest_pub_key` | Raw 32-byte Ed25519 verifying (public) key for `.m3u8` manifest signatures |
| `61` | `N + 16` | `ciphertext` | AES-256-GCM ciphertext of UTF-8 origin `.m3u8` URL (or `https://p2p.streampeer.invalid/stream.m3u8` in Direct P2P mode), authenticated with `aad = bytes[0..61]`, followed by the 16-byte GCM authentication tag |

Minimum valid v3 payload length: `1 + 16 + 12 + 32 + 16 = 77` bytes (`78+` bytes for a non-empty URL).

### Encoding

- The raw binary payload is encoded using **unpadded Base64URL** (RFC 4648 §5, using `-` and `_`, with trailing `=` padding omitted).
- Decoders must reject payloads with unsupported `version` bytes, truncated lengths, padding characters (`=`), or invalid Base64URL characters.

---

## 2. Key Derivation

All symmetric cryptographic material is derived deterministically from the user-supplied passphrase and the 16-byte session `salt`.

### Step 1: Master Key (`PBKDF2-HMAC-SHA256`)

```text
masterKey (32 bytes) = PBKDF2-HMAC-SHA256(
  password   = UTF8(passphrase),
  salt       = salt,        // 16 bytes
  iterations = 310000,
  length     = 32
)
```

### Step 2: Domain-Separated Subkeys (`HKDF-SHA256`)

Using `ikm = masterKey` (32 bytes) and `salt = salt` (16 bytes), derive three independent keys via `HKDF-SHA256(ikm, salt, info, length)`:

| Key Name | Output Length | `info` String (UTF-8) | Purpose |
| :--- | :--- | :--- | :--- |
| `invite-key` | `32` bytes | `"streampeer-v1-invite"` | AES-256-GCM key to encrypt/decrypt the `#fragment` `.m3u8` origin URL |
| `hls-media-key` | `16` bytes | `"streampeer-v1-hls-aes128"` | Raw AES-128 key for HLS `#EXT-X-KEY` segment encryption and decryption |
| `swarm-id` | `32` bytes | `"streampeer-v1-swarm-id"` | 32 raw bytes formatted as lowercase 64-char hex string (`swarmId` for `p2p-media-loader` v5; first 20 bytes as WebTorrent `info_hash`) |

---

## 3. Authenticated Encryption, Media Encryption & Manifest Signing

### Invite URL Encryption (`invite-key`)

- **Cipher:** `AES-256-GCM`
- **Key:** `invite-key` (32 bytes)
- **Nonce / IV:** `iv` (12 bytes, fresh CSPRNG per encryption)
- **Plaintext:** Non-empty UTF-8 bytes of the origin `.m3u8` URL (e.g., `https://example.trycloudflare.com/stream.m3u8` or `https://p2p.streampeer.invalid/stream.m3u8`). Decoders MUST validate UTF-8 strictly and reject invalid UTF-8 or empty plaintexts as a decryption error.
- **Additional Authenticated Data (AAD):**
  - **Invite v3 (`0x03`):** The entire 61-byte header `bytes[0..61]` (`version || salt || iv || manifest_pub_key`), passed as AAD during both encryption and decryption.
  - **Invite v1 (`0x01`) & v2 (`0x02`, deprecated):** Empty (`[]byte{}`).
- **Tag length:** 128 bits (16 bytes), appended to the ciphertext (standard WebCrypto / Go `cipher.AEAD.Seal` / Rust `aes-gcm` layout).

### HLS Segment Encryption (`hls-media-key`)

- **Method:** Standard HLS `AES-128` (`#EXT-X-KEY:METHOD=AES-128,URI="streampeer://local"`)
- **Key:** `hls-media-key` (16 bytes)
- **Key Delivery:** No key is ever served over HTTP. On the viewer, `hls.js` intercepts requests for `streampeer://local` and resolves them directly from memory with the derived 16-byte `hls-media-key`.

### Ed25519 Manifest Signing (Invite v2 / v3)

- **Keypair Lifecycle:** Generated once per broadcast session from OS CSPRNG (`OsRng`) strictly in RAM; never written to disk.
- **Signed Payload:** Raw UTF-8 bytes of the `.m3u8` playlist file.
- **Signature Encoding:** 64-byte raw Ed25519 signature encoded as **unpadded Base64URL**.
- **Transport:**
  - HTTP origin responses include the header `X-StreamPeer-Sig: <base64url-sig>` (exposed via `Access-Control-Expose-Headers`).
  - Direct P2P DataChannel `manifest` messages carry `{ "t": "manifest", "seq": <u64>, "text": "<m3u8>", "sig": "<base64url-sig>" }`.
- **Verification:** Viewers holding a v2 or v3 `manifest_pub_key` MUST reject any manifest missing a valid Ed25519 signature or carrying a `#EXT-X-MEDIA-SEQUENCE` lower than the latest verified sequence.

---

## 4. Security Rules

1. **In-Memory Only & Zeroization:** Never persist passphrases, `masterKey`, derived subkeys (`invite-key`, `hls-media-key`, `swarm-id`), Ed25519 private keys, or decrypted `.m3u8` URLs to `localStorage`, `sessionStorage`, IndexedDB, cookies, disk, or application logs. Zeroize key buffers on drop/teardown.
2. **Non-Leaky Error Handling:** Treat any AES-256-GCM authentication failure, malformed ciphertext, or invalid passphrase identically as an authentication error. Display a generic, non-leaky error message (e.g., *"Invalid passphrase or corrupted invite link."*) without exposing byte lengths, padding/tag details, or decrypted fragments.
3. **CSPRNG Discipline:** Both `salt` (16 bytes) and `iv` (12 bytes) must be generated using a cryptographically secure random number generator (`crypto.getRandomValues` in browser / `OsRng` in Rust / `crypto/rand` in Go). Never reuse an `(invite-key, iv)` pair.
4. **Domain Separation:** Never reuse `masterKey` directly for encryption or swarm identification; always use the `HKDF-SHA256` derived subkeys with the exact `info` strings above.

---

## 5. Canonical Cross-Language Test Vectors

The canonical machine-readable test vector fixture lives at [`docs/crypto-vectors.json`](./crypto-vectors.json) and covers PBKDF2/HKDF key derivation, Invite v1, Invite v3 (with 61-byte header AAD), and Ed25519 manifest signing/verification. `desktop/src-tauri/src/crypto.rs`, `host/internal/crypto/*_test.go`, and `web/src/crypto.test.ts` all load and assert bit-for-bit equality against `docs/crypto-vectors.json`, as well as negative tamper checks proving that modifying any byte of `version`, `salt`, `iv`, or `manifest_pub_key` fails Invite v3 decryption.

### Vector 1 (ASCII)
- **Passphrase:** `correct-horse-battery-staple`
- **Salt (hex):** `000102030405060708090a0b0c0d0e0f`
- **IV (hex):** `a0a1a2a3a4a5a6a7a8a9aaab`
- **Origin URL:** `https://demo-stream.trycloudflare.com/stream.m3u8`
- **Derived `invite-key` (hex):** `51ae3e7b36a7fa72fe30ff5da6df8eb724c12418698c8e9ba32cd5a3e360ef51`
- **Derived `hls-media-key` (hex):** `b2c077675cfe90606f673a18bba78188`
- **Derived `swarm-id` (hex):** `358e56093ad8fddfabd4b998c45d66f23e24de5505bacd2654f942ad226e35b2`
- **Invite v1 `#fragment`:** `AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqvteOHNZMVlYlkVCbazymz8BgyWb9BdY1mC87KB4qpc4KKcv5Lha9oyVW8QGfzEYaCnHQGRbD-mDCThi6XWRZ60UA`

### Vector 2 (Unicode)
- **Passphrase:** `s3cr3t-p@ss-🚀-日本語`
- **Salt (hex):** `f0e1d2c3b4a5968778695a4b3c2d1e0f`
- **IV (hex):** `112233445566778899aabbcc`
- **Origin URL:** `https://origin.example.org:8443/live/stream.m3u8`
- **Derived `invite-key` (hex):** `6c0b814bc5fb31742cfe29a4f7096e7542b64d769bebfb6c6521319038316bde`
- **Derived `hls-media-key` (hex):** `2fbe5d44742323016ceec016d3cbcba7`
- **Derived `swarm-id` (hex):** `58c9340e8e1890432bc708883a84f981e2ab32c5c4e07c3c55c24bd18e84bae3`
- **Invite v1 `#fragment`:** `AfDh0sO0pZaHeGlaSzwtHg8RIjNEVWZ3iJmqu8wz7wmwAaFQF1H-4RFJQWtjsVgs0LxAvGS0S5KQ9AGCDq0kLSFwS-n1L4d0hPuzL7H-xs_Q5XmSk9fEuEr7ODqp`
