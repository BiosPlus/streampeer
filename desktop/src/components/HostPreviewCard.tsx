import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Hls from "hls.js";
import {
  Activity,
  AlertCircle,
  Eye,
  EyeOff,
  Loader2,
  Lock,
  Radio,
  RefreshCw,
  Tv,
  Volume2,
  VolumeX,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Slider } from "@/components/ui/slider";
import {
  createLocalKeyLoaderClass,
  decodeBase64Key,
  type LoaderConstructor,
} from "@/player/localKeyLoader";
import type { SessionInfo } from "@/types";
import { isTauriRuntime } from "@/utils";

type PreviewState =
  | "waiting"
  | "playing"
  | "reconnecting"
  | "error"
  | "unsupported";

interface PreviewTelemetry {
  width: number;
  height: number;
  fps: number | null;
  latencySec: number | null;
  segmentDurationSec: number | null;
  bitrateBps: number | null;
}

const INITIAL_TELEMETRY: PreviewTelemetry = {
  width: 0,
  height: 0,
  fps: null,
  latencySec: null,
  segmentDurationSec: null,
  bitrateBps: null,
};

function formatBitrate(bps: number | null): string {
  if (bps === null || !Number.isFinite(bps) || bps <= 0) return "—";
  if (bps >= 1_000_000) {
    return `${(bps / 1_000_000).toFixed(2)} Mbps`;
  }
  return `${Math.round(bps / 1000)} kbps`;
}

export interface HostPreviewCardProps {
  session: SessionInfo;
  enabled: boolean;
  onEnabledChange: (enabled: boolean) => void;
}

export function HostPreviewCard({
  session,
  enabled,
  onEnabledChange,
}: HostPreviewCardProps) {
  const [playerState, setPlayerState] = useState<PreviewState>("waiting");
  const [errorDetail, setErrorDetail] = useState<string | null>(null);
  const [isMuted, setIsMuted] = useState(true);
  const [volume, setVolume] = useState(0.7);
  const [showOverlay, setShowOverlay] = useState(true);
  const [telemetry, setTelemetry] =
    useState<PreviewTelemetry>(INITIAL_TELEMETRY);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const hlsRef = useRef<Hls | null>(null);
  const keyBytesRef = useRef<Uint8Array | null>(null);
  const retryTimerRef = useRef<number | null>(null);
  const statsTimerRef = useRef<number | null>(null);
  const hasStartedPlayingRef = useRef(false);
  const lastFragStatsRef = useRef<{
    durationSec: number | null;
    bitrateBps: number | null;
  }>({ durationSec: null, bitrateBps: null });
  const prevFrameSampleRef = useRef<{
    frames: number;
    timeMs: number;
  } | null>(null);

  const teardownPlayer = useCallback(() => {
    if (retryTimerRef.current !== null) {
      window.clearTimeout(retryTimerRef.current);
      retryTimerRef.current = null;
    }
    if (statsTimerRef.current !== null) {
      window.clearInterval(statsTimerRef.current);
      statsTimerRef.current = null;
    }

    const hls = hlsRef.current;
    hlsRef.current = null;
    if (hls) {
      try {
        hls.destroy();
      } catch {
        // Ignore teardown errors
      }
    }

    const video = videoRef.current;
    if (video) {
      try {
        video.pause();
        video.removeAttribute("src");
        video.load();
      } catch {
        // Ignore media reset errors
      }
    }

    if (keyBytesRef.current) {
      keyBytesRef.current.fill(0);
      keyBytesRef.current = null;
    }

    hasStartedPlayingRef.current = false;
    lastFragStatsRef.current = { durationSec: null, bitrateBps: null };
    prevFrameSampleRef.current = null;
    setTelemetry(INITIAL_TELEMETRY);
  }, []);

  // Keep <video> mute and volume in sync with UI state
  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    video.muted = isMuted;
    video.volume = volume;
  }, [isMuted, volume, enabled]);

  // Manage hls.js + in-memory AES-128 key lifecycle
  useEffect(() => {
    if (!enabled || !session.running) {
      teardownPlayer();
      setPlayerState("waiting");
      setErrorDetail(null);
      return;
    }

    if (!Hls.isSupported()) {
      setPlayerState("unsupported");
      setErrorDetail("MediaSource Extensions (HLS.js) are not supported in this webview.");
      return;
    }

    let cancelled = false;
    setPlayerState("waiting");
    setErrorDetail(null);
    hasStartedPlayingRef.current = false;

    const manifestUrl = `${session.localOriginUrl.replace(/\/+$/, "")}/stream.m3u8`;

    const init = async () => {
      if (!isTauriRuntime()) {
        if (!cancelled) {
          setPlayerState("error");
          setErrorDetail("Tauri IPC is required to fetch the in-memory AES-128 preview key.");
        }
        return;
      }

      let keyB64: string | null = null;
      try {
        keyB64 = await invoke<string | null>("get_preview_key");
      } catch (err) {
        if (!cancelled) {
          setPlayerState("error");
          setErrorDetail(
            err instanceof Error ? err.message : "Failed to fetch preview decryption key."
          );
        }
        return;
      }

      if (cancelled) return;

      const decodedKey = keyB64 ? decodeBase64Key(keyB64) : null;
      if (!decodedKey) {
        setPlayerState("error");
        setErrorDetail("Active session AES-128 media key is unavailable.");
        return;
      }

      // Zero any previous key before storing the new one
      if (keyBytesRef.current) {
        keyBytesRef.current.fill(0);
      }
      keyBytesRef.current = decodedKey;

      const video = videoRef.current;
      if (!video) return;

      const BaseLoader = Hls.DefaultConfig.loader as unknown as LoaderConstructor;
      const LocalKeyLoader = createLocalKeyLoaderClass(
        BaseLoader,
        () => keyBytesRef.current
      );

      const hls = new Hls({
        loader: LocalKeyLoader as unknown as typeof Hls.DefaultConfig.loader,
        enableWorker: true,
        lowLatencyMode: false,
        liveSyncDurationCount: 2,
        liveMaxLatencyDurationCount: 6,
        backBufferLength: 30,
      });

      hlsRef.current = hls;

      const scheduleManifestRetry = (delayMs: number) => {
        if (cancelled) return;
        if (retryTimerRef.current !== null) {
          window.clearTimeout(retryTimerRef.current);
        }
        retryTimerRef.current = window.setTimeout(() => {
          retryTimerRef.current = null;
          if (cancelled || hlsRef.current !== hls) return;
          hls.loadSource(manifestUrl);
        }, delayMs);
      };

      hls.on(Hls.Events.MANIFEST_PARSED, () => {
        if (cancelled) return;
        void video.play().catch(() => {
          // Autoplay is allowed when muted; ignore transient interruptions
        });
      });

      hls.on(Hls.Events.FRAG_LOADED, (_event, data) => {
        if (cancelled) return;
        const dur = data.frag.duration;
        const loaded = data.frag.stats?.loaded ?? 0;
        const measuredBps =
          Number.isFinite(dur) && dur > 0 && loaded > 0
            ? (loaded * 8) / dur
            : null;
        lastFragStatsRef.current = {
          durationSec: Number.isFinite(dur) && dur > 0 ? dur : null,
          bitrateBps: measuredBps,
        };
      });

      hls.on(Hls.Events.FRAG_BUFFERED, () => {
        if (cancelled) return;
        hasStartedPlayingRef.current = true;
        setPlayerState("playing");
        setErrorDetail(null);
      });

      hls.on(Hls.Events.ERROR, (_event, data) => {
        if (cancelled) return;

        // Before FFmpeg flushes the first segment (~10-15s), stream.m3u8 returns 404.
        // Treat this as an expected waiting state and retry cleanly every 2s.
        if (
          data.details === Hls.ErrorDetails.MANIFEST_LOAD_ERROR ||
          data.details === Hls.ErrorDetails.MANIFEST_LOAD_TIMEOUT ||
          data.details === Hls.ErrorDetails.LEVEL_LOAD_ERROR ||
          data.details === Hls.ErrorDetails.LEVEL_EMPTY_ERROR
        ) {
          setPlayerState(
            hasStartedPlayingRef.current ? "reconnecting" : "waiting"
          );
          scheduleManifestRetry(2000);
          return;
        }

        if (data.fatal) {
          if (data.type === Hls.ErrorTypes.NETWORK_ERROR) {
            setPlayerState(
              hasStartedPlayingRef.current ? "reconnecting" : "waiting"
            );
            scheduleManifestRetry(2000);
          } else if (data.type === Hls.ErrorTypes.MEDIA_ERROR) {
            hls.recoverMediaError();
          } else {
            setPlayerState("error");
            setErrorDetail(`HLS playback error: ${data.details}`);
          }
        }
      });

      const handleVideoPlaying = () => {
        if (cancelled) return;
        hasStartedPlayingRef.current = true;
        setPlayerState("playing");
        setErrorDetail(null);
      };

      video.addEventListener("playing", handleVideoPlaying);
      hls.attachMedia(video);
      hls.loadSource(manifestUrl);

      // Sample live resolution, FPS, latency, and bitrate once per second
      statsTimerRef.current = window.setInterval(() => {
        if (cancelled) return;
        const v = videoRef.current;
        const activeHls = hlsRef.current;
        if (!v || !activeHls) return;

        const nowMs = performance.now();
        let fps: number | null = null;
        if (typeof v.getVideoPlaybackQuality === "function") {
          const quality = v.getVideoPlaybackQuality();
          const prev = prevFrameSampleRef.current;
          if (prev && nowMs > prev.timeMs) {
            const deltaFrames = quality.totalVideoFrames - prev.frames;
            const deltaSec = (nowMs - prev.timeMs) / 1000;
            if (deltaFrames >= 0 && deltaSec > 0.2) {
              fps = Math.round(deltaFrames / deltaSec);
            }
          }
          prevFrameSampleRef.current = {
            frames: quality.totalVideoFrames,
            timeMs: nowMs,
          };
        }

        const level =
          activeHls.currentLevel >= 0
            ? activeHls.levels[activeHls.currentLevel]
            : activeHls.levels[0];
        if (fps === null && level?.frameRate && level.frameRate > 0) {
          fps = Math.round(level.frameRate);
        }

        const latencySec =
          Number.isFinite(activeHls.latency) && activeHls.latency >= 0
            ? activeHls.latency
            : null;
        const bitrateBps =
          lastFragStatsRef.current.bitrateBps ??
          (Number.isFinite(activeHls.bandwidthEstimate) &&
          activeHls.bandwidthEstimate > 0
            ? activeHls.bandwidthEstimate
            : null);

        setTelemetry({
          width: v.videoWidth || level?.width || 0,
          height: v.videoHeight || level?.height || 0,
          fps,
          latencySec,
          segmentDurationSec: lastFragStatsRef.current.durationSec,
          bitrateBps,
        });
      }, 1000);

      // Ensure listener is detached when this effect cleans up
      return () => {
        video.removeEventListener("playing", handleVideoPlaying);
      };
    };

    let detachListeners: (() => void) | undefined;
    void init().then((cleanupFn) => {
      if (cancelled) {
        cleanupFn?.();
      } else {
        detachListeners = cleanupFn;
      }
    });

    return () => {
      cancelled = true;
      detachListeners?.();
      teardownPlayer();
    };
  }, [enabled, session.localOriginUrl, session.running, session.swarmId, teardownPlayer]);

  const handleJumpToLive = () => {
    const hls = hlsRef.current;
    const video = videoRef.current;
    if (!hls || !video) return;
    if (
      hls.liveSyncPosition !== null &&
      Number.isFinite(hls.liveSyncPosition)
    ) {
      video.currentTime = hls.liveSyncPosition;
      void video.play().catch(() => {});
    }
  };

  const handleToggleMute = () => {
    setIsMuted((prev) => !prev);
  };

  const resolutionLabel =
    telemetry.width > 0 && telemetry.height > 0
      ? `${telemetry.width}×${telemetry.height}`
      : "—";

  return (
    <Card
      aria-labelledby="host-preview-heading"
      className="gap-0 border-border/90 bg-card/85 p-4"
    >
      {/* Header Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <div className="flex flex-wrap items-center gap-2.5">
          <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400">
            <Tv className="h-4 w-4" aria-hidden="true" />
          </div>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h2
                id="host-preview-heading"
                className="text-sm font-semibold text-foreground"
              >
                Host Stream Preview
              </h2>

              {!enabled ? (
                <Badge
                  variant="secondary"
                  className="rounded-full border-zinc-700 bg-zinc-800/80 text-[10px] font-semibold uppercase tracking-wider text-zinc-400"
                >
                  Preview Off · 0% Decode
                </Badge>
              ) : playerState === "playing" ? (
                <Badge
                  variant="outline"
                  className="gap-1.5 rounded-full border-emerald-500/30 bg-emerald-500/15 text-[10px] font-semibold uppercase tracking-wider text-emerald-400"
                >
                  <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-emerald-400" />
                  Live Encrypted HLS
                </Badge>
              ) : playerState === "error" || playerState === "unsupported" ? (
                <Badge
                  variant="destructive"
                  className="rounded-full text-[10px] font-semibold uppercase tracking-wider"
                >
                  Error
                </Badge>
              ) : (
                <Badge
                  variant="outline"
                  className="gap-1.5 rounded-full border-amber-500/30 bg-amber-500/15 text-[10px] font-semibold uppercase tracking-wider text-amber-400"
                >
                  <Loader2 className="size-2.5 animate-spin" aria-hidden="true" />
                  {playerState === "reconnecting"
                    ? "Reconnecting"
                    : "Waiting for Segment"}
                </Badge>
              )}

              <Badge
                variant="outline"
                className="hidden border-border/80 bg-zinc-950/70 px-1.5 font-mono text-[10px] text-zinc-400 sm:inline-flex"
              >
                <Lock className="size-2.5 text-emerald-400" aria-hidden="true" />
                AES-128 · {session.sourceMode}
              </Badge>
            </div>
            <p className="text-[11px] text-muted-foreground">
              Direct local loopback playback of the exact FFmpeg-encoded HLS output viewers receive
            </p>
          </div>
        </div>

        {/* Controls */}
        <div className="flex flex-wrap items-center gap-2">
          {enabled && (
            <>
              {/* Mute / Unmute + Volume */}
              <div className="flex items-center gap-2 rounded-lg border border-border/80 bg-zinc-950/70 px-2 py-1">
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  onClick={handleToggleMute}
                  aria-label={isMuted ? "Unmute preview audio" : "Mute preview audio"}
                  aria-pressed={!isMuted}
                  title={
                    isMuted
                      ? "Preview is muted by default to avoid audio feedback. Click to unmute."
                      : "Click to mute preview audio"
                  }
                  className={`h-6 px-1.5 text-[11px] ${
                    isMuted
                      ? "text-zinc-400 hover:text-zinc-200"
                      : "text-emerald-300 hover:text-emerald-200"
                  }`}
                >
                  {isMuted ? (
                    <VolumeX className="size-3.5" aria-hidden="true" />
                  ) : (
                    <Volume2 className="size-3.5" aria-hidden="true" />
                  )}
                  <span>{isMuted ? "Muted" : "Audio On"}</span>
                </Button>
                <Slider
                  min={0}
                  max={1}
                  step={0.05}
                  value={[isMuted ? 0 : volume]}
                  onValueChange={(vals) => {
                    const next = vals[0];
                    if (next === undefined) return;
                    setVolume(next);
                    if (next > 0 && isMuted) setIsMuted(false);
                    if (next === 0 && !isMuted) setIsMuted(true);
                  }}
                  aria-label="Preview volume"
                  className="w-16"
                />
              </div>

              {/* Overlay Stats Toggle */}
              <Button
                type="button"
                size="sm"
                variant={showOverlay ? "outline" : "secondary"}
                onClick={() => setShowOverlay((v) => !v)}
                aria-pressed={showOverlay}
                className={
                  showOverlay
                    ? "border-emerald-500/40 bg-emerald-500/12 text-emerald-300 hover:bg-emerald-500/20 hover:text-emerald-200"
                    : "border border-border text-zinc-400 hover:text-zinc-200"
                }
              >
                <Activity className="size-3.5" aria-hidden="true" />
                Stats
              </Button>
            </>
          )}

          {/* Enable / Disable Preview Toggle */}
          <Button
            type="button"
            size="sm"
            variant={enabled ? "secondary" : "default"}
            onClick={() => onEnabledChange(!enabled)}
            aria-pressed={enabled}
            className={
              enabled
                ? "border border-border"
                : "bg-emerald-600 text-white hover:bg-emerald-500"
            }
          >
            {enabled ? (
              <>
                <EyeOff className="size-3.5" aria-hidden="true" />
                Disable Preview
              </>
            ) : (
              <>
                <Eye className="size-3.5" aria-hidden="true" />
                Enable Preview
              </>
            )}
          </Button>
        </div>
      </div>

      {/* Video Player Viewport */}
      {enabled && (
        <div className="mt-3">
          <div className="relative aspect-video w-full overflow-hidden rounded-lg border border-border bg-zinc-950">
            <video
              ref={videoRef}
              muted={isMuted}
              autoPlay
              playsInline
              aria-label="Live encrypted HLS host stream preview"
              className="h-full w-full object-contain"
            />

            {/* Waiting / Reconnecting Overlay */}
            {(playerState === "waiting" || playerState === "reconnecting") && (
              <div className="absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-zinc-950/85 p-6 text-center backdrop-blur-[2px]">
                <Loader2
                  className="h-7 w-7 animate-spin text-emerald-400"
                  aria-hidden="true"
                />
                <div className="space-y-1">
                  <p className="text-xs font-semibold text-zinc-200">
                    {playerState === "reconnecting"
                      ? "Reconnecting to local HLS origin…"
                      : "Waiting for FFmpeg to flush the first encrypted segment…"}
                  </p>
                  <p className="max-w-md text-[11px] text-zinc-400">
                    First playback typically appears within 10–15 seconds once{" "}
                    <code className="rounded bg-zinc-900 px-1 py-0.5 font-mono text-[10px] text-zinc-300">
                      stream.m3u8
                    </code>{" "}
                    is written to RAM disk.
                  </p>
                </div>
              </div>
            )}

            {/* Error / Unsupported Overlay */}
            {(playerState === "error" || playerState === "unsupported") && (
              <div className="absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-zinc-950/90 p-6 text-center">
                <AlertCircle
                  className="h-7 w-7 text-red-400"
                  aria-hidden="true"
                />
                <p className="max-w-md text-xs font-medium text-red-200">
                  {errorDetail ?? "Unable to start local HLS preview."}
                </p>
                {playerState === "error" && (
                  <Button
                    type="button"
                    size="xs"
                    variant="secondary"
                    onClick={() => {
                      onEnabledChange(false);
                      window.setTimeout(() => onEnabledChange(true), 50);
                    }}
                    className="border border-border"
                  >
                    <RefreshCw className="size-3" aria-hidden="true" />
                    Retry Preview
                  </Button>
                )}
              </div>
            )}

            {/* Live Overlay Telemetry */}
            {showOverlay && playerState === "playing" && (
              <div className="pointer-events-none absolute inset-x-2.5 top-2.5 flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5 rounded-md border border-white/10 bg-zinc-950/80 px-2.5 py-1 font-mono text-[11px] tabular-nums text-zinc-200 backdrop-blur-md">
                  <span className="inline-flex items-center gap-1 font-semibold text-emerald-300">
                    <Radio className="h-3 w-3" aria-hidden="true" />
                    LIVE
                  </span>
                  <span className="text-zinc-600">|</span>
                  <span title="Decoded video resolution">{resolutionLabel}</span>
                  <span className="text-zinc-600">|</span>
                  <span title="Decoded frame rate">
                    {telemetry.fps !== null ? `${telemetry.fps} fps` : "— fps"}
                  </span>
                  <span className="text-zinc-600">|</span>
                  <span title="Estimated stream bitrate">
                    {formatBitrate(telemetry.bitrateBps)}
                  </span>
                  <span className="text-zinc-600">|</span>
                  <span title="Live edge latency / segment duration">
                    {telemetry.latencySec !== null
                      ? `${telemetry.latencySec.toFixed(1)}s edge`
                      : "— edge"}
                    {telemetry.segmentDurationSec !== null
                      ? ` (${telemetry.segmentDurationSec.toFixed(0)}s seg)`
                      : ""}
                  </span>
                </div>

                {telemetry.latencySec !== null && telemetry.latencySec > 25 && (
                  <Button
                    type="button"
                    size="xs"
                    onClick={handleJumpToLive}
                    className="pointer-events-auto h-6 border border-emerald-500/40 bg-emerald-600/90 text-[10px] font-semibold text-white shadow-sm hover:bg-emerald-500"
                  >
                    Jump to Live Edge
                  </Button>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </Card>
  );
}
