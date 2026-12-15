import { describe, expect, it, vi } from "vitest";
import type {
  HlsConfig,
  Loader,
  LoaderCallbacks,
  LoaderConfiguration,
  LoaderContext,
  LoaderStats,
} from "hls.js";
import {
  LOCAL_KEY_URI,
  createLocalKeyLoaderClass,
  type LoaderConstructor,
} from "@streampeer/player-shared";
import {
  DEFAULT_ANNOUNCE_TRACKERS,
  DEFAULT_RAM_LIMIT_MIB,
  LIVE_MAX_LATENCY_DURATION_COUNT,
  LIVE_SYNC_DURATION_COUNT,
  buildCoreP2PConfig,
  clampRamLimitMiB,
  computeSwarmSnapshot,
  shouldBlockOldOriginHttpRequest,
} from "./streamPlayer";

function createMockBaseLoader() {
  const loadSpy = vi.fn();
  const abortSpy = vi.fn();
  const destroySpy = vi.fn();

  class MockBaseLoader implements Loader<LoaderContext> {
    public context: LoaderContext | null = null;
    public stats: LoaderStats = {
      aborted: false,
      loaded: 0,
      retry: 0,
      total: 0,
      chunkCount: 0,
      bwEstimate: 0,
      loading: { start: 0, first: 0, end: 0 },
      parsing: { start: 0, end: 0 },
      buffering: { start: 0, first: 0, end: 0 },
    };

    constructor(_config: HlsConfig) {}

    load(
      context: LoaderContext,
      config: LoaderConfiguration,
      callbacks: LoaderCallbacks<LoaderContext>
    ) {
      this.context = context;
      loadSpy(context, config, callbacks);
    }

    abort() {
      abortSpy();
    }

    destroy() {
      destroySpy();
    }
  }

  return {
    MockBaseLoader: MockBaseLoader as unknown as LoaderConstructor,
    loadSpy,
    abortSpy,
    destroySpy,
  };
}

describe("StreamPeer local AES-128 key loader", () => {
  it("intercepts streampeer://local and resolves locally with 16-byte key without network calls", async () => {
    const { MockBaseLoader, loadSpy } = createMockBaseLoader();
    const keyBytes = new Uint8Array([
      0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb,
      0xcc, 0xdd, 0xee, 0xff,
    ]);

    const WrappedLoader = createLocalKeyLoaderClass(MockBaseLoader, () => keyBytes);
    const loader = new WrappedLoader({} as HlsConfig);

    const result = await new Promise<ArrayBuffer>((resolve, reject) => {
      loader.load(
        {
          url: LOCAL_KEY_URI,
          responseType: "arraybuffer",
          type: "key" as LoaderContext["type"],
        },
        {} as LoaderConfiguration,
        {
          onSuccess: (response) => {
            resolve(response.data as ArrayBuffer);
          },
          onError: (err) => reject(new Error(err.text)),
          onTimeout: () => reject(new Error("timeout")),
        }
      );
    });

    expect(loadSpy).not.toHaveBeenCalled();
    expect(result.byteLength).toBe(16);
    expect(Array.from(new Uint8Array(result))).toEqual(Array.from(keyBytes));

    // Mutating returned buffer must not mutate the source key
    new Uint8Array(result).fill(0);
    expect(keyBytes[1]).toBe(0x11);
  });

  it("delegates non-local URLs directly to the inner loader", () => {
    const { MockBaseLoader, loadSpy } = createMockBaseLoader();
    const WrappedLoader = createLocalKeyLoaderClass(
      MockBaseLoader,
      () => new Uint8Array(16)
    );
    const loader = new WrappedLoader({} as HlsConfig);

    const ctx = {
      url: "https://example.trycloudflare.com/seg001.ts",
      responseType: "arraybuffer",
      type: "media-fragment" as LoaderContext["type"],
    };

    loader.load(ctx, {} as LoaderConfiguration, {
      onSuccess: vi.fn(),
      onError: vi.fn(),
      onTimeout: vi.fn(),
    });

    expect(loadSpy).toHaveBeenCalledTimes(1);
    expect(loadSpy.mock.calls[0]?.[0]).toBe(ctx);
  });

  it("does not invoke onSuccess when aborted before microtask settles", async () => {
    const { MockBaseLoader } = createMockBaseLoader();
    const WrappedLoader = createLocalKeyLoaderClass(
      MockBaseLoader,
      () => new Uint8Array(16)
    );
    const loader = new WrappedLoader({} as HlsConfig);
    const onSuccess = vi.fn();

    loader.load(
      {
        url: LOCAL_KEY_URI,
        responseType: "arraybuffer",
        type: "key" as LoaderContext["type"],
      },
      {} as LoaderConfiguration,
      {
        onSuccess,
        onError: vi.fn(),
        onTimeout: vi.fn(),
      }
    );
    loader.abort();

    await Promise.resolve();
    expect(onSuccess).not.toHaveBeenCalled();
  });

  it("configures P2P v5 swarmId, default trackers, and live-edge latency targets", () => {
    const coreConfig = buildCoreP2PConfig("abcdef123456");
    expect(coreConfig.swarmId).toBe("abcdef123456");
    expect(coreConfig.announceTrackers).toEqual([
      "wss://tracker.webtorrent.dev",
      "wss://tracker.openwebtorrent.com",
      "wss://tracker.novage.com.ua",
    ]);
    expect(coreConfig.segmentMemoryStorageLimit).toBe(DEFAULT_RAM_LIMIT_MIB);
    expect(DEFAULT_RAM_LIMIT_MIB).toBe(512);
    expect(clampRamLimitMiB(16)).toBe(64);
    expect(clampRamLimitMiB(8192)).toBe(4096);
    expect(clampRamLimitMiB(1024)).toBe(1024);
    expect(DEFAULT_ANNOUNCE_TRACKERS.length).toBe(3);
    expect(LIVE_SYNC_DURATION_COUNT).toBe(2);
    expect(LIVE_MAX_LATENCY_DURATION_COUNT).toBe(12);
  });

  it("computes P2P ratio and share ratio accurately", () => {
    const snap = computeSwarmSnapshot(5, 1, 750_000, 250_000, 500_000, 1000);
    expect(snap.connectedPeers).toBe(5);
    expect(snap.chokedPeers).toBe(1);
    expect(snap.p2pRatioPercent).toBeCloseTo(75);
    expect(snap.shareRatio).toBeCloseTo(0.5);
  });

  it("enforces P2P-only for back-scrubbed segments older than the live edge", () => {
    // Live edge (<= 2 behind latest 99) -> allowed to fetch from HTTP origin to seed swarm
    expect(
      shouldBlockOldOriginHttpRequest("https://origin.example/seg_00099.ts", 99)
    ).toBe(false);
    expect(
      shouldBlockOldOriginHttpRequest("https://origin.example/seg_00097.ts", 99)
    ).toBe(false);
    // Back-scrubbed (> 2 behind latest 99) -> strictly P2P-only, never HTTP
    expect(
      shouldBlockOldOriginHttpRequest("https://origin.example/seg_00096.ts", 99)
    ).toBe(true);
    expect(
      shouldBlockOldOriginHttpRequest("https://origin.example/seg_00088.ts", 99)
    ).toBe(true);
    // Manifest itself -> never blocked
    expect(
      shouldBlockOldOriginHttpRequest("https://origin.example/stream.m3u8", 99)
    ).toBe(false);
  });
});
