import type { SwarmStatsSnapshot } from "../player/streamPlayer";

export interface UploadHealthStatus {
  level: "healthy" | "warming" | "warning";
  label: string;
  detail?: string;
}

export interface SwarmHudController {
  update: (stats: SwarmStatsSnapshot) => void;
  setNatWarning: (message: string | null) => void;
  reset: () => void;
  destroy: () => void;
}

const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;
const UPLOAD_WARNING_ELAPSED_MS = 45_000;
const UPLOAD_WARNING_MIN_PEERS = 2;

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }

  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < BYTE_UNITS.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }

  if (unitIndex === 0) {
    return `${Math.floor(value)} B`;
  }

  const decimals = unitIndex >= 3 ? 2 : 1;
  return `${value.toFixed(decimals)} ${BYTE_UNITS[unitIndex]}`;
}

export function formatSpeed(bytesPerSec: number): string {
  return `${formatBytes(bytesPerSec)}/s`;
}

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

function createEmptyStats(nowMs: number = Date.now()): SwarmStatsSnapshot {
  return {
    connectedPeers: 0,
    chokedPeers: 0,
    bytesDownloadedP2P: 0,
    bytesDownloadedHttp: 0,
    bytesUploaded: 0,
    p2pRatioPercent: 0,
    shareRatio: 0,
    startedAtMs: nowMs,
    infoHash: null,
    trackerErrors: 0,
    peerConnectErrors: 0,
    recentEvents: [],
    pieces: [],
    peers: [],
    ramLimitMiB: 512,
    cachedBytesApprox: 0,
    downloadBps: 0,
    uploadBps: 0,
    pieceHistorySec: 0,
    videoTimelineSec: 0,
    playheadRatio: 1,
    speedHistory: [],
  };
}

function queryRequired<T extends HTMLElement>(
  root: ParentNode,
  selector: string
): T {
  const el = root.querySelector<T>(selector);
  if (!el) {
    throw new Error(`Missing required HUD element: ${selector}`);
  }
  return el;
}

const BADGE_CLASSES: Record<UploadHealthStatus["level"], string> = {
  healthy:
    "border-emerald-500/35 bg-emerald-500/15 text-emerald-200",
  warming:
    "border-zinc-700 bg-zinc-800/80 text-zinc-200",
  warning:
    "border-amber-500/40 bg-amber-500/15 text-amber-200",
};

const DOT_CLASSES: Record<UploadHealthStatus["level"], string> = {
  healthy: "bg-emerald-400",
  warming: "bg-zinc-400 animate-pulse",
  warning: "bg-amber-400",
};

export function createSwarmHud(container: HTMLElement): SwarmHudController {
  const card = document.createElement("aside");
  card.setAttribute("aria-label", "P2P Swarm Telemetry");
  card.className =
    "pointer-events-auto w-72 sm:w-80 max-w-full rounded-xl border border-zinc-700/70 bg-zinc-950/80 p-3.5 text-xs text-zinc-100 shadow-2xl backdrop-blur-md";

  card.innerHTML = `
    <div class="flex items-center justify-between gap-2">
      <span class="font-semibold tracking-wide text-zinc-200 uppercase text-[11px]">
        Swarm Telemetry
      </span>
      <span
        data-hud-health-badge
        class="inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium"
      >
        <span data-hud-health-dot class="h-1.5 w-1.5 rounded-full" aria-hidden="true"></span>
        <span data-hud-health-label></span>
      </span>
    </div>

    <div class="mt-3 grid grid-cols-2 gap-2">
      <div class="rounded-lg border border-zinc-800/80 bg-zinc-900/60 px-2.5 py-1.5">
        <div class="text-[11px] text-zinc-400">Connected Peers</div>
        <div data-hud-connected-peers class="mt-0.5 text-sm font-semibold tabular-nums text-zinc-100">0</div>
      </div>
      <div class="rounded-lg border border-zinc-800/80 bg-zinc-900/60 px-2.5 py-1.5">
        <div class="text-[11px] text-zinc-400">Choked Peers</div>
        <div data-hud-choked-peers class="mt-0.5 text-sm font-semibold tabular-nums text-zinc-100">0</div>
      </div>
    </div>

    <div class="mt-3 space-y-1.5">
      <div class="flex items-center justify-between text-[11px]">
        <span class="text-emerald-300 font-medium tabular-nums">
          P2P <span data-hud-p2p-pct>0.0%</span>
        </span>
        <span class="text-amber-300 font-medium tabular-nums">
          HTTP <span data-hud-http-pct>0.0%</span>
        </span>
      </div>
      <div
        class="flex h-1.5 w-full overflow-hidden rounded-full bg-zinc-800"
        role="img"
        aria-label="P2P versus HTTP download ratio"
      >
        <div
          data-hud-p2p-bar
          class="h-full bg-emerald-400 transition-[width] duration-300"
          style="width: 0%"
        ></div>
        <div
          data-hud-http-bar
          class="h-full bg-amber-400/80 transition-[width] duration-300"
          style="width: 0%"
        ></div>
      </div>
    </div>

    <dl class="mt-3 space-y-1.5 border-t border-zinc-800/80 pt-2.5 text-[11px]">
      <div class="flex items-center justify-between gap-2">
        <dt class="text-zinc-400">Downloaded (P2P / HTTP)</dt>
        <dd class="font-medium tabular-nums text-zinc-100">
          <span data-hud-dl-p2p>0 B</span>
          <span class="text-zinc-500"> / </span>
          <span data-hud-dl-http>0 B</span>
        </dd>
      </div>
      <div class="flex items-center justify-between gap-2">
        <dt class="text-zinc-400">Uploaded (P2P)</dt>
        <dd data-hud-ul-bytes class="font-medium tabular-nums text-zinc-100">0 B</dd>
      </div>
      <div class="flex items-center justify-between gap-2">
        <dt class="text-zinc-400">Share Ratio</dt>
        <dd data-hud-share-ratio class="font-semibold tabular-nums text-emerald-300">0.00x</dd>
      </div>
      <div class="flex items-center justify-between gap-2">
        <dt class="text-zinc-400">Swarm Hash</dt>
        <dd data-hud-info-hash class="font-mono text-[11px] text-zinc-300">waiting…</dd>
      </div>
      <div data-hud-error-row hidden class="flex items-center justify-between gap-2">
        <dt class="text-zinc-400">ICE / Tracker Fails</dt>
        <dd data-hud-error-counts class="font-medium tabular-nums text-amber-300">0 / 0</dd>
      </div>
    </dl>

    <details class="mt-2.5 border-t border-zinc-800/80 pt-2">
      <summary class="cursor-pointer select-none text-[11px] font-medium text-zinc-300 hover:text-zinc-100">
        Live Swarm Log (<span data-hud-log-count>0</span>)
      </summary>
      <ul
        data-hud-event-log
        class="mt-1.5 max-h-32 space-y-1 overflow-y-auto rounded-lg border border-zinc-800/80 bg-zinc-900/70 p-2 font-mono text-[10px] leading-snug text-zinc-300"
      >
        <li class="text-zinc-500">Waiting for swarm events…</li>
      </ul>
    </details>

    <div
      data-hud-warning-banner
      role="status"
      aria-live="polite"
      hidden
      class="mt-3 rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-2 text-[11px] leading-snug text-amber-200"
    ></div>
  `;

  container.replaceChildren(card);

  const healthBadge = queryRequired<HTMLSpanElement>(card, "[data-hud-health-badge]");
  const healthDot = queryRequired<HTMLSpanElement>(card, "[data-hud-health-dot]");
  const healthLabel = queryRequired<HTMLSpanElement>(card, "[data-hud-health-label]");
  const connectedPeersEl = queryRequired<HTMLDivElement>(card, "[data-hud-connected-peers]");
  const chokedPeersEl = queryRequired<HTMLDivElement>(card, "[data-hud-choked-peers]");
  const p2pPctEl = queryRequired<HTMLSpanElement>(card, "[data-hud-p2p-pct]");
  const httpPctEl = queryRequired<HTMLSpanElement>(card, "[data-hud-http-pct]");
  const p2pBarEl = queryRequired<HTMLDivElement>(card, "[data-hud-p2p-bar]");
  const httpBarEl = queryRequired<HTMLDivElement>(card, "[data-hud-http-bar]");
  const dlP2pEl = queryRequired<HTMLSpanElement>(card, "[data-hud-dl-p2p]");
  const dlHttpEl = queryRequired<HTMLSpanElement>(card, "[data-hud-dl-http]");
  const ulBytesEl = queryRequired<HTMLElement>(card, "[data-hud-ul-bytes]");
  const shareRatioEl = queryRequired<HTMLElement>(card, "[data-hud-share-ratio]");
  const infoHashEl = queryRequired<HTMLElement>(card, "[data-hud-info-hash]");
  const errorRowEl = queryRequired<HTMLDivElement>(card, "[data-hud-error-row]");
  const errorCountsEl = queryRequired<HTMLElement>(card, "[data-hud-error-counts]");
  const logCountEl = queryRequired<HTMLSpanElement>(card, "[data-hud-log-count]");
  const eventLogEl = queryRequired<HTMLUListElement>(card, "[data-hud-event-log]");
  const warningBannerEl = queryRequired<HTMLDivElement>(card, "[data-hud-warning-banner]");

  let currentStats: SwarmStatsSnapshot = createEmptyStats();
  let externalNatWarning: string | null = null;
  let destroyed = false;

  function render(): void {
    if (destroyed) {
      return;
    }

    const health = evaluateUploadHealth(currentStats);

    healthBadge.className = `inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium ${BADGE_CLASSES[health.level]}`;
    healthDot.className = `h-1.5 w-1.5 rounded-full ${DOT_CLASSES[health.level]}`;
    healthLabel.textContent = health.label;

    connectedPeersEl.textContent = String(currentStats.connectedPeers);
    chokedPeersEl.textContent = String(currentStats.chokedPeers);

    const totalDownloaded =
      currentStats.bytesDownloadedP2P + currentStats.bytesDownloadedHttp;
    const p2pPercent =
      totalDownloaded > 0
        ? Math.min(100, Math.max(0, currentStats.p2pRatioPercent))
        : 0;
    const httpPercent = totalDownloaded > 0 ? 100 - p2pPercent : 0;

    p2pPctEl.textContent = formatPercent(p2pPercent);
    httpPctEl.textContent = formatPercent(httpPercent);
    p2pBarEl.style.width = `${p2pPercent}%`;
    httpBarEl.style.width = `${httpPercent}%`;

    dlP2pEl.textContent = formatBytes(currentStats.bytesDownloadedP2P);
    dlHttpEl.textContent = formatBytes(currentStats.bytesDownloadedHttp);
    ulBytesEl.textContent = formatBytes(currentStats.bytesUploaded);
    shareRatioEl.textContent = formatShareRatio(currentStats.shareRatio);
    infoHashEl.textContent = currentStats.infoHash ? `${currentStats.infoHash}…` : "waiting…";

    const hasErrors =
      currentStats.peerConnectErrors > 0 || currentStats.trackerErrors > 0;
    errorRowEl.hidden = !hasErrors;
    if (hasErrors) {
      errorCountsEl.textContent = `${currentStats.peerConnectErrors} / ${currentStats.trackerErrors}`;
    }

    logCountEl.textContent = String(currentStats.recentEvents.length);
    if (currentStats.recentEvents.length === 0) {
      eventLogEl.innerHTML = `<li class="text-zinc-500">Waiting for swarm events…</li>`;
    } else {
      const items = [...currentStats.recentEvents].reverse().map((ev) => {
        const li = document.createElement("li");
        const color =
          ev.level === "error"
            ? "text-rose-300"
            : ev.level === "warn"
              ? "text-amber-300"
              : "text-zinc-300";
        li.className = color;
        li.textContent = `[${ev.time}] ${ev.message}`;
        return li;
      });
      eventLogEl.replaceChildren(...items);
    }

    const warningMessage =
      externalNatWarning ??
      (health.level === "warning" ? (health.detail ?? health.label) : null);

    if (warningMessage) {
      warningBannerEl.textContent = warningMessage;
      warningBannerEl.hidden = false;
    } else {
      warningBannerEl.textContent = "";
      warningBannerEl.hidden = true;
    }
  }

  render();

  return {
    update(stats: SwarmStatsSnapshot) {
      currentStats = stats;
      render();
    },
    setNatWarning(message: string | null) {
      const trimmed = message?.trim();
      externalNatWarning = trimmed ? trimmed : null;
      render();
    },
    reset() {
      currentStats = createEmptyStats();
      externalNatWarning = null;
      render();
    },
    destroy() {
      if (destroyed) {
        return;
      }
      destroyed = true;
      card.remove();
    },
  };
}
