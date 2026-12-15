import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  Maximize,
  Minimize,
  Pause,
  PictureInPicture2,
  Play,
  Radio,
  RectangleHorizontal,
  Volume2,
  VolumeX,
} from "lucide-react";
import { Button } from "@streampeer/ui/components/button";
import { Slider } from "@streampeer/ui/components/slider";
import {
  DEFAULT_BACK_BUFFER_SEC,
  type PieceStatus,
  type SwarmStatsSnapshot,
} from "@/player/streamPlayer";
import { formatDurationSec } from "@/ui/swarmHud";

const SCRUBBER_PIECE_COLORS: Record<PieceStatus, string> = {
  unavailable: "bg-black",
  available: "bg-zinc-700/80",
  p2p: "bg-emerald-500/85",
  http: "bg-amber-400/85",
  loading: "bg-sky-400/80 animate-pulse",
  error: "bg-rose-500/85",
};

const SCRUBBER_SOURCE_LABELS: Record<PieceStatus, string> = {
  unavailable: "Unavailable (not on server)",
  available: "In Playlist (click to load)",
  p2p: "From Peers (P2P)",
  http: "Direct from Host (HTTP)",
  loading: "Downloading",
  error: "Failed (click to retry)",
};

interface VideoPlayerProps {
  videoRef: RefObject<HTMLVideoElement | null>;
  stats: SwarmStatsSnapshot;
  theaterMode?: boolean;
  onToggleTheaterMode?: () => void;
  overlay?: ReactNode;
}

export function VideoPlayer({
  videoRef,
  stats,
  theaterMode = false,
  onToggleTheaterMode,
  overlay,
}: VideoPlayerProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const idleTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const [isPlaying, setIsPlaying] = useState(false);
  const [isMuted, setIsMuted] = useState(true);
  const [volume, setVolume] = useState(0.8);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [controlsVisible, setControlsVisible] = useState(true);
  const [behindLiveSec, setBehindLiveSec] = useState(0);
  const [seekSpanSec, setSeekSpanSec] = useState(0);
  const [playheadPercent, setPlayheadPercent] = useState(100);
  const [hoverSecAgo, setHoverSecAgo] = useState<number | null>(null);
  const [hoverPercent, setHoverPercent] = useState<number>(0);

  const canPiP =
    typeof document !== "undefined" && Boolean(document.pictureInPictureEnabled);

  const resetIdleTimer = useCallback(() => {
    setControlsVisible(true);
    if (idleTimerRef.current) clearTimeout(idleTimerRef.current);
    idleTimerRef.current = setTimeout(() => {
      if (videoRef.current && !videoRef.current.paused) {
        setControlsVisible(false);
      }
    }, 3000);
  }, [videoRef]);

  const togglePlay = useCallback(() => {
    const v = videoRef.current;
    if (!v) return;
    if (v.paused) {
      void v.play().catch(() => {});
    } else {
      v.pause();
    }
    resetIdleTimer();
  }, [videoRef, resetIdleTimer]);

  const toggleMute = useCallback(() => {
    const v = videoRef.current;
    if (!v) return;
    const nextMuted = !v.muted;
    v.muted = nextMuted;
    setIsMuted(nextMuted);
    if (!nextMuted && v.volume === 0) {
      v.volume = 0.8;
      setVolume(0.8);
    }
    resetIdleTimer();
  }, [videoRef, resetIdleTimer]);

  const handleVolumeChange = useCallback(
    (vals: number[]) => {
      const v = videoRef.current;
      const next = vals[0];
      if (!v || next === undefined) return;
      v.volume = next;
      v.muted = next === 0;
      setVolume(next);
      setIsMuted(next === 0);
      resetIdleTimer();
    },
    [videoRef, resetIdleTimer]
  );

  const jumpToLive = useCallback(() => {
    const v = videoRef.current;
    if (!v) return;
    if (v.seekable.length > 0) {
      const liveEdge = v.seekable.end(v.seekable.length - 1);
      v.currentTime = Math.max(0, liveEdge - 6);
    }
    if (v.paused) {
      void v.play().catch(() => {});
    }
    resetIdleTimer();
  }, [videoRef, resetIdleTimer]);

  const toggleFullscreen = useCallback(() => {
    const el = containerRef.current;
    if (!el) return;
    if (document.fullscreenElement) {
      void document.exitFullscreen().catch(() => {});
    } else {
      void el.requestFullscreen().catch(() => {});
    }
    resetIdleTimer();
  }, [resetIdleTimer]);

  const togglePiP = useCallback(() => {
    const v = videoRef.current;
    if (!v || !canPiP) return;
    if (document.pictureInPictureElement) {
      void document.exitPictureInPicture().catch(() => {});
    } else {
      void v.requestPictureInPicture().catch(() => {});
    }
  }, [videoRef, canPiP]);

  useEffect(() => {
    const v = videoRef.current;
    if (!v) return;

    const syncPlayback = () => {
      setIsPlaying(!v.paused);
      setIsMuted(v.muted);
      setVolume(v.volume);

      if (v.seekable.length > 0) {
        const rawStart = v.seekable.start(0);
        const end = v.seekable.end(v.seekable.length - 1);
        const span = Math.max(0, Math.min(DEFAULT_BACK_BUFFER_SEC, end - rawStart));
        const clampedStart = Math.max(rawStart, end - span);
        setSeekSpanSec(Math.round(span));
        const behind = Math.max(0, Math.round(end - v.currentTime));
        setBehindLiveSec(behind);
        const pct =
          span > 0
            ? Math.max(0, Math.min(100, ((v.currentTime - clampedStart) / span) * 100))
            : 100;
        setPlayheadPercent(pct);
      }
    };

    const handleFsChange = () => {
      setIsFullscreen(Boolean(document.fullscreenElement));
    };

    v.addEventListener("play", syncPlayback);
    v.addEventListener("pause", syncPlayback);
    v.addEventListener("volumechange", syncPlayback);
    v.addEventListener("timeupdate", syncPlayback);
    v.addEventListener("progress", syncPlayback);
    document.addEventListener("fullscreenchange", handleFsChange);

    syncPlayback();

    return () => {
      v.removeEventListener("play", syncPlayback);
      v.removeEventListener("pause", syncPlayback);
      v.removeEventListener("volumechange", syncPlayback);
      v.removeEventListener("timeupdate", syncPlayback);
      v.removeEventListener("progress", syncPlayback);
      document.removeEventListener("fullscreenchange", handleFsChange);
      if (idleTimerRef.current) clearTimeout(idleTimerRef.current);
    };
  }, [videoRef]);

  // Keyboard shortcuts when not focused on an input/textarea
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.code === "Space" || e.key === "k" || e.key === "K") {
        e.preventDefault();
        togglePlay();
      } else if (e.key === "m" || e.key === "M") {
        e.preventDefault();
        toggleMute();
      } else if (e.key === "f" || e.key === "F") {
        e.preventDefault();
        toggleFullscreen();
      } else if ((e.key === "t" || e.key === "T") && onToggleTheaterMode) {
        e.preventDefault();
        onToggleTheaterMode();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [togglePlay, toggleMute, toggleFullscreen, onToggleTheaterMode]);

  const handleScrubClick = (e: MouseEvent<HTMLDivElement>) => {
    const v = videoRef.current;
    if (!v || v.seekable.length === 0) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const clickRatio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));

    // Map click across the full 120s bar (including left black unavailable padding)
    // onto the actual seekable range so clicking grey pieces lands accurately and
    // clicking black pre-stream slots clamps safely to the earliest available frame.
    const totalSlots = stats.pieces.length;
    const unavailableSlots = stats.pieces.filter((p) => p.status === "unavailable").length;
    const availableStartRatio = totalSlots > 0 ? unavailableSlots / totalSlots : 0;
    const availableSpanRatio = Math.max(0.01, 1 - availableStartRatio);
    const seekRatio = Math.max(
      0,
      Math.min(1, (clickRatio - availableStartRatio) / availableSpanRatio)
    );

    const rawStart = v.seekable.start(0);
    const end = v.seekable.end(v.seekable.length - 1);
    const span = Math.max(0, Math.min(DEFAULT_BACK_BUFFER_SEC, end - rawStart));
    const clampedStart = Math.max(rawStart, end - span);
    v.currentTime = clampedStart + seekRatio * span;
    resetIdleTimer();
  };

  const handleScrubMove = (e: MouseEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    setHoverPercent(ratio * 100);
    setHoverSecAgo(Math.round((1 - ratio) * seekSpanSec));
  };

  const handleScrubKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const v = videoRef.current;
    if (!v || v.seekable.length === 0) return;
    const rawStart = v.seekable.start(0);
    const end = v.seekable.end(v.seekable.length - 1);
    const span = Math.max(0, Math.min(DEFAULT_BACK_BUFFER_SEC, end - rawStart));
    const clampedStart = Math.max(rawStart, end - span);

    if (e.key === "ArrowLeft") {
      e.preventDefault();
      v.currentTime = Math.max(clampedStart, v.currentTime - 5);
      resetIdleTimer();
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      v.currentTime = Math.min(end, v.currentTime + 5);
      resetIdleTimer();
    } else if (e.key === "Home") {
      e.preventDefault();
      v.currentTime = clampedStart;
      resetIdleTimer();
    } else if (e.key === "End") {
      e.preventDefault();
      jumpToLive();
    }
  };

  const atLiveEdge = behindLiveSec <= 12;

  return (
    <div
      ref={containerRef}
      onMouseMove={resetIdleTimer}
      onMouseLeave={() => {
        if (isPlaying) setControlsVisible(false);
      }}
      className="group relative aspect-video w-full overflow-hidden rounded-xl border border-border bg-black shadow-2xl select-none"
    >
      <video
        ref={videoRef}
        id="stream-video"
        onClick={togglePlay}
        onDoubleClick={toggleFullscreen}
        className="h-full w-full cursor-pointer bg-black object-contain"
        playsInline
        autoPlay
        muted
      />

      {/* Top-right Swarm HUD Overlay slot */}
      {overlay}

      {/* Center play button when paused */}
      {!isPlaying && (
        <Button
          type="button"
          size="icon"
          variant="ghost"
          onClick={togglePlay}
          aria-label="Play stream"
          className="absolute inset-0 m-auto size-16 rounded-full border border-white/20 bg-zinc-950/75 text-white shadow-2xl backdrop-blur-sm transition hover:scale-105 hover:bg-primary hover:text-primary-foreground"
        >
          <Play className="ml-0.5 size-7 fill-current" />
        </Button>
      )}

      {/* Custom shadcn Bottom Controls Overlay */}
      <div
        className={`absolute inset-x-0 bottom-0 z-10 bg-gradient-to-t from-black/90 via-black/60 to-transparent px-3.5 pb-3 pt-10 transition-opacity duration-200 ${
          controlsVisible || !isPlaying ? "opacity-100" : "pointer-events-none opacity-0"
        }`}
      >
        {/* Piece-Colored Scrubber Bar */}
        <div
          role="slider"
          tabIndex={0}
          aria-label="Stream timeline scrubber"
          aria-valuemin={0}
          aria-valuemax={seekSpanSec}
          aria-valuenow={Math.max(0, seekSpanSec - behindLiveSec)}
          onClick={handleScrubClick}
          onKeyDown={handleScrubKeyDown}
          onMouseMove={handleScrubMove}
          onMouseLeave={() => setHoverSecAgo(null)}
          className="group/scrub relative mb-2.5 flex h-4 cursor-pointer items-center rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring/70"
        >
          {hoverSecAgo !== null && seekSpanSec > 0 && (
            <div
              style={{ left: `${Math.min(88, Math.max(12, hoverPercent))}%` }}
              className="pointer-events-none absolute -top-7 -translate-x-1/2 whitespace-nowrap rounded bg-zinc-900/95 px-2 py-0.5 font-mono text-[10px] text-zinc-100 shadow ring-1 ring-border"
            >
              {(() => {
                const timeLabel = hoverSecAgo <= 1 ? "Live" : `-${formatDurationSec(hoverSecAgo)}`;
                if (stats.pieces.length === 0) return timeLabel;
                const idx = Math.min(
                  stats.pieces.length - 1,
                  Math.max(0, Math.floor((hoverPercent / 100) * stats.pieces.length))
                );
                const hovered = stats.pieces[idx];
                return hovered
                  ? `${timeLabel} • ${SCRUBBER_SOURCE_LABELS[hovered.status]}`
                  : timeLabel;
              })()}
            </div>
          )}

          {/* Single-line piece-colored track */}
          <div className="relative flex h-1.5 w-full flex-nowrap items-stretch overflow-hidden rounded-full bg-zinc-800/90 transition-[height] group-hover/scrub:h-2.5">
            {stats.pieces.length === 0 ? (
              <div className="h-full w-full bg-zinc-700/60" />
            ) : (
              stats.pieces.map((piece) => (
                <div
                  key={`${piece.status}-${piece.id}`}
                  className={`h-full min-w-[2px] flex-1 border-r border-black/25 last:border-r-0 ${SCRUBBER_PIECE_COLORS[piece.status]}`}
                />
              ))
            )}
          </div>

          {/* Playhead thumb */}
          <div
            style={{ left: `${playheadPercent}%` }}
            className="pointer-events-none absolute top-1/2 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-zinc-950 bg-white shadow"
          />
        </div>

        {/* Control Buttons Row */}
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 sm:gap-2">
            <Button
              type="button"
              size="icon"
              variant="ghost"
              onClick={togglePlay}
              aria-label={isPlaying ? "Pause" : "Play"}
              className="h-8 w-8 text-white hover:bg-white/15 hover:text-white"
            >
              {isPlaying ? <Pause className="h-4 w-4" /> : <Play className="h-4 w-4 fill-current" />}
            </Button>

            <div className="flex items-center gap-1.5">
              <Button
                type="button"
                size="icon"
                variant="ghost"
                onClick={toggleMute}
                aria-label={isMuted ? "Unmute" : "Mute"}
                className="h-8 w-8 text-white hover:bg-white/15 hover:text-white"
              >
                {isMuted || volume === 0 ? (
                  <VolumeX className="h-4 w-4" />
                ) : (
                  <Volume2 className="h-4 w-4" />
                )}
              </Button>
              <Slider
                value={[isMuted ? 0 : volume]}
                min={0}
                max={1}
                step={0.05}
                onValueChange={handleVolumeChange}
                aria-label="Volume"
                className="hidden w-20 sm:flex"
              />
            </div>

            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={jumpToLive}
              className={`h-7 gap-1.5 rounded-full px-2.5 text-xs font-medium hover:bg-white/15 ${
                atLiveEdge ? "text-emerald-300" : "text-amber-300"
              }`}
            >
              <span
                className={`h-2 w-2 rounded-full ${
                  atLiveEdge ? "bg-emerald-400 animate-pulse" : "bg-amber-400"
                }`}
              />
              {atLiveEdge ? "LIVE" : `-${formatDurationSec(behindLiveSec)} • Live`}
            </Button>

            {seekSpanSec > 0 && (
              <span className="hidden font-mono text-[11px] tabular-nums text-zinc-400 md:inline">
                <Radio className="mr-1 inline h-3 w-3 text-zinc-500" />
                Window: {formatDurationSec(seekSpanSec)}
              </span>
            )}
          </div>

          <div className="flex items-center gap-1">
            {onToggleTheaterMode && (
              <Button
                type="button"
                size="icon"
                variant="ghost"
                onClick={onToggleTheaterMode}
                aria-label={theaterMode ? "Exit theater mode" : "Theater mode"}
                aria-pressed={theaterMode}
                className={`h-8 w-8 hover:bg-white/15 hover:text-white ${
                  theaterMode ? "text-primary" : "text-white"
                }`}
              >
                <RectangleHorizontal className="h-4 w-4" />
              </Button>
            )}
            {canPiP && (
              <Button
                type="button"
                size="icon"
                variant="ghost"
                onClick={togglePiP}
                aria-label="Picture-in-Picture"
                className="h-8 w-8 text-white hover:bg-white/15 hover:text-white"
              >
                <PictureInPicture2 className="h-4 w-4" />
              </Button>
            )}
            <Button
              type="button"
              size="icon"
              variant="ghost"
              onClick={toggleFullscreen}
              aria-label={isFullscreen ? "Exit fullscreen" : "Fullscreen"}
              className="h-8 w-8 text-white hover:bg-white/15 hover:text-white"
            >
              {isFullscreen ? (
                <Minimize className="h-4 w-4" />
              ) : (
                <Maximize className="h-4 w-4" />
              )}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
