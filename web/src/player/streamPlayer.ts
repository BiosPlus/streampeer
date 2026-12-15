import Hls, {
  type FragmentLoaderContext,
  type HlsConfig,
  type LoaderContext,
  type PlaylistLoaderContext,
} from "hls.js";
import { HlsJsP2PEngine } from "p2p-media-loader-hlsjs";
import { verifyManifestSignature, type DecryptedInvite } from "../crypto";
import {
  attachChokingToEngine,
  type AttachedChokingController,
  type ChokingPolicyConfig,
} from "../p2p/choking";
import {
  createDirectP2PFragmentLoaderClass,
  createDirectP2PPlaylistLoaderClass,
} from "../p2p/directHlsLoaders";
import {
  P2PDirectSwarm,
  isDirectP2POrigin,
  type DirectManifestPayload,
} from "../p2p/directSwarm";
import {
  ManifestGossipBus,
  createSignedManifestLoaderClass,
} from "../p2p/manifestGossip";
import {
  createLocalKeyLoaderClass,
  type LoaderConstructor,
} from "@streampeer/player-shared";

export const DEFAULT_ANNOUNCE_TRACKERS: readonly string[] = [
  "wss://tracker.webtorrent.dev",
  "wss://tracker.openwebtorrent.com",
  "wss://tracker.novage.com.ua",
];

export const LIVE_SYNC_DURATION_COUNT = 2;
export const DEFAULT_BACK_BUFFER_SEC = 120;
export const DEFAULT_SEGMENT_DURATION_SEC = 10;
// Match the 120s back-buffer (12 × 10s segments) so seeking back inside the
// 2-minute DVR window does not get snapped forward to the live edge.
export const LIVE_MAX_LATENCY_DURATION_COUNT = Math.ceil(
  DEFAULT_BACK_BUFFER_SEC / DEFAULT_SEGMENT_DURATION_SEC
);

export const DEFAULT_RAM_LIMIT_MIB = 512;
export const MIN_RAM_LIMIT_MIB = 64;
export const MAX_RAM_LIMIT_MIB = 4096;
/**
 * Maximum age (in segments behind the newest live segment) allowed to fetch
 * from the broadcaster's HTTP origin. Only the live edge (<= 2 segments behind)
 * may hit HTTP so the swarm can seed new chunks; all back-scrubbed older pieces
 * are strictly P2P-only and never hit the host.
 */
export const ORIGIN_HTTP_MAX_AGE_SEGMENTS = 2;

export type PieceStatus =
  | "unavailable"
  | "available"
  | "loading"
  | "p2p"
  | "http"
  | "error";

export interface SegmentPiece {
  id: number;
  status: PieceStatus;
  bytesLength: number;
  durationSec: number;
}

export interface TelemetrySample {
  timestampMs: number;
  downloadBps: number;
  uploadBps: number;
  pieceHistorySec: number;
}

export interface SwarmLogEntry {
  time: string;
  level: "info" | "warn" | "error";
  message: string;
}

export interface PeerTelemetryRow {
  peerId: string;
  bytesDownloadedFromPeer: number;
  bytesUploadedToPeer: number;
  connectedAt: number;
  status: "grace" | "optimistic" | "active" | "choked";
}

export interface SwarmStatsSnapshot {
  connectedPeers: number;
  chokedPeers: number;
  bytesDownloadedP2P: number;
  bytesDownloadedHttp: number;
  bytesUploaded: number;
  p2pRatioPercent: number;
  shareRatio: number;
  startedAtMs: number;
  infoHash: string | null;
  trackerErrors: number;
  peerConnectErrors: number;
  recentEvents: readonly SwarmLogEntry[];
  pieces: readonly SegmentPiece[];
  peers: readonly PeerTelemetryRow[];
  ramLimitMiB: number;
  cachedBytesApprox: number;
  downloadBps: number;
  uploadBps: number;
  pieceHistorySec: number;
  videoTimelineSec: number;
  playheadRatio: number;
  speedHistory: readonly TelemetrySample[];
}

export interface StreamPlayerCallbacks {
  onStatusChange?: (status: string) => void;
  onStatsUpdate?: (stats: SwarmStatsSnapshot) => void;
  onFatalError?: (message: string) => void;
  chokingPolicy?: Partial<ChokingPolicyConfig>;
  ramLimitMiB?: number;
}

export function clampRamLimitMiB(value: number): number {
  if (!Number.isFinite(value)) {
    return DEFAULT_RAM_LIMIT_MIB;
  }
  return Math.min(MAX_RAM_LIMIT_MIB, Math.max(MIN_RAM_LIMIT_MIB, Math.round(value)));
}

export interface StreamPlayerController {
  readonly p2pEngine: HlsJsP2PEngine | null;
  readonly hls: Hls;
  readonly choking: AttachedChokingController | null;
  getStats: () => SwarmStatsSnapshot;
  setChokedPeerCount: (count: number) => void;
  destroy: () => void;
}

export function extractSegmentSequenceFromUrl(segmentUrl: string): number | null {
  const match = /seg_(\d+)\.(?:ts|m4s|mp4)(?:$|\?)/i.exec(segmentUrl);
  if (!match || !match[1]) return null;
  const parsed = Number.parseInt(match[1], 10);
  return Number.isFinite(parsed) ? parsed : null;
}

export function shouldBlockOldOriginHttpRequest(
  segmentUrl: string,
  latestSegmentId: number | null,
  maxAgeSegments: number = ORIGIN_HTTP_MAX_AGE_SEGMENTS
): boolean {
  const seq = extractSegmentSequenceFromUrl(segmentUrl);
  if (seq === null || latestSegmentId === null) return false;
  // Strictly enforce P2P-only for all back-scrubbed segments older than the live edge.
  return latestSegmentId - seq > maxAgeSegments;
}

export const DEFAULT_ICE_SERVERS: readonly RTCIceServer[] = [
  { urls: "stun:stun.cloudflare.com:3478" },
  { urls: "stun:stun.l.google.com:19302" },
  { urls: "stun:global.stun.twilio.com:3478" },
  { urls: "stun:stun.nextcloud.com:443" },
];

export type CoreP2PConfig = NonNullable<
  NonNullable<ConstructorParameters<typeof HlsJsP2PEngine>[0]>["core"]
>;

export function buildCoreP2PConfig(
  swarmId: string,
  ramLimitMiB: number = DEFAULT_RAM_LIMIT_MIB,
  getLatestSegmentId?: () => number | null
): CoreP2PConfig {
  return {
    swarmId,
    announceTrackers: [...DEFAULT_ANNOUNCE_TRACKERS],
    rtcConfig: {
      iceServers: [...DEFAULT_ICE_SERVERS],
    },
    segmentMemoryStorageLimit: clampRamLimitMiB(ramLimitMiB),
    p2pDownloadTimeWindow: DEFAULT_BACK_BUFFER_SEC,
    // 10s chunks (~1.5-2.5 MB) need more headroom over WebRTC than 2s chunks.
    p2pNotReceivingBytesTimeoutMs: 6000,
    p2pErrorRetries: 5,
    httpErrorRetries: 3,
    ...(getLatestSegmentId
      ? {
          httpRequestSetup: async (segmentUrl: string) => {
            if (shouldBlockOldOriginHttpRequest(segmentUrl, getLatestSegmentId())) {
              throw new Error("Back-scrubbed segment is P2P-only; HTTP origin blocked.");
            }
            return undefined;
          },
        }
      : {}),
  };
}

export function computeSwarmSnapshot(
  connectedPeers: number,
  chokedPeers: number,
  bytesDownloadedP2P: number,
  bytesDownloadedHttp: number,
  bytesUploaded: number,
  startedAtMs: number,
  diagnostics?: {
    infoHash?: string | null;
    trackerErrors?: number;
    peerConnectErrors?: number;
    recentEvents?: readonly SwarmLogEntry[];
    pieces?: readonly SegmentPiece[];
    peers?: readonly PeerTelemetryRow[];
    ramLimitMiB?: number;
    cachedBytesApprox?: number;
    downloadBps?: number;
    uploadBps?: number;
    pieceHistorySec?: number;
    videoTimelineSec?: number;
    playheadRatio?: number;
    speedHistory?: readonly TelemetrySample[];
  }
): SwarmStatsSnapshot {
  const totalDownloaded = bytesDownloadedP2P + bytesDownloadedHttp;
  const p2pRatioPercent =
    totalDownloaded > 0 ? (bytesDownloadedP2P / totalDownloaded) * 100 : 0;
  const shareRatio =
    totalDownloaded > 0 ? bytesUploaded / totalDownloaded : bytesUploaded > 0 ? Infinity : 0;

  return {
    connectedPeers,
    chokedPeers,
    bytesDownloadedP2P,
    bytesDownloadedHttp,
    bytesUploaded,
    p2pRatioPercent,
    shareRatio,
    startedAtMs,
    infoHash: diagnostics?.infoHash ?? null,
    trackerErrors: diagnostics?.trackerErrors ?? 0,
    peerConnectErrors: diagnostics?.peerConnectErrors ?? 0,
    recentEvents: diagnostics?.recentEvents ?? [],
    pieces: diagnostics?.pieces ?? [],
    peers: diagnostics?.peers ?? [],
    ramLimitMiB: diagnostics?.ramLimitMiB ?? DEFAULT_RAM_LIMIT_MIB,
    cachedBytesApprox: diagnostics?.cachedBytesApprox ?? 0,
    downloadBps: diagnostics?.downloadBps ?? 0,
    uploadBps: diagnostics?.uploadBps ?? 0,
    pieceHistorySec: diagnostics?.pieceHistorySec ?? 0,
    videoTimelineSec: diagnostics?.videoTimelineSec ?? 0,
    playheadRatio: diagnostics?.playheadRatio ?? 1,
    speedHistory: diagnostics?.speedHistory ?? [],
  };
}

function formatTrackerHost(trackerUrl: string): string {
  try {
    return new URL(trackerUrl).host;
  } catch {
    return "tracker";
  }
}

function shortPeer(peerId: string): string {
  return peerId.length > 6 ? `…${peerId.slice(-6)}` : peerId;
}

function formatLogTime(): string {
  const d = new Date();
  return d.toTimeString().slice(0, 8);
}

function narrowLoaderConstructor<T extends LoaderContext>(
  candidate: unknown,
  label: string
): LoaderConstructor<T> {
  if (typeof candidate !== "function") {
    throw new Error(`Expected ${label} from P2P engine to be a loader constructor`);
  }
  return candidate as LoaderConstructor<T>;
}

export function createStreamPlayer(
  videoEl: HTMLVideoElement,
  invite: DecryptedInvite,
  callbacks: StreamPlayerCallbacks = {}
): StreamPlayerController {
  if (!Hls.isSupported()) {
    const msg = "This browser does not support MediaSource Extensions required by HLS.js.";
    callbacks.onFatalError?.(msg);
    throw new Error(msg);
  }

  const startedAtMs = Date.now();
  const ramLimitMiB = clampRamLimitMiB(callbacks.ramLimitMiB ?? DEFAULT_RAM_LIMIT_MIB);
  const ramLimitBytes = ramLimitMiB * 1024 * 1024;
  const connectedPeerIds = new Set<string>();
  const recentEvents: SwarmLogEntry[] = [];
  const pieceMap = new Map<number, SegmentPiece>();
  const speedHistory: TelemetrySample[] = [];
  let chokedPeers = 0;
  let bytesDownloadedP2P = 0;
  let bytesDownloadedHttp = 0;
  let bytesUploaded = 0;
  let prevSampleDownloaded = 0;
  let prevSampleUploaded = 0;
  let currentDownloadBps = 0;
  let currentUploadBps = 0;
  let infoHash: string | null = null;
  let latestSegmentId: number | null = null;
  let segmentDurationSec = DEFAULT_SEGMENT_DURATION_SEC;
  let trackerErrors = 0;
  let peerConnectErrors = 0;
  let destroyed = false;

  const getTargetSlotCount = () =>
    Math.max(1, Math.round(DEFAULT_BACK_BUFFER_SEC / Math.max(1, segmentDurationSec)));

  const upsertPiece = (
    id: number,
    status: PieceStatus,
    bytesLength: number,
    durationSec: number
  ) => {
    if (latestSegmentId === null || id > latestSegmentId) {
      latestSegmentId = id;
    }
    const existing = pieceMap.get(id);
    // Do not downgrade an already-fetched piece back to available/loading/error
    if (
      existing &&
      (existing.status === "p2p" || existing.status === "http") &&
      (status === "available" || status === "loading" || status === "error")
    ) {
      return;
    }
    // Never overwrite p2p attribution with generic http fallback
    if (existing?.status === "p2p" && status === "http") {
      return;
    }
    const dur = durationSec > 0 ? durationSec : existing?.durationSec ?? segmentDurationSec;
    pieceMap.set(id, {
      id,
      status,
      bytesLength: bytesLength || existing?.bytesLength || 0,
      durationSec: dur,
    });
    // Cull old pieces beyond the 120s back-buffer window
    const maxSlots = getTargetSlotCount();
    while (pieceMap.size > maxSlots) {
      const oldestKey = Math.min(...pieceMap.keys());
      pieceMap.delete(oldestKey);
    }
  };

  const getVideoTimelineMetrics = (): { videoTimelineSec: number; playheadRatio: number } => {
    try {
      const seekable = videoEl.seekable;
      if (seekable && seekable.length > 0) {
        const start = seekable.start(0);
        const end = seekable.end(seekable.length - 1);
        const span = Math.max(0, Math.min(DEFAULT_BACK_BUFFER_SEC, end - start));
        const clampedStart = Math.max(start, end - span);
        const ratio =
          span > 0 ? Math.max(0, Math.min(1, (videoEl.currentTime - clampedStart) / span)) : 1;
        return { videoTimelineSec: Math.round(span), playheadRatio: ratio };
      }
    } catch {
      // Ignore detached media element errors
    }
    return { videoTimelineSec: 0, playheadRatio: 1 };
  };

  const getSortedPieces = (): SegmentPiece[] => {
    const sorted = Array.from(pieceMap.values()).sort((a, b) => a.id - b.id);
    if (sorted.length === 0) return [];
    const targetSlots = getTargetSlotCount();
    const missingCount = Math.max(0, targetSlots - sorted.length);
    if (missingCount === 0) return sorted;

    // Pad left side with black "unavailable" slots for time before stream started
    const firstId = sorted[0]!.id;
    const padding: SegmentPiece[] = [];
    for (let i = missingCount; i >= 1; i--) {
      padding.push({
        id: firstId - i,
        status: "unavailable",
        bytesLength: 0,
        durationSec: segmentDurationSec,
      });
    }
    return [...padding, ...sorted];
  };

  const computePieceHistorySec = (pieces: readonly SegmentPiece[]): number => {
    let total = 0;
    for (const p of pieces) {
      if (p.status === "p2p" || p.status === "http") {
        total += p.durationSec;
      }
    }
    return Math.round(total);
  };

  const pushEvent = (level: SwarmLogEntry["level"], message: string) => {
    recentEvents.push({ time: formatLogTime(), level, message });
    if (recentEvents.length > 15) {
      recentEvents.shift();
    }
  };

  let chokingRef: AttachedChokingController | null = null;
  let directSwarmRef: P2PDirectSwarm | null = null;

  const getPeerRows = (): PeerTelemetryRow[] => {
    if (directSwarmRef) {
      return directSwarmRef.getConnectedPeers().map((p) => ({
        peerId: p.role === "seeder" ? `Host (${p.peerId.slice(-6)})` : p.peerId,
        bytesDownloadedFromPeer: p.bytesDownloaded,
        bytesUploadedToPeer: p.bytesUploaded,
        connectedAt: p.connectedAt,
        status: "active",
      }));
    }
    if (!chokingRef) return [];
    const now = Date.now();
    const mgr = chokingRef.manager;
    const graceMs = mgr.getPolicy().graceWindowMs;
    const optimisticId = mgr.getOptimisticPeerId();
    return mgr.getLedger().map((entry) => {
      let status: PeerTelemetryRow["status"] = "active";
      if (entry.isChoked) {
        status = "choked";
      } else if (optimisticId === entry.peerId) {
        status = "optimistic";
      } else if (now - entry.connectedAt < graceMs) {
        status = "grace";
      }
      return {
        peerId: entry.peerId,
        bytesDownloadedFromPeer: entry.bytesDownloadedFromPeer,
        bytesUploadedToPeer: entry.bytesUploadedToPeer,
        connectedAt: entry.connectedAt,
        status,
      };
    });
  };

  const getStats = (): SwarmStatsSnapshot => {
    const pieces = getSortedPieces();
    const rawDownloaded = bytesDownloadedP2P + bytesDownloadedHttp;
    const pieceHistorySec = computePieceHistorySec(pieces);
    const { videoTimelineSec, playheadRatio } = getVideoTimelineMetrics();
    return computeSwarmSnapshot(
      connectedPeerIds.size,
      chokedPeers,
      bytesDownloadedP2P,
      bytesDownloadedHttp,
      bytesUploaded,
      startedAtMs,
      {
        infoHash,
        trackerErrors,
        peerConnectErrors,
        recentEvents: [...recentEvents],
        pieces,
        peers: getPeerRows(),
        ramLimitMiB,
        cachedBytesApprox: Math.min(rawDownloaded, ramLimitBytes),
        downloadBps: currentDownloadBps,
        uploadBps: currentUploadBps,
        pieceHistorySec,
        videoTimelineSec: videoTimelineSec || DEFAULT_BACK_BUFFER_SEC,
        playheadRatio,
        speedHistory: [...speedHistory],
      }
    );
  };

  const emitStats = () => {
    if (!destroyed) {
      callbacks.onStatsUpdate?.(getStats());
    }
  };

  const sampleTimer = setInterval(() => {
    if (destroyed) return;
    const totalDl = bytesDownloadedP2P + bytesDownloadedHttp;
    const deltaDl = Math.max(0, totalDl - prevSampleDownloaded);
    const deltaUl = Math.max(0, bytesUploaded - prevSampleUploaded);
    prevSampleDownloaded = totalDl;
    prevSampleUploaded = bytesUploaded;
    currentDownloadBps = deltaDl;
    currentUploadBps = deltaUl;

    const pieces = getSortedPieces();
    speedHistory.push({
      timestampMs: Date.now(),
      downloadBps: currentDownloadBps,
      uploadBps: currentUploadBps,
      pieceHistorySec: computePieceHistorySec(pieces),
    });
    if (speedHistory.length > 900) {
      speedHistory.shift();
    }
    emitStats();
  }, 1000);

  const isDirectP2P = isDirectP2POrigin(invite.originUrl);
  let p2pEngine: HlsJsP2PEngine | null = null;
  let choking: AttachedChokingController | null = null;
  let p2pHlsConfig: ReturnType<HlsJsP2PEngine["getConfigForHlsJs"]> | null = null;

  if (!isDirectP2P) {
    p2pEngine = new HlsJsP2PEngine({
      core: buildCoreP2PConfig(invite.keys.swarmId, ramLimitMiB, () => latestSegmentId),
    });

    choking = attachChokingToEngine(p2pEngine, callbacks.chokingPolicy, {
      onChokedStateChange: (count) => {
        chokedPeers = count;
        emitStats();
      },
    });
    chokingRef = choking;

    p2pEngine.addEventListener("onStreamAdded", ({ stream }) => {
      infoHash = stream.infoHash.slice(0, 8);
      pushEvent("info", `Announced swarm ${infoHash}… (${stream.streamId}, ${ramLimitMiB} MiB RAM)`);
      emitStats();
    });

    p2pEngine.addEventListener("onSegmentStart", ({ segment }) => {
      const dur = Math.max(0, segment.endTime - segment.startTime) || 2;
      upsertPiece(segment.externalId, "loading", 0, dur);
      emitStats();
    });

    p2pEngine.addEventListener("onSegmentLoaded", ({ segment, downloadSource, bytesLength }) => {
      const dur = Math.max(0, segment.endTime - segment.startTime) || 2;
      upsertPiece(segment.externalId, downloadSource, bytesLength, dur);
      emitStats();
    });

    p2pEngine.addEventListener("onSegmentError", ({ segment }) => {
      const dur = Math.max(0, segment.endTime - segment.startTime) || 2;
      upsertPiece(segment.externalId, "error", 0, dur);
      emitStats();
    });

    p2pEngine.addEventListener("onStreamRegistrationError", () => {
      pushEvent("error", "Stream registration failed (P2P inactive)");
      emitStats();
    });

    p2pEngine.addEventListener("onSegmentRegistryMiss", () => {
      pushEvent("warn", "Segment registry miss — loaded via HTTP");
      emitStats();
    });

    p2pEngine.addEventListener("onPeerConnect", ({ peerId, trackerUrl }) => {
      connectedPeerIds.add(peerId);
      pushEvent("info", `Peer ${shortPeer(peerId)} connected via ${formatTrackerHost(trackerUrl)}`);
      emitStats();
    });

    p2pEngine.addEventListener("onPeerClose", ({ peerId }) => {
      connectedPeerIds.delete(peerId);
      pushEvent("info", `Peer ${shortPeer(peerId)} disconnected`);
      emitStats();
    });

    p2pEngine.addEventListener("onPeerConnectError", ({ peerId, trackerUrl, error }) => {
      peerConnectErrors += 1;
      pushEvent(
        "warn",
        `Peer ${shortPeer(peerId)} ICE/WebRTC failed (${error.type}) via ${formatTrackerHost(trackerUrl)}`
      );
      emitStats();
    });

    p2pEngine.addEventListener("onPeerError", ({ peerId, error }) => {
      pushEvent("warn", `Peer ${shortPeer(peerId)} error: ${error.type}`);
      emitStats();
    });

    p2pEngine.addEventListener("onPeerWarning", ({ peerId, warning }) => {
      pushEvent("warn", `Peer ${shortPeer(peerId)} warning: ${warning.type}`);
      emitStats();
    });

    p2pEngine.addEventListener("onTrackerError", ({ trackerUrl, error }) => {
      trackerErrors += 1;
      pushEvent("error", `Tracker ${formatTrackerHost(trackerUrl)}: ${error.type}`);
      emitStats();
    });

    p2pEngine.addEventListener("onTrackerWarning", ({ trackerUrl, warning }) => {
      pushEvent("warn", `Tracker ${formatTrackerHost(trackerUrl)}: ${warning.type}`);
      emitStats();
    });

    p2pEngine.addEventListener("onChunkDownloaded", (bytesLength, downloadSource) => {
      if (downloadSource === "p2p") {
        bytesDownloadedP2P += bytesLength;
      } else {
        bytesDownloadedHttp += bytesLength;
      }
      emitStats();
    });

    p2pEngine.addEventListener("onChunkUploaded", (bytesLength) => {
      bytesUploaded += bytesLength;
      emitStats();
    });

    p2pHlsConfig = p2pEngine.getConfigForHlsJs();
  }

  const manifestGossip =
    !isDirectP2P && invite.manifestPubKey
      ? new ManifestGossipBus(invite.keys.swarmId, invite.manifestPubKey, {
          onVerified: (snap) => {
            if (snap.source === "gossip") {
              pushEvent("info", `Verified Ed25519 manifest #${snap.mediaSequence} via peer gossip`);
              emitStats();
            }
          },
          onRejected: (reason) => {
            pushEvent("error", reason);
            emitStats();
          },
        })
      : null;

  const getKey = () => (destroyed ? null : invite.keys.hlsMediaKey);

  // Wrap the default loader (used by hls.js for #EXT-X-KEY) so `streampeer://local`
  // is always resolved locally from in-memory HKDF key material.
  const WrappedDefaultLoader = createLocalKeyLoaderClass(
    Hls.DefaultConfig.loader,
    getKey
  );

  let WrappedPlaylistLoader: LoaderConstructor<PlaylistLoaderContext>;
  let WrappedFragmentLoader: LoaderConstructor<FragmentLoaderContext>;

  if (isDirectP2P) {
    let latestDirectManifest: DirectManifestPayload | null = null;
    const manifestWaiters: Array<{
      resolve: (m: DirectManifestPayload) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }> = [];

    const directSwarm = new P2PDirectSwarm({
      swarmId: invite.keys.swarmId,
      role: "viewer",
      maxCacheMiB: ramLimitMiB,
      callbacks: {
        onLog: (level, message) => {
          pushEvent(level, message);
          emitStats();
        },
        onPeerChange: (peers) => {
          connectedPeerIds.clear();
          for (const p of peers) connectedPeerIds.add(p.peerId);
          emitStats();
        },
        onBytesDownloaded: (bytes) => {
          bytesDownloadedP2P += bytes;
          emitStats();
        },
        onBytesUploaded: (bytes) => {
          bytesUploaded += bytes;
          emitStats();
        },
        onManifest: (payload, fromPeerId) => {
          void (async () => {
            if (invite.manifestPubKey) {
              const valid = await verifyManifestSignature(
                invite.manifestPubKey,
                payload.text,
                payload.sig
              );
              if (!valid) {
                pushEvent(
                  "error",
                  `Rejected forged Ed25519 manifest from ${fromPeerId.slice(-6)}`
                );
                emitStats();
                return;
              }
            }
            if (latestDirectManifest && payload.seq < latestDirectManifest.seq) {
              return;
            }
            const isFirst = !latestDirectManifest;
            latestDirectManifest = payload;
            // Re-gossip verified manifest to other peers in the mesh
            directSwarm.publishManifest(payload);

            if (isFirst) {
              pushEvent(
                "info",
                `Received verified Ed25519 manifest #${payload.seq} via Direct P2P`
              );
              emitStats();
            }

            while (manifestWaiters.length > 0) {
              const w = manifestWaiters.shift();
              if (w) {
                clearTimeout(w.timer);
                w.resolve(payload);
              }
            }
          })();
        },
      },
    });

    directSwarmRef = directSwarm;
    directSwarm.start();
    pushEvent("info", "Direct P2P (tunnel-free) mode — discovering Peer #0 via trackers");

    const directManifestStore = {
      getLatest: () => latestDirectManifest,
      waitForManifest: (timeoutMs: number) =>
        new Promise<DirectManifestPayload>((resolve, reject) => {
          if (latestDirectManifest) {
            resolve(latestDirectManifest);
            return;
          }
          const timer = setTimeout(() => {
            const idx = manifestWaiters.findIndex((w) => w.timer === timer);
            if (idx >= 0) manifestWaiters.splice(idx, 1);
            reject(new Error("Timed out waiting for Peer #0 manifest over WebRTC"));
          }, timeoutMs);
          manifestWaiters.push({ resolve, reject, timer });
        }),
    };

    WrappedPlaylistLoader = createDirectP2PPlaylistLoaderClass<PlaylistLoaderContext>(
      directManifestStore
    );
    WrappedFragmentLoader = createLocalKeyLoaderClass<FragmentLoaderContext>(
      createDirectP2PFragmentLoaderClass<FragmentLoaderContext>(directSwarm, {
        onSegmentStart: (url) => {
          const id = extractSegmentSequenceFromUrl(url);
          if (id !== null) {
            upsertPiece(id, "loading", 0, segmentDurationSec);
            emitStats();
          }
        },
        onSegmentLoaded: (url, bytes) => {
          const id = extractSegmentSequenceFromUrl(url);
          if (id !== null) {
            upsertPiece(id, "p2p", bytes, segmentDurationSec);
            emitStats();
          }
        },
        onSegmentError: (url, msg) => {
          const id = extractSegmentSequenceFromUrl(url);
          if (id !== null) {
            upsertPiece(id, "error", 0, segmentDurationSec);
          }
          pushEvent("warn", `Direct P2P segment error: ${msg}`);
          emitStats();
        },
      }),
      getKey
    );
  } else {
    if (!p2pHlsConfig) {
      throw new Error("Missing P2P engine HLS configuration");
    }
    WrappedFragmentLoader = createLocalKeyLoaderClass<FragmentLoaderContext>(
      narrowLoaderConstructor<FragmentLoaderContext>(p2pHlsConfig.fLoader, "fLoader"),
      getKey
    );
    WrappedPlaylistLoader = createSignedManifestLoaderClass<PlaylistLoaderContext>(
      narrowLoaderConstructor<PlaylistLoaderContext>(p2pHlsConfig.pLoader, "pLoader"),
      manifestGossip
    );
  }

  const hlsConfig: Partial<HlsConfig> = {
    ...(p2pHlsConfig ?? { lowLatencyMode: false }),
    pLoader: WrappedPlaylistLoader,
    fLoader: WrappedFragmentLoader,
    loader: WrappedDefaultLoader,
    liveSyncDurationCount: LIVE_SYNC_DURATION_COUNT,
    liveMaxLatencyDurationCount: LIVE_MAX_LATENCY_DURATION_COUNT,
    backBufferLength: DEFAULT_BACK_BUFFER_SEC,
    // When rewinding to an older piece, keep buffering forward all the way to
    // the live edge so all newer pieces are fetched and seeded to peers.
    maxBufferLength: DEFAULT_BACK_BUFFER_SEC,
    maxMaxBufferLength: DEFAULT_BACK_BUFFER_SEC,
    fragLoadingMaxRetry: 4,
    fragLoadingRetryDelay: 1000,
  };

  const hls = new Hls(hlsConfig);
  if (p2pEngine) {
    p2pEngine.bindHls(hls);
  }

  callbacks.onStatusChange?.("Connecting to stream and P2P swarm...");

  hls.on(Hls.Events.MANIFEST_PARSED, () => {
    callbacks.onStatusChange?.("Live — P2P swarm active");
    void videoEl.play().catch(() => {
      callbacks.onStatusChange?.("Live — click play to start playback");
    });
  });

  // Sync playlist window into pieceMap so the full 2-minute window appears immediately on join
  hls.on(Hls.Events.LEVEL_LOADED, (_event, data) => {
    const details = data.details;
    if (details.targetduration > 0) {
      segmentDurationSec = Math.round(details.targetduration);
    }
    for (const frag of details.fragments) {
      if (typeof frag.sn === "number") {
        upsertPiece(frag.sn, "available", 0, frag.duration || segmentDurationSec);
      }
    }
    emitStats();
  });

  // Ensure retried/recovered segments individually flip from error/loading -> loaded
  hls.on(Hls.Events.FRAG_LOADED, (_event, data) => {
    const sn = data.frag.sn;
    if (typeof sn === "number") {
      const bytes = data.payload?.byteLength ?? data.frag.stats?.loaded ?? 0;
      upsertPiece(
        sn,
        isDirectP2P ? "p2p" : "http",
        bytes,
        data.frag.duration || segmentDurationSec
      );
      emitStats();
    }
  });

  hls.on(Hls.Events.ERROR, (_event, data) => {
    const httpCode = data.response?.code;
    const httpText = data.response?.text;
    const detail = [
      data.details,
      httpCode ? `HTTP ${httpCode}` : null,
      httpText ? httpText : null,
    ]
      .filter(Boolean)
      .join(" · ");

    if (!data.fatal) {
      if (data.type === Hls.ErrorTypes.NETWORK_ERROR && detail) {
        pushEvent("warn", `HLS network warning: ${detail}`);
        emitStats();
      }
      return;
    }

    pushEvent("error", `HLS fatal ${data.type}: ${detail || "unknown error"}`);

    const isMixedContent =
      typeof window !== "undefined" &&
      window.location.protocol === "https:" &&
      invite.originUrl.startsWith("http://");

    if (data.type === Hls.ErrorTypes.NETWORK_ERROR) {
      if (isMixedContent && (!httpCode || httpCode === 0)) {
        const msg =
          "Blocked by browser Mixed Content (HTTPS viewer cannot fetch http:// origin). Use Cloudflare Quick Tunnel (HTTPS) or an HTTPS origin URL.";
        pushEvent("error", msg);
        callbacks.onStatusChange?.(msg);
        emitStats();
        return;
      }
      callbacks.onStatusChange?.(
        `Network hiccup (${data.details}) — reconnecting to swarm...`
      );
      emitStats();
      hls.startLoad();
      return;
    }
    if (data.type === Hls.ErrorTypes.MEDIA_ERROR) {
      callbacks.onStatusChange?.("Recovering media playback...");
      emitStats();
      hls.recoverMediaError();
      return;
    }
    const msg = `Playback encountered an unrecoverable error (${data.details}).`;
    callbacks.onStatusChange?.(msg);
    callbacks.onFatalError?.(msg);
    emitStats();
  });

  hls.loadSource(invite.originUrl);
  hls.attachMedia(videoEl);
  emitStats();

  return {
    p2pEngine,
    hls,
    choking,
    getStats,
    setChokedPeerCount(count: number) {
      chokedPeers = Math.max(0, count);
      emitStats();
    },
    destroy() {
      if (destroyed) {
        return;
      }
      destroyed = true;
      clearInterval(sampleTimer);
      directSwarmRef?.destroy();
      directSwarmRef = null;
      manifestGossip?.destroy();
      connectedPeerIds.clear();
      try {
        choking?.destroy();
      } catch {
        // Ignore teardown errors
      }
      try {
        hls.destroy();
      } catch {
        // Ignore teardown errors
      }
      try {
        p2pEngine?.destroy();
      } catch {
        // Ignore teardown errors
      }
    },
  };
}
