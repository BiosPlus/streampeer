import { describe, expect, it } from "vitest";
import vectors from "../../../docs/p2p-protocol-vectors.json";
import { bytesToHex, hexToBytes } from "../crypto";
import {
  CHUNK_SIZE,
  type ControlMessage,
  DIRECT_P2P_ICE_SERVERS,
  DIRECT_P2P_ORIGIN_URL,
  DIRECT_P2P_TRACKERS,
  MAX_BUFFERED_AMOUNT,
  P2P_DATA_CHANNEL_LABEL,
  decodeBinaryChunkFrame,
  encodeBinaryChunkFrame,
  generatePeerId,
  isDirectP2POrigin,
  swarmIdToInfoHash,
} from "./directSwarm";

function bytesToBase64(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i++) {
    bin += String.fromCharCode(bytes[i]!);
  }
  return btoa(bin);
}

describe("directSwarm helpers", () => {
  it("detects virtual direct-P2P origin URLs", () => {
    expect(isDirectP2POrigin(DIRECT_P2P_ORIGIN_URL)).toBe(true);
    expect(isDirectP2POrigin("https://p2p.streampeer.invalid/seg_00001.ts")).toBe(true);
    expect(isDirectP2POrigin("https://demo.trycloudflare.com/stream.m3u8")).toBe(false);
    expect(isDirectP2POrigin("http://127.0.0.1:8080/stream.m3u8")).toBe(false);
  });

  it("converts 64-char hex swarmId into 20-byte WebTorrent info_hash string", () => {
    const swarmId =
      "4142434445464748494a4b4c4d4e4f5051525354ffffffffffffffffffffffff";
    const infoHash = swarmIdToInfoHash(swarmId);
    expect(infoHash.length).toBe(20);
    expect(infoHash).toBe("ABCDEFGHIJKLMNOPQRST");
  });

  it("generates role-prefixed 20-char peer IDs", () => {
    const seeder = generatePeerId("seeder");
    const viewer = generatePeerId("viewer");
    expect(seeder.length).toBe(20);
    expect(viewer.length).toBe(20);
    expect(seeder.startsWith("-SP0S01-")).toBe(true);
    expect(viewer.startsWith("-SP0V01-")).toBe(true);
  });

  it("round-trips binary chunk frames with little-endian reqId", () => {
    const payload = new Uint8Array([1, 2, 3, 250, 255]);
    const frame = encodeBinaryChunkFrame(0x12345678, payload);
    const decoded = decodeBinaryChunkFrame(frame);
    expect(decoded).not.toBeNull();
    expect(decoded!.reqId).toBe(0x12345678);
    expect(Array.from(decoded!.payload)).toEqual([1, 2, 3, 250, 255]);
  });
});

describe("streampeer-p2p-v1 cross-language protocol (docs/p2p-protocol-vectors.json)", () => {
  it("matches canonical protocol constants, trackers, and STUN servers", () => {
    expect(P2P_DATA_CHANNEL_LABEL).toBe(vectors.dataChannelLabel);
    expect(DIRECT_P2P_ORIGIN_URL).toBe(vectors.originUrl);
    expect(CHUNK_SIZE).toBe(vectors.chunkSizeBytes);
    expect(MAX_BUFFERED_AMOUNT).toBe(vectors.maxBufferedAmountBytes);
    expect(Array.from(DIRECT_P2P_TRACKERS)).toEqual(vectors.trackers);
    expect(DIRECT_P2P_ICE_SERVERS.map((s) => s.urls)).toEqual(vectors.stunServers);
  });

  for (const vec of vectors.infoHashVectors) {
    it(`matches info_hash vector: ${vec.name}`, () => {
      expect(swarmIdToInfoHash(vec.swarmId)).toBe(vec.expectedAscii);
    });
  }

  for (const vec of vectors.controlMessages) {
    it(`round-trips control message vector: ${vec.name}`, () => {
      const parsed = JSON.parse(JSON.stringify(vec.json)) as ControlMessage;
      expect(parsed.t).toBe(vec.type);
      expect(parsed).toEqual(vec.json);
    });
  }

  for (const vec of vectors.binaryChunkFrames) {
    it(`matches binary chunk frame vector: ${vec.name}`, () => {
      const payload = vec.payloadHex.length > 0 ? hexToBytes(vec.payloadHex) : new Uint8Array(0);
      expect(bytesToBase64(payload)).toBe(vec.payloadBase64);

      const frameBuf = encodeBinaryChunkFrame(vec.reqId, payload);
      const frameBytes = new Uint8Array(frameBuf);
      expect(bytesToHex(frameBytes)).toBe(vec.frameHex);
      expect(bytesToBase64(frameBytes)).toBe(vec.frameBase64);

      const decoded = decodeBinaryChunkFrame(frameBuf);
      expect(decoded).not.toBeNull();
      expect(decoded!.reqId).toBe(vec.reqId);
      expect(Array.from(decoded!.payload)).toEqual(Array.from(payload));
    });
  }

  it("rejects short binary frames (< 4 bytes)", () => {
    expect(decodeBinaryChunkFrame(new ArrayBuffer(3))).toBeNull();
  });
});
