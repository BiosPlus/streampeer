import { describe, expect, it, vi } from "vitest";
import Hls, {
  type FragmentLoaderContext,
  type HlsConfig,
  type LoaderConfiguration,
  type PlaylistLoaderContext,
} from "hls.js";
import {
  createDirectP2PFragmentLoaderClass,
  createDirectP2PPlaylistLoaderClass,
  type DirectManifestStore,
} from "./directHlsLoaders";
import type { DirectManifestPayload, P2PDirectSwarm } from "./directSwarm";

function makeManifest(seq: number): DirectManifestPayload {
  return {
    seq,
    text: `#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:${seq}\nseg_${String(seq).padStart(5, "0")}.ts\n`,
    sig: "sig-test",
  };
}

function makePlaylistContext(url = "https://direct.p2p/stream.m3u8"): PlaylistLoaderContext {
  return {
    url,
    responseType: "text",
    type: "manifest" as PlaylistLoaderContext["type"],
    level: null,
    id: null,
    deliveryDirectives: null,
    levelOrTrack: null,
  };
}

function makeLoaderConfiguration(): LoaderConfiguration {
  return {
    loadPolicy: Hls.DefaultConfig.playlistLoadPolicy.default,
    maxRetry: 0,
    timeout: 5000,
    retryDelay: 1000,
    maxRetryDelay: 2000,
  };
}

describe("Direct P2P HLS Loaders", () => {
  it("playlist loader serves cached manifest immediately when available", async () => {
    const manifest = makeManifest(12);
    const waitForManifest = vi.fn();
    const store: DirectManifestStore = {
      getLatest: () => manifest,
      waitForManifest,
    };

    const PlaylistLoader = createDirectP2PPlaylistLoaderClass<PlaylistLoaderContext>(store);
    const loader = new PlaylistLoader({} as HlsConfig);

    const response = await new Promise<{ data?: unknown; code?: number }>((resolve, reject) => {
      loader.load(makePlaylistContext(), makeLoaderConfiguration(), {
        onSuccess: (res) => resolve(res),
        onError: (err) => reject(new Error(err.text)),
        onTimeout: () => reject(new Error("timeout")),
      });
    });

    expect(waitForManifest).not.toHaveBeenCalled();
    expect(response.code).toBe(200);
    expect(response.data).toBe(manifest.text);
    expect(loader.stats.loaded).toBe(manifest.text.length);
    expect(loader.getCacheAge?.()).toBe(0);
    expect(loader.getResponseHeader?.("X-Any")).toBeNull();
  });

  it("playlist loader waits for manifest when cache is empty and handles timeout/errors", async () => {
    const manifest = makeManifest(15);
    let resolveWait!: (m: DirectManifestPayload) => void;
    const store: DirectManifestStore = {
      getLatest: () => null,
      waitForManifest: vi.fn(
        () =>
          new Promise<DirectManifestPayload>((resolve) => {
            resolveWait = resolve;
          })
      ),
    };

    const PlaylistLoader = createDirectP2PPlaylistLoaderClass<PlaylistLoaderContext>(store);
    const loader = new PlaylistLoader({} as HlsConfig);

    const resultPromise = new Promise<string>((resolve) => {
      loader.load(makePlaylistContext(), makeLoaderConfiguration(), {
        onSuccess: (res) => resolve(String(res.data)),
        onError: (err) => resolve(`err:${err.code}`),
        onTimeout: () => resolve("timeout"),
      });
    });

    resolveWait(manifest);
    expect(await resultPromise).toBe(manifest.text);

    // Rejecting waitForManifest maps to HTTP 504
    const failingStore: DirectManifestStore = {
      getLatest: () => null,
      waitForManifest: vi.fn().mockRejectedValue(new Error("Timed out")),
    };
    const FailingLoader = createDirectP2PPlaylistLoaderClass<PlaylistLoaderContext>(failingStore);
    const failing = new FailingLoader({} as HlsConfig);
    const errResult = await new Promise<{ code: number; text: string }>((resolve) => {
      failing.load(makePlaylistContext(), makeLoaderConfiguration(), {
        onSuccess: vi.fn(),
        onError: (err) => resolve(err),
        onTimeout: vi.fn(),
      });
    });
    expect(errResult).toEqual({ code: 504, text: "Timed out" });
  });

  it("playlist loader suppresses callbacks after abort or destroy", async () => {
    let resolveWait!: (m: DirectManifestPayload) => void;
    const store: DirectManifestStore = {
      getLatest: () => null,
      waitForManifest: () =>
        new Promise<DirectManifestPayload>((resolve) => {
          resolveWait = resolve;
        }),
    };

    const PlaylistLoader = createDirectP2PPlaylistLoaderClass<PlaylistLoaderContext>(store);
    const loader = new PlaylistLoader({} as HlsConfig);
    const onSuccess = vi.fn();
    const onError = vi.fn();

    loader.load(makePlaylistContext(), makeLoaderConfiguration(), {
      onSuccess,
      onError,
      onTimeout: vi.fn(),
    });

    loader.abort();
    expect(loader.stats.aborted).toBe(true);
    resolveWait(makeManifest(1));
    await Promise.resolve();
    expect(onSuccess).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it("fragment loader fetches segment via P2PDirectSwarm, copies buffer, and emits hooks", async () => {
    const segmentBytes = new Uint8Array([1, 2, 3, 4, 5, 6]);
    const requestFile = vi.fn().mockResolvedValue(segmentBytes);
    const swarm = { requestFile } as unknown as P2PDirectSwarm;
    const onSegmentStart = vi.fn();
    const onSegmentLoaded = vi.fn();
    const onSegmentError = vi.fn();

    const FragmentLoader = createDirectP2PFragmentLoaderClass<FragmentLoaderContext>(swarm, {
      onSegmentStart,
      onSegmentLoaded,
      onSegmentError,
    });
    const loader = new FragmentLoader({} as HlsConfig);

    const data = await new Promise<ArrayBuffer>((resolve, reject) => {
      loader.load(
        {
          url: "https://direct.p2p/seg_00005.ts",
          responseType: "arraybuffer",
          type: "media-fragment" as FragmentLoaderContext["type"],
        } as FragmentLoaderContext,
        makeLoaderConfiguration(),
        {
          onSuccess: (res) => resolve(res.data as ArrayBuffer),
          onError: (err) => reject(new Error(err.text)),
          onTimeout: () => reject(new Error("timeout")),
        }
      );
    });

    expect(requestFile).toHaveBeenCalledWith("seg_00005.ts", 15_000);
    expect(onSegmentStart).toHaveBeenCalledWith("https://direct.p2p/seg_00005.ts");
    expect(onSegmentLoaded).toHaveBeenCalledWith("https://direct.p2p/seg_00005.ts", 6);
    expect(onSegmentError).not.toHaveBeenCalled();
    expect(Array.from(new Uint8Array(data))).toEqual([1, 2, 3, 4, 5, 6]);

    // Returned buffer must be an independent copy
    new Uint8Array(data).fill(0);
    expect(segmentBytes[0]).toBe(1);
    expect(loader.getCacheAge?.()).toBeNull();
    expect(loader.getResponseHeader?.("X-Any")).toBeNull();
  });

  it("fragment loader handles swarm failures and suppresses callbacks after abort", async () => {
    const requestFile = vi.fn().mockRejectedValue(new Error("No peer has segment"));
    const swarm = { requestFile } as unknown as P2PDirectSwarm;
    const onSegmentError = vi.fn();

    const FragmentLoader = createDirectP2PFragmentLoaderClass<FragmentLoaderContext>(swarm, {
      onSegmentError,
    });
    const loader = new FragmentLoader({} as HlsConfig);

    const errResult = await new Promise<{ code: number; text: string }>((resolve) => {
      loader.load(
        {
          url: "/nested/seg_00008.ts",
          responseType: "arraybuffer",
          type: "media-fragment" as FragmentLoaderContext["type"],
        } as FragmentLoaderContext,
        makeLoaderConfiguration(),
        {
          onSuccess: vi.fn(),
          onError: (err) => resolve(err),
          onTimeout: vi.fn(),
        }
      );
    });

    expect(requestFile).toHaveBeenCalledWith("seg_00008.ts", 15_000);
    expect(onSegmentError).toHaveBeenCalledWith("/nested/seg_00008.ts", "No peer has segment");
    expect(errResult).toEqual({ code: 503, text: "No peer has segment" });

    // Abort suppresses pending completion
    let resolvePending!: (bytes: Uint8Array) => void;
    const pendingSwarm = {
      requestFile: vi.fn(
        () =>
          new Promise<Uint8Array>((resolve) => {
            resolvePending = resolve;
          })
      ),
    } as unknown as P2PDirectSwarm;
    const PendingLoader = createDirectP2PFragmentLoaderClass<FragmentLoaderContext>(pendingSwarm);
    const pending = new PendingLoader({} as HlsConfig);
    const onSuccess = vi.fn();
    pending.load(
      {
        url: "seg_00009.ts",
        responseType: "arraybuffer",
        type: "media-fragment" as FragmentLoaderContext["type"],
      } as FragmentLoaderContext,
      makeLoaderConfiguration(),
      { onSuccess, onError: vi.fn(), onTimeout: vi.fn() }
    );
    pending.abort();
    expect(pending.stats.aborted).toBe(true);
    resolvePending(new Uint8Array([9, 9]));
    await Promise.resolve();
    expect(onSuccess).not.toHaveBeenCalled();
  });
});
