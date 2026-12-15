# Security Policy

## Supported Versions

Security updates are applied to the `main` branch and the latest tagged release (`v*`) of StreamPeer components (`desktop/`, `host/`, and `web/`).

| Component | Supported |
| :--- | :--- |
| `main` branch | Yes |
| Latest `v*` release | Yes |
| Older `v*` releases | No (please upgrade to latest) |

---

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, discussions, or pull requests.**

Report vulnerabilities privately using **GitHub Private Vulnerability Reporting (Security Advisories)**:

- Open a private advisory at: <https://github.com/BiosPlus/streampeer/security/advisories/new>

When submitting a report, please include as much of the following as possible:

- Affected component(s) (`desktop/`, `host/`, `web/`, or cryptographic protocol)
- Steps to reproduce or a minimal proof of concept
- Expected vs. actual security impact (e.g., IP leak, privilege escalation, RCE, key exposure, invite tampering)
- Version, commit SHA, or operating system details where relevant

---

## Response Timeline

- **Initial acknowledgment:** within **72 hours** of submission.
- **Triage & severity assessment:** within **7 days**.
- **Fix & coordinated disclosure target:** typically within **14–30 days** for critical/high issues depending on complexity, with status updates provided via the private advisory thread.

---

## Scope

In-scope security areas include:

- **Cryptography & Invite Protocol (`docs/CRYPTO_SPEC.md`):** Invite v3 (`PBKDF2-HMAC-SHA256`, `HKDF-SHA256`, `AES-256-GCM` with AAD header authentication, `Ed25519` manifest signing) and cross-language consistency across `desktop/`, `host/`, and `web/`.
- **Desktop Broadcaster (`desktop/src-tauri/` & `desktop/src/`):** Tauri v2 IPC boundary and CSP, subprocess invocation (`ffmpeg`, `yt-dlp`, `cloudflared`, privileged VPN helpers), built-in VPN & fail-closed killswitch / WebRTC IP-leak protections, RAM-only media handling, and key zeroization.
- **Go Host Origin (`host/`):** RTMP ingest parsing, HTTP HLS origin headers/CORS/proxy trust, rate limiting, key zeroization, and Docker container entrypoint/egress handling.
- **Zero-Knowledge Web Viewer (`web/`):** Client-side WebCrypto decryption, URL `#fragment` scrubbing, XSS/DOM injection surfaces, and `streampeer-p2p-v1` / WebRTC segment handling.

### Out of Scope

- Vulnerabilities in third-party public tunnel services (e.g., Cloudflare Quick Tunnels, zrok) or third-party VPN providers themselves, unless caused by StreamPeer's configuration or integration.
- Threat scenarios explicitly documented as outside the trust model in `docs/ARCHITECTURE.md` or `docs/CRYPTO_SPEC.md` (for example, compromised broadcaster/viewer endpoints or brute-forcing weak user-chosen passphrases).

---

## Disclosure Policy

We follow **coordinated vulnerability disclosure**:

1. Reporters keep vulnerability details confidential until a patch and/or release is published and users have a reasonable window to update.
2. Once resolved, we publish a GitHub Security Advisory detailing the impact, affected versions, and remediation, crediting the reporter unless anonymity is requested.
