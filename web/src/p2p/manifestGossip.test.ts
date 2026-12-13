import { describe, expect, it, vi } from "vitest";
import { encodeBase64Url, verifyManifestSignature } from "@/crypto";
import { ManifestGossipBus, parseMediaSequence } from "./manifestGossip";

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
});
