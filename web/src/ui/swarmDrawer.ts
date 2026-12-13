import {
  DEFAULT_RAM_LIMIT_MIB,
  MAX_RAM_LIMIT_MIB,
  MIN_RAM_LIMIT_MIB,
  clampRamLimitMiB,
  type PieceStatus,
  type SwarmStatsSnapshot,
} from "../player/streamPlayer";
import {
  evaluateUploadHealth,
  formatBytes,
  formatPercent,
  formatShareRatio,
} from "./swarmHud";

export interface SwarmDrawerOptions {
  initialRamLimitMiB?: number;
  getShareUrl: () => string;
  onApplyRamLimit: (ramLimitMiB: number) => void;
}

export interface SwarmDrawerController {
  update: (stats: SwarmStatsSnapshot) => void;
  setNatWarning: (message: string | null) => void;
  reset: () => void;
  destroy: () => void;
}

const RAM_PRESETS = [128, 256, 512, 1024, 2048] as const;

const PIECE_COLORS: Record<PieceStatus, string> = {
  p2p: "bg-emerald-400",
  http: "bg-amber-400",
  loading: "bg-sky-400 animate-pulse",
  error: "bg-rose-500",
};

const PIECE_LABELS: Record<PieceStatus, string> = {
  p2p: "P2P",
  http: "HTTP",
  loading: "Downloading",
  error: "Error",
};

function queryRequired<T extends HTMLElement>(
  root: ParentNode,
  selector: string
): T {
  const el = root.querySelector<T>(selector);
  if (!el) {
    throw new Error(`Missing required drawer element: ${selector}`);
  }
  return el;
}

function createEmptyStats(ramLimitMiB: number): SwarmStatsSnapshot {
  return {
    connectedPeers: 0,
    chokedPeers: 0,
    bytesDownloadedP2P: 0,
    bytesDownloadedHttp: 0,
    bytesUploaded: 0,
    p2pRatioPercent: 0,
    shareRatio: 0,
    startedAtMs: Date.now(),
    infoHash: null,
    trackerErrors: 0,
    peerConnectErrors: 0,
    recentEvents: [],
    pieces: [],
    ramLimitMiB,
    cachedBytesApprox: 0,
  };
}

export function createSwarmDrawer(
  container: HTMLElement,
  options: SwarmDrawerOptions
): SwarmDrawerController {
  let appliedRamLimitMiB = clampRamLimitMiB(
    options.initialRamLimitMiB ?? DEFAULT_RAM_LIMIT_MIB
  );
  let draftRamLimitMiB = appliedRamLimitMiB;
  let currentStats: SwarmStatsSnapshot = createEmptyStats(appliedRamLimitMiB);
  let externalNatWarning: string | null = null;
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  let destroyed = false;

  const details = document.createElement("details");
  details.className =
    "group rounded-2xl border border-zinc-800/90 bg-zinc-900/70 text-zinc-100 shadow-lg";

  details.innerHTML = `
    <summary class="flex cursor-pointer list-none flex-wrap items-center justify-between gap-3 px-4 py-3 text-sm select-none hover:bg-zinc-800/40 rounded-2xl">
      <div class="flex items-center gap-2.5">
        <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="h-4 w-4 text-zinc-400 transition-transform duration-200 group-open:rotate-90">
          <path d="m9 18 6-6-6-6" />
        </svg>
        <span class="font-semibold text-zinc-100">Swarm Details, Piece Timeline &amp; Config</span>
      </div>
      <div class="flex flex-wrap items-center gap-2 text-xs">
        <span class="rounded-full border border-zinc-700/80 bg-zinc-950/70 px-2.5 py-0.5 tabular-nums text-zinc-200">
          Peers: <strong data-drawer-summary-peers>0</strong>
        </span>
        <span class="rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-0.5 tabular-nums text-emerald-300">
          P2P: <strong data-drawer-summary-p2p>0.0%</strong>
        </span>
        <span class="rounded-full border border-zinc-700/80 bg-zinc-950/70 px-2.5 py-0.5 tabular-nums text-zinc-300">
          ↑ <strong data-drawer-summary-ul>0 B</strong>
        </span>
        <span class="rounded-full border border-zinc-700/80 bg-zinc-950/70 px-2.5 py-0.5 tabular-nums text-zinc-300">
          ↓ <strong data-drawer-summary-dl>0 B</strong>
        </span>
      </div>
    </summary>

    <div class="space-y-5 border-t border-zinc-800/80 px-4 py-4">
      <!-- Warning Banner -->
      <div
        data-drawer-warning
        role="status"
        aria-live="polite"
        hidden
        class="rounded-xl border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-200"
      ></div>

      <!-- Top Metrics Row -->
      <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-5">
        <div class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
          <div class="text-[11px] text-zinc-400">Peers (Active / Choked)</div>
          <div class="mt-1 text-base font-semibold tabular-nums text-zinc-100">
            <span data-drawer-peers>0</span>
            <span class="text-xs font-normal text-zinc-500"> / </span>
            <span data-drawer-choked class="text-sm text-zinc-400">0</span>
          </div>
        </div>
        <div class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
          <div class="text-[11px] text-zinc-400">Downloaded (P2P / HTTP)</div>
          <div class="mt-1 text-sm font-semibold tabular-nums text-zinc-100">
            <span data-drawer-dl-p2p class="text-emerald-300">0 B</span>
            <span class="text-zinc-500"> / </span>
            <span data-drawer-dl-http class="text-amber-300">0 B</span>
          </div>
        </div>
        <div class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
          <div class="text-[11px] text-zinc-400">Uploaded (P2P)</div>
          <div data-drawer-ul class="mt-1 text-base font-semibold tabular-nums text-zinc-100">0 B</div>
        </div>
        <div class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
          <div class="text-[11px] text-zinc-400">Share Ratio</div>
          <div data-drawer-ratio class="mt-1 text-base font-semibold tabular-nums text-emerald-300">0.00x</div>
        </div>
        <div class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3">
          <div class="text-[11px] text-zinc-400">Swarm Hash &amp; Health</div>
          <div class="mt-1 flex items-center justify-between gap-2">
            <span data-drawer-hash class="font-mono text-xs text-zinc-200">waiting…</span>
            <span data-drawer-health class="text-[11px] text-zinc-400">Warming up</span>
          </div>
        </div>
      </div>

      <!-- Piece Availability Timeline -->
      <section class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5" aria-label="Piece Availability Timeline">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 class="text-xs font-semibold uppercase tracking-wide text-zinc-200">
              Segment Piece Timeline
            </h3>
            <p class="text-[11px] text-zinc-400">
              Live buffer &amp; swarm piece availability (<span data-drawer-piece-range>no segments yet</span>)
            </p>
          </div>
          <div class="flex flex-wrap items-center gap-3 text-[11px] text-zinc-300">
            <span class="inline-flex items-center gap-1.5">
              <span class="h-2.5 w-2.5 rounded-xs bg-emerald-400"></span> P2P (<span data-drawer-count-p2p class="tabular-nums">0</span>)
            </span>
            <span class="inline-flex items-center gap-1.5">
              <span class="h-2.5 w-2.5 rounded-xs bg-amber-400"></span> HTTP (<span data-drawer-count-http class="tabular-nums">0</span>)
            </span>
            <span class="inline-flex items-center gap-1.5">
              <span class="h-2.5 w-2.5 rounded-xs bg-sky-400"></span> Loading
            </span>
            <span class="inline-flex items-center gap-1.5">
              <span class="h-2.5 w-2.5 rounded-xs bg-rose-500"></span> Error
            </span>
          </div>
        </div>

        <div
          data-drawer-piece-bar
          class="mt-3 flex min-h-7 flex-wrap items-center gap-1 rounded-lg border border-zinc-800/80 bg-zinc-900/70 p-2"
        >
          <span class="text-[11px] text-zinc-500">Waiting for media segments…</span>
        </div>
      </section>

      <!-- Share Link + RAM Budget Config -->
      <div class="grid gap-4 lg:grid-cols-2">
        <!-- Share Invite Link -->
        <section class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 space-y-2.5">
          <div class="flex items-center justify-between gap-2">
            <h3 class="text-xs font-semibold uppercase tracking-wide text-zinc-200">
              Share Invite Link
            </h3>
            <span class="text-[11px] text-zinc-500">Zero-knowledge #fragment</span>
          </div>
          <div class="flex items-center gap-2">
            <input
              data-drawer-share-input
              type="text"
              readonly
              aria-label="Invite link"
              class="min-w-0 flex-1 rounded-lg border border-zinc-800 bg-zinc-900 px-3 py-1.5 font-mono text-xs text-zinc-300 focus:outline-none"
            />
            <button
              data-drawer-copy-btn
              type="button"
              class="shrink-0 rounded-lg border border-emerald-500/40 bg-emerald-500/15 px-3 py-1.5 text-xs font-semibold text-emerald-200 transition hover:bg-emerald-500/25 cursor-pointer"
            >
              Copy Link
            </button>
          </div>
          <p class="text-[11px] text-zinc-400">
            Share the stream passphrase separately — it is never embedded in the link.
          </p>
        </section>

        <!-- RAM Cache Budget -->
        <section class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 space-y-2.5">
          <div class="flex items-center justify-between gap-2">
            <h3 class="text-xs font-semibold uppercase tracking-wide text-zinc-200">
              RAM Seeding Cache Limit
            </h3>
            <span data-drawer-ram-usage class="text-[11px] tabular-nums text-zinc-400">
              0 B / ${appliedRamLimitMiB} MB
            </span>
          </div>
          <div class="flex flex-wrap items-center gap-2.5">
            <input
              data-drawer-ram-slider
              type="range"
              min="${MIN_RAM_LIMIT_MIB}"
              max="${MAX_RAM_LIMIT_MIB}"
              step="64"
              value="${appliedRamLimitMiB}"
              aria-label="RAM cache limit in MB"
              class="h-1.5 min-w-32 flex-1 cursor-pointer accent-emerald-400"
            />
            <div class="flex items-center gap-1">
              <input
                data-drawer-ram-number
                type="number"
                min="${MIN_RAM_LIMIT_MIB}"
                max="${MAX_RAM_LIMIT_MIB}"
                step="64"
                value="${appliedRamLimitMiB}"
                aria-label="RAM cache limit numeric MB"
                class="w-20 rounded-lg border border-zinc-700 bg-zinc-900 px-2 py-1 text-right font-mono text-xs text-zinc-100 focus:border-emerald-500 focus:outline-none"
              />
              <span class="text-xs text-zinc-400">MB</span>
            </div>
            <button
              data-drawer-ram-apply
              type="button"
              disabled
              class="rounded-lg bg-emerald-500 px-3 py-1.5 text-xs font-semibold text-zinc-950 transition hover:bg-emerald-400 disabled:cursor-not-allowed disabled:opacity-45 cursor-pointer"
            >
              Apply
            </button>
          </div>
          <div class="flex flex-wrap items-center gap-1.5" data-drawer-ram-presets>
            ${RAM_PRESETS.map(
              (mb) => `
              <button
                type="button"
                data-ram-preset="${mb}"
                class="rounded-md border border-zinc-700/80 bg-zinc-900 px-2 py-0.5 text-[11px] text-zinc-300 transition hover:border-emerald-500/40 hover:text-emerald-200 cursor-pointer"
              >${mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`}</button>
            `
            ).join("")}
          </div>
        </section>
      </div>

      <!-- Live Swarm Log -->
      <section class="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-xs font-semibold uppercase tracking-wide text-zinc-200">
            Live Swarm Event Log
          </h3>
          <span data-drawer-err-summary class="text-[11px] tabular-nums text-zinc-400">
            ICE fails: 0 • Tracker errs: 0
          </span>
        </div>
        <ul
          data-drawer-log
          class="mt-2 max-h-36 space-y-1 overflow-y-auto rounded-lg border border-zinc-800/80 bg-zinc-900/70 p-2.5 font-mono text-[11px] leading-snug text-zinc-300"
        >
          <li class="text-zinc-500">Waiting for swarm events…</li>
        </ul>
      </section>
    </div>
  `;

  container.replaceChildren(details);

  const summaryPeersEl = queryRequired<HTMLElement>(details, "[data-drawer-summary-peers]");
  const summaryP2pEl = queryRequired<HTMLElement>(details, "[data-drawer-summary-p2p]");
  const summaryUlEl = queryRequired<HTMLElement>(details, "[data-drawer-summary-ul]");
  const summaryDlEl = queryRequired<HTMLElement>(details, "[data-drawer-summary-dl]");
  const warningEl = queryRequired<HTMLDivElement>(details, "[data-drawer-warning]");
  const peersEl = queryRequired<HTMLElement>(details, "[data-drawer-peers]");
  const chokedEl = queryRequired<HTMLElement>(details, "[data-drawer-choked]");
  const dlP2pEl = queryRequired<HTMLElement>(details, "[data-drawer-dl-p2p]");
  const dlHttpEl = queryRequired<HTMLElement>(details, "[data-drawer-dl-http]");
  const ulEl = queryRequired<HTMLElement>(details, "[data-drawer-ul]");
  const ratioEl = queryRequired<HTMLElement>(details, "[data-drawer-ratio]");
  const hashEl = queryRequired<HTMLElement>(details, "[data-drawer-hash]");
  const healthEl = queryRequired<HTMLElement>(details, "[data-drawer-health]");
  const pieceRangeEl = queryRequired<HTMLElement>(details, "[data-drawer-piece-range]");
  const countP2pEl = queryRequired<HTMLElement>(details, "[data-drawer-count-p2p]");
  const countHttpEl = queryRequired<HTMLElement>(details, "[data-drawer-count-http]");
  const pieceBarEl = queryRequired<HTMLDivElement>(details, "[data-drawer-piece-bar]");
  const shareInputEl = queryRequired<HTMLInputElement>(details, "[data-drawer-share-input]");
  const copyBtnEl = queryRequired<HTMLButtonElement>(details, "[data-drawer-copy-btn]");
  const ramUsageEl = queryRequired<HTMLElement>(details, "[data-drawer-ram-usage]");
  const ramSliderEl = queryRequired<HTMLInputElement>(details, "[data-drawer-ram-slider]");
  const ramNumberEl = queryRequired<HTMLInputElement>(details, "[data-drawer-ram-number]");
  const ramApplyBtn = queryRequired<HTMLButtonElement>(details, "[data-drawer-ram-apply]");
  const ramPresetsEl = queryRequired<HTMLDivElement>(details, "[data-drawer-ram-presets]");
  const errSummaryEl = queryRequired<HTMLElement>(details, "[data-drawer-err-summary]");
  const logEl = queryRequired<HTMLUListElement>(details, "[data-drawer-log]");

  function syncRamControls(nextDraft: number): void {
    draftRamLimitMiB = clampRamLimitMiB(nextDraft);
    ramSliderEl.value = String(draftRamLimitMiB);
    ramNumberEl.value = String(draftRamLimitMiB);
    ramApplyBtn.disabled = draftRamLimitMiB === appliedRamLimitMiB;
  }

  ramSliderEl.addEventListener("input", () => {
    syncRamControls(Number(ramSliderEl.value));
  });

  ramNumberEl.addEventListener("input", () => {
    const parsed = Number(ramNumberEl.value);
    if (Number.isFinite(parsed) && parsed >= MIN_RAM_LIMIT_MIB) {
      draftRamLimitMiB = clampRamLimitMiB(parsed);
      ramSliderEl.value = String(draftRamLimitMiB);
      ramApplyBtn.disabled = draftRamLimitMiB === appliedRamLimitMiB;
    }
  });

  ramNumberEl.addEventListener("blur", () => {
    syncRamControls(Number(ramNumberEl.value));
  });

  ramPresetsEl.addEventListener("click", (event) => {
    const target = event.target as HTMLElement | null;
    const presetAttr = target?.closest<HTMLButtonElement>("[data-ram-preset]")?.dataset.ramPreset;
    if (!presetAttr) return;
    syncRamControls(Number(presetAttr));
  });

  ramApplyBtn.addEventListener("click", () => {
    if (draftRamLimitMiB === appliedRamLimitMiB) return;
    appliedRamLimitMiB = draftRamLimitMiB;
    ramApplyBtn.disabled = true;
    options.onApplyRamLimit(appliedRamLimitMiB);
  });

  copyBtnEl.addEventListener("click", () => {
    const url = options.getShareUrl();
    if (!url) return;
    void navigator.clipboard?.writeText(url).then(() => {
      copyBtnEl.textContent = "Copied!";
      if (copyTimer) clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        copyBtnEl.textContent = "Copy Link";
      }, 2000);
    });
  });

  function render(): void {
    if (destroyed) return;

    const totalDl = currentStats.bytesDownloadedP2P + currentStats.bytesDownloadedHttp;
    const p2pPct = totalDl > 0 ? Math.min(100, Math.max(0, currentStats.p2pRatioPercent)) : 0;
    const health = evaluateUploadHealth(currentStats);

    summaryPeersEl.textContent = String(currentStats.connectedPeers);
    summaryP2pEl.textContent = formatPercent(p2pPct);
    summaryUlEl.textContent = formatBytes(currentStats.bytesUploaded);
    summaryDlEl.textContent = formatBytes(totalDl);

    peersEl.textContent = String(currentStats.connectedPeers);
    chokedEl.textContent = String(currentStats.chokedPeers);
    dlP2pEl.textContent = formatBytes(currentStats.bytesDownloadedP2P);
    dlHttpEl.textContent = formatBytes(currentStats.bytesDownloadedHttp);
    ulEl.textContent = formatBytes(currentStats.bytesUploaded);
    ratioEl.textContent = formatShareRatio(currentStats.shareRatio);
    hashEl.textContent = currentStats.infoHash ? `${currentStats.infoHash}…` : "waiting…";
    healthEl.textContent = health.label;

    shareInputEl.value = options.getShareUrl();

    ramUsageEl.textContent = `${formatBytes(currentStats.cachedBytesApprox)} / ${currentStats.ramLimitMiB} MB`;

    const warningMsg =
      externalNatWarning ??
      (health.level === "warning" ? (health.detail ?? health.label) : null);
    if (warningMsg) {
      warningEl.textContent = warningMsg;
      warningEl.hidden = false;
    } else {
      warningEl.textContent = "";
      warningEl.hidden = true;
    }

    // Piece Availability Timeline
    const pieces = currentStats.pieces;
    let p2pCount = 0;
    let httpCount = 0;
    for (const p of pieces) {
      if (p.status === "p2p") p2pCount += 1;
      else if (p.status === "http") httpCount += 1;
    }
    countP2pEl.textContent = String(p2pCount);
    countHttpEl.textContent = String(httpCount);

    if (pieces.length === 0) {
      pieceRangeEl.textContent = "no segments yet";
      pieceBarEl.innerHTML = `<span class="text-[11px] text-zinc-500">Waiting for media segments…</span>`;
    } else {
      const firstId = pieces[0]!.id;
      const lastId = pieces[pieces.length - 1]!.id;
      pieceRangeEl.textContent = `seq #${firstId} → #${lastId} (${pieces.length} pieces)`;

      const nodes = pieces.map((piece) => {
        const cell = document.createElement("span");
        cell.className = `h-4 w-2.5 sm:w-3 rounded-xs ${PIECE_COLORS[piece.status]} transition-colors`;
        const sizeNote = piece.bytesLength > 0 ? ` • ${formatBytes(piece.bytesLength)}` : "";
        cell.title = `Segment #${piece.id} • ${PIECE_LABELS[piece.status]}${sizeNote}`;
        return cell;
      });
      pieceBarEl.replaceChildren(...nodes);
    }

    // Event log
    errSummaryEl.textContent = `ICE fails: ${currentStats.peerConnectErrors} • Tracker errs: ${currentStats.trackerErrors}`;
    if (currentStats.recentEvents.length === 0) {
      logEl.innerHTML = `<li class="text-zinc-500">Waiting for swarm events…</li>`;
    } else {
      const items = [...currentStats.recentEvents].reverse().map((ev) => {
        const li = document.createElement("li");
        li.className =
          ev.level === "error"
            ? "text-rose-300"
            : ev.level === "warn"
              ? "text-amber-300"
              : "text-zinc-300";
        li.textContent = `[${ev.time}] ${ev.message}`;
        return li;
      });
      logEl.replaceChildren(...items);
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
      currentStats = createEmptyStats(appliedRamLimitMiB);
      externalNatWarning = null;
      render();
    },
    destroy() {
      if (destroyed) return;
      destroyed = true;
      if (copyTimer) clearTimeout(copyTimer);
      details.remove();
    },
  };
}
