# StreamPeer Cryptographic Specification (v1)

This document defines the canonical cryptographic protocol for **StreamPeer**. Both the TypeScript viewer (`web/src/crypto.ts`, using the WebCrypto API) and the Go broadcaster (`host/internal/crypto/crypto.go`, using `crypto/aes`, `crypto/cipher`, `golang.org/x/crypto/pbkdf2`, and `golang.org/x/crypto/hkdf`) **MUST** implement this specification identically and pass the same cross-language test vectors.

---

## 1. Invite Fragment Payload (`#<base64url>`)

The broadcaster shares an invite URL of the form:

```text
https://streampeer.pages.dev/#<base64url>
```

Because browsers never transmit the URL `#fragment` in HTTP requests, the hosting provider never observes the encrypted payload or origin URL.

### Binary Layout

Before encoding, the payload is a contiguous byte buffer with the following layout:

| Offset | Length (bytes) | Field | Description |
| :--- | :--- | :--- | :--- |
| `0` | `1` | `version` | Protocol version byte: `0x01` |
| `1` | `16` | `salt` | CSPRNG random salt generated once per broadcast session |
| `17` | `12` | `iv` | CSPRNG random AES-256-GCM nonce |
| `29` | `N + 16` | `ciphertext` | AES-256-GCM ciphertext of UTF-8 origin `.m3u8` URL, followed by the 16-byte GCM authentication tag |

Minimum valid payload length: `1 + 16 + 12 + 16 = 45` bytes (or `46+` bytes for a non-empty URL).

### Encoding

- The raw binary payload is encoded using **unpadded Base64URL** (RFC 4648 §5, using `-` and `_`, with trailing `=` padding omitted).
- Decoders must reject payloads with unsupported `version` bytes, truncated lengths, or invalid Base64URL characters.

---

## 2. Key Derivation

All cryptographic material is derived deterministically from the user-supplied passphrase and the 16-byte session `salt`.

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
| `swarm-id` | `32` bytes | `"streampeer-v1-swarm-id"` | 32 raw bytes formatted as lowercase 64-char hex string, passed as `swarmId` to `p2p-media-loader` v5 |

---

## 3. Authenticated Encryption & Media Encryption

### Invite URL Encryption (`invite-key`)

- **Cipher:** `AES-256-GCM`
- **Key:** `invite-key` (32 bytes)
- **Nonce / IV:** `iv` (12 bytes, fresh CSPRNG per encryption)
- **Plaintext:** UTF-8 bytes of the origin `.m3u8` URL (e.g., `https://example.trycloudflare.com/stream.m3u8`)
- **Additional Authenticated Data (AAD):** Empty (`[]byte{}`)
- **Tag length:** 128 bits (16 bytes), appended to the ciphertext (standard WebCrypto / Go `cipher.AEAD.Seal` layout).

### HLS Segment Encryption (`hls-media-key`)

- **Method:** Standard HLS `AES-128` (`#EXT-X-KEY:METHOD=AES-128,URI="streampeer://local"`)
- **Key:** `hls-media-key` (16 bytes)
- **Key Delivery:** No key is ever served over HTTP. On the viewer, `hls.js` intercepts requests for `streampeer://local` and resolves them directly from memory with the derived 16-byte `hls-media-key`.

---

## 4. Security Rules

1. **In-Memory Only:** Never persist passphrases, `masterKey`, derived subkeys (`invite-key`, `hls-media-key`, `swarm-id`), or decrypted `.m3u8` URLs to `localStorage`, `sessionStorage`, IndexedDB, cookies, disk, or console/application logs.
2. **Non-Leaky Error Handling:** Treat any AES-256-GCM authentication failure, malformed ciphertext, or invalid passphrase identically as an authentication error. Display a generic, non-leaky error message (e.g., *"Invalid passphrase or malformed invite link"*) without exposing byte lengths, padding/tag details, or decrypted fragments.
3. **CSPRNG Discipline:** Both `salt` (16 bytes) and `iv` (12 bytes) must be generated using a cryptographically secure random number generator (`crypto.getRandomValues` in browser / `crypto/rand` in Go). Never reuse an `(invite-key, iv)` pair.
4. **Domain Separation:** Never reuse `masterKey` directly for encryption or swarm identification; always use the `HKDF-SHA256` derived subkeys with the exact `info` strings above.

---

## 5. Canonical Cross-Language Test Vectors

> **Note:** Canonical cross-language test vectors (fixed passphrase, salt, IV, origin URL, derived keys, and exact `#fragment` Base64URL output) will be generated and verified across TypeScript and Go in **Issue #2** (`M1`).
