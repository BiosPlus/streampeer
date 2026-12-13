import { describe, expect, it } from "vitest";
import {
  DIRECT_P2P_ORIGIN_URL,
  decodeBinaryChunkFrame,
  encodeBinaryChunkFrame,
  generatePeerId,
  isDirectP2POrigin,
  swarmIdToInfoHash,
} from "./directSwarm";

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
