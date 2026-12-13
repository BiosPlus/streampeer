import { describe, expect, it } from "vitest";
import type { SwarmStatsSnapshot } from "../player/streamPlayer";
import {
  evaluateUploadHealth,
  formatBytes,
  formatPercent,
  formatShareRatio,
} from "./swarmHud";

function makeStats(
  overrides: Partial<SwarmStatsSnapshot> = {}
): SwarmStatsSnapshot {
  return {
    connectedPeers: 0,
    chokedPeers: 0,
    bytesDownloadedP2P: 0,
    bytesDownloadedHttp: 0,
    bytesUploaded: 0,
    p2pRatioPercent: 0,
    shareRatio: 0,
    startedAtMs: 1_000_000,
    infoHash: null,
    trackerErrors: 0,
    peerConnectErrors: 0,
    recentEvents: [],
    pieces: [],
    peers: [],
    ramLimitMiB: 512,
    cachedBytesApprox: 0,
    downloadBps: 0,
    uploadBps: 0,
    pieceHistorySec: 0,
    videoTimelineSec: 0,
    playheadRatio: 1,
    speedHistory: [],
    ...overrides,
  };
}

describe("formatBytes", () => {
  it("formats zero and non-finite or negative values as 0 B", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(-512)).toBe("0 B");
    expect(formatBytes(Number.NaN)).toBe("0 B");
    expect(formatBytes(Number.POSITIVE_INFINITY)).toBe("0 B");
  });

  it("formats bytes below 1 KB as whole bytes", () => {
    expect(formatBytes(1)).toBe("1 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1023)).toBe("1023 B");
  });

  it("formats KB and MB with one decimal place and GB+ with two decimal places", () => {
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(Math.round(1.4 * 1024))).toBe("1.4 KB");
    expect(formatBytes(Math.round(12.3 * 1024 * 1024))).toBe("12.3 MB");
    expect(formatBytes(Math.round(1.05 * 1024 * 1024 * 1024))).toBe("1.05 GB");
    expect(formatBytes(Math.round(2.5 * 1024 ** 4))).toBe("2.50 TB");
  });
});

describe("formatShareRatio", () => {
  it("formats zero, negative, and non-finite ratios safely", () => {
    expect(formatShareRatio(0)).toBe("0.00x");
    expect(formatShareRatio(-0.5)).toBe("0.00x");
    expect(formatShareRatio(Number.NaN)).toBe("0.00x");
    expect(formatShareRatio(Number.NEGATIVE_INFINITY)).toBe("0.00x");
  });

  it("formats positive ratios to two decimal places and Infinity as ∞", () => {
    expect(formatShareRatio(1.25)).toBe("1.25x");
    expect(formatShareRatio(0.5)).toBe("0.50x");
    expect(formatShareRatio(Number.POSITIVE_INFINITY)).toBe("∞");
  });
});

describe("formatPercent", () => {
  it("formats percentages with one decimal place and clamps out-of-range values", () => {
    expect(formatPercent(0)).toBe("0.0%");
    expect(formatPercent(75)).toBe("75.0%");
    expect(formatPercent(33.34)).toBe("33.3%");
    expect(formatPercent(100)).toBe("100.0%");
    expect(formatPercent(-10)).toBe("0.0%");
    expect(formatPercent(120)).toBe("100.0%");
    expect(formatPercent(Number.NaN)).toBe("0.0%");
  });
});

describe("evaluateUploadHealth", () => {
  const startedAtMs = 1_000_000;

  it("returns healthy when any bytes have been uploaded", () => {
    const status = evaluateUploadHealth(
      makeStats({
        startedAtMs,
        connectedPeers: 5,
        bytesUploaded: 1,
      }),
      startedAtMs + 60_000
    );

    expect(status).toEqual({
      level: "healthy",
      label: "Sharing active",
    });
  });

  it("returns warming while connecting or before 45s or with <= 2 peers", () => {
    expect(
      evaluateUploadHealth(
        makeStats({ startedAtMs, connectedPeers: 0, bytesUploaded: 0 }),
        startedAtMs + 10_000
      )
    ).toEqual({
      level: "warming",
      label: "Connecting / Warming up",
    });

    expect(
      evaluateUploadHealth(
        makeStats({ startedAtMs, connectedPeers: 4, bytesUploaded: 0 }),
        startedAtMs + 44_999
      )
    ).toEqual({
      level: "warming",
      label: "Connecting / Warming up",
    });

    expect(
      evaluateUploadHealth(
        makeStats({ startedAtMs, connectedPeers: 2, bytesUploaded: 0 }),
        startedAtMs + 60_000
      )
    ).toEqual({
      level: "warming",
      label: "Connecting / Warming up",
    });
  });

  it("returns warning at >= 45s with > 2 connected peers and 0 bytes uploaded", () => {
    const status = evaluateUploadHealth(
      makeStats({
        startedAtMs,
        connectedPeers: 3,
        bytesUploaded: 0,
      }),
      startedAtMs + 45_000
    );

    expect(status.level).toBe("warning");
    expect(status.label).toBe("Possible symmetric NAT / firewall");
    expect(status.detail).toBeTruthy();
  });
});
