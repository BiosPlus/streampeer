import type { HlsJsP2PEngine } from "p2p-media-loader-hlsjs";

export interface PeerLedgerEntry {
  readonly peerId: string;
  bytesUploadedToPeer: number;
  bytesDownloadedFromPeer: number;
  readonly connectedAt: number;
  isChoked: boolean;
}

export interface ChokingPolicyConfig {
  /** Bootstrap grace period before choking rules apply (default: 30,000 ms) */
  graceWindowMs: number;
  /** Interval for rotating the single optimistic unchoke slot (default: 15,000 ms) */
  optimisticRotationMs: number;
  /** Upload bytes threshold with zero return before choking (default: 2 MiB) */
  zeroReturnThresholdBytes: number;
  /** Minimum peer share ratio (downloadedFromPeer / uploadedToPeer) (default: 0.25) */
  minShareRatio: number;
  /** Minimum uploaded bytes before share ratio check applies (default: 512 KiB) */
  minRatioEvaluationBytes: number;
  /** Peer slot ceiling above which choked peers' DataChannels are closed (default: 40) */
  maxPeerSlots: number;
}

export const DEFAULT_CHOKING_POLICY: Readonly<ChokingPolicyConfig> = {
  graceWindowMs: 30_000,
  optimisticRotationMs: 15_000,
  zeroReturnThresholdBytes: 2 * 1024 * 1024, // 2 MiB
  minShareRatio: 0.25,
  minRatioEvaluationBytes: 512 * 1024, // 512 KiB
  maxPeerSlots: 40,
};

export interface ChokingCallbacks {
  onChokedStateChange?: (chokedCount: number, ledger: readonly PeerLedgerEntry[]) => void;
  onRefuseSegmentRequest?: (peerId: string) => void;
  onEvictPeer?: (peerId: string) => void;
}

/**
 * Tit-for-tat anti-leeching peer choking engine for StreamPeer.
 *
 * - Maintains a per-peer ledger (`bytesUploadedToPeer`, `bytesDownloadedFromPeer`, `connectedAt`, `isChoked`).
 * - Grants every newly connected peer a 30s bootstrap grace window.
 * - Maintains 1 optimistic unchoke slot rotating every 15s so starved/new peers can re-enter.
 * - Marks peers choked when outside the grace window (and not holding the optimistic slot)
 *   if they pull > 2 MiB with 0 bytes returned or fall below `minShareRatio` (default 0.25).
 * - Refuses incoming segment requests from choked peers and closes their DataChannels when peer slots are needed.
 */
export class ChokingManager {
  private readonly policy: ChokingPolicyConfig;
  private readonly callbacks: ChokingCallbacks;
  private readonly peers = new Map<string, PeerLedgerEntry>();
  private readonly dataChannels = new Map<string, RTCDataChannel>();
  private optimisticPeerId: string | null = null;
  private optimisticRotationCursor = 0;
  private lastOptimisticRotationAt = 0;
  private lastChokedCount = 0;

  constructor(
    config: Partial<ChokingPolicyConfig> = {},
    callbacks: ChokingCallbacks = {}
  ) {
    this.policy = { ...DEFAULT_CHOKING_POLICY, ...config };
    this.callbacks = callbacks;
  }

  public getPolicy(): Readonly<ChokingPolicyConfig> {
    return this.policy;
  }

  public getOptimisticPeerId(): string | null {
    return this.optimisticPeerId;
  }

  public getPeer(peerId: string): Readonly<PeerLedgerEntry> | undefined {
    return this.peers.get(peerId);
  }

  public getLedger(): PeerLedgerEntry[] {
    return Array.from(this.peers.values(), (entry) => ({ ...entry }));
  }

  public getChokedCount(): number {
    let count = 0;
    for (const entry of this.peers.values()) {
      if (entry.isChoked) {
        count += 1;
      }
    }
    return count;
  }

  public registerDataChannel(peerId: string, channel: RTCDataChannel): void {
    this.dataChannels.set(peerId, channel);
  }

  public onPeerConnect(peerId: string, nowMs = Date.now()): void {
    if (!this.peers.has(peerId)) {
      this.peers.set(peerId, {
        peerId,
        bytesUploadedToPeer: 0,
        bytesDownloadedFromPeer: 0,
        connectedAt: nowMs,
        isChoked: false,
      });
    }
    this.evaluateAll(nowMs);
    this.evictIfSlotsNeeded(nowMs);
  }

  public onPeerClose(peerId: string, nowMs = Date.now()): void {
    this.peers.delete(peerId);
    this.dataChannels.delete(peerId);
    if (this.optimisticPeerId === peerId) {
      this.optimisticPeerId = null;
      this.rotateOptimisticUnchoke(nowMs);
    }
    this.notifyIfChanged();
  }

  public recordUpload(peerId: string, bytes: number, nowMs = Date.now()): void {
    if (bytes <= 0) return;
    let entry = this.peers.get(peerId);
    if (!entry) {
      entry = {
        peerId,
        bytesUploadedToPeer: 0,
        bytesDownloadedFromPeer: 0,
        connectedAt: nowMs,
        isChoked: false,
      };
      this.peers.set(peerId, entry);
    }
    entry.bytesUploadedToPeer += bytes;
    this.evaluatePeer(entry, nowMs);
    this.notifyIfChanged();
  }

  public recordDownload(peerId: string, bytes: number, nowMs = Date.now()): void {
    if (bytes <= 0) return;
    let entry = this.peers.get(peerId);
    if (!entry) {
      entry = {
        peerId,
        bytesUploadedToPeer: 0,
        bytesDownloadedFromPeer: 0,
        connectedAt: nowMs,
        isChoked: false,
      };
      this.peers.set(peerId, entry);
    }
    entry.bytesDownloadedFromPeer += bytes;
    this.evaluatePeer(entry, nowMs);
    this.notifyIfChanged();
  }

  /**
   * Determines whether a peer violates tit-for-tat reciprocity (ignoring the
   * optimistic unchoke slot).
   */
  public wouldBeChoked(entry: PeerLedgerEntry, nowMs = Date.now()): boolean {
    if (nowMs - entry.connectedAt < this.policy.graceWindowMs) {
      return false;
    }

    if (
      entry.bytesUploadedToPeer > this.policy.zeroReturnThresholdBytes &&
      entry.bytesDownloadedFromPeer === 0
    ) {
      return true;
    }

    if (entry.bytesUploadedToPeer >= this.policy.minRatioEvaluationBytes) {
      const ratio = entry.bytesDownloadedFromPeer / entry.bytesUploadedToPeer;
      if (ratio < this.policy.minShareRatio) {
        return true;
      }
    }

    return false;
  }

  private evaluatePeer(entry: PeerLedgerEntry, nowMs: number): void {
    if (this.optimisticPeerId === entry.peerId) {
      entry.isChoked = false;
      return;
    }
    entry.isChoked = this.wouldBeChoked(entry, nowMs);
  }

  public evaluateAll(nowMs = Date.now()): void {
    if (
      this.lastOptimisticRotationAt === 0 ||
      nowMs - this.lastOptimisticRotationAt >= this.policy.optimisticRotationMs
    ) {
      this.rotateOptimisticUnchoke(nowMs);
    }

    for (const entry of this.peers.values()) {
      this.evaluatePeer(entry, nowMs);
    }
    this.notifyIfChanged();
  }

  /**
   * Rotates the single optimistic unchoke slot among peers that would otherwise
   * be choked (or falls back to any connected peer if none are choked).
   */
  public rotateOptimisticUnchoke(nowMs = Date.now()): string | null {
    this.lastOptimisticRotationAt = nowMs;

    const chokedCandidates: PeerLedgerEntry[] = [];
    for (const entry of this.peers.values()) {
      if (this.wouldBeChoked(entry, nowMs)) {
        chokedCandidates.push(entry);
      }
    }

    if (chokedCandidates.length === 0) {
      this.optimisticPeerId = null;
      for (const entry of this.peers.values()) {
        this.evaluatePeer(entry, nowMs);
      }
      this.notifyIfChanged();
      return null;
    }

    chokedCandidates.sort((a, b) => a.peerId.localeCompare(b.peerId));
    const index = this.optimisticRotationCursor % chokedCandidates.length;
    this.optimisticRotationCursor = (index + 1) % chokedCandidates.length;
    this.optimisticPeerId = chokedCandidates[index]!.peerId;

    for (const entry of this.peers.values()) {
      this.evaluatePeer(entry, nowMs);
    }
    this.notifyIfChanged();
    return this.optimisticPeerId;
  }

  /**
   * Returns true if an incoming segment request from `peerId` should be refused.
   */
  public shouldRefuseSegmentRequest(peerId: string, nowMs = Date.now()): boolean {
    const entry = this.peers.get(peerId);
    if (!entry) {
      return false;
    }
    this.evaluatePeer(entry, nowMs);
    if (entry.isChoked) {
      this.callbacks.onRefuseSegmentRequest?.(peerId);
      return true;
    }
    return false;
  }

  /**
   * Selects the worst choked peer (highest net leeched bytes) when peer slots
   * are at or above `maxPeerSlots`.
   */
  public selectPeerToEvict(nowMs = Date.now()): string | null {
    if (this.peers.size < this.policy.maxPeerSlots) {
      return null;
    }

    let worst: PeerLedgerEntry | null = null;
    let worstDeficit = -1;

    for (const entry of this.peers.values()) {
      this.evaluatePeer(entry, nowMs);
      if (!entry.isChoked) continue;
      const deficit = entry.bytesUploadedToPeer - entry.bytesDownloadedFromPeer;
      if (deficit > worstDeficit) {
        worstDeficit = deficit;
        worst = entry;
      }
    }

    return worst ? worst.peerId : null;
  }

  /**
   * Closes the DataChannel of the worst choked peer when peer slots are needed.
   */
  public evictIfSlotsNeeded(nowMs = Date.now()): string | null {
    const victimId = this.selectPeerToEvict(nowMs);
    if (!victimId) {
      return null;
    }

    const channel = this.dataChannels.get(victimId);
    if (channel && channel.readyState !== "closed") {
      try {
        channel.close();
      } catch {
        // Ignore already-closed channel errors
      }
    }

    this.callbacks.onEvictPeer?.(victimId);
    return victimId;
  }

  public reset(): void {
    this.peers.clear();
    this.dataChannels.clear();
    this.optimisticPeerId = null;
    this.optimisticRotationCursor = 0;
    this.lastOptimisticRotationAt = 0;
    this.lastChokedCount = 0;
  }

  private notifyIfChanged(): void {
    const count = this.getChokedCount();
    if (count !== this.lastChokedCount) {
      this.lastChokedCount = count;
      this.callbacks.onChokedStateChange?.(count, this.getLedger());
    }
  }
}

export interface AttachedChokingController {
  readonly manager: ChokingManager;
  destroy: () => void;
}

/**
 * Wires a `ChokingManager` to a live `HlsJsP2PEngine` v5 instance:
 * - Feeds `onPeerConnect`, `onPeerClose`, `onChunkUploaded`, and `onChunkDownloaded` into the ledger.
 * - Runs periodic evaluation & 15-second optimistic unchoke rotation.
 * - Dynamically pauses P2P uploads when every connected peer is choked, resuming as soon as any peer is unchoked.
 */
export function attachChokingToEngine(
  p2pEngine: HlsJsP2PEngine,
  config: Partial<ChokingPolicyConfig> = {},
  callbacks: ChokingCallbacks = {}
): AttachedChokingController {
  let uploadPaused = false;

  const syncGlobalUploadGuard = (manager: ChokingManager) => {
    const ledger = manager.getLedger();
    const allChoked = ledger.length > 0 && ledger.every((p) => p.isChoked);
    if (allChoked !== uploadPaused) {
      uploadPaused = allChoked;
      p2pEngine.applyDynamicConfig({
        core: { isP2PUploadDisabled: allChoked },
      });
    }
  };

  const manager = new ChokingManager(config, {
    ...callbacks,
    onChokedStateChange: (chokedCount, ledger) => {
      syncGlobalUploadGuard(manager);
      callbacks.onChokedStateChange?.(chokedCount, ledger);
    },
  });

  const handlePeerConnect = ({ peerId }: { peerId: string }) => {
    manager.onPeerConnect(peerId);
    syncGlobalUploadGuard(manager);
  };

  const handlePeerClose = ({ peerId }: { peerId: string }) => {
    manager.onPeerClose(peerId);
    syncGlobalUploadGuard(manager);
  };

  const handleChunkUploaded = (bytesLength: number, peerId: string) => {
    manager.recordUpload(peerId, bytesLength);
    syncGlobalUploadGuard(manager);
  };

  const handleChunkDownloaded = (
    bytesLength: number,
    downloadSource: "http" | "p2p",
    peerId: string | undefined
  ) => {
    if (downloadSource === "p2p" && peerId) {
      manager.recordDownload(peerId, bytesLength);
      syncGlobalUploadGuard(manager);
    }
  };

  p2pEngine.addEventListener("onPeerConnect", handlePeerConnect);
  p2pEngine.addEventListener("onPeerClose", handlePeerClose);
  p2pEngine.addEventListener("onChunkUploaded", handleChunkUploaded);
  p2pEngine.addEventListener("onChunkDownloaded", handleChunkDownloaded);

  const timer = setInterval(() => {
    manager.evaluateAll();
    manager.evictIfSlotsNeeded();
    syncGlobalUploadGuard(manager);
  }, 5_000);

  return {
    manager,
    destroy() {
      clearInterval(timer);
      p2pEngine.removeEventListener("onPeerConnect", handlePeerConnect);
      p2pEngine.removeEventListener("onPeerClose", handlePeerClose);
      p2pEngine.removeEventListener("onChunkUploaded", handleChunkUploaded);
      p2pEngine.removeEventListener("onChunkDownloaded", handleChunkDownloaded);
      manager.reset();
    },
  };
}
