import type {
  HlsConfig,
  Loader,
  LoaderCallbacks,
  LoaderConfiguration,
  LoaderContext,
  LoaderStats,
} from "hls.js";
import type { DirectManifestPayload, P2PDirectSwarm } from "./directSwarm";
import type { LoaderConstructor } from "@/player/keyLoader";

function makeStats(bytes = 0): LoaderStats {
  const now = typeof performance !== "undefined" ? performance.now() : Date.now();
  return {
    aborted: false,
    loaded: bytes,
    retry: 0,
    total: bytes,
    chunkCount: bytes > 0 ? 1 : 0,
    bwEstimate: 0,
    loading: { start: now, first: now, end: now },
    parsing: { start: 0, end: 0 },
    buffering: { start: 0, first: 0, end: 0 },
  };
}

export interface DirectManifestStore {
  getLatest: () => DirectManifestPayload | null;
  waitForManifest: (timeoutMs: number) => Promise<DirectManifestPayload>;
}

/**
 * hls.js `pLoader` that serves Ed25519-verified `.m3u8` manifests received over
 * WebRTC DataChannels (Peer #0 / peer gossip) without making any HTTP requests.
 */
export function createDirectP2PPlaylistLoaderClass(
  store: DirectManifestStore
): LoaderConstructor {
  return class DirectP2PPlaylistLoader implements Loader<LoaderContext> {
    public context: LoaderContext | null = null;
    public stats: LoaderStats = makeStats();
    private aborted = false;

    constructor(_config: HlsConfig) {}

    public load(
      context: LoaderContext,
      _config: LoaderConfiguration,
      callbacks: LoaderCallbacks<LoaderContext>
    ): void {
      this.context = context;
      this.aborted = false;

      const latest = store.getLatest();
      const promise = latest ? Promise.resolve(latest) : store.waitForManifest(20_000);

      void promise.then(
        (manifest) => {
          if (this.aborted) return;
          this.stats = makeStats(manifest.text.length);
          callbacks.onSuccess(
            {
              url: context.url,
              data: manifest.text,
              code: 200,
              text: "OK",
            },
            this.stats,
            context,
            null
          );
        },
        (err: unknown) => {
          if (this.aborted) return;
          callbacks.onError(
            {
              code: 504,
              text: err instanceof Error ? err.message : "Waiting for P2P manifest timed out",
            },
            context,
            null,
            this.stats
          );
        }
      );
    }

    public abort(): void {
      this.aborted = true;
      this.stats.aborted = true;
    }

    public destroy(): void {
      this.aborted = true;
      this.context = null;
    }

    public getCacheAge(): number | null {
      return 0;
    }

    public getResponseHeader(_name: string): string | null {
      return null;
    }
  };
}

/**
 * hls.js `fLoader` that fetches AES-128 encrypted `.ts` segments purely over
 * WebRTC DataChannels (`P2PDirectSwarm`) and caches/re-seeds them to other peers.
 */
export function createDirectP2PFragmentLoaderClass(
  swarm: P2PDirectSwarm,
  hooks: {
    onSegmentStart?: (url: string) => void;
    onSegmentLoaded?: (url: string, bytes: number) => void;
    onSegmentError?: (url: string, message: string) => void;
  } = {}
): LoaderConstructor {
  return class DirectP2PFragmentLoader implements Loader<LoaderContext> {
    public context: LoaderContext | null = null;
    public stats: LoaderStats = makeStats();
    private aborted = false;

    constructor(_config: HlsConfig) {}

    public load(
      context: LoaderContext,
      _config: LoaderConfiguration,
      callbacks: LoaderCallbacks<LoaderContext>
    ): void {
      this.context = context;
      this.aborted = false;

      let fileName = context.url;
      try {
        const parsed = new URL(context.url);
        fileName = parsed.pathname.replace(/^\/+/, "");
      } catch {
        const idx = context.url.lastIndexOf("/");
        fileName = idx >= 0 ? context.url.slice(idx + 1) : context.url;
      }

      hooks.onSegmentStart?.(context.url);

      void swarm.requestFile(fileName, 15_000).then(
        (bytes) => {
          if (this.aborted) return;
          const copy = new ArrayBuffer(bytes.byteLength);
          new Uint8Array(copy).set(bytes);
          this.stats = makeStats(bytes.byteLength);
          hooks.onSegmentLoaded?.(context.url, bytes.byteLength);
          callbacks.onSuccess(
            {
              url: context.url,
              data: copy,
              code: 200,
              text: "OK",
            },
            this.stats,
            context,
            null
          );
        },
        (err: unknown) => {
          if (this.aborted) return;
          const msg = err instanceof Error ? err.message : String(err);
          hooks.onSegmentError?.(context.url, msg);
          callbacks.onError(
            { code: 503, text: msg },
            context,
            null,
            this.stats
          );
        }
      );
    }

    public abort(): void {
      this.aborted = true;
      this.stats.aborted = true;
    }

    public destroy(): void {
      this.aborted = true;
      this.context = null;
    }

    public getCacheAge(): number | null {
      return null;
    }

    public getResponseHeader(_name: string): string | null {
      return null;
    }
  };
}
