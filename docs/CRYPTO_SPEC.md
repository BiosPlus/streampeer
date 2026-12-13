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

Both `host/internal/crypto/crypto_test.go` and `web/src/crypto.test.ts` assert bit-for-bit equality against the following vectors:

### Vector 1 (ASCII)
- **Passphrase:** `correct-horse-battery-staple`
- **Salt (hex):** `000102030405060708090a0b0c0d0e0f`
- **IV (hex):** `a0a1a2a3a4a5a6a7a8a9aaab`
- **Origin URL:** `https://demo-stream.trycloudflare.com/stream.m3u8`
- **Derived `invite-key` (hex):** `51ae3e7b36a7fa72fe30ff5da6df8eb724c12418698c8e9ba32cd5a3e360ef51`
- **Derived `hls-media-key` (hex):** `b2c077675cfe90606f673a18bba78188`
- **Derived `swarm-id` (hex):** `358e56093ad8fddfabd4b998c45d66f23e24de5505bacd2654f942ad226e35b2`
- **Invite `#fragment`:** `AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqvteOHNZMVlYlkVCbazymz8BgyWb9BdY1mC87KB4qpc4KKcv5Lha9oyVW8QGfzEYaCnHQGRbD-mDCThi6XWRZ60UA`

### Vector 2 (Unicode)
- **Passphrase:** `s3cr3t-p@ss-🚀-日本語`
- **Salt (hex):** `f0e1d2c3b4a5968778695a4b3c2d1e0f`
- **IV (hex):** `112233445566778899aabbcc`
- **Origin URL:** `https://origin.example.org:8443/live/stream.m3u8`
- **Derived `invite-key` (hex):** `6c0b814bc5fb31742cfe29a4f7096e7542b64d769bebfb6c6521319038316bde`
- **Derived `hls-media-key` (hex):** `2fbe5d44742323016ceec016d3cbcba7`
- **Derived `swarm-id` (hex):** `58c9340e8e1890432bc708883a84f981e2ab32c5c4e07c3c55c24bd18e84bae3`
- **Invite `#fragment`:** `AfDh0sO0pZaHeGlaSzwtHg8RIjNEVWZ3iJmqu8wz7wmwAaFQF1H-4RFJQWtjsVgs0LxAvGS0S5KQ9AGCDq0kLSFwS-n1L4d0hPuzL7H-xs_Q5XmSk9fEuEr7ODqp`
