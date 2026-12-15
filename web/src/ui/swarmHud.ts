import type { SwarmStatsSnapshot } from "../player/streamPlayer";

export { formatBytes, formatSpeed } from "@streampeer/player-shared";

export interface UploadHealthStatus {
  level: "healthy" | "warming" | "warning";
  label: string;
  detail?: string;
}

const UPLOAD_WARNING_ELAPSED_MS = 45_000;
const UPLOAD_WARNING_MIN_PEERS = 2;

export function formatDurationSec(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return rem === 0 ? `${m}m` : `${m}m ${rem}s`;
}

export function formatShareRatio(ratio: number): string {
  if (ratio === Infinity) {
    return "∞";
  }
  if (!Number.isFinite(ratio) || ratio <= 0) {
    return "0.00x";
  }
  return `${ratio.toFixed(2)}x`;
}

export function formatPercent(percent: number): string {
  if (!Number.isFinite(percent)) {
    return "0.0%";
  }
  const clamped = Math.min(100, Math.max(0, percent));
  return `${clamped.toFixed(1)}%`;
}

export function evaluateUploadHealth(
  stats: SwarmStatsSnapshot,
  nowMs: number = Date.now()
): UploadHealthStatus {
  if (stats.bytesUploaded > 0) {
    return {
      level: "healthy",
      label: "Sharing active",
    };
  }

  const elapsed = Math.max(0, nowMs - stats.startedAtMs);
  if (
    elapsed >= UPLOAD_WARNING_ELAPSED_MS &&
    stats.connectedPeers > UPLOAD_WARNING_MIN_PEERS
  ) {
    return {
      level: "warning",
      label: "Possible symmetric NAT / firewall",
      detail:
        "Connected to peers for 45s+ with 0 B uploaded. Outbound WebRTC seeding may be restricted.",
    };
  }

  return {
    level: "warming",
    label: "Connecting / Warming up",
  };
}
