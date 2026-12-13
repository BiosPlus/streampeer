import type { SwarmStatsSnapshot } from "../player/streamPlayer";

export const NAT_WARNING_DELAY_MS = 45_000;
export const NAT_WARNING_MIN_PEERS = 2; // Strictly > 2 connected peers

export interface NatDiagnosticResult {
  hasWarning: boolean;
  warningMessage: string | null;
}

/**
 * Pure evaluator for self-diagnostic NAT/firewall upload health:
 * If connected > 45s with 0 bytes uploaded and > 2 connected peers, returns a
 * non-intrusive HUD warning about a possible strict symmetric NAT or firewall.
 */
export function evaluateNatDiagnostics(
  stats: SwarmStatsSnapshot,
  nowMs = Date.now()
): NatDiagnosticResult {
  const elapsedMs = nowMs - stats.startedAtMs;
  if (
    elapsedMs > NAT_WARNING_DELAY_MS &&
    stats.bytesUploaded === 0 &&
    stats.connectedPeers > NAT_WARNING_MIN_PEERS
  ) {
    return {
      hasWarning: true,
      warningMessage:
        "No P2P upload after 45s with peers connected — you may be behind a strict symmetric NAT or firewall.",
    };
  }
  return { hasWarning: false, warningMessage: null };
}

export interface NatDiagnosticsMonitor {
  update: (stats: SwarmStatsSnapshot) => void;
  destroy: () => void;
}

/**
 * Periodically evaluates NAT/upload health so warnings trigger promptly after
 * 45s even if no new P2P chunk event fires at that exact moment.
 */
export function createNatDiagnosticsMonitor(
  getStats: () => SwarmStatsSnapshot,
  onWarningChange: (warningMessage: string | null) => void,
  checkIntervalMs = 5_000
): NatDiagnosticsMonitor {
  let lastMessage: string | null = null;

  const evaluate = (stats: SwarmStatsSnapshot) => {
    const result = evaluateNatDiagnostics(stats);
    if (result.warningMessage !== lastMessage) {
      lastMessage = result.warningMessage;
      onWarningChange(result.warningMessage);
    }
  };

  const timer = setInterval(() => {
    evaluate(getStats());
  }, checkIntervalMs);

  return {
    update(stats: SwarmStatsSnapshot) {
      evaluate(stats);
    },
    destroy() {
      clearInterval(timer);
      if (lastMessage !== null) {
        lastMessage = null;
        onWarningChange(null);
      }
    },
  };
}
