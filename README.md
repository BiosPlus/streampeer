# StreamPeer

**StreamPeer** is a zero-knowledge, password-protected, peer-to-peer (P2P-first) live streaming platform.

Broadcasters ingest RTMP from OBS into a local Go service (`streampeer-host`) that remuxes streams into AES-128 encrypted HLS segments in RAM (`/dev/shm`), routes outbound tunnel traffic exclusively through a VPN killswitch, and publishes an encrypted invite link whose `#fragment` never leaves the viewer's browser. Viewers unlock the stream client-side via WebCrypto and distribute live segments over WebRTC with tit-for-tat anti-leeching enforcement.

## Architecture Highlights

- **Zero-Knowledge Static Viewer (`web/`):** Hosted on Cloudflare Pages as 100% static assets. Never proxies, stores, inspects, or logs video traffic, origin URLs, or passphrases.
- **Zero-Knowledge Invites:** The encrypted `.m3u8` origin URL lives strictly in the URL `#fragment` (`https://streampeer.pages.dev/#<base64url>`), which browsers never transmit in HTTP requests.
- **Password-as-Key:** A single passphrase derives the invite decryption key, HLS AES-128 media key, and private P2P swarm ID client-side via `PBKDF2-HMAC-SHA256` and `HKDF-SHA256`.
- **P2P-First Delivery & Anti-Leeching:** Powered by `hls.js` + `p2p-media-loader` v5 over WebRTC with a local `streampeer://local` key loader, tit-for-tat peer choking, and strict per-IP origin rate limiting.
- **RAM-Only Media & VPN Killswitch (`host/`):** HLS segments stay on `tmpfs` (`/dev/shm/streampeer`) with zero disk writes, and container egress is forced through `gluetun`.

## Documentation & Components

- [System Architecture & Threat Model](docs/ARCHITECTURE.md)
- [Canonical Cryptographic Specification](docs/CRYPTO_SPEC.md)
- [Static Viewer Frontend](web/)
- [Go Broadcaster & Container Stack](host/README.md)
- [Phase 2 Desktop App Roadmap](desktop/README.md)

## Development Commands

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
