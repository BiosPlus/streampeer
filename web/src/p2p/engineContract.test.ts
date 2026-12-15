import { afterEach, describe, expect, it, vi } from "vitest";
import Hls, {
  type HlsConfig,
  type Loader,
  type LoaderCallbacks,
  type LoaderConfiguration,
  type LoaderContext,
  type LoaderStats,
  type PlaylistLoaderContext,
} from "hls.js";
import { HlsJsP2PEngine } from "p2p-media-loader-hlsjs";
import { encodeBase64Url } from "@/crypto";
import { attachChokingToEngine } from "./choking";
import {
  MANIFEST_SIG_HEADER,
  ManifestGossipBus,
  createSignedManifestLoaderClass,
} from "./manifestGossip";
import {
  LOCAL_KEY_URI,
  createLocalKeyLoaderClass,
  type LoaderConstructor,
} from "@/player/keyLoader";
import { createEmptyLoaderStats } from "@/player/loaderStats";
import { buildCoreP2PConfig } from "@/player/streamPlayer";

async function generateEd25519Pair() {
  const pair = (await globalThis.crypto.subtle.generateKey(
    { name: "Ed25519" },
    true,
    ["sign", "verify"]
  )) as CryptoKeyPair;
  const rawPub = new Uint8Array(
    await globalThis.crypto.subtle.exportKey("raw", pair.publicKey)
  );
  return { pubKey: rawPub, privKey: pair.privateKey };
}

async function signText(privKey: CryptoKey, text: string): Promise<string> {
  const data = new TextEncoder().encode(text);
  const sigBuf = await globalThis.crypto.subtle.sign("Ed25519", privKey, data);
  return encodeBase64Url(new Uint8Array(sigBuf));
}

function makePlaylistContext(url = "https://origin.test/stream.m3u8"): PlaylistLoaderContext {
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

function makeLoaderConfig(): LoaderConfiguration {
  return {
    loadPolicy: Hls.DefaultConfig.playlistLoadPolicy.default,
    maxRetry: 0,
    timeout: 5000,
    retryDelay: 1000,
    maxRetryDelay: 2000,
  };
}

describe("p2p-media-loader-hlsjs & hls.js runtime contracts", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("instantiates real HlsJsP2PEngine with buildCoreP2PConfig and exposes valid loaders", async () => {
    let latestSeq: number | null = 10;
    const coreConfig = buildCoreP2PConfig("a".repeat(64), 512, () => latestSeq);
    const engine = new HlsJsP2PEngine({ core: coreConfig });

    try {
      const hlsP2PConfig = engine.getConfigForHlsJs();
      expect(hlsP2PConfig.lowLatencyMode).toBe(false);
      expect(typeof hlsP2PConfig.pLoader).toBe("function");
      expect(typeof hlsP2PConfig.fLoader).toBe("function");

      // Verify httpRequestSetup enforces P2P-only back-scrubbed segments
      await expect(
        coreConfig.httpRequestSetup?.(
          "https://origin.test/seg_00001.ts",
          undefined,
          undefined,
          undefined
        )
      ).rejects.toThrow("Back-scrubbed segment is P2P-only");

      await expect(
        coreConfig.httpRequestSetup?.(
          "https://origin.test/seg_00009.ts",
          undefined,
          undefined,
          undefined
        )
      ).resolves.toBeUndefined();

      latestSeq = null;
      await expect(
        coreConfig.httpRequestSetup?.(
          "https://origin.test/seg_00001.ts",
          undefined,
          undefined,
          undefined
        )
      ).resolves.toBeUndefined();
    } finally {
      engine.destroy();
    }
  });

  it("instantiates real pLoader and verifies Ed25519 X-StreamPeer-Sig forwarding via SignedManifestPlaylistLoader", async () => {
    vi.stubGlobal("self", globalThis);
    const { pubKey, privKey } = await generateEd25519Pair();
    const manifestText = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\nseg_00007.ts\n";
    const validSig = await signText(privKey, manifestText);

    const engine = new HlsJsP2PEngine({
      core: buildCoreP2PConfig("b".repeat(64)),
    });

    const onRejected = vi.fn();
    const bus = new ManifestGossipBus("contract-sig-test", pubKey, { onRejected });

    try {
      const { pLoader } = engine.getConfigForHlsJs();
      const BasePLoader = pLoader as LoaderConstructor<PlaylistLoaderContext>;

      // 1. Real pLoader instantiates cleanly with Hls.DefaultConfig
      const rawPLoader = new BasePLoader(Hls.DefaultConfig);
      expect(typeof rawPLoader.load).toBe("function");
      expect(typeof rawPLoader.abort).toBe("function");
      expect(typeof rawPLoader.destroy).toBe("function");
      expect(typeof rawPLoader.getCacheAge).toBe("function");
      rawPLoader.destroy();

      // 2. Wrap real pLoader with createSignedManifestLoaderClass and simulate XHR + Fetch networkDetails
      let currentNetworkDetails: unknown = null;
      class FakeTransportLoader implements Loader<LoaderContext> {
        public context: LoaderContext | null = null;
        public stats: LoaderStats = createEmptyLoaderStats({ bytes: manifestText.length });
        constructor(_config: HlsConfig) {}
        load(
          context: LoaderContext,
          _config: LoaderConfiguration,
          callbacks: LoaderCallbacks<LoaderContext>
        ) {
          this.context = context;
          callbacks.onSuccess(
            { url: context.url, data: manifestText, code: 200, text: "OK" },
            this.stats,
            context,
            currentNetworkDetails as never
          );
        }
        getCacheAge() {
          return 3;
        }
        abort() {}
        destroy() {}
      }

      const testHlsConfig: HlsConfig = {
        ...Hls.DefaultConfig,
        loader: FakeTransportLoader,
      };
      const SignedPLoader = createSignedManifestLoaderClass(BasePLoader, bus);
      const loaderCfg = makeLoaderConfig();

      // XHR-style networkDetails with valid signature
      currentNetworkDetails = {
        getResponseHeader: (name: string) =>
          name.toLowerCase() === MANIFEST_SIG_HEADER.toLowerCase() ? validSig : null,
      };
      const signedXhrLoader = new SignedPLoader(testHlsConfig);
      const xhrResult = await new Promise<{ ok: boolean; code?: number }>((resolve) => {
        signedXhrLoader.load(makePlaylistContext(), loaderCfg, {
          onSuccess: () => resolve({ ok: true }),
          onError: (err) => resolve({ ok: false, code: err.code }),
          onTimeout: () => resolve({ ok: false }),
        });
      });
      expect(xhrResult.ok).toBe(true);
      expect(typeof signedXhrLoader.getResponseHeader).toBe("function");
      expect(signedXhrLoader.getResponseHeader?.(MANIFEST_SIG_HEADER)).toBe(validSig);
      expect(signedXhrLoader.getCacheAge?.()).toBe(3);
      signedXhrLoader.destroy();

      // Fetch-style networkDetails with Headers instance
      currentNetworkDetails = {
        headers: new Headers({ [MANIFEST_SIG_HEADER]: validSig }),
      };
      const signedFetchLoader = new SignedPLoader(testHlsConfig);
      const fetchResult = await new Promise<{ ok: boolean }>((resolve) => {
        signedFetchLoader.load(makePlaylistContext(), loaderCfg, {
          onSuccess: () => resolve({ ok: true }),
          onError: () => resolve({ ok: false }),
          onTimeout: () => resolve({ ok: false }),
        });
      });
      expect(fetchResult.ok).toBe(true);
      expect(signedFetchLoader.getResponseHeader?.(MANIFEST_SIG_HEADER)).toBe(validSig);
      signedFetchLoader.destroy();

      // Missing signature must fail closed with 403 even through real pLoader
      currentNetworkDetails = {
        getResponseHeader: () => null,
      };
      const unsignedLoader = new SignedPLoader(testHlsConfig);
      const unsignedResult = await new Promise<{ ok: boolean; code?: number }>((resolve) => {
        unsignedLoader.load(makePlaylistContext(), loaderCfg, {
          onSuccess: () => resolve({ ok: true }),
          onError: (err) => resolve({ ok: false, code: err.code }),
          onTimeout: () => resolve({ ok: false }),
        });
      });
      expect(unsignedResult).toEqual({ ok: false, code: 403 });
      expect(onRejected).toHaveBeenCalledTimes(1);
      unsignedLoader.destroy();
    } finally {
      bus.destroy();
      engine.destroy();
    }
  });

  it("wires attachChokingToEngine to a real HlsJsP2PEngine and updates dynamic upload config", () => {
    const engine = new HlsJsP2PEngine({
      core: buildCoreP2PConfig("c".repeat(64)),
    });

    const addSpy = vi.spyOn(engine, "addEventListener");
    const removeSpy = vi.spyOn(engine, "removeEventListener");
    const dynamicConfigSpy = vi.spyOn(engine, "applyDynamicConfig");

    const attached = attachChokingToEngine(engine, {
      graceWindowMs: 0,
      optimisticRotationMs: 15_000,
      zeroReturnThresholdBytes: 1024,
      minShareRatio: 0.5,
      minRatioEvaluationBytes: 512,
    });

    try {
      expect(addSpy).toHaveBeenCalledWith("onPeerConnect", expect.any(Function));
      expect(addSpy).toHaveBeenCalledWith("onPeerClose", expect.any(Function));
      expect(addSpy).toHaveBeenCalledWith("onChunkUploaded", expect.any(Function));
      expect(addSpy).toHaveBeenCalledWith("onChunkDownloaded", expect.any(Function));

      // Establish initial non-choked rotation window, then record leeching above threshold
      attached.manager.onPeerConnect("peer-leech-1", 1000);
      attached.manager.evaluateAll(1000);
      attached.manager.recordUpload("peer-leech-1", 4096);
      attached.manager.evaluateAll(2000);

      expect(dynamicConfigSpy).toHaveBeenCalledWith({
        core: { isP2PUploadDisabled: true },
      });
      expect(engine.getConfig().core.mainStream.isP2PUploadDisabled).toBe(true);

      // Disconnecting the only choked peer resumes uploads
      attached.manager.onPeerClose("peer-leech-1");
      expect(dynamicConfigSpy).toHaveBeenCalledWith({
        core: { isP2PUploadDisabled: false },
      });
      expect(engine.getConfig().core.mainStream.isP2PUploadDisabled).toBe(false);
    } finally {
      attached.destroy();
      expect(removeSpy).toHaveBeenCalledWith("onPeerConnect", expect.any(Function));
      expect(removeSpy).toHaveBeenCalledWith("onPeerClose", expect.any(Function));
      expect(removeSpy).toHaveBeenCalledWith("onChunkUploaded", expect.any(Function));
      expect(removeSpy).toHaveBeenCalledWith("onChunkDownloaded", expect.any(Function));
      engine.destroy();
    }
  });

  it("wraps real Hls.DefaultConfig.loader with createLocalKeyLoaderClass", async () => {
    vi.stubGlobal("self", globalThis);
    const keyBytes = new Uint8Array(16).map((_, i) => i + 1);
    const WrappedDefaultLoader = createLocalKeyLoaderClass(
      Hls.DefaultConfig.loader,
      () => keyBytes
    );

    const loader = new WrappedDefaultLoader(Hls.DefaultConfig);
    try {
      const loadedKey = await new Promise<ArrayBuffer>((resolve, reject) => {
        loader.load(
          {
            url: LOCAL_KEY_URI,
            responseType: "arraybuffer",
            type: "key" as LoaderContext["type"],
          },
          makeLoaderConfig(),
          {
            onSuccess: (response) => resolve(response.data as ArrayBuffer),
            onError: (err) => reject(new Error(err.text)),
            onTimeout: () => reject(new Error("timeout")),
          }
        );
      });

      expect(loadedKey.byteLength).toBe(16);
      expect(Array.from(new Uint8Array(loadedKey))).toEqual(Array.from(keyBytes));
      expect(loader.getCacheAge?.()).toBeNull();
      expect(loader.getResponseHeader?.("X-Test")).toBeNull();
    } finally {
      loader.destroy();
    }
  });
});
