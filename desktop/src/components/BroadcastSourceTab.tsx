import { useEffect, useId, useRef, useState } from "react";
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Link2,
  Monitor,
  Network,
  Radio,
  RefreshCw,
  Shield,
  SlidersHorizontal,
  Square,
  Video,
  Volume2,
  VolumeX,
  Film,
} from "lucide-react";
import { HostPreviewCard } from "@/components/HostPreviewCard";
import type {
  EgressMode,
  ScreencastStatus,
  SessionInfo,
  SourceMode,
  YtdlpBitrate,
  YtdlpPipeMode,
  YtdlpQuality,
} from "@/types";
import {
  buildFfmpegPipeCommand,
  buildRtmpUrl,
  formatBytes,
} from "@/utils";

interface BroadcastSourceTabProps {
  isRunning: boolean;
  isBusy: boolean;
  passphrase: string;
  onPassphraseChange: (val: string) => void;
  onGeneratePassphrase: () => void;
  egressMode: EgressMode;
  onEgressModeChange: (mode: EgressMode) => void;
  publicBaseUrl: string;
  onPublicBaseUrlChange: (url: string) => void;
  hlsSegmentTime: number;
  onHlsSegmentTimeChange: (sec: number) => void;
  hlsListSize: number;
  onHlsListSizeChange: (size: number) => void;
  sourceMode: SourceMode;
  onSourceModeChange: (mode: SourceMode) => void;
  rtmpPort: number;
  onRtmpPortChange: (port: number) => void;
  rtmpUsername: string;
  onRtmpUsernameChange: (username: string) => void;
  rtmpPassword: string;
  onRtmpPasswordChange: (password: string) => void;
  ytdlpUrl: string;
  onYtdlpUrlChange: (url: string) => void;
  ytdlpStartTime: string;
  onYtdlpStartTimeChange: (ts: string) => void;
  ytdlpQuality: YtdlpQuality;
  onYtdlpQualityChange: (q: YtdlpQuality) => void;
  ytdlpCustomFormat: string;
  onYtdlpCustomFormatChange: (fmt: string) => void;
  ytdlpPipeMode: YtdlpPipeMode;
  onYtdlpPipeModeChange: (mode: YtdlpPipeMode) => void;
  ytdlpBitrate: YtdlpBitrate;
  onYtdlpBitrateChange: (bitrate: YtdlpBitrate) => void;
  ytdlpExtraArgs: string;
  onYtdlpExtraArgsChange: (args: string) => void;
  session: SessionInfo | null;
  previewEnabled: boolean;
  onPreviewEnabledChange: (enabled: boolean) => void;
  screencastStream: MediaStream | null;
  screencastStatus: ScreencastStatus;
  onStartScreenCapture: () => void;
  onStopScreenCapture: () => void;
}

const SOURCE_CARDS: ReadonlyArray<{
  id: SourceMode;
  title: string;
  subtitle: string;
  icon: typeof Monitor;
}> = [
  {
    id: "screencast",
    title: "Screencast",
    subtitle: "Screen / Window / Tab via WebSocket",
    icon: Monitor,
  },
  {
    id: "rtmp",
    title: "Pipe-In (RTMP)",
    subtitle: "OBS Studio or FFmpeg local ingest",
    icon: Radio,
  },
  {
    id: "ytdlp",
    title: "yt-dlp Media Link",
    subtitle: "YouTube, Twitch, or direct media URL",
    icon: Film,
  },
];

export function BroadcastSourceTab({
  isRunning,
  isBusy,
  passphrase,
  onPassphraseChange,
  onGeneratePassphrase,
  egressMode,
  onEgressModeChange,
  publicBaseUrl,
  onPublicBaseUrlChange,
  hlsSegmentTime,
  onHlsSegmentTimeChange,
  hlsListSize,
  onHlsListSizeChange,
  sourceMode,
  onSourceModeChange,
  rtmpPort,
  onRtmpPortChange,
  rtmpUsername,
  onRtmpUsernameChange,
  rtmpPassword,
  onRtmpPasswordChange,
  ytdlpUrl,
  onYtdlpUrlChange,
  ytdlpStartTime,
  onYtdlpStartTimeChange,
  ytdlpQuality,
  onYtdlpQualityChange,
  ytdlpCustomFormat,
  onYtdlpCustomFormatChange,
  ytdlpPipeMode,
  onYtdlpPipeModeChange,
  ytdlpBitrate,
  onYtdlpBitrateChange,
  ytdlpExtraArgs,
  onYtdlpExtraArgsChange,
  session,
  previewEnabled,
  onPreviewEnabledChange,
  screencastStream,
  screencastStatus,
  onStartScreenCapture,
  onStopScreenCapture,
}: BroadcastSourceTabProps) {
  const [showPassphrase, setShowPassphrase] = useState(false);
  const [showRtmpPassword, setShowRtmpPassword] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const previewVideoRef = useRef<HTMLVideoElement | null>(null);
  const passphraseId = useId();
  const customUrlId = useId();
  const segTimeId = useId();
  const listSizeId = useId();
  const rtmpPortId = useId();
  const rtmpUserId = useId();
  const rtmpPassId = useId();
  const ytdlpUrlId = useId();
  const ytdlpStartId = useId();

  useEffect(() => {
    const videoEl = previewVideoRef.current;
    if (!videoEl) return;
    if (screencastStream) {
      videoEl.srcObject = screencastStream;
      void videoEl.play().catch(() => {
        // Autoplay policy is satisfied by muted attribute; ignore transient errors
      });
    } else {
      videoEl.srcObject = null;
    }
  }, [screencastStream]);

  const copyText = (key: string, value: string) => {
    if (!value) return;
    void navigator.clipboard?.writeText(value).then(() => {
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1800);
    });
  };

  const effectiveRtmpUrl =
    isRunning && session?.rtmpIngestUrl
      ? session.rtmpIngestUrl
      : buildRtmpUrl(rtmpPort, rtmpUsername, rtmpPassword);
  const ffmpegCommand = buildFfmpegPipeCommand(effectiveRtmpUrl);

  return (
    <div className="space-y-5">
      {/* Live Host Stream Preview (exact encrypted HLS output) */}
      {isRunning && session?.running && (
        <HostPreviewCard
          session={session}
          enabled={previewEnabled}
          onEnabledChange={onPreviewEnabledChange}
        />
      )}

      {/* Row 1: Security & Egress + HLS Tuning */}
      <div className="grid gap-4 lg:grid-cols-12">
        {/* Passphrase & Egress */}
        <section
          aria-labelledby="security-egress-heading"
          className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm lg:col-span-7"
        >
          <div className="mb-4 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400">
                <Shield className="h-4 w-4" aria-hidden="true" />
              </div>
              <div>
                <h2
                  id="security-egress-heading"
                  className="text-sm font-semibold text-foreground"
                >
                  Zero-Knowledge Key &amp; Egress
                </h2>
                <p className="text-xs text-muted-foreground">
                  AES-GCM + Ed25519 keys are derived from your passphrase
                </p>
              </div>
            </div>
            {isRunning && (
              <span className="rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium text-amber-300">
                Locked while live
              </span>
            )}
          </div>

          <div className="space-y-4">
            {/* Passphrase */}
            <div>
              <div className="mb-1.5 flex items-center justify-between">
                <label
                  htmlFor={passphraseId}
                  className="flex items-center gap-1.5 text-xs font-medium text-zinc-300"
                >
                  <KeyRound className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                  Stream Passphrase
                </label>
                <span className="text-[11px] text-muted-foreground">
                  {passphrase.length} chars
                </span>
              </div>
              <div className="flex gap-2">
                <div className="relative flex-1">
                  <input
                    id={passphraseId}
                    type={showPassphrase ? "text" : "password"}
                    value={passphrase}
                    onChange={(e) => onPassphraseChange(e.target.value)}
                    disabled={isRunning || isBusy}
                    placeholder="Enter or generate a 24-character passphrase"
                    autoComplete="off"
                    spellCheck={false}
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 pr-9 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  />
                  <button
                    type="button"
                    onClick={() => setShowPassphrase((v) => !v)}
                    aria-label={showPassphrase ? "Hide passphrase" : "Show passphrase"}
                    className="absolute inset-y-0 right-0 flex items-center px-2.5 text-zinc-400 transition hover:text-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500/50"
                  >
                    {showPassphrase ? (
                      <EyeOff className="h-4 w-4" aria-hidden="true" />
                    ) : (
                      <Eye className="h-4 w-4" aria-hidden="true" />
                    )}
                  </button>
                </div>
                <button
                  type="button"
                  onClick={onGeneratePassphrase}
                  disabled={isRunning || isBusy}
                  className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-lg border border-border bg-secondary px-3 text-xs font-medium text-secondary-foreground transition hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
                >
                  <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                  Generate
                </button>
              </div>
            </div>

            {/* Egress Mode */}
            <div>
              <span className="mb-1.5 block text-xs font-medium text-zinc-300">
                Egress Mode
              </span>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                <button
                  type="button"
                  disabled={isRunning || isBusy}
                  aria-pressed={egressMode === "p2p"}
                  onClick={() => onEgressModeChange("p2p")}
                  className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-left text-xs transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500/50 disabled:cursor-not-allowed disabled:opacity-60 ${
                    egressMode === "p2p"
                      ? "border-emerald-500/60 bg-emerald-500/12 text-emerald-200"
                      : "border-border bg-zinc-950/60 text-zinc-300 hover:bg-zinc-900"
                  }`}
                >
                  <Network className="h-4 w-4 shrink-0 text-emerald-400" aria-hidden="true" />
                  <div>
                    <div className="font-medium">Direct P2P (No Tunnel)</div>
                    <div className="text-[11px] text-muted-foreground">
                      WebRTC Peer #0 · zero 429s
                    </div>
                  </div>
                </button>
                <button
                  type="button"
                  disabled={isRunning || isBusy}
                  aria-pressed={egressMode === "quicktunnel"}
                  onClick={() => onEgressModeChange("quicktunnel")}
                  className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-left text-xs transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500/50 disabled:cursor-not-allowed disabled:opacity-60 ${
                    egressMode === "quicktunnel"
                      ? "border-emerald-500/60 bg-emerald-500/12 text-emerald-200"
                      : "border-border bg-zinc-950/60 text-zinc-300 hover:bg-zinc-900"
                  }`}
                >
                  <Globe className="h-4 w-4 shrink-0 text-amber-400" aria-hidden="true" />
                  <div>
                    <div className="font-medium">Cloudflare Tunnel</div>
                    <div className="text-[11px] text-muted-foreground">
                      Ephemeral HTTPS fallback
                    </div>
                  </div>
                </button>
                <button
                  type="button"
                  disabled={isRunning || isBusy}
                  aria-pressed={egressMode === "custom"}
                  onClick={() => onEgressModeChange("custom")}
                  className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-left text-xs transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500/50 disabled:cursor-not-allowed disabled:opacity-60 ${
                    egressMode === "custom"
                      ? "border-emerald-500/60 bg-emerald-500/12 text-emerald-200"
                      : "border-border bg-zinc-950/60 text-zinc-300 hover:bg-zinc-900"
                  }`}
                >
                  <Link2 className="h-4 w-4 shrink-0 text-sky-400" aria-hidden="true" />
                  <div>
                    <div className="font-medium">Custom URL</div>
                    <div className="text-[11px] text-muted-foreground">
                      Caddy / named tunnel
                    </div>
                  </div>
                </button>
              </div>
            </div>

            {egressMode === "custom" && (
              <div>
                <label
                  htmlFor={customUrlId}
                  className="mb-1.5 block text-xs font-medium text-zinc-300"
                >
                  Public Base URL
                </label>
                <input
                  id={customUrlId}
                  type="url"
                  value={publicBaseUrl}
                  onChange={(e) => onPublicBaseUrlChange(e.target.value)}
                  disabled={isRunning || isBusy}
                  placeholder="https://stream.example.com"
                  className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                />
              </div>
            )}
          </div>
        </section>

        {/* HLS Tuning */}
        <section
          aria-labelledby="hls-tuning-heading"
          className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm lg:col-span-5"
        >
          <div className="mb-4 flex items-center gap-2">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-800 text-zinc-300">
              <SlidersHorizontal className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <h2
                id="hls-tuning-heading"
                className="text-sm font-semibold text-foreground"
              >
                HLS Segment &amp; Buffer Tuning
              </h2>
              <p className="text-xs text-muted-foreground">
                Encrypted fMP4 segments stored in RAM disk
              </p>
            </div>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <div>
              <label
                htmlFor={segTimeId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Segment Size (sec)
              </label>
              <input
                id={segTimeId}
                type="number"
                min={2}
                max={30}
                step={1}
                value={hlsSegmentTime}
                onChange={(e) =>
                  onHlsSegmentTimeChange(Math.max(1, Number(e.target.value) || 10))
                }
                disabled={isRunning || isBusy}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
              />
              <p className="mt-1 text-[11px] text-muted-foreground">
                Default: 10s
              </p>
            </div>

            <div>
              <label
                htmlFor={listSizeId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Playlist Size (segments)
              </label>
              <input
                id={listSizeId}
                type="number"
                min={3}
                max={60}
                step={1}
                value={hlsListSize}
                onChange={(e) =>
                  onHlsListSizeChange(Math.max(3, Number(e.target.value) || 12))
                }
                disabled={isRunning || isBusy}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
              />
              <p className="mt-1 text-[11px] text-muted-foreground">
                Default: 12 (~{hlsSegmentTime * hlsListSize}s window)
              </p>
            </div>
          </div>

          <div className="mt-4 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs text-zinc-400">
            <div className="flex items-center justify-between">
              <span>Rolling DVR window</span>
              <span className="font-mono font-medium text-zinc-200">
                {hlsSegmentTime * hlsListSize} seconds
              </span>
            </div>
            <div className="mt-1 flex items-center justify-between">
              <span>Cipher</span>
              <span className="font-mono text-emerald-400">
                AES-128-GCM + Ed25519
              </span>
            </div>
          </div>
        </section>
      </div>

      {/* Row 2: Source Selector Cards */}
      <section aria-labelledby="source-selector-heading" className="space-y-4">
        <div className="flex items-center justify-between">
          <div>
            <h2
              id="source-selector-heading"
              className="text-sm font-semibold text-foreground"
            >
              Video Input Source
            </h2>
            <p className="text-xs text-muted-foreground">
              Choose how video &amp; audio feed into the local FFmpeg HLS packager
            </p>
          </div>
        </div>

        <div className="grid gap-3 sm:grid-cols-3">
          {SOURCE_CARDS.map((card) => {
            const Icon = card.icon;
            const selected = sourceMode === card.id;
            return (
              <button
                key={card.id}
                type="button"
                disabled={isRunning || isBusy}
                aria-pressed={selected}
                onClick={() => onSourceModeChange(card.id)}
                className={`group flex flex-col items-start rounded-xl border p-4 text-left transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-500/60 disabled:cursor-not-allowed disabled:opacity-65 ${
                  selected
                    ? "border-emerald-500/70 bg-emerald-500/10 shadow-[0_0_0_1px_rgba(16,185,129,0.2)]"
                    : "border-border/90 bg-card/75 hover:border-zinc-700 hover:bg-card"
                }`}
              >
                <div className="mb-2 flex w-full items-center justify-between">
                  <div
                    className={`flex h-9 w-9 items-center justify-center rounded-lg ${
                      selected
                        ? "bg-emerald-500/20 text-emerald-400"
                        : "bg-zinc-800/90 text-zinc-400 group-hover:text-zinc-200"
                    }`}
                  >
                    <Icon className="h-4 w-4" aria-hidden="true" />
                  </div>
                  {selected && (
                    <span className="rounded-full bg-emerald-500/20 px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wider text-emerald-300">
                      Selected
                    </span>
                  )}
                </div>
                <div className="text-sm font-semibold text-foreground">
                  {card.title}
                </div>
                <div className="mt-0.5 text-xs text-muted-foreground">
                  {card.subtitle}
                </div>
              </button>
            );
          })}
        </div>

        {/* Active Source Detail Panel */}
        <div className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm">
          {sourceMode === "screencast" && (
            <div className="grid gap-5 lg:grid-cols-12">
              <div className="space-y-3 lg:col-span-5">
                <div className="flex items-center gap-2">
                  <Monitor className="h-4 w-4 text-emerald-400" aria-hidden="true" />
                  <h3 className="text-sm font-semibold text-foreground">
                    Screencast (Screen / Window / Tab)
                  </h3>
                </div>
                <p className="text-xs leading-relaxed text-muted-foreground">
                  Captures display video (30 fps) and system/tab audio via{" "}
                  <code className="rounded bg-zinc-900 px-1 py-0.5 font-mono text-[11px] text-zinc-300">
                    getDisplayMedia
                  </code>
                  , then streams 1-second{" "}
                  <code className="rounded bg-zinc-900 px-1 py-0.5 font-mono text-[11px] text-zinc-300">
                    MediaRecorder
                  </code>{" "}
                  WebM binary chunks over a local WebSocket directly into Rust/FFmpeg.
                </p>

                <div className="flex flex-wrap items-center gap-2 pt-1">
                  {!screencastStream ? (
                    <button
                      type="button"
                      onClick={onStartScreenCapture}
                      disabled={isBusy}
                      className="inline-flex h-9 items-center gap-2 rounded-lg bg-emerald-600 px-3.5 text-xs font-medium text-white transition hover:bg-emerald-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-emerald-400 disabled:opacity-50"
                    >
                      <Video className="h-3.5 w-3.5" aria-hidden="true" />
                      Select Screen / Window
                    </button>
                  ) : (
                    <>
                      <button
                        type="button"
                        onClick={onStartScreenCapture}
                        disabled={isRunning || isBusy}
                        className="inline-flex h-9 items-center gap-1.5 rounded-lg border border-border bg-secondary px-3 text-xs font-medium text-secondary-foreground transition hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
                      >
                        <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
                        Change Source
                      </button>
                      <button
                        type="button"
                        onClick={onStopScreenCapture}
                        disabled={isBusy}
                        className="inline-flex h-9 items-center gap-1.5 rounded-lg border border-red-500/40 bg-red-500/15 px-3 text-xs font-medium text-red-300 transition hover:bg-red-500/25 disabled:opacity-50"
                      >
                        <Square className="h-3.5 w-3.5" aria-hidden="true" />
                        {isRunning ? "Stop Capture & Broadcast" : "Release Capture"}
                      </button>
                    </>
                  )}
                </div>

                {/* Telemetry status box */}
                <div className="space-y-1.5 rounded-lg border border-border/80 bg-zinc-950/70 p-3 text-xs">
                  <div className="flex items-center justify-between">
                    <span className="text-muted-foreground">Capture</span>
                    <span
                      className={`font-medium ${
                        screencastStatus.hasStream
                          ? "text-emerald-400"
                          : "text-zinc-400"
                      }`}
                    >
                      {screencastStatus.hasStream
                        ? screencastStatus.trackLabel || "Active"
                        : "Not captured"}
                    </span>
                  </div>
                  <div className="flex items-center justify-between">
                    <span className="text-muted-foreground">Audio Track</span>
                    <span className="inline-flex items-center gap-1 text-zinc-300">
                      {screencastStatus.hasAudio ? (
                        <>
                          <Volume2 className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                          Included
                        </>
                      ) : (
                        <>
                          <VolumeX className="h-3.5 w-3.5 text-zinc-500" aria-hidden="true" />
                          None
                        </>
                      )}
                    </span>
                  </div>
                  <div className="flex items-center justify-between">
                    <span className="text-muted-foreground">WebSocket Pipe</span>
                    <span className="font-mono text-zinc-200">
                      {screencastStatus.wsState}
                      {screencastStatus.wsState === "streaming" &&
                        ` (${screencastStatus.chunksSent} chunks · ${formatBytes(screencastStatus.bytesSent)})`}
                    </span>
                  </div>
                  {screencastStatus.mimeType && (
                    <div className="flex items-center justify-between">
                      <span className="text-muted-foreground">Codec</span>
                      <span className="font-mono text-[11px] text-zinc-300">
                        {screencastStatus.mimeType}
                      </span>
                    </div>
                  )}
                  {screencastStatus.error && (
                    <div className="mt-1 rounded border border-red-500/30 bg-red-500/10 px-2 py-1 text-[11px] text-red-300">
                      {screencastStatus.error}
                    </div>
                  )}
                </div>
              </div>

              <div className="lg:col-span-7">
                <div className="relative aspect-video w-full overflow-hidden rounded-lg border border-border bg-zinc-950">
                  {screencastStream ? (
                    <video
                      ref={previewVideoRef}
                      muted
                      autoPlay
                      playsInline
                      aria-label="Live screencast preview"
                      className="h-full w-full object-contain"
                    />
                  ) : (
                    <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center">
                      <Monitor className="h-10 w-10 text-zinc-700" aria-hidden="true" />
                      <p className="text-xs font-medium text-zinc-400">
                        No screen or window captured yet
                      </p>
                      <p className="max-w-xs text-[11px] text-zinc-500">
                        Click &ldquo;Select Screen / Window&rdquo; above, or click{" "}
                        <span className="text-emerald-400">Start Broadcast</span> to
                        pick a screen right before going live.
                      </p>
                    </div>
                  )}
                  {screencastStream && (
                    <div className="pointer-events-none absolute top-2.5 left-2.5 flex items-center gap-1.5 rounded-md bg-zinc-950/80 px-2 py-1 text-[11px] font-medium text-zinc-200 backdrop-blur-sm">
                      <span
                        className={`h-2 w-2 rounded-full ${
                          screencastStatus.wsState === "streaming"
                            ? "animate-pulse bg-emerald-400"
                            : "bg-sky-400"
                        }`}
                      />
                      {screencastStatus.wsState === "streaming"
                        ? "Piping to FFmpeg"
                        : "Local Preview (Muted)"}
                    </div>
                  )}
                </div>
              </div>
            </div>
          )}

          {sourceMode === "rtmp" && (
            <div className="space-y-4">
              <div className="flex items-center gap-2">
                <Radio className="h-4 w-4 text-emerald-400" aria-hidden="true" />
                <h3 className="text-sm font-semibold text-foreground">
                  Pipe-In (OBS Studio / FFmpeg RTMP Ingest)
                </h3>
              </div>

              <div className="grid gap-3 sm:grid-cols-3">
                <div>
                  <label
                    htmlFor={rtmpPortId}
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Local RTMP Port
                  </label>
                  <input
                    id={rtmpPortId}
                    type="number"
                    min={1024}
                    max={65535}
                    value={rtmpPort}
                    onChange={(e) =>
                      onRtmpPortChange(Number(e.target.value) || 11935)
                    }
                    disabled={isRunning || isBusy}
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  />
                </div>
                <div>
                  <label
                    htmlFor={rtmpUserId}
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Username (optional)
                  </label>
                  <input
                    id={rtmpUserId}
                    type="text"
                    value={rtmpUsername}
                    onChange={(e) => onRtmpUsernameChange(e.target.value)}
                    disabled={isRunning || isBusy}
                    placeholder="stream"
                    autoComplete="off"
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  />
                </div>
                <div>
                  <label
                    htmlFor={rtmpPassId}
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Password (optional)
                  </label>
                  <div className="relative">
                    <input
                      id={rtmpPassId}
                      type={showRtmpPassword ? "text" : "password"}
                      value={rtmpPassword}
                      onChange={(e) => onRtmpPasswordChange(e.target.value)}
                      disabled={isRunning || isBusy}
                      placeholder="Optional ingest secret"
                      autoComplete="off"
                      className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 pr-9 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                    />
                    <button
                      type="button"
                      onClick={() => setShowRtmpPassword((v) => !v)}
                      aria-label={
                        showRtmpPassword ? "Hide RTMP password" : "Show RTMP password"
                      }
                      className="absolute inset-y-0 right-0 flex items-center px-2.5 text-zinc-400 hover:text-zinc-100"
                    >
                      {showRtmpPassword ? (
                        <EyeOff className="h-4 w-4" aria-hidden="true" />
                      ) : (
                        <Eye className="h-4 w-4" aria-hidden="true" />
                      )}
                    </button>
                  </div>
                </div>
              </div>

              <div className="space-y-3 rounded-lg border border-border/80 bg-zinc-950/70 p-3.5">
                <div>
                  <div className="mb-1 flex items-center justify-between text-xs">
                    <span className="font-medium text-zinc-300">
                      OBS / RTMP Ingest URL
                    </span>
                    <button
                      type="button"
                      onClick={() => copyText("rtmpUrl", effectiveRtmpUrl)}
                      className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] font-medium text-emerald-400 transition hover:bg-emerald-500/15"
                    >
                      {copiedKey === "rtmpUrl" ? (
                        <>
                          <Check className="h-3 w-3" aria-hidden="true" />
                          Copied
                        </>
                      ) : (
                        <>
                          <Copy className="h-3 w-3" aria-hidden="true" />
                          Copy URL
                        </>
                      )}
                    </button>
                  </div>
                  <code className="block overflow-x-auto rounded border border-border/60 bg-zinc-900/90 px-3 py-2 font-mono text-xs text-emerald-300">
                    {effectiveRtmpUrl}
                  </code>
                </div>

                <div>
                  <div className="mb-1 flex items-center justify-between text-xs">
                    <span className="font-medium text-zinc-300">
                      FFmpeg Pipe One-Liner
                    </span>
                    <button
                      type="button"
                      onClick={() => copyText("ffmpegCmd", ffmpegCommand)}
                      className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] font-medium text-emerald-400 transition hover:bg-emerald-500/15"
                    >
                      {copiedKey === "ffmpegCmd" ? (
                        <>
                          <Check className="h-3 w-3" aria-hidden="true" />
                          Copied
                        </>
                      ) : (
                        <>
                          <Copy className="h-3 w-3" aria-hidden="true" />
                          Copy Command
                        </>
                      )}
                    </button>
                  </div>
                  <code className="block overflow-x-auto whitespace-nowrap rounded border border-border/60 bg-zinc-900/90 px-3 py-2 font-mono text-xs text-zinc-200">
                    {ffmpegCommand}
                  </code>
                </div>
              </div>
            </div>
          )}

          {sourceMode === "ytdlp" && (
            <div className="space-y-4">
              <div className="flex items-center gap-2">
                <Film className="h-4 w-4 text-emerald-400" aria-hidden="true" />
                <h3 className="text-sm font-semibold text-foreground">
                  yt-dlp Media Link Relay
                </h3>
              </div>
              <p className="text-xs text-muted-foreground">
                Restreams any YouTube, Twitch, or yt-dlp supported URL directly into
                your encrypted HLS swarm. You can also switch URLs live from the
                Terminal tab via{" "}
                <code className="rounded bg-zinc-900 px-1 py-0.5 font-mono text-[11px] text-zinc-300">
                  yt &lt;url&gt; [start]
                </code>
                .
              </p>

              <div className="grid gap-3 sm:grid-cols-12">
                <div className="sm:col-span-8">
                  <label
                    htmlFor={ytdlpUrlId}
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Media / Stream URL
                  </label>
                  <input
                    id={ytdlpUrlId}
                    type="url"
                    value={ytdlpUrl}
                    onChange={(e) => onYtdlpUrlChange(e.target.value)}
                    disabled={isRunning || isBusy}
                    placeholder="https://www.youtube.com/watch?v=..."
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  />
                </div>
                <div className="sm:col-span-4">
                  <label
                    htmlFor={ytdlpStartId}
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Start Timestamp (optional)
                  </label>
                  <input
                    id={ytdlpStartId}
                    type="text"
                    value={ytdlpStartTime}
                    onChange={(e) => onYtdlpStartTimeChange(e.target.value)}
                    disabled={isRunning || isBusy}
                    placeholder="4688 or 1:18:08"
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  />
                </div>
              </div>

              {/* Quality, Pipe Mode & Output Bitrate */}
              <div className="grid gap-3 sm:grid-cols-3">
                <div>
                  <label
                    htmlFor="ytdlp-quality"
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Max Resolution / Format
                  </label>
                  <select
                    id="ytdlp-quality"
                    value={ytdlpQuality}
                    onChange={(e) =>
                      onYtdlpQualityChange(e.target.value as YtdlpQuality)
                    }
                    disabled={isRunning || isBusy}
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-2.5 text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    <option value="360p">360p (Low bandwidth)</option>
                    <option value="480p">480p (SD)</option>
                    <option value="720p">720p (HD · Recommended)</option>
                    <option value="1080p">1080p (Full HD)</option>
                    <option value="1440p">1440p (2K)</option>
                    <option value="best">Best Available</option>
                    <option value="custom">Custom -f selector…</option>
                  </select>
                </div>

                <div>
                  <label
                    htmlFor="ytdlp-pipe-mode"
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Piping Method
                  </label>
                  <select
                    id="ytdlp-pipe-mode"
                    value={ytdlpPipeMode}
                    onChange={(e) =>
                      onYtdlpPipeModeChange(e.target.value as YtdlpPipeMode)
                    }
                    disabled={isRunning || isBusy}
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-2.5 text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    <option value="dual-pipe">Dual-Pipe HD (bv* + ba, zero 403)</option>
                    <option value="single-pipe">Single-Pipe Fast (b via stdin)</option>
                    <option value="direct-url">Direct URL (yt-dlp -g)</option>
                  </select>
                </div>

                <div>
                  <label
                    htmlFor="ytdlp-bitrate"
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    FFmpeg Video Bitrate
                  </label>
                  <select
                    id="ytdlp-bitrate"
                    value={ytdlpBitrate}
                    onChange={(e) =>
                      onYtdlpBitrateChange(e.target.value as YtdlpBitrate)
                    }
                    disabled={isRunning || isBusy}
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-2.5 text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    <option value="1000k">1 Mbps (Light)</option>
                    <option value="2000k">2 Mbps (Balanced · Default)</option>
                    <option value="3500k">3.5 Mbps (Crisp 720p/1080p)</option>
                    <option value="5000k">5 Mbps (High 1080p)</option>
                    <option value="8000k">8 Mbps (Ultra / 1440p)</option>
                    <option value="copy">Stream Copy (-c copy, zero CPU)</option>
                  </select>
                </div>
              </div>

              <div className="grid gap-3 sm:grid-cols-12">
                {ytdlpQuality === "custom" && (
                  <div className="sm:col-span-5">
                    <label
                      htmlFor="ytdlp-custom-fmt"
                      className="mb-1.5 block text-xs font-medium text-zinc-300"
                    >
                      Custom yt-dlp Format (<code className="font-mono">-f</code>)
                    </label>
                    <input
                      id="ytdlp-custom-fmt"
                      type="text"
                      value={ytdlpCustomFormat}
                      onChange={(e) => onYtdlpCustomFormatChange(e.target.value)}
                      disabled={isRunning || isBusy}
                      placeholder="bv*[height<=1080][ext=webm]/b"
                      className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                    />
                  </div>
                )}

                <div className={ytdlpQuality === "custom" ? "sm:col-span-7" : "sm:col-span-12"}>
                  <label
                    htmlFor="ytdlp-extra-args"
                    className="mb-1.5 block text-xs font-medium text-zinc-300"
                  >
                    Extra yt-dlp Flags (optional)
                  </label>
                  <input
                    id="ytdlp-extra-args"
                    type="text"
                    value={ytdlpExtraArgs}
                    onChange={(e) => onYtdlpExtraArgsChange(e.target.value)}
                    disabled={isRunning || isBusy}
                    placeholder="--cookies-from-browser firefox --live-from-start"
                    className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
                  />
                </div>
              </div>

              <p className="text-[11px] text-muted-foreground">
                {ytdlpPipeMode === "dual-pipe"
                  ? "Dual-Pipe HD runs separate video + audio yt-dlp pipes over localhost TCP sockets into FFmpeg — unlocks true 720p/1080p/1440p on YouTube with zero 403s and zero disk writes."
                  : ytdlpPipeMode === "single-pipe"
                    ? "Single-Pipe Fast streams a single pre-muxed format via stdin — fastest startup for Twitch, live streams, and direct hosts (YouTube pre-muxed streams cap at 360p)."
                    : "Direct URL resolves the media link with yt-dlp -g and hands it to FFmpeg — best for direct MP4/HLS servers that don't enforce session-bound 403s."}
              </p>
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
