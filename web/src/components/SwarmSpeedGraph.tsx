import { useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@streampeer/ui/components/badge";
import { Button } from "@streampeer/ui/components/button";
import type { PieceStatus, SwarmStatsSnapshot } from "@/player/streamPlayer";
import {
  formatBytes,
  formatDurationSec,
  formatSpeed,
} from "@/ui/swarmHud";

type PeriodMode = "video" | 60 | 300 | 900;

const PERIOD_OPTIONS: readonly { label: string; value: PeriodMode }[] = [
  { label: "Video", value: "video" },
  { label: "1m", value: 60 },
  { label: "5m", value: 300 },
  { label: "15m", value: 900 },
];

const PIECE_BAR_CLASSES: Record<PieceStatus, string> = {
  unavailable: "bg-black",
  available: "bg-zinc-700/70",
  p2p: "bg-emerald-500",
  http: "bg-amber-400",
  loading: "bg-sky-400 animate-pulse",
  error: "bg-rose-500",
};

const PIECE_LABELS: Record<PieceStatus, string> = {
  unavailable: "Unavailable (not on server yet)",
  available: "In Playlist (not fetched yet)",
  p2p: "From Peers (P2P)",
  http: "Direct from Host (HTTP)",
  loading: "Downloading",
  error: "Failed",
};

interface SwarmSpeedGraphProps {
  stats: SwarmStatsSnapshot;
}

const DEFAULT_SVG_WIDTH = 960;
const SVG_HEIGHT = 188;
const PAD_LEFT = 66;
const PAD_RIGHT = 12;
const PAD_TOP = 16;
const PAD_BOTTOM = 26;
const PLOT_H = SVG_HEIGHT - PAD_TOP - PAD_BOTTOM;

function formatAxisTime(secondsAgo: number): string {
  if (secondsAgo <= 0) return "Now";
  if (secondsAgo < 60) return `-${secondsAgo}s`;
  const m = Math.floor(secondsAgo / 60);
  const s = secondsAgo % 60;
  return s === 0 ? `-${m}m` : `-${m}m${s}s`;
}

export function SwarmSpeedGraph({ stats }: SwarmSpeedGraphProps) {
  const [periodMode, setPeriodMode] = useState<PeriodMode>("video");
  const [showUpload, setShowUpload] = useState(true);
  const [showDownload, setShowDownload] = useState(true);
  const [showHorizon, setShowHorizon] = useState(true);
  const chartContainerRef = useRef<HTMLDivElement | null>(null);
  const [svgWidth, setSvgWidth] = useState<number>(DEFAULT_SVG_WIDTH);

  useEffect(() => {
    const el = chartContainerRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const updateWidth = () => {
      const next = Math.max(320, Math.floor(el.clientWidth));
      setSvgWidth(next);
    };
    updateWidth();
    const ro = new ResizeObserver(updateWidth);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const plotW = Math.max(120, svgWidth - PAD_LEFT - PAD_RIGHT);

  const periodSec =
    periodMode === "video"
      ? Math.max(20, stats.videoTimelineSec || stats.pieceHistorySec || 120)
      : periodMode;

  const { p2pCount, httpCount, totalLoadedPieces } = useMemo(() => {
    let p2p = 0;
    let http = 0;
    for (const p of stats.pieces) {
      if (p.status === "p2p") p2p += 1;
      else if (p.status === "http") http += 1;
    }
    return { p2pCount: p2p, httpCount: http, totalLoadedPieces: p2p + http };
  }, [stats.pieces]);

  const chartData = useMemo(() => {
    const nowMs =
      stats.speedHistory.length > 0
        ? stats.speedHistory[stats.speedHistory.length - 1]!.timestampMs
        : Date.now();
    const windowStartMs = nowMs - periodSec * 1000;
    const visible = stats.speedHistory.filter((s) => s.timestampMs >= windowStartMs);

    let maxBps = 1024; // minimum 1 KB/s scale so empty chart has clean ticks
    for (const sample of visible) {
      if (showDownload && sample.downloadBps > maxBps) maxBps = sample.downloadBps;
      if (showUpload && sample.uploadBps > maxBps) maxBps = sample.uploadBps;
    }
    // Round up slightly for headroom
    maxBps = Math.ceil(maxBps * 1.15);

    const xForTime = (tsMs: number) => {
      const ratio = (tsMs - windowStartMs) / (periodSec * 1000);
      return PAD_LEFT + Math.max(0, Math.min(1, ratio)) * plotW;
    };

    const yForBps = (bps: number) => {
      const ratio = Math.max(0, Math.min(1, bps / maxBps));
      return PAD_TOP + PLOT_H - ratio * PLOT_H;
    };

    const dlPoints = visible
      .map((s) => `${xForTime(s.timestampMs).toFixed(1)},${yForBps(s.downloadBps).toFixed(1)}`)
      .join(" ");

    const ulPoints = visible
      .map((s) => `${xForTime(s.timestampMs).toFixed(1)},${yForBps(s.uploadBps).toFixed(1)}`)
      .join(" ");

    const dlArea =
      visible.length >= 2
        ? `${xForTime(visible[0]!.timestampMs).toFixed(1)},${(PAD_TOP + PLOT_H).toFixed(1)} ${dlPoints} ${xForTime(visible[visible.length - 1]!.timestampMs).toFixed(1)},${(PAD_TOP + PLOT_H).toFixed(1)}`
        : "";

    const ulArea =
      visible.length >= 2
        ? `${xForTime(visible[0]!.timestampMs).toFixed(1)},${(PAD_TOP + PLOT_H).toFixed(1)} ${ulPoints} ${xForTime(visible[visible.length - 1]!.timestampMs).toFixed(1)},${(PAD_TOP + PLOT_H).toFixed(1)}`
        : "";

    const clampedHorizonSec = Math.min(periodSec, Math.max(0, stats.pieceHistorySec));
    const horizonX = PAD_LEFT + plotW * (1 - clampedHorizonSec / periodSec);
    const horizonWidth = PAD_LEFT + plotW - horizonX;

    return {
      maxBps,
      dlPoints,
      ulPoints,
      dlArea,
      ulArea,
      horizonX,
      horizonWidth,
      clampedHorizonSec,
    };
  }, [stats.speedHistory, stats.pieceHistorySec, periodSec, showDownload, showUpload, plotW]);

  const yTicks = [1, 0.75, 0.5, 0.25, 0];
  const xTickFractions = [0, 0.25, 0.5, 0.75, 1];

  const firstId = stats.pieces[0]?.id;
  const lastId = stats.pieces[stats.pieces.length - 1]?.id;

  return (
    <div className="space-y-3">
      {/* Single-line Horizontal Piece Availability Bar (qBittorrent Progress style) */}
      <div className="space-y-1.5">
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-medium text-foreground">Piece Source</span>
            <span className="font-mono text-[11px] text-muted-foreground">
              {firstId !== undefined && lastId !== undefined
                ? `seq #${firstId} → #${lastId} (${totalLoadedPieces} cached)`
                : "waiting for segments…"}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-xs bg-emerald-500" />
              From Peers (P2P: {p2pCount})
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-xs bg-amber-400" />
              Direct from Host (HTTP: {httpCount})
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-xs bg-zinc-700" />
              In Playlist
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-xs border border-zinc-600 bg-black" />
              Unavailable
            </span>
            <Badge variant="outline" className="font-mono text-[10px] tabular-nums">
              Buffer: -{formatDurationSec(stats.pieceHistorySec)}
            </Badge>
          </div>
        </div>
        <p className="text-[11px] text-muted-foreground">
          Each slice is an encrypted video chunk colored by where your browser fetched it. Black indicates time before the stream started (unavailable on server).
        </p>

        {/* Strictly single horizontal line, never wraps, with live playhead marker */}
        <div className="flex items-center gap-2.5">
          <div
            className="relative flex h-5 w-full flex-nowrap items-stretch overflow-hidden rounded-sm border border-border bg-muted/40"
            role="img"
            aria-label={`Horizontal piece availability timeline covering ${stats.pieceHistorySec} seconds`}
          >
            {stats.pieces.length === 0 ? (
              <div className="flex w-full items-center justify-center text-[10px] text-muted-foreground">
                Waiting for encrypted HLS segments…
              </div>
            ) : (
              <>
                {stats.pieces.map((piece, idx) => (
                  <div
                    key={`${piece.status}-${piece.id}`}
                    title={
                      piece.status === "unavailable"
                        ? `${PIECE_LABELS.unavailable} • ~${Math.max(0, (stats.pieces.length - 1 - idx) * piece.durationSec).toFixed(0)}s ago`
                        : `Segment #${piece.id} • ${PIECE_LABELS[piece.status]}${
                            piece.bytesLength > 0 ? ` • ${formatBytes(piece.bytesLength)}` : ""
                          } • ~${Math.max(0, (stats.pieces.length - 1 - idx) * piece.durationSec).toFixed(0)}s ago`
                    }
                    className={`h-full min-w-[2px] flex-1 border-r border-background/25 last:border-r-0 ${PIECE_BAR_CLASSES[piece.status]}`}
                  />
                ))}
                <div
                  style={{ left: `${Math.max(0, Math.min(100, stats.playheadRatio * 100))}%` }}
                  title="Current playhead position"
                  className="pointer-events-none absolute inset-y-0 w-0.5 -translate-x-1/2 bg-white shadow-[0_0_6px_rgba(255,255,255,0.9)]"
                />
              </>
            )}
          </div>
          <span className="w-12 shrink-0 text-right font-mono text-xs tabular-nums text-muted-foreground">
            {stats.pieces.length > 0 ? `${stats.p2pRatioPercent.toFixed(0)}%` : "0%"}
          </span>
        </div>
      </div>

      {/* qBittorrent-style Speed & Piece-Horizon Graph */}
      <div className="rounded-lg border border-border bg-zinc-950/90 p-2.5">
        <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              type="button"
              size="sm"
              variant="outline"
              aria-pressed={showUpload}
              onClick={() => setShowUpload((v) => !v)}
              className={`h-6 gap-1.5 px-2 text-[11px] tabular-nums ${
                showUpload
                  ? "border-blue-500/40 bg-blue-500/15 text-blue-300 hover:bg-blue-500/20 hover:text-blue-200"
                  : "border-border bg-transparent text-muted-foreground opacity-60 hover:opacity-85"
              }`}
            >
              <span className="h-0.5 w-3 bg-blue-400" />
              Total Upload ({formatSpeed(stats.uploadBps)})
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              aria-pressed={showDownload}
              onClick={() => setShowDownload((v) => !v)}
              className={`h-6 gap-1.5 px-2 text-[11px] tabular-nums ${
                showDownload
                  ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300 hover:bg-emerald-500/20 hover:text-emerald-200"
                  : "border-border bg-transparent text-muted-foreground opacity-60 hover:opacity-85"
              }`}
            >
              <span className="h-0.5 w-3 bg-emerald-400" />
              Total Download ({formatSpeed(stats.downloadBps)})
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              aria-pressed={showHorizon}
              onClick={() => setShowHorizon((v) => !v)}
              className={`h-6 gap-1.5 px-2 text-[11px] tabular-nums ${
                showHorizon
                  ? "border-cyan-500/40 bg-cyan-500/15 text-cyan-300 hover:bg-cyan-500/20 hover:text-cyan-200"
                  : "border-border bg-transparent text-muted-foreground opacity-60 hover:opacity-85"
              }`}
            >
              <span className="h-2 w-2 rounded-xs bg-cyan-400/50 ring-1 ring-cyan-400" />
              Piece Depth (-{formatDurationSec(stats.pieceHistorySec)})
            </Button>
          </div>

          <div className="flex items-center gap-1">
            <span className="mr-1 text-[11px] text-muted-foreground">Window:</span>
            {PERIOD_OPTIONS.map((opt) => (
              <Button
                key={String(opt.value)}
                type="button"
                size="sm"
                variant={periodMode === opt.value ? "secondary" : "ghost"}
                onClick={() => setPeriodMode(opt.value)}
                className="h-6 px-2 text-[11px]"
              >
                {opt.label}
              </Button>
            ))}
          </div>
        </div>

        <div ref={chartContainerRef} className="w-full">
          <svg
            width="100%"
            height={SVG_HEIGHT}
            viewBox={`0 0 ${svgWidth} ${SVG_HEIGHT}`}
            className="block w-full select-none"
            role="img"
            aria-label="Live upload speed, download speed, and cached piece history depth chart"
          >
          <defs>
            <linearGradient id="sp-dl-grad" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="#22c55e" stopOpacity="0.28" />
              <stop offset="100%" stopColor="#22c55e" stopOpacity="0.02" />
            </linearGradient>
            <linearGradient id="sp-ul-grad" x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="#3b82f6" stopOpacity="0.28" />
              <stop offset="100%" stopColor="#3b82f6" stopOpacity="0.02" />
            </linearGradient>
          </defs>

          {/* Horizontal dashed gridlines & Y-axis speed ticks */}
          {yTicks.map((frac) => {
            const y = PAD_TOP + PLOT_H * (1 - frac);
            const label = formatSpeed(chartData.maxBps * frac);
            return (
              <g key={frac}>
                <line
                  x1={PAD_LEFT}
                  y1={y}
                  x2={PAD_LEFT + plotW}
                  y2={y}
                  stroke="#27272a"
                  strokeDasharray="3 3"
                  strokeWidth="1"
                />
                <text
                  x={PAD_LEFT - 6}
                  y={y + 3.5}
                  textAnchor="end"
                  fill="#a1a1aa"
                  fontSize="10"
                  fontFamily="ui-monospace, monospace"
                >
                  {label}
                </text>
              </g>
            );
          })}

          {/* Vertical dashed gridlines & X-axis time ticks */}
          {xTickFractions.map((frac) => {
            const x = PAD_LEFT + plotW * frac;
            const secsAgo = Math.round(periodSec * (1 - frac));
            return (
              <g key={frac}>
                <line
                  x1={x}
                  y1={PAD_TOP}
                  x2={x}
                  y2={PAD_TOP + PLOT_H}
                  stroke="#27272a"
                  strokeDasharray="3 3"
                  strokeWidth="1"
                />
                <text
                  x={x}
                  y={SVG_HEIGHT - 6}
                  textAnchor={frac === 0 ? "start" : frac === 1 ? "end" : "middle"}
                  fill="#a1a1aa"
                  fontSize="10"
                  fontFamily="ui-monospace, monospace"
                >
                  {formatAxisTime(secsAgo)}
                </text>
              </g>
            );
          })}

          {/* Cached Piece History Depth Shaded Band */}
          {showHorizon && chartData.horizonWidth > 0 && (
            <g>
              <rect
                x={chartData.horizonX}
                y={PAD_TOP}
                width={chartData.horizonWidth}
                height={PLOT_H}
                fill="#06b6d4"
                fillOpacity="0.08"
              />
              <line
                x1={chartData.horizonX}
                y1={PAD_TOP}
                x2={chartData.horizonX}
                y2={PAD_TOP + PLOT_H}
                stroke="#22d3ee"
                strokeWidth="1.25"
                strokeDasharray="4 3"
              />
              <text
                x={Math.min(PAD_LEFT + plotW - 4, chartData.horizonX + 4)}
                y={PAD_TOP + 11}
                fill="#67e8f9"
                fontSize="10"
                fontFamily="ui-monospace, monospace"
              >
                -{formatDurationSec(stats.pieceHistorySec)}
              </text>
            </g>
          )}

          {/* Download line (green) */}
          {showDownload && chartData.dlArea && (
            <polygon points={chartData.dlArea} fill="url(#sp-dl-grad)" />
          )}
          {showDownload && chartData.dlPoints && (
            <polyline
              fill="none"
              stroke="#22c55e"
              strokeWidth="1.75"
              strokeLinejoin="round"
              strokeLinecap="round"
              points={chartData.dlPoints}
            />
          )}

          {/* Upload line (blue) */}
          {showUpload && chartData.ulArea && (
            <polygon points={chartData.ulArea} fill="url(#sp-ul-grad)" />
          )}
          {showUpload && chartData.ulPoints && (
            <polyline
              fill="none"
              stroke="#3b82f6"
              strokeWidth="1.75"
              strokeLinejoin="round"
              strokeLinecap="round"
              points={chartData.ulPoints}
            />
          )}

          {/* Plot frame */}
          <rect
            x={PAD_LEFT}
            y={PAD_TOP}
            width={plotW}
            height={PLOT_H}
            fill="none"
            stroke="#3f3f46"
            strokeWidth="1"
          />
        </svg>
        </div>
      </div>
    </div>
  );
}
