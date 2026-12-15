import { describe, expect, it } from "vitest";
import vectors from "../../docs/crypto-vectors.json";
import {
  CRYPTO_VERSION_V2,
  DecryptionError,
  HEADER_SIZE_V3,
  InvalidFragmentError,
  bytesToHex,
  decodeBase64Url,
  decryptInvite,
  deriveKeys,
  encodeBase64Url,
  encryptInvite,
  encryptInviteV3,
  encryptInviteV3WithIV,
  encryptInviteWithIV,
  hexToBytes,
  verifyManifestSignature,
} from "./crypto";

describe("StreamPeer cross-language crypto (docs/crypto-vectors.json)", () => {
  for (const vec of vectors.keyDerivation) {
    it(`derives expected keys for ${vec.name}`, async () => {
      const salt = hexToBytes(vec.saltHex);
      const keys = await deriveKeys(vec.passphrase, salt);
      expect(bytesToHex(keys.inviteKey)).toBe(vec.inviteKeyHex);
      expect(bytesToHex(keys.hlsMediaKey)).toBe(vec.hlsMediaKeyHex);
      expect(keys.swarmId).toBe(vec.swarmId);
    });
  }

  for (const vec of vectors.inviteV1) {
    it(`matches canonical Invite v1 vector: ${vec.name}`, async () => {
      const salt = hexToBytes(vec.saltHex);
      const iv = hexToBytes(vec.ivHex);

      const encrypted = await encryptInviteWithIV(vec.passphrase, salt, iv, vec.originUrl);
      expect(bytesToHex(encrypted.keys.inviteKey)).toBe(vec.inviteKeyHex);
      expect(bytesToHex(encrypted.keys.hlsMediaKey)).toBe(vec.hlsMediaKeyHex);
      expect(encrypted.keys.swarmId).toBe(vec.swarmId);
      expect(encrypted.fragment).toBe(vec.fragment);
      expect(bytesToHex(decodeBase64Url(encrypted.fragment))).toBe(vec.rawHex);

      for (const input of [
        vec.fragment,
        `#${vec.fragment}`,
        `https://streampeer.pages.dev/#${vec.fragment}`,
      ]) {
        const decrypted = await decryptInvite(vec.passphrase, input);
        expect(decrypted.originUrl).toBe(vec.originUrl);
        expect(bytesToHex(decrypted.salt)).toBe(vec.saltHex);
        expect(bytesToHex(decrypted.keys.hlsMediaKey)).toBe(vec.hlsMediaKeyHex);
        expect(decrypted.keys.swarmId).toBe(vec.swarmId);
        expect(decrypted.manifestPubKey).toBeUndefined();
      }
    });
  }

  for (const vec of vectors.inviteV3) {
    it(`matches canonical Invite v3 vector with AAD: ${vec.name}`, async () => {
      const salt = hexToBytes(vec.saltHex);
      const iv = hexToBytes(vec.ivHex);
      const pubKey = hexToBytes(vec.manifestPubKeyHex);

      const encrypted = await encryptInviteV3WithIV(
        vec.passphrase,
        salt,
        iv,
        pubKey,
        vec.originUrl
      );
      expect(bytesToHex(encrypted.keys.inviteKey)).toBe(vec.inviteKeyHex);
      expect(bytesToHex(encrypted.keys.hlsMediaKey)).toBe(vec.hlsMediaKeyHex);
      expect(encrypted.keys.swarmId).toBe(vec.swarmId);
      expect(encrypted.fragment).toBe(vec.fragment);

      const raw = decodeBase64Url(encrypted.fragment);
      expect(bytesToHex(raw)).toBe(vec.rawHex);
      expect(bytesToHex(raw.subarray(0, HEADER_SIZE_V3))).toBe(vec.aadHex);

      for (const input of [
        vec.fragment,
        `#${vec.fragment}`,
        `https://streampeer.pages.dev/#${vec.fragment}`,
      ]) {
        const decrypted = await decryptInvite(vec.passphrase, input);
        expect(decrypted.originUrl).toBe(vec.originUrl);
        expect(bytesToHex(decrypted.salt)).toBe(vec.saltHex);
        expect(bytesToHex(decrypted.keys.hlsMediaKey)).toBe(vec.hlsMediaKeyHex);
        expect(decrypted.keys.swarmId).toBe(vec.swarmId);
        expect(decrypted.manifestPubKey).toBeDefined();
        expect(bytesToHex(decrypted.manifestPubKey!)).toBe(vec.manifestPubKeyHex);
      }
    });
  }

  for (const vec of vectors.ed25519) {
    it(`matches canonical Ed25519 vector: ${vec.name}`, async () => {
      const pubKey = hexToBytes(vec.publicKeyHex);
      expect(
        await verifyManifestSignature(pubKey, vec.manifestText, vec.signatureBase64Url)
      ).toBe(true);
      expect(
        await verifyManifestSignature(
          pubKey,
          vec.manifestText + "#tampered",
          vec.signatureBase64Url
        )
      ).toBe(false);

      // Verify deterministic signing with WebCrypto using PKCS#8-wrapped 32-byte seed
      const pkcs8Prefix = hexToBytes("302e020100300506032b657004220420");
      const seed = hexToBytes(vec.seedHex);
      const pkcs8 = new Uint8Array(pkcs8Prefix.length + seed.length);
      pkcs8.set(pkcs8Prefix, 0);
      pkcs8.set(seed, pkcs8Prefix.length);

      const privKey = await globalThis.crypto.subtle.importKey(
        "pkcs8",
        pkcs8,
        { name: "Ed25519" },
        false,
        ["sign"]
      );
      const sigBuf = await globalThis.crypto.subtle.sign(
        "Ed25519",
        privKey,
        new TextEncoder().encode(vec.manifestText)
      );
      const sigBytes = new Uint8Array(sigBuf);
      expect(bytesToHex(sigBytes)).toBe(vec.signatureHex);
      expect(encodeBase64Url(sigBytes)).toBe(vec.signatureBase64Url);
    });
  }

  it("encrypts and decrypts a random Invite v1 round-trip", async () => {
    const originUrl = "https://random-session.trycloudflare.com/stream.m3u8";
    const passphrase = "stream-passphrase-roundtrip";

    const { fragment, keys } = await encryptInvite(passphrase, originUrl);
    const decrypted = await decryptInvite(passphrase, `#${fragment}`);

    expect(decrypted.originUrl).toBe(originUrl);
    expect(bytesToHex(decrypted.keys.hlsMediaKey)).toBe(bytesToHex(keys.hlsMediaKey));
    expect(decrypted.keys.swarmId).toBe(keys.swarmId);
  });

  it("encrypts and decrypts a random Invite v3 round-trip", async () => {
    const originUrl = "https://p2p.streampeer.invalid/stream.m3u8";
    const passphrase = "stream-v3-roundtrip";
    const pubKey = hexToBytes(vectors.ed25519[0]!.publicKeyHex);

    const { fragment, keys } = await encryptInviteV3(passphrase, pubKey, originUrl);
    const raw = decodeBase64Url(fragment);
    expect(raw[0]).toBe(0x03);

    const decrypted = await decryptInvite(passphrase, `#${fragment}`);
    expect(decrypted.originUrl).toBe(originUrl);
    expect(bytesToHex(decrypted.keys.hlsMediaKey)).toBe(bytesToHex(keys.hlsMediaKey));
    expect(decrypted.keys.swarmId).toBe(keys.swarmId);
    expect(bytesToHex(decrypted.manifestPubKey!)).toBe(vectors.ed25519[0]!.publicKeyHex);
  });

  it("decrypts legacy Invite v2 payloads for backwards compatibility", async () => {
    const vec = vectors.inviteV3[0]!;
    const salt = hexToBytes(vec.saltHex);
    const iv = hexToBytes(vec.ivHex);
    const pubKey = hexToBytes(vec.manifestPubKeyHex);
    const keys = await deriveKeys(vec.passphrase, salt);

    const aesKey = await globalThis.crypto.subtle.importKey(
      "raw",
      keys.inviteKey,
      { name: "AES-GCM" },
      false,
      ["encrypt"]
    );
    const ct = new Uint8Array(
      await globalThis.crypto.subtle.encrypt(
        { name: "AES-GCM", iv, tagLength: 128 },
        aesKey,
        new TextEncoder().encode(vec.originUrl)
      )
    );
    const rawV2 = new Uint8Array(HEADER_SIZE_V3 + ct.length);
    rawV2[0] = CRYPTO_VERSION_V2;
    rawV2.set(salt, 1);
    rawV2.set(iv, 1 + salt.length);
    rawV2.set(pubKey, 1 + salt.length + iv.length);
    rawV2.set(ct, HEADER_SIZE_V3);

    const dec = await decryptInvite(vec.passphrase, encodeBase64Url(rawV2));
    expect(dec.originUrl).toBe(vec.originUrl);
    expect(bytesToHex(dec.manifestPubKey!)).toBe(vec.manifestPubKeyHex);
  });

  it("rejects Invite v3 when any header byte (version, salt, nonce, manifestPubKey) or ciphertext is tampered", async () => {
    const vec = vectors.inviteV3[0]!;
    const orig = decodeBase64Url(vec.fragment);

    // Flipping version 0x03 -> 0x02 (downgrade attempt) must fail GCM authentication
    const downgrade = orig.slice();
    downgrade[0] = downgrade[0]! ^ 0x01;
    await expect(
      decryptInvite(vec.passphrase, encodeBase64Url(downgrade))
    ).rejects.toThrow(DecryptionError);

    // Flipping version 0x03 -> 0x07 (unsupported version) must fail fragment validation
    const unknownVer = orig.slice();
    unknownVer[0] = unknownVer[0]! ^ 0x04;
    await expect(
      decryptInvite(vec.passphrase, encodeBase64Url(unknownVer))
    ).rejects.toThrow(InvalidFragmentError);

    // Flipping 1 bit in salt (offset 1), nonce/iv (offset 17), manifestPubKey (offsets 29 and 60), and tag (last byte)
    for (const offset of [1, 16, 17, 28, 29, 45, 60, orig.length - 1]) {
      const tampered = orig.slice();
      tampered[offset] = tampered[offset]! ^ 0x01;
      await expect(
        decryptInvite(vec.passphrase, encodeBase64Url(tampered))
      ).rejects.toThrow(DecryptionError);
    }
  });

  it("rejects wrong passphrase with generic DecryptionError", async () => {
    const vec = vectors.inviteV3[0]!;
    await expect(decryptInvite("wrong-passphrase", vec.fragment)).rejects.toThrow(
      DecryptionError
    );
  });

  it("rejects malformed or padded fragments with InvalidFragmentError", async () => {
    const vec = vectors.inviteV3[0]!;
    const badInputs = [
      "",
      "#",
      "not-valid-base64!!!",
      `${vec.fragment}=`,
      encodeBase64Url(new Uint8Array([0x01, 0x02, 0x03])),
      encodeBase64Url(new Uint8Array(HEADER_SIZE_V3 + 15).fill(0x03)), // truncated v3
    ];
    for (const bad of badInputs) {
      await expect(decryptInvite(vec.passphrase, bad)).rejects.toThrow(
        InvalidFragmentError
      );
    }
  });
});
