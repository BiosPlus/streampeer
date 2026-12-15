# StreamPeer Broadcaster Host (`host/`)

`streampeer-host` is the broadcaster-side RTMP-to-HLS ingest and origin server for StreamPeer. It receives an H.264/AAC RTMP push from OBS Studio, remuxes it with FFmpeg (`-c copy`, zero transcoding) into AES-128 encrypted 10-second HLS segments (`HLS_LIST_SIZE=12`, 120-second rolling window) stored exclusively in RAM (`/dev/shm/streampeer`), generates a zero-knowledge Invite v3 link with Ed25519-signed manifests (`X-StreamPeer-Sig`), and serves them over a strictly rate-limited HTTP origin behind a Gluetun VPN killswitch.

---

## Prerequisites

- **Docker** and **Docker Compose** (v2+, with `/dev/net/tun` available on the host for Gluetun)
- **VPN credentials** (WireGuard or OpenVPN) from a supported provider or a custom WireGuard endpoint
- **OBS Studio** (or any RTMP broadcaster capable of H.264 + AAC with fixed keyframes evenly dividing `HLS_SEGMENT_TIME`, e.g. `2 s` or `5 s` for default 10-second segments)

---

## Quick Start (Docker Compose + Gluetun Killswitch)

1. **Create your environment file:**

   ```bash
   cd host
   cp .env.example .env
   ```

2. **Edit `.env`:**
   - Set `STREAM_PASSWORD` to a strong passphrase (or leave it empty and set `AUTO_GENERATE_PASSWORD=true` to generate a 24-character passphrase at startup).
   - Configure your VPN credentials (`VPN_SERVICE_PROVIDER`, `VPN_TYPE`, and either the `WIREGUARD_*` or `OPENVPN_*` variables).
   - Choose `EGRESS_MODE` (`quicktunnel` works out of the box with no account).

3. **Start the stack (build locally or pull the pre-built GHCR image):**

   ```bash
   docker compose up -d --build
   ```

   Multi-arch (`linux/amd64`, `linux/arm64`) pre-built images are also published to `ghcr.io/biosplus/streampeer-host:latest`. To use the pre-built image instead of building locally, comment out `build:` and uncomment `image: ghcr.io/biosplus/streampeer-host:latest` in `compose.yaml`, then run `docker compose up -d`.

4. **Copy your zero-knowledge Invite v3 link:**

   ```bash
   docker compose logs -f streampeer-host
   ```

   Wait for the startup banner and copy the printed Invite v3 URL (`https://streampeer.pages.dev/#<fragment>`, embedding the Ed25519 manifest public key), along with the auto-generated passphrase if you enabled `AUTO_GENERATE_PASSWORD=true`. Share the invite link and passphrase out-of-band with viewers.

5. **Start streaming in OBS Studio** using the [OBS Studio Settings](#obs-studio-settings) below.

6. **Stop and wipe RAM-disk state:**

   ```bash
   docker compose down
   ```

   On shutdown (`SIGINT`/`SIGTERM`), `streampeer-host` also wipes the session HLS directory inside `/dev/shm/streampeer`.

---

## Security & Egress Architecture

### Gluetun VPN Killswitch + Zero-Disk RAM Storage

- **VPN-isolated egress:** `streampeer-host` runs with `network_mode: "service:gluetun"` and `depends_on: gluetun (condition: service_healthy)`. All outbound network traffic from `streampeer-host` and its tunnel sidecar (`cloudflared` or `zrok`) must pass through Gluetun's VPN tunnel; if the VPN drops, Gluetun's firewall blocks all non-VPN egress.
- **Loopback-only RTMP ingest:** Gluetun publishes `127.0.0.1:1935:1935` (`FIREWALL_INPUT_PORTS=1935`), while `streampeer-host` listens on `0.0.0.0:1935` inside the shared network namespace. OBS connects locally via `rtmp://127.0.0.1:1935/live` without exposing RTMP to your LAN.
- **Non-root, read-only container with zero-disk media:** `streampeer-host` runs as unprivileged `USER 10001:10001` (`streampeer`) with `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges:true`, and `tmpfs` mounts for `/dev/shm/streampeer` (`256m`, mode `0700`), `/tmp` (`32m`), and `/home/streampeer/.zrok` (`16m`, mode `0700`). Encrypted `.ts` segments, `.m3u8` manifests (signed via `X-StreamPeer-Sig`), and the transient `.streampeer.key` file used by FFmpeg never touch persistent disk, and `.streampeer.key` / hidden dotfiles are rejected (`404`) by the HTTP origin. Under `read_only: true`, [`entrypoint.sh`](entrypoint.sh) also verifies writable `HOME`, `XDG_CONFIG_HOME`, and `.zrok` directories (falling back to `/tmp/streampeer-home` if needed) so `EGRESS_MODE=zrok` works cleanly without a writable root filesystem.

### Egress Modes (`EGRESS_MODE`)

[`entrypoint.sh`](entrypoint.sh) supports three modes for exposing `HTTP_LISTEN` (`127.0.0.1:8080` by default) over HTTPS:

| Mode | Required Env Vars | How It Works |
| :--- | :--- | :--- |
| `quicktunnel` *(default)* | *(none)* | Launches `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:8080` inside the Gluetun namespace, extracts the ephemeral `https://<id>.trycloudflare.com` URL, and sets `PUBLIC_BASE_URL` automatically. |
| `zrok` | `ZROK_ENABLE_TOKEN` *(if not already enabled)* | Runs `zrok enable <token> --headless` if needed, launches `zrok share public --headless http://127.0.0.1:8080`, extracts the `https://<id>.share.zrok.io` URL, and sets `PUBLIC_BASE_URL`. |
| `custom` | `PUBLIC_BASE_URL` | Skips launching a built-in tunnel and passes `PUBLIC_BASE_URL` directly to `streampeer-host`. Use this when you route traffic through your own reverse proxy or custom tunnel into the container. |

---

## OBS Studio Settings

Configure OBS Studio with the exact settings below. Because `streampeer-host` remuxes with FFmpeg `-c copy` (no re-encoding), OBS's keyframe cadence directly controls HLS segment boundaries and WebRTC P2P chunk alignment.

### Stream Settings (`Settings -> Stream`)

| Setting | Value |
| :--- | :--- |
| **Service** | `Custom...` |
| **Server** | `rtmp://127.0.0.1:1935/live` |
| **Stream Key** | Any non-empty string (e.g., `stream`) |

### Output Settings (`Settings -> Output`)

| Setting | Value | Notes |
| :--- | :--- | :--- |
| **Output Mode** | `Advanced` | Required to expose Rate Control and Keyframe Interval |
| **Video Encoder** | `x264`, `NVENC H.264`, or `VAAPI H.264` | Must be H.264 for browser MSE/HLS compatibility |
| **Rate Control** | `CBR` | Keeps bitrate predictable for P2P swarm peers |
| **Keyframe Interval** | `2 s` (or `5 s`) | **CRITICAL:** Evenly divides the default `-hls_time 10` (`HLS_SEGMENT_TIME=10`) with `independent_segments` so every 10-second HLS segment starts cleanly on an IDR keyframe for seamless P2P sharing |
| **Profile** | `high` (or `main`) | Broad browser/hardware decoder compatibility |
| **Audio Encoder / Bitrate** | `AAC` at `128–160 kbps` | Standard HLS audio stream |

---

## Local Bare-Metal Development (`go run`)

For local testing without Docker or Gluetun, ensure `ffmpeg` is installed on your `PATH` and run `streampeer-host` directly.

Available CLI flags (all override their corresponding environment variables):

- `-version` / `--version` (print build version, commit, and date, then exit)
- `-password` (`STREAM_PASSWORD`)
- `-auto-generate-password` (`AUTO_GENERATE_PASSWORD`)
- `-rtmp-listen` (`RTMP_LISTEN`, default `127.0.0.1:1935`)
- `-http-listen` (`HTTP_LISTEN`, default `127.0.0.1:8080`)
- `-hls-dir` (`HLS_DIR`, default `/dev/shm/streampeer`)
- `-viewer-base-url` (`VIEWER_BASE_URL`, default `https://streampeer.pages.dev`)
- `-public-base-url` (`PUBLIC_BASE_URL`, **required** when invoking the Go binary directly)
- `-rate-limit-segments-per-min` (`RATE_LIMIT_SEGMENTS_PER_MIN`, default `24`)
- `-rate-limit-burst` (`RATE_LIMIT_BURST`, default `6`)
- `-hls-segment-time` (`HLS_SEGMENT_TIME`, default `10`, minimum `1`)
- `-hls-list-size` (`HLS_LIST_SIZE`, default `12`, minimum `4`)
- `-ffmpeg-bin` (`FFMPEG_BIN`, default `ffmpeg`)

Example with a local `cloudflared` tunnel in one terminal and `streampeer-host` in another:

```bash
# Terminal 1: start a quick tunnel and note the https://*.trycloudflare.com URL
cloudflared tunnel --no-autoupdate --url http://127.0.0.1:8080

# Terminal 2: run streampeer-host
cd host
go run ./cmd/streampeer-host \
  -auto-generate-password \
  -public-base-url https://your-subdomain.trycloudflare.com \
  -viewer-base-url http://localhost:5173
```

Run tests and static checks:

```bash
cd host
go vet ./...
go test -race ./...
```

---

## Troubleshooting

### NAT, Firewall, and Tunnel Connectivity

- **Gluetun healthcheck never becomes healthy:** Verify your VPN credentials in `.env` (`docker compose logs gluetun`). For `VPN_SERVICE_PROVIDER=custom` with WireGuard, `WIREGUARD_PRIVATE_KEY`, `WIREGUARD_ADDRESSES`, `WIREGUARD_PUBLIC_KEY`, `WIREGUARD_ENDPOINT_IP`, and `WIREGUARD_ENDPOINT_PORT` must all be valid.
- **Tunnel times out (`timed out after 30s waiting for tunnel URL`):** Your VPN exit IP may be blocking Cloudflare Quick Tunnels or zrok, or DNS inside Gluetun failed. Try switching VPN server/country (`SERVER_COUNTRIES`), toggling `EGRESS_MODE` between `quicktunnel` and `zrok`, or check `docker compose logs streampeer-host`.
- **OBS cannot connect to `rtmp://127.0.0.1:1935/live`:** Ensure `streampeer-host` is running (`docker compose ps`)—`streampeer-host` does not start until `gluetun` passes its healthcheck. Verify port `1935` is not already bound by another process on the host.
- **Viewers cannot connect over P2P:** WebRTC peers behind strict symmetric NATs may fail direct P2P connections if no relay/TURN path is available; viewers will fall back to HTTP origin requests up to the origin rate limit.

### OBS Keyframe Alignment & Buffering

- **Segments are longer than `HLS_SEGMENT_TIME` (default `10 s`) or viewers stall when switching peers:** Double-check that OBS **Output Mode** is `Advanced`, **Keyframe Interval** is a fixed value that evenly divides `HLS_SEGMENT_TIME` (e.g., `2 s` or `5 s`, not `0` / auto), and **Rate Control** is `CBR`. Because `streampeer-host` runs FFmpeg with `-c copy` and `-hls_flags delete_segments+independent_segments`, FFmpeg can only cut a new segment on a keyframe sent by OBS. If OBS uses an auto or misaligned keyframe interval, segments become oversized, break P2P chunk alignment, and cause peers to miss segment boundaries.

### HTTP `429 Too Many Requests` Rate-Limit Behavior

- **Why viewers see `429` (`rate limit exceeded: use P2P swarm` with `Retry-After: 10`):** By default, the origin allows `RATE_LIMIT_SEGMENTS_PER_MIN=24` segment requests per IP per minute with `RATE_LIMIT_BURST=6` (and `1.5` manifest requests/sec, burst `4`). Client IP is resolved from `CF-Connecting-IP`, `X-Forwarded-For`, or `RemoteAddr` (forwarding headers are trusted only from loopback or configured trusted proxy CIDRs).
- With default 10-second segments (`HLS_SEGMENT_TIME=10`), a live stream produces 6 segments per minute (`HLS_LIST_SIZE=12` retains a 120-second rolling window in RAM). The origin rate limit gives smooth bootstrap/fallback and peer seeding while throttling scrapers/leechers so viewers rely on the WebRTC P2P swarm for continuous playback.
- **When to adjust:** If multiple viewers are behind the same NAT/corporate IP (or you use shorter segments such as `HLS_SEGMENT_TIME=2`), increase `RATE_LIMIT_SEGMENTS_PER_MIN` and `RATE_LIMIT_BURST` in `.env`, then recreate the container (`docker compose up -d`).
