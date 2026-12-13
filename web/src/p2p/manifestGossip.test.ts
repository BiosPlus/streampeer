import { describe, expect, it, vi } from "vitest";
import { encodeBase64Url, verifyManifestSignature } from "@/crypto";
import {
  MANIFEST_SIG_HEADER,
  ManifestGossipBus,
  createSignedManifestLoaderClass,
  parseMediaSequence,
} from "./manifestGossip";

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

describe("Ed25519 Manifest Gossip", () => {
  it("parses EXT-X-MEDIA-SEQUENCE cleanly", () => {
    expect(parseMediaSequence("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:128\nseg_00128.ts\n")).toBe(128);
    expect(parseMediaSequence("#EXTM3U\n")).toBe(0);
  });

  it("verifies valid Ed25519 signatures and rejects tampered manifests", async () => {
    const { pubKey, privKey } = await generateEd25519Pair();
    const manifest = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:10\nseg_00010.ts\n";
    const sig = await signText(privKey, manifest);

    expect(await verifyManifestSignature(pubKey, manifest, sig)).toBe(true);
    expect(await verifyManifestSignature(pubKey, manifest + "tampered", sig)).toBe(false);
    expect(await verifyManifestSignature(pubKey, manifest, "bad-sig")).toBe(false);
  });

  it("accepts fresher signed gossip, rejects regressed sequence, and serves fresh gossip once", async () => {
    const { pubKey, privKey } = await generateEd25519Pair();
    const onRejected = vi.fn();
    const bus = new ManifestGossipBus("test-swarm", pubKey, { onRejected });

    const m10 = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:10\nseg_00010.ts\n";
    const m9 = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:9\nseg_00009.ts\n";
    const sig10 = await signText(privKey, m10);
    const sig9 = await signText(privKey, m9);

    const now = 500_000;
    expect(await bus.ingest(m10, sig10, "gossip", now)).toBe(true);
    // Regressed sequence must be rejected
    expect(await bus.ingest(m9, sig9, "gossip", now + 100)).toBe(false);
    expect(onRejected).toHaveBeenCalledTimes(1);

    // Fresh gossip is consumed once, then not re-served
    const served = bus.consumeFreshGossip(now + 500);
    expect(served?.mediaSequence).toBe(10);
    expect(bus.consumeFreshGossip(now + 600)).toBeNull();

    bus.destroy();
  });

  it("rejects unsigned HTTP manifests when v2 Ed25519 gossipBus is active (no silent downgrade)", async () => {
    const { pubKey, privKey } = await generateEd25519Pair();
    const onRejected = vi.fn();
    const bus = new ManifestGossipBus("test-v2-strict", pubKey, { onRejected });

    const manifest = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\nseg_00042.ts\n";
    let headerSig: string | null = null;

    class MockBaseLoader {
      public context = null;
      public stats = {
        aborted: false,
        loaded: manifest.length,
        retry: 0,
        total: manifest.length,
        chunkCount: 1,
        bwEstimate: 0,
        loading: { start: 0, first: 0, end: 1 },
        parsing: { start: 0, end: 0 },
        buffering: { start: 0, first: 0, end: 0 },
      };
      public load(ctx: unknown, _cfg: unknown, cbs: { onSuccess: Function }) {
        cbs.onSuccess(
          { url: "https://origin.test/stream.m3u8", data: manifest, code: 200, text: "OK" },
          this.stats,
          ctx,
          null
        );
      }
      public abort() {}
      public destroy() {}
      public getResponseHeader(name: string) {
        return name.toLowerCase() === MANIFEST_SIG_HEADER.toLowerCase() ? headerSig : null;
      }
    }

    const SignedLoader = createSignedManifestLoaderClass(
      MockBaseLoader as unknown as Parameters<typeof createSignedManifestLoaderClass>[0],
      bus
    );

    // 1. Missing signature header must fail closed with 403
    headerSig = null;
    const loader1 = new SignedLoader({} as never);
    const onSuccess1 = vi.fn();
    const onError1 = vi.fn();
    loader1.load(
      { url: "https://origin.test/stream.m3u8" } as never,
      {} as never,
      { onSuccess: onSuccess1, onError: onError1, onTimeout: vi.fn() } as never
    );

    expect(onSuccess1).not.toHaveBeenCalled();
    expect(onError1).toHaveBeenCalledTimes(1);
    expect(onError1.mock.calls[0]?.[0]).toMatchObject({ code: 403 });
    expect(onRejected).toHaveBeenCalledTimes(1);

    // 2. Valid Ed25519 signature header must succeed
    headerSig = await signText(privKey, manifest);
    const loader2 = new SignedLoader({} as never);
    const onSuccess2 = vi.fn();
    const onError2 = vi.fn();
    await new Promise<void>((resolve) => {
      loader2.load(
        { url: "https://origin.test/stream.m3u8" } as never,
        {} as never,
        {
          onSuccess: (...args: unknown[]) => {
            onSuccess2(...args);
            resolve();
          },
          onError: (...args: unknown[]) => {
            onError2(...args);
            resolve();
          },
          onTimeout: vi.fn(),
        } as never
      );
    });

    expect(onError2).not.toHaveBeenCalled();
    expect(onSuccess2).toHaveBeenCalledTimes(1);

    bus.destroy();
  });
});
