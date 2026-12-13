# StreamPeer Broadcaster — macOS Packaging & Usage

StreamPeer Broadcaster ships as a **Universal macOS** (`arm64` Apple Silicon + `x86_64` Intel) `.app` bundle and `.dmg` disk image targeting macOS 12.0+.

## Installation

1. Download the `.dmg` from GitHub Releases and verify its checksum against `SHA256SUMS-macos.txt`:
   ```bash
   shasum -a 256 -c SHA256SUMS-macos.txt
   ```
2. Open the `.dmg` and drag **StreamPeer Broadcaster.app** into **Applications**.
3. Install runtime media/tunnel tools if not bundled as sidecars inside `.app/Contents/MacOS/`:
   ```bash
   brew install ffmpeg cloudflared yt-dlp
   ```
   StreamPeer automatically discovers binaries in `.app/Contents/MacOS/`, `~/.local/bin`, `$PATH`, `/opt/homebrew/bin` (Apple Silicon), and `/usr/local/bin` (Intel).

## Unsigned / Ad-Hoc Builds (Gatekeeper)

If you downloaded an unsigned/ad-hoc CI build or built locally without an Apple Developer ID certificate, macOS Gatekeeper will quarantine the app on first launch. Clear the quarantine attribute after copying to `/Applications`:

```bash
xattr -cr "/Applications/StreamPeer Broadcaster.app"
```

To ad-hoc sign a local build manually:

```bash
codesign --force --deep --sign - "/Applications/StreamPeer Broadcaster.app"
```

## Runtime Security & Permissions

- **RAM-Only HLS Storage:** On macOS, StreamPeer automatically mounts a 256 MiB RAM disk at `/Volumes/StreamPeerRAM` via `hdiutil` + `diskutil` before starting a broadcast and detaches it cleanly on stop or app exit so encrypted `.ts` segments and `.streampeer.key` never touch APFS/SSD.
- **Screen Recording (TCC):** Screencast mode uses `Info.plist` usage descriptions (`NSScreenCaptureUsageDescription`, `NSMicrophoneUsageDescription`, `NSLocalNetworkUsageDescription`). If macOS denies screen capture, grant permission in **System Settings → Privacy & Security → Screen & System Audio Recording** and relaunch the app.

## Building Locally (Universal macOS)

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
npm --prefix desktop ci
npm --prefix desktop run tauri build -- --target universal-apple-darwin --bundles dmg,app
```

## Optional Apple Developer Signing & Notarization (CI)

The GitHub Actions workflow (`.github/workflows/release-desktop.yml`) automatically signs and notarizes the Universal `.app` and `.dmg` when the following repository secrets are configured:

| Secret | Description |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64-encoded Developer ID Application `.p12` certificate |
| `APPLE_CERTIFICATE_PASSWORD` | Password for the `.p12` certificate |
| `APPLE_SIGNING_IDENTITY` | Signing identity string (e.g. `Developer ID Application: Name (TEAMID)`) |
| `APPLE_ID` | Apple ID email for `notarytool` |
| `APPLE_PASSWORD` | App-specific password for `notarytool` |
| `APPLE_TEAM_ID` | 10-character Apple Developer Team ID |

When these secrets are omitted, CI still builds and publishes an ad-hoc/unsigned Universal `.dmg` and `.app.tar.gz`.
