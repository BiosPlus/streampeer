# Legal & Architecture Disclaimer

## 1. Neutral Static Client-Side Software

`streampeer.pages.dev` (and any static deployment of the `web/` directory in this repository) is a **100% static client-side HTML, JavaScript, and CSS web application** hosted on static edge infrastructure (such as Cloudflare Pages).

StreamPeer functions solely as neutral, general-purpose playback and WebRTC client software—analogous to open-source BitTorrent clients, VLC Media Player, or `hls.js`.

## 2. Zero-Content & Zero-Knowledge Static Host

By architectural design, the `streampeer.pages.dev` domain, its static hosting provider, and this source code repository:

- **Host zero media content** and **zero video or audio streams**.
- **Maintain zero stream indexes, directories, search endpoints, or catalogs**.
- **Operate zero BitTorrent/WebRTC trackers** or centralized peer registries.
- **Store zero user accounts, zero session logs, and zero decryption keys**.
- **Never receive stream origins or passphrases**: encrypted invite payloads are passed exclusively in the URL `#fragment` (`https://streampeer.pages.dev/#<payload>`), which web browsers do not transmit in HTTP requests to static web hosts. All invite decryption, PBKDF2/HKDF key derivation, and AES-128 media decryption occur locally in the viewer's browser RAM via the WebCrypto API.
- **Have zero technical visibility into or control over** what independent peers publish, request, or exchange directly over WebRTC data channels or private broadcaster origins.

## 3. Broadcaster & Operator Responsibility

Anyone operating a StreamPeer broadcaster node (`streampeer-host` or the StreamPeer desktop application) or distributing StreamPeer `#fragment` invite links and passphrases is **solely responsible** for:

- Ensuring they hold all necessary copyrights, broadcast rights, licenses, and permissions for any audio, video, or other content they transmit.
- Complying with all applicable local, national, and international laws and regulations in their jurisdiction.

## 4. Viewer Responsibility

Viewers who choose to open an invite link and enter a passphrase provided by a third-party broadcaster do so at their own discretion and responsibility, and are solely responsible for complying with all applicable laws in their jurisdiction.

## 5. No Endorsement, Monitoring, or Moderation Capability

The StreamPeer authors, contributors, and static-site hosts do not endorse, monitor, curate, inspect, or control any third-party streams. Because no media, metadata, directories, or keys pass through or are stored on `streampeer.pages.dev`, the static host has no technical ability to inspect, moderate, filter, or take down content transmitted directly between independent peers.

## 6. No Warranty

This software is provided "as is", without warranty of any kind, express or implied, as set forth in the repository license.
