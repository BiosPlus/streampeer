import type {
  HlsConfig,
  Loader,
  LoaderCallbacks,
  LoaderConfiguration,
  LoaderContext,
  LoaderStats,
} from "hls.js";
import { verifyManifestSignature } from "@/crypto";
import type { LoaderConstructor } from "@/player/keyLoader";
import { createEmptyLoaderStats } from "@/player/loaderStats";

export const MANIFEST_SIG_HEADER = "X-StreamPeer-Sig";
export const GOSSIP_FRESHNESS_MS = 3000;

export interface VerifiedManifestSnapshot {
  mediaSequence: number;
  manifestText: string;
  signature: string;
  receivedAtMs: number;
  source: "http" | "gossip";
}

interface GossipWireMessage {
  type: "manifest-v1";
  manifestText: string;
  signature: string;
}

export function parseMediaSequence(manifestText: string): number {
  const match = /#EXT-X-MEDIA-SEQUENCE:(\d+)/.exec(manifestText);
  if (!match || !match[1]) return 0;
  const parsed = Number.parseInt(match[1], 10);
  return Number.isFinite(parsed) ? parsed : 0;
}

/**
 * Authenticates and gossips Ed25519-signed `.m3u8` manifests across tabs/peers
 * in the same swarm. Rejects forged signatures and regressed media sequences.
 */
export class ManifestGossipBus {
  private readonly pubKey: Uint8Array;
  private readonly onVerified?: (snapshot: VerifiedManifestSnapshot) => void;
  private readonly onRejected?: (reason: string) => void;
  private channel: BroadcastChannel | null = null;
  private latest: VerifiedManifestSnapshot | null = null;
  private lastServedSequence = -1;

  constructor(
    swarmId: string,
    pubKey: Uint8Array,
    callbacks: {
      onVerified?: (snapshot: VerifiedManifestSnapshot) => void;
      onRejected?: (reason: string) => void;
    } = {}
  ) {
    this.pubKey = pubKey;
    this.onVerified = callbacks.onVerified;
    this.onRejected = callbacks.onRejected;

    if (typeof BroadcastChannel !== "undefined") {
      try {
        this.channel = new BroadcastChannel(`streampeer-manifest-${swarmId}`);
        this.channel.onmessage = (event: MessageEvent<GossipWireMessage>) => {
          const msg = event.data;
          if (msg && msg.type === "manifest-v1") {
            void this.ingest(msg.manifestText, msg.signature, "gossip");
          }
        };
      } catch {
        this.channel = null;
      }
    }
  }

  public async ingest(
    manifestText: string,
    signature: string,
    source: "http" | "gossip",
    nowMs = Date.now()
  ): Promise<boolean> {
    const valid = await verifyManifestSignature(this.pubKey, manifestText, signature);
    if (!valid) {
      this.onRejected?.(`Invalid Ed25519 manifest signature (${source})`);
      return false;
    }

    const mediaSequence = parseMediaSequence(manifestText);
    if (this.latest && mediaSequence < this.latest.mediaSequence) {
      this.onRejected?.(`Regressed media sequence #${mediaSequence} < #${this.latest.mediaSequence}`);
      return false;
    }

    const isNewer =
      !this.latest ||
      mediaSequence > this.latest.mediaSequence ||
      manifestText !== this.latest.manifestText;

    const snapshot: VerifiedManifestSnapshot = {
      mediaSequence,
      manifestText,
      signature,
      receivedAtMs: nowMs,
      source,
    };
    this.latest = snapshot;

    if (isNewer) {
      this.onVerified?.(snapshot);
      if (source === "http" && this.channel) {
        const msg: GossipWireMessage = {
          type: "manifest-v1",
          manifestText,
          signature,
        };
        try {
          this.channel.postMessage(msg);
        } catch {
          // Ignore closed channel
        }
      }
    }

    return true;
  }

  /**
   * Returns a fresh Ed25519-verified gossiped manifest if received within
   * `GOSSIP_FRESHNESS_MS` and newer than what this player last consumed.
   */
  public consumeFreshGossip(nowMs = Date.now()): VerifiedManifestSnapshot | null {
    if (!this.latest) return null;
    if (this.latest.source !== "gossip") return null;
    if (nowMs - this.latest.receivedAtMs > GOSSIP_FRESHNESS_MS) return null;
    if (this.latest.mediaSequence <= this.lastServedSequence) return null;

    this.lastServedSequence = this.latest.mediaSequence;
    return this.latest;
  }

  public markServed(mediaSequence: number): void {
    if (mediaSequence > this.lastServedSequence) {
      this.lastServedSequence = mediaSequence;
    }
  }

  public reportRejection(reason: string): void {
    this.onRejected?.(reason);
  }

  public getLatest(): VerifiedManifestSnapshot | null {
    return this.latest;
  }

  public destroy(): void {
    if (this.channel) {
      try {
        this.channel.close();
      } catch {
        // Ignore
      }
      this.channel = null;
    }
  }
}

function readHeaderFromNetworkDetails(
  networkDetails: unknown,
  headerName: string
): string | null {
  if (!networkDetails || typeof networkDetails !== "object") {
    return null;
  }

  const maybeXhr = networkDetails as { getResponseHeader?: unknown };
  if (typeof maybeXhr.getResponseHeader === "function") {
    const getHeader = maybeXhr.getResponseHeader as (name: string) => string | null;
    try {
      const value =
        getHeader.call(networkDetails, headerName) ??
        getHeader.call(networkDetails, headerName.toLowerCase());
      if (value) return value;
    } catch {
      // Ignore closed/invalid XHR header reads
    }
  }

  const maybeHeaders = (networkDetails as { headers?: unknown }).headers;
  if (maybeHeaders && typeof maybeHeaders === "object") {
    const headersObj = maybeHeaders as { get?: unknown };
    if (typeof headersObj.get === "function") {
      const getHeader = headersObj.get as (name: string) => string | null;
      const value =
        getHeader.call(maybeHeaders, headerName) ??
        getHeader.call(maybeHeaders, headerName.toLowerCase());
      if (value) return value;
    } else {
      const target = headerName.toLowerCase();
      for (const [k, v] of Object.entries(maybeHeaders as Record<string, unknown>)) {
        if (k.toLowerCase() === target && typeof v === "string" && v) {
          return v;
        }
      }
    }
  }

  return null;
}

/**
 * Wraps `p2p-media-loader-hlsjs`'s `pLoader` so Ed25519-signed `.m3u8` manifests
 * are verified on HTTP fetch, gossiped to peers, and served from verified peer
 * gossip when fresh to eliminate redundant HTTP origin polling.
 */
export function createSignedManifestLoaderClass<T extends LoaderContext = LoaderContext>(
  BasePLoader: LoaderConstructor<T>,
  gossipBus: ManifestGossipBus | null
): LoaderConstructor<T> {
  if (!gossipBus) {
    return BasePLoader;
  }

  return class SignedManifestPlaylistLoader implements Loader<T> {
    private readonly inner: Loader<T>;
    private localAborted = false;
    private servingGossip = false;
    private localContext: T | null = null;
    private gossipStats: LoaderStats = createEmptyLoaderStats();
    private lastNetworkDetails: unknown = null;

    constructor(config: HlsConfig) {
      this.inner = new BasePLoader(config);
    }

    public get context(): T | null {
      return this.servingGossip ? this.localContext : this.inner.context;
    }

    public set context(value: T | null) {
      this.localContext = value;
      if (!this.servingGossip) {
        this.inner.context = value;
      }
    }

    public get stats(): LoaderStats {
      return this.servingGossip ? this.gossipStats : this.inner.stats;
    }

    public set stats(value: LoaderStats) {
      if (this.servingGossip) {
        this.gossipStats = value;
      } else {
        this.inner.stats = value;
      }
    }

    public load(
      context: T,
      config: LoaderConfiguration,
      callbacks: LoaderCallbacks<T>
    ): void {
      this.localContext = context;
      this.localAborted = false;
      this.lastNetworkDetails = null;

      const fresh = gossipBus.consumeFreshGossip();
      if (fresh) {
        this.servingGossip = true;
        const now = typeof performance !== "undefined" ? performance.now() : Date.now();
        this.gossipStats = createEmptyLoaderStats({
          bytes: fresh.manifestText.length,
          now,
        });
        queueMicrotask(() => {
          if (this.localAborted) return;
          callbacks.onSuccess(
            {
              url: context.url,
              data: fresh.manifestText,
              code: 200,
              text: "OK",
            },
            this.gossipStats,
            context,
            null
          );
        });
        return;
      }

      this.servingGossip = false;
      this.inner.load(context, config, {
        ...callbacks,
        onSuccess: (response, stats, ctx, networkDetails) => {
          this.lastNetworkDetails = networkDetails;
          if (typeof response.data !== "string") {
            callbacks.onSuccess(response, stats, ctx, networkDetails);
            return;
          }

          const sig =
            readHeaderFromNetworkDetails(networkDetails, MANIFEST_SIG_HEADER) ??
            this.inner.getResponseHeader?.(MANIFEST_SIG_HEADER) ??
            this.inner.getResponseHeader?.(MANIFEST_SIG_HEADER.toLowerCase()) ??
            null;

          if (!sig || !sig.trim()) {
            const reason = `Missing required ${MANIFEST_SIG_HEADER} Ed25519 manifest signature (http)`;
            gossipBus.reportRejection(reason);
            callbacks.onError(
              { code: 403, text: reason },
              ctx,
              networkDetails,
              stats
            );
            return;
          }

          const manifestText = response.data;
          void gossipBus.ingest(manifestText, sig, "http").then((ok) => {
            if (this.localAborted) return;
            if (!ok) {
              callbacks.onError(
                { code: 403, text: "Ed25519 manifest signature verification failed" },
                ctx,
                networkDetails,
                stats
              );
              return;
            }
            gossipBus.markServed(parseMediaSequence(manifestText));
            callbacks.onSuccess(response, stats, ctx, networkDetails);
          });
        },
      });
    }

    public abort(): void {
      if (this.servingGossip) {
        this.localAborted = true;
        this.gossipStats.aborted = true;
        return;
      }
      this.inner.abort();
    }

    public destroy(): void {
      this.localAborted = true;
      this.localContext = null;
      this.lastNetworkDetails = null;
      this.inner.destroy();
    }

    public getCacheAge(): number | null {
      return this.servingGossip ? 0 : (this.inner.getCacheAge?.() ?? null);
    }

    public getResponseHeader(name: string): string | null {
      if (this.servingGossip) {
        return null;
      }
      return (
        readHeaderFromNetworkDetails(this.lastNetworkDetails, name) ??
        this.inner.getResponseHeader?.(name) ??
        null
      );
    }
  };
}
