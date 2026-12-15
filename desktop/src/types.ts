export type SourceMode = "screencast" | "rtmp" | "ytdlp";

export type EgressMode = "p2p" | "quicktunnel" | "custom";

export type YtdlpQuality = "360p" | "480p" | "720p" | "1080p" | "1440p" | "best" | "custom";

export type YtdlpPipeMode = "dual-pipe" | "single-pipe" | "direct-url";

export type YtdlpBitrate = "copy" | "1000k" | "2000k" | "3500k" | "5000k" | "8000k";

export type LogSource = "host" | "cloudflared" | "ffmpeg" | "yt-dlp" | "screencast";

export type LogLevel = "info" | "warn" | "error";

export interface EnvStatus {
  ffmpeg: boolean;
  cloudflared: boolean;
  ytdlp: boolean;
  openvpn: boolean;
  wgQuick: boolean;
  vpnTunnelSupported: boolean;
  platform: string;
  ramDiskPath: string;
}

export type VpnMode = "disabled" | "wireguard" | "openvpn" | "proxy";

export type VpnState =
  | "disconnected"
  | "connecting"
  | "connected"
  | "killswitch_tripped"
  | "error";

export interface VpnStatus {
  mode: VpnMode;
  state: VpnState;
  killswitch: boolean;
  exitIp: string | null;
  interfaceName: string | null;
  endpoint: string | null;
  detail: string | null;
}

export interface VpnConnectConfig {
  mode: VpnMode;
  killswitch: boolean;
  configText?: string;
  username?: string;
  password?: string;
  proxyProtocol?: "socks5" | "http";
  proxyHost?: string;
  proxyPort?: number;
}

export interface BroadcastStartConfig {
  passphrase: string;
  sourceMode: SourceMode;
  egressMode: EgressMode;
  publicBaseUrl?: string;
  viewerBaseUrl: string;
  httpPort: number;
  rtmpPort: number;
  /** @deprecated Loopback-only ingest does not enforce RTMP credentials; ignored by backend. */
  rtmpUsername?: string;
  /** @deprecated Loopback-only ingest does not enforce RTMP credentials; ignored by backend. */
  rtmpPassword?: string;
  ytdlpUrl?: string;
  ytdlpStartTime?: string;
  ytdlpQuality?: YtdlpQuality;
  ytdlpCustomFormat?: string;
  ytdlpPipeMode?: YtdlpPipeMode;
  ytdlpBitrate?: YtdlpBitrate;
  ytdlpExtraArgs?: string;
  hlsSegmentTime: number;
  hlsListSize: number;
  rateLimitPerMin: number;
  rateLimitBurst: number;
  requireVpn?: boolean;
}

export interface SessionInfo {
  running: boolean;
  sourceMode: SourceMode;
  egressMode: EgressMode;
  inviteUrl: string;
  publicBaseUrl: string;
  localOriginUrl: string;
  swarmId: string;
  swarmIdShort: string;
  ed25519Fingerprint: string;
  rtmpIngestUrl: string;
  screencastWsUrl: string;
  hlsDir: string;
}

export interface BroadcasterStats {
  running: boolean;
  uptimeSec: number;
  activePeers: number;
  totalRequests: number;
  manifestRequests: number;
  segmentRequests: number;
  rateLimited429: number;
  bytesSentTotal: number;
  uploadBps: number;
  ramDiskBytes: number;
  segmentCount: number;
}

export interface LogEntry {
  time: string;
  source: LogSource;
  level: LogLevel;
  message: string;
}

export type ScreencastWsState = "idle" | "connecting" | "streaming" | "closed" | "error";

export interface ScreencastStatus {
  hasStream: boolean;
  wsState: ScreencastWsState;
  mimeType: string | null;
  chunksSent: number;
  bytesSent: number;
  trackLabel: string | null;
  hasAudio: boolean;
  error: string | null;
}

export interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  notes: string | null;
  pubDate: string | null;
  downloadUrl: string | null;
  releaseUrl: string;
  signaturePresent: boolean;
}

export type UpdateCheckState =
  | "idle"
  | "checking"
  | "up-to-date"
  | "available"
  | "error";

export type TabId = "broadcast" | "vpn" | "stats" | "terminal" | "settings";
