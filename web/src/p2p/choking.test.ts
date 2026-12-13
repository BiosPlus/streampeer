import { describe, expect, it, vi } from "vitest";
import { ChokingManager, DEFAULT_CHOKING_POLICY } from "./choking";

const MB = 1024 * 1024;

describe("ChokingManager (tit-for-tat anti-leeching)", () => {
  it("grants newly connected peers a 30-second bootstrap grace window", () => {
    const t0 = 100_000;
    const mgr = new ChokingManager();
    mgr.onPeerConnect("peer-a", t0);

    // Peer pulls 5 MB with 0 returned during grace window
    mgr.recordUpload("peer-a", 5 * MB, t0 + 10_000);
    expect(mgr.getPeer("peer-a")?.isChoked).toBe(false);
    expect(mgr.shouldRefuseSegmentRequest("peer-a", t0 + 29_999)).toBe(false);
  });

  it("chokes a leecher outside grace window who pulls > 2 MB with 0 returned", () => {
    const t0 = 100_000;
    const onRefuse = vi.fn();
    const mgr = new ChokingManager({}, { onRefuseSegmentRequest: onRefuse });

    // Connect two leechers so one gets the optimistic slot and the other is choked
    mgr.onPeerConnect("peer-a", t0);
    mgr.onPeerConnect("peer-b", t0);

    mgr.recordUpload("peer-a", 3 * MB, t0 + 31_000);
    mgr.recordUpload("peer-b", 3 * MB, t0 + 31_000);
    mgr.evaluateAll(t0 + 31_000);

    // Exactly 1 peer holds the optimistic unchoke slot; the other is choked
    expect(mgr.getChokedCount()).toBe(1);
    const optimistic = mgr.getOptimisticPeerId();
    expect(optimistic).toBe("peer-a");
    expect(mgr.shouldRefuseSegmentRequest("peer-a", t0 + 31_000)).toBe(false);
    expect(mgr.shouldRefuseSegmentRequest("peer-b", t0 + 31_000)).toBe(true);
    expect(onRefuse).toHaveBeenCalledWith("peer-b");
  });

  it("rotates the single optimistic unchoke slot every 15 seconds", () => {
    const t0 = 100_000;
    const mgr = new ChokingManager();

    mgr.onPeerConnect("peer-a", t0);
    mgr.onPeerConnect("peer-b", t0);
    mgr.onPeerConnect("peer-c", t0);

    const afterGrace = t0 + DEFAULT_CHOKING_POLICY.graceWindowMs + 1_000;
    mgr.recordUpload("peer-a", 3 * MB, afterGrace);
    mgr.recordUpload("peer-b", 3 * MB, afterGrace);
    mgr.recordUpload("peer-c", 3 * MB, afterGrace);

    mgr.evaluateAll(afterGrace);
    expect(mgr.getOptimisticPeerId()).toBe("peer-a");
    expect(mgr.getChokedCount()).toBe(2);

    // 15 seconds later -> rotates to peer-b
    mgr.evaluateAll(afterGrace + 15_000);
    expect(mgr.getOptimisticPeerId()).toBe("peer-b");
    expect(mgr.getPeer("peer-a")?.isChoked).toBe(true);
    expect(mgr.getPeer("peer-b")?.isChoked).toBe(false);

    // Another 15 seconds -> rotates to peer-c
    mgr.evaluateAll(afterGrace + 30_000);
    expect(mgr.getOptimisticPeerId()).toBe("peer-c");
    expect(mgr.getPeer("peer-b")?.isChoked).toBe(true);
    expect(mgr.getPeer("peer-c")?.isChoked).toBe(false);
  });

  it("chokes peers below configurable minShareRatio (default 0.25) and unchokes once they reciprocate", () => {
    const t0 = 100_000;
    const mgr = new ChokingManager({ minShareRatio: 0.25 });

    mgr.onPeerConnect("peer-a", t0);
    mgr.onPeerConnect("peer-b", t0);

    const t1 = t0 + 35_000;
    // peer-a: uploaded 4 MB, downloaded 0.5 MB -> ratio 0.125 < 0.25
    mgr.recordUpload("peer-a", 4 * MB, t1);
    mgr.recordDownload("peer-a", 0.5 * MB, t1);
    // peer-b: uploaded 4 MB, downloaded 0.4 MB -> ratio 0.10 < 0.25
    mgr.recordUpload("peer-b", 4 * MB, t1);
    mgr.recordDownload("peer-b", 0.4 * MB, t1);

    mgr.evaluateAll(t1);
    expect(mgr.getPeer("peer-b")?.isChoked).toBe(true);

    // peer-b reciprocates with 1 MB more -> ratio = 1.4 / 4 = 0.35 >= 0.25
    mgr.recordDownload("peer-b", 1 * MB, t1 + 1_000);
    expect(mgr.getPeer("peer-b")?.isChoked).toBe(false);
  });

  it("closes the worst choked peer DataChannel when peer slots are needed", () => {
    const t0 = 100_000;
    const onEvict = vi.fn();
    const mgr = new ChokingManager({ maxPeerSlots: 3 }, { onEvictPeer: onEvict });

    const closeA = vi.fn();
    const closeB = vi.fn();
    const closeC = vi.fn();

    mgr.onPeerConnect("peer-a", t0);
    mgr.onPeerConnect("peer-b", t0);
    mgr.onPeerConnect("peer-c", t0);

    mgr.registerDataChannel("peer-a", { readyState: "open", close: closeA } as unknown as RTCDataChannel);
    mgr.registerDataChannel("peer-b", { readyState: "open", close: closeB } as unknown as RTCDataChannel);
    mgr.registerDataChannel("peer-c", { readyState: "open", close: closeC } as unknown as RTCDataChannel);

    const t1 = t0 + 35_000;
    mgr.recordUpload("peer-a", 3 * MB, t1);
    mgr.recordUpload("peer-b", 4 * MB, t1);
    mgr.recordUpload("peer-c", 8 * MB, t1); // worst deficit

    mgr.evaluateAll(t1);
    const evicted = mgr.evictIfSlotsNeeded(t1);

    expect(evicted).toBe("peer-c");
    expect(closeC).toHaveBeenCalledTimes(1);
    expect(closeA).not.toHaveBeenCalled();
    expect(closeB).not.toHaveBeenCalled();
    expect(onEvict).toHaveBeenCalledWith("peer-c");
  });
});
