import { describe, expect, it } from "vitest";
import { computeSwarmSnapshot } from "../player/streamPlayer";
import { evaluateNatDiagnostics } from "./diagnostics";

describe("NAT / firewall upload self-diagnostics", () => {
  it("does not warn within the first 45 seconds", () => {
    const t0 = 1_000_000;
    const stats = computeSwarmSnapshot(5, 0, 500_000, 100_000, 0, t0);
    const result = evaluateNatDiagnostics(stats, t0 + 45_000);
    expect(result.hasWarning).toBe(false);
    expect(result.warningMessage).toBeNull();
  });

  it("does not warn when connected peers <= 2", () => {
    const t0 = 1_000_000;
    const stats = computeSwarmSnapshot(2, 0, 500_000, 100_000, 0, t0);
    const result = evaluateNatDiagnostics(stats, t0 + 60_000);
    expect(result.hasWarning).toBe(false);
    expect(result.warningMessage).toBeNull();
  });

  it("warns after > 45s with 0 bytes uploaded and > 2 connected peers", () => {
    const t0 = 1_000_000;
    const stats = computeSwarmSnapshot(3, 0, 1_200_000, 100_000, 0, t0);
    const result = evaluateNatDiagnostics(stats, t0 + 45_001);
    expect(result.hasWarning).toBe(true);
    expect(result.warningMessage).toContain("symmetric NAT");
  });

  it("clears warning once any bytes are uploaded", () => {
    const t0 = 1_000_000;
    const stats = computeSwarmSnapshot(4, 0, 1_200_000, 100_000, 65_536, t0);
    const result = evaluateNatDiagnostics(stats, t0 + 90_000);
    expect(result.hasWarning).toBe(false);
    expect(result.warningMessage).toBeNull();
  });
});
