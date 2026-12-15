import type {
  HlsConfig,
  Loader,
  LoaderCallbacks,
  LoaderConfiguration,
  LoaderContext,
  LoaderStats,
} from "hls.js";

/**
 * Sentinel HLS #EXT-X-KEY URI intercepted locally by StreamPeer.
 * No network request is ever issued for this URI.
 */
export const LOCAL_KEY_URI = "streampeer://local";

export type LoaderConstructor<T extends LoaderContext = LoaderContext> = new (
  config: HlsConfig
) => Loader<T>;

/**
 * Creates a fresh `hls.js` `LoaderStats` object, optionally seeded with byte
 * counts and a loading timestamp.
 */
export function createEmptyLoaderStats(options?: {
  bytes?: number;
  now?: number;
}): LoaderStats {
  const bytes = options?.bytes ?? 0;
  const now = options?.now ?? 0;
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

/**
 * Decodes a base64-encoded 16-byte AES-128 key returned by the local Tauri IPC
 * command `get_preview_key`. Returns `null` if malformed or not 16 bytes.
 */
export function decodeBase64Key(base64: string): Uint8Array | null {
  try {
    const binary = atob(base64.trim());
    if (binary.length !== 16) {
      return null;
    }
    const bytes = new Uint8Array(16);
    for (let i = 0; i < 16; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  } catch {
    return null;
  }
}

/**
 * Wraps an HLS.js loader class so that any request whose URL equals
 * `streampeer://local` is resolved immediately in memory with the derived
 * 16-byte AES-128 media key ArrayBuffer. All other requests delegate
 * untouched to `BaseLoader`.
 */
export function createLocalKeyLoaderClass<T extends LoaderContext = LoaderContext>(
  BaseLoader: LoaderConstructor<T>,
  getHlsMediaKey: () => Uint8Array | null
): LoaderConstructor<T> {
  return class StreamPeerLocalKeyLoader implements Loader<T> {
    private readonly inner: Loader<T>;
    private localAborted = false;
    private handlingLocal = false;

    public context: T | null = null;
    public stats: LoaderStats = createEmptyLoaderStats();

    constructor(config: HlsConfig) {
      this.inner = new BaseLoader(config);
    }

    public load(
      context: T,
      config: LoaderConfiguration,
      callbacks: LoaderCallbacks<T>
    ): void {
      this.context = context;
      this.localAborted = false;

      if (context.url === LOCAL_KEY_URI) {
        this.handlingLocal = true;
        const now =
          typeof performance !== "undefined" ? performance.now() : Date.now();
        this.stats = createEmptyLoaderStats({ now });

        const keyBytes = getHlsMediaKey();
        if (!keyBytes || keyBytes.byteLength !== 16) {
          queueMicrotask(() => {
            if (this.localAborted) return;
            callbacks.onError(
              { code: 0, text: "Local AES-128 media key unavailable" },
              context,
              null,
              this.stats
            );
          });
          return;
        }

        // Copy into a fresh ArrayBuffer so downstream consumers cannot mutate
        // or detach our in-memory key buffer.
        const keyBuffer = new ArrayBuffer(16);
        new Uint8Array(keyBuffer).set(keyBytes);

        queueMicrotask(() => {
          if (this.localAborted) {
            return;
          }
          const done =
            typeof performance !== "undefined" ? performance.now() : Date.now();
          this.stats.loaded = 16;
          this.stats.total = 16;
          this.stats.chunkCount = 1;
          this.stats.loading.first = done;
          this.stats.loading.end = done;

          callbacks.onSuccess(
            {
              url: context.url,
              data: keyBuffer,
              code: 200,
              text: "OK",
            },
            this.stats,
            context,
            null
          );
        });
        return;
      }

      this.handlingLocal = false;
      this.inner.load(context, config, callbacks);
      this.stats = this.inner.stats;
    }

    public abort(): void {
      if (this.handlingLocal) {
        this.localAborted = true;
        this.stats.aborted = true;
        return;
      }
      this.inner.abort();
    }

    public destroy(): void {
      this.localAborted = true;
      this.context = null;
      this.inner.destroy();
    }

    public getCacheAge(): number | null {
      if (this.handlingLocal) {
        return null;
      }
      return this.inner.getCacheAge ? this.inner.getCacheAge() : null;
    }

    public getResponseHeader(name: string): string | null {
      if (this.handlingLocal) {
        return null;
      }
      return this.inner.getResponseHeader
        ? this.inner.getResponseHeader(name)
        : null;
    }
  };
}
