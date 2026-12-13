import Hls, { type HlsConfig } from "hls.js";
import { HlsJsP2PEngine } from "p2p-media-loader-hlsjs";
import type { DecryptedInvite } from "../crypto";
import {
  attachChokingToEngine,
  type AttachedChokingController,
  type ChokingPolicyConfig,
} from "../p2p/choking";
import { createLocalKeyLoaderClass, type LoaderConstructor } from "./keyLoader";

export const DEFAULT_ANNOUNCE_TRACKERS: readonly string[] = [
  "wss://tracker.webtorrent.dev",
  "wss://tracker.openwebtorrent.com",
  "wss://tracker.novage.com.ua",
];

export const LIVE_SYNC_DURATION_COUNT = 4;
export const LIVE_MAX_LATENCY_DURATION_COUNT = 8;

export interface SwarmStatsSnapshot {
  connectedPeers: number;
  chokedPeers: number;
  bytesDownloadedP2P: number;
  bytesDownloadedHttp: number;
  bytesUploaded: number;
  p2pRatioPercent: number;
  shareRatio: number;
  startedAtMs: number;
}

export interface StreamPlayerCallbacks {
  onStatusChange?: (status: string) => void;
  onStatsUpdate?: (stats: SwarmStatsSnapshot) => void;
  onFatalError?: (message: string) => void;
  chokingPolicy?: Partial<ChokingPolicyConfig>;
}

export interface StreamPlayerController {
  readonly p2pEngine: HlsJsP2PEngine;
  readonly hls: Hls;
  readonly choking: AttachedChokingController;
  getStats: () => SwarmStatsSnapshot;
  setChokedPeerCount: (count: number) => void;
  destroy: () => void;
}

export function buildCoreP2PConfig(swarmId: string) {
  return {
    swarmId,
    announceTrackers: [...DEFAULT_ANNOUNCE_TRACKERS],
  };
}

export function computeSwarmSnapshot(
  connectedPeers: number,
  chokedPeers: number,
  bytesDownloadedP2P: number,
  bytesDownloadedHttp: number,
  bytesUploaded: number,
  startedAtMs: number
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
  };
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
  const connectedPeerIds = new Set<string>();
  let chokedPeers = 0;
  let bytesDownloadedP2P = 0;
  let bytesDownloadedHttp = 0;
  let bytesUploaded = 0;
  let destroyed = false;

  const getStats = (): SwarmStatsSnapshot =>
    computeSwarmSnapshot(
      connectedPeerIds.size,
      chokedPeers,
      bytesDownloadedP2P,
      bytesDownloadedHttp,
      bytesUploaded,
      startedAtMs
    );

  const emitStats = () => {
    if (!destroyed) {
      callbacks.onStatsUpdate?.(getStats());
    }
  };

  const p2pEngine = new HlsJsP2PEngine({
    core: buildCoreP2PConfig(invite.keys.swarmId),
  });

  const choking = attachChokingToEngine(p2pEngine, callbacks.chokingPolicy, {
    onChokedStateChange: (count) => {
      chokedPeers = count;
      emitStats();
    },
  });

  p2pEngine.addEventListener("onPeerConnect", ({ peerId }) => {
    connectedPeerIds.add(peerId);
    emitStats();
  });

  p2pEngine.addEventListener("onPeerClose", ({ peerId }) => {
    connectedPeerIds.delete(peerId);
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

  const p2pHlsConfig = p2pEngine.getConfigForHlsJs();
  const getKey = () => (destroyed ? null : invite.keys.hlsMediaKey);

  // Wrap both the default loader (used by hls.js for #EXT-X-KEY) and the P2P
  // fragment loader so `streampeer://local` is always resolved locally.
  const WrappedDefaultLoader = createLocalKeyLoaderClass(
    Hls.DefaultConfig.loader as unknown as LoaderConstructor,
    getKey
  );
  const WrappedFragmentLoader = createLocalKeyLoaderClass(
    p2pHlsConfig.fLoader as LoaderConstructor,
    getKey
  );

  const hlsConfig: Partial<HlsConfig> = {
    lowLatencyMode: p2pHlsConfig.lowLatencyMode,
    pLoader: p2pHlsConfig.pLoader as HlsConfig["pLoader"],
    fLoader: WrappedFragmentLoader as unknown as HlsConfig["fLoader"],
    loader: WrappedDefaultLoader as unknown as HlsConfig["loader"],
    liveSyncDurationCount: LIVE_SYNC_DURATION_COUNT,
    liveMaxLatencyDurationCount: LIVE_MAX_LATENCY_DURATION_COUNT,
  };

  const hls = new Hls(hlsConfig);
  p2pEngine.bindHls(hls);

  callbacks.onStatusChange?.("Connecting to stream and P2P swarm...");

  hls.on(Hls.Events.MANIFEST_PARSED, () => {
    callbacks.onStatusChange?.("Live — P2P swarm active");
    void videoEl.play().catch(() => {
      callbacks.onStatusChange?.("Live — click play to start playback");
    });
  });

  hls.on(Hls.Events.ERROR, (_event, data) => {
    if (!data.fatal) {
      return;
    }
    if (data.type === Hls.ErrorTypes.NETWORK_ERROR) {
      callbacks.onStatusChange?.("Network hiccup — reconnecting to swarm...");
      hls.startLoad();
      return;
    }
    if (data.type === Hls.ErrorTypes.MEDIA_ERROR) {
      callbacks.onStatusChange?.("Recovering media playback...");
      hls.recoverMediaError();
      return;
    }
    const msg = "Playback encountered an unrecoverable error.";
    callbacks.onStatusChange?.(msg);
    callbacks.onFatalError?.(msg);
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
      connectedPeerIds.clear();
      try {
        choking.destroy();
      } catch {
        // Ignore teardown errors
      }
      try {
        hls.destroy();
      } catch {
        // Ignore teardown errors
      }
      try {
        p2pEngine.destroy();
      } catch {
        // Ignore teardown errors
      }
    },
  };
}
