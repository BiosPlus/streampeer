import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import type { SwarmStatsSnapshot } from "@/player/streamPlayer";
import {
  evaluateUploadHealth,
  formatBytes,
  formatPercent,
  formatShareRatio,
  formatSpeed,
} from "@/ui/swarmHud";

interface SwarmHudOverlayProps {
  stats: SwarmStatsSnapshot;
  natWarning: string | null;
}

export function SwarmHudOverlay({ stats, natWarning }: SwarmHudOverlayProps) {
  const totalDl = stats.bytesDownloadedP2P + stats.bytesDownloadedHttp;
  const p2pPct = totalDl > 0 ? Math.min(100, Math.max(0, stats.p2pRatioPercent)) : 0;
  const httpPct = totalDl > 0 ? 100 - p2pPct : 0;
  const health = evaluateUploadHealth(stats);
  const activeWarning =
    natWarning ?? (health.level === "warning" ? (health.detail ?? health.label) : null);

  return (
    <Card
      aria-label="P2P Swarm HUD Overlay"
      className="pointer-events-auto w-72 sm:w-80 max-w-full border-border/80 bg-zinc-950/85 p-3.5 text-xs shadow-2xl backdrop-blur-md"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] font-semibold uppercase tracking-wide text-zinc-200">
          Swarm Telemetry
        </span>
        <Badge
          variant={
            health.level === "healthy"
              ? "success"
              : health.level === "warning"
                ? "warning"
                : "secondary"
          }
          className="text-[10px]"
        >
          {health.label}
        </Badge>
      </div>

      <div className="mt-2.5 grid grid-cols-2 gap-2">
        <div className="rounded-md border border-border/70 bg-muted/40 px-2.5 py-1.5">
          <div className="text-[10px] text-muted-foreground">Connected Peers</div>
          <div className="mt-0.5 text-sm font-semibold tabular-nums">
            {stats.connectedPeers}
          </div>
        </div>
        <div className="rounded-md border border-border/70 bg-muted/40 px-2.5 py-1.5">
          <div className="text-[10px] text-muted-foreground">Choked Peers</div>
          <div className="mt-0.5 text-sm font-semibold tabular-nums">
            {stats.chokedPeers}
          </div>
        </div>
      </div>

      <div className="mt-2.5 space-y-1">
        <div className="flex items-center justify-between text-[11px] tabular-nums">
          <span className="font-medium text-emerald-300">P2P {formatPercent(p2pPct)}</span>
          <span className="font-medium text-amber-300">HTTP {formatPercent(httpPct)}</span>
        </div>
        <div className="flex h-1.5 w-full overflow-hidden rounded-full bg-muted">
          <div className="h-full bg-emerald-400 transition-[width] duration-300" style={{ width: `${p2pPct}%` }} />
          <div className="h-full bg-amber-400/80 transition-[width] duration-300" style={{ width: `${httpPct}%` }} />
        </div>
      </div>

      <dl className="mt-2.5 space-y-1 border-t border-border/70 pt-2 text-[11px]">
        <div className="flex justify-between gap-2">
          <dt className="text-muted-foreground">Speed (↓ / ↑)</dt>
          <dd className="font-mono tabular-nums">
            <span className="text-emerald-300">{formatSpeed(stats.downloadBps)}</span>
            <span className="text-muted-foreground"> / </span>
            <span className="text-blue-300">{formatSpeed(stats.uploadBps)}</span>
          </dd>
        </div>
        <div className="flex justify-between gap-2">
          <dt className="text-muted-foreground">Downloaded (P2P / HTTP)</dt>
          <dd className="font-mono tabular-nums">
            {formatBytes(stats.bytesDownloadedP2P)} / {formatBytes(stats.bytesDownloadedHttp)}
          </dd>
        </div>
        <div className="flex justify-between gap-2">
          <dt className="text-muted-foreground">Uploaded / Ratio</dt>
          <dd className="font-mono tabular-nums">
            {formatBytes(stats.bytesUploaded)} ({formatShareRatio(stats.shareRatio)})
          </dd>
        </div>
      </dl>

      {activeWarning && (
        <div
          role="status"
          aria-live="polite"
          className="mt-2.5 rounded-md border border-amber-500/40 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-200"
        >
          {activeWarning}
        </div>
      )}
    </Card>
  );
}
