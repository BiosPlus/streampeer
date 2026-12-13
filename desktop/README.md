# StreamPeer Desktop App (Phase 2 — Milestone M6)

This directory is reserved for the **Phase 2 standalone Wails v2 desktop application** (`desktop/`).

Implementation of the desktop wrapper is tracked under **Milestone M6** (Issues **#13–#16**) and will begin after Milestones M1–M5 are complete:

- **#13:** Wails v2 single-window GUI wrapping `host/internal/*` (passphrase generator, WireGuard `.conf` drag-and-drop, egress selector, Start/Stop toggle, OBS connection status, and one-click Copy Invite Link).
- **#14:** Embedded userspace WireGuard (`golang.zx2c4.com/wireguard/tun/netstack`) so only outbound tunnel traffic rides the VPN without admin privileges or system-wide routing changes.
- **#15:** Static `ffmpeg` binary discovery and bundling across target desktop platforms.
- **#16:** Experimental `pion/webrtc` direct WebTorrent swarm seeder in Go to offload initial segment seeding from the HTTP egress tunnel.
