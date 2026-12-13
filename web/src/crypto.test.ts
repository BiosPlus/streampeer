import { describe, expect, it } from "vitest";
import {
  DecryptionError,
  InvalidFragmentError,
  bytesToHex,
  decodeBase64Url,
  decryptInvite,
  deriveKeys,
  encodeBase64Url,
  encryptInvite,
  encryptInviteWithIV,
  hexToBytes,
} from "./crypto";

interface TestVector {
  name: string;
  passphrase: string;
  saltHex: string;
  ivHex: string;
  originUrl: string;
  inviteKeyHex: string;
  hlsMediaKeyHex: string;
  swarmId: string;
  fragment: string;
}

// Canonical cross-language test vectors (must match host/internal/crypto/crypto_test.go and docs/CRYPTO_SPEC.md).
const CANONICAL_VECTORS: TestVector[] = [
  {
    name: "vector-1-ascii",
    passphrase: "correct-horse-battery-staple",
    saltHex: "000102030405060708090a0b0c0d0e0f",
    ivHex: "a0a1a2a3a4a5a6a7a8a9aaab",
    originUrl: "https://demo-stream.trycloudflare.com/stream.m3u8",
    inviteKeyHex: "51ae3e7b36a7fa72fe30ff5da6df8eb724c12418698c8e9ba32cd5a3e360ef51",
    hlsMediaKeyHex: "b2c077675cfe90606f673a18bba78188",
    swarmId: "358e56093ad8fddfabd4b998c45d66f23e24de5505bacd2654f942ad226e35b2",
    fragment:
      "AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqvteOHNZMVlYlkVCbazymz8BgyWb9BdY1mC87KB4qpc4KKcv5Lha9oyVW8QGfzEYaCnHQGRbD-mDCThi6XWRZ60UA",
  },
  {
    name: "vector-2-unicode",
    passphrase: "s3cr3t-p@ss-🚀-日本語",
    saltHex: "f0e1d2c3b4a5968778695a4b3c2d1e0f",
    ivHex: "112233445566778899aabbcc",
    originUrl: "https://origin.example.org:8443/live/stream.m3u8",
    inviteKeyHex: "6c0b814bc5fb31742cfe29a4f7096e7542b64d769bebfb6c6521319038316bde",
    hlsMediaKeyHex: "2fbe5d44742323016ceec016d3cbcba7",
    swarmId: "58c9340e8e1890432bc708883a84f981e2ab32c5c4e07c3c55c24bd18e84bae3",
    fragment:
      "AfDh0sO0pZaHeGlaSzwtHg8RIjNEVWZ3iJmqu8wz7wmwAaFQF1H-4RFJQWtjsVgs0LxAvGS0S5KQ9AGCDq0kLSFwS-n1L4d0hPuzL7H-xs_Q5XmSk9fEuEr7ODqp",
  },
];

describe("StreamPeer v1 cross-language crypto", () => {
  for (const vec of CANONICAL_VECTORS) {
    it(`matches canonical Go vector: ${vec.name}`, async () => {
      const salt = hexToBytes(vec.saltHex);
      const iv = hexToBytes(vec.ivHex);

      const keys = await deriveKeys(vec.passphrase, salt);
      expect(bytesToHex(keys.inviteKey)).toBe(vec.inviteKeyHex);
      expect(bytesToHex(keys.hlsMediaKey)).toBe(vec.hlsMediaKeyHex);
      expect(keys.swarmId).toBe(vec.swarmId);

      const encrypted = await encryptInviteWithIV(vec.passphrase, salt, iv, vec.originUrl);
      expect(encrypted.fragment).toBe(vec.fragment);

      // Decrypt from bare fragment, #-prefixed fragment, and full invite URL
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
      }
    });
  }

  it("encrypts and decrypts a random invite round-trip", async () => {
    const originUrl = "https://random-session.trycloudflare.com/stream.m3u8";
    const passphrase = "stream-passphrase-roundtrip";

    const { fragment, keys } = await encryptInvite(passphrase, originUrl);
    const decrypted = await decryptInvite(passphrase, `#${fragment}`);

    expect(decrypted.originUrl).toBe(originUrl);
    expect(bytesToHex(decrypted.keys.hlsMediaKey)).toBe(bytesToHex(keys.hlsMediaKey));
    expect(decrypted.keys.swarmId).toBe(keys.swarmId);
  });

  it("rejects wrong passphrase with generic DecryptionError", async () => {
    const vec = CANONICAL_VECTORS[0]!;
    await expect(decryptInvite("wrong-passphrase", vec.fragment)).rejects.toThrow(
      DecryptionError
    );
  });

  it("rejects tampered ciphertext with DecryptionError", async () => {
    const vec = CANONICAL_VECTORS[0]!;
    const raw = decodeBase64Url(vec.fragment);
    raw[raw.length - 1] = raw[raw.length - 1]! ^ 0xff;
    const tampered = encodeBase64Url(raw);

    await expect(decryptInvite(vec.passphrase, tampered)).rejects.toThrow(DecryptionError);
  });

  it("rejects unsupported protocol version with InvalidFragmentError", async () => {
    const vec = CANONICAL_VECTORS[0]!;
    const raw = decodeBase64Url(vec.fragment);
    raw[0] = 0x99;
    const badVersion = encodeBase64Url(raw);

    await expect(decryptInvite(vec.passphrase, badVersion)).rejects.toThrow(
      InvalidFragmentError
    );
  });

  it("rejects malformed or padded fragments with InvalidFragmentError", async () => {
    const vec = CANONICAL_VECTORS[0]!;
    const badInputs = [
      "",
      "#",
      "not-valid-base64!!!",
      `${vec.fragment}=`,
      encodeBase64Url(new Uint8Array([0x01, 0x02, 0x03])),
    ];
    for (const bad of badInputs) {
      await expect(decryptInvite(vec.passphrase, bad)).rejects.toThrow(
        InvalidFragmentError
      );
    }
  });
});
