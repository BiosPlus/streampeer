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
  createEmptyLoaderStats,
  createLocalKeyLoaderClass,
  decodeBase64Key,
  type LoaderConstructor,
} from "@streampeer/player-shared";

function createMockBaseLoader() {
  const loadSpy = vi.fn();
  const abortSpy = vi.fn();
  const destroySpy = vi.fn();

  class MockBaseLoader implements Loader<LoaderContext> {
    public context: LoaderContext | null = null;
    public stats: LoaderStats = createEmptyLoaderStats();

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

    getCacheAge() {
      return 42;
    }

    getResponseHeader(name: string) {
      return `header:${name}`;
    }
  }

  return {
    MockBaseLoader: MockBaseLoader as unknown as LoaderConstructor,
    loadSpy,
    abortSpy,
    destroySpy,
  };
}

describe("desktop local AES-128 key loader", () => {
  it("decodes a valid 16-byte base64 key and rejects malformed inputs", () => {
    const raw = new Uint8Array([
      0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb,
      0xcc, 0xdd, 0xee, 0xff,
    ]);
    const b64 = btoa(String.fromCharCode(...raw));

    expect(Array.from(decodeBase64Key(`  ${b64}\n`) ?? [])).toEqual(
      Array.from(raw)
    );
    expect(decodeBase64Key("")).toBeNull();
    expect(decodeBase64Key("not-valid-base64!!!")).toBeNull();
    expect(decodeBase64Key(btoa("short"))).toBeNull();
    expect(decodeBase64Key(btoa("12345678901234567"))).toBeNull();
  });

  it("intercepts streampeer://local and resolves with an isolated 16-byte buffer", async () => {
    const { MockBaseLoader, loadSpy } = createMockBaseLoader();
    const keyBytes = new Uint8Array(16).map((_, idx) => idx + 1);
    const WrappedLoader = createLocalKeyLoaderClass(MockBaseLoader, () => keyBytes);
    const loader = new WrappedLoader({} as HlsConfig);

    const data = await new Promise<ArrayBuffer>((resolve, reject) => {
      loader.load(
        {
          url: LOCAL_KEY_URI,
          responseType: "arraybuffer",
          type: "key" as LoaderContext["type"],
        },
        {} as LoaderConfiguration,
        {
          onSuccess: (response) => resolve(response.data as ArrayBuffer),
          onError: (err) => reject(new Error(err.text)),
          onTimeout: () => reject(new Error("timeout")),
        }
      );
    });

    expect(loadSpy).not.toHaveBeenCalled();
    expect(Array.from(new Uint8Array(data))).toEqual(Array.from(keyBytes));
    expect(loader.getCacheAge?.()).toBeNull();
    expect(loader.getResponseHeader?.("ETag")).toBeNull();

    new Uint8Array(data).fill(0);
    expect(keyBytes[0]).toBe(1);
  });

  it("reports an error when the local key is missing or wrong length", async () => {
    const { MockBaseLoader } = createMockBaseLoader();
    const WrappedLoader = createLocalKeyLoaderClass(MockBaseLoader, () => null);
    const loader = new WrappedLoader({} as HlsConfig);

    const errText = await new Promise<string>((resolve) => {
      loader.load(
        {
          url: LOCAL_KEY_URI,
          responseType: "arraybuffer",
          type: "key" as LoaderContext["type"],
        },
        {} as LoaderConfiguration,
        {
          onSuccess: vi.fn(),
          onError: (err) => resolve(err.text),
          onTimeout: vi.fn(),
        }
      );
    });

    expect(errText).toContain("unavailable");
  });

  it("delegates non-local URLs and metadata calls to the inner loader", () => {
    const { MockBaseLoader, loadSpy, abortSpy, destroySpy } =
      createMockBaseLoader();
    const WrappedLoader = createLocalKeyLoaderClass(
      MockBaseLoader,
      () => new Uint8Array(16)
    );
    const loader = new WrappedLoader({} as HlsConfig);
    const ctx = {
      url: "http://127.0.0.1:18080/seg_00001.ts",
      responseType: "arraybuffer",
      type: "media-fragment" as LoaderContext["type"],
    };

    loader.load(ctx, {} as LoaderConfiguration, {
      onSuccess: vi.fn(),
      onError: vi.fn(),
      onTimeout: vi.fn(),
    });

    expect(loadSpy).toHaveBeenCalledTimes(1);
    expect(loader.getCacheAge?.()).toBe(42);
    expect(loader.getResponseHeader?.("X-Test")).toBe("header:X-Test");
    loader.abort();
    expect(abortSpy).toHaveBeenCalledTimes(1);
    loader.destroy();
    expect(destroySpy).toHaveBeenCalledTimes(1);
  });

  it("suppresses onSuccess when aborted before microtask settles", async () => {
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

    expect(loader.stats.aborted).toBe(true);
    expect(onSuccess).not.toHaveBeenCalled();
  });
});
