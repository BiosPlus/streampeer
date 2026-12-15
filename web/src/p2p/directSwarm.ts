/**
 * StreamPeer Tunnel-Free Direct-P2P WebRTC Mesh (`p2p-direct`)
 *
 * Uses standard WebTorrent WebSocket trackers + public STUN servers to establish
 * WebRTC DataChannels between Peer #0 (the desktop broadcaster) and browser viewers,
 * carrying BOTH Ed25519-signed `.m3u8` manifests and AES-128 encrypted `.ts` segments
 * without requiring Cloudflare Tunnels, port forwarding, or an HTTP origin.
 */

export const P2P_DATA_CHANNEL_LABEL = "streampeer-p2p-v1";
export const DIRECT_P2P_ORIGIN_HOST = "p2p.streampeer.invalid";
export const DIRECT_P2P_ORIGIN_URL = `https://${DIRECT_P2P_ORIGIN_HOST}/stream.m3u8`;

export const DIRECT_P2P_TRACKERS: readonly string[] = [
  "wss://tracker.webtorrent.dev",
  "wss://tracker.openwebtorrent.com",
  "wss://tracker.novage.com.ua",
];

export const DIRECT_P2P_ICE_SERVERS: readonly RTCIceServer[] = [
  { urls: "stun:stun.cloudflare.com:3478" },
  { urls: "stun:stun.l.google.com:19302" },
  { urls: "stun:global.stun.twilio.com:3478" },
  { urls: "stun:stun.nextcloud.com:443" },
];

export const CHUNK_SIZE = 16_384; // 16 KiB safe SCTP message size
export const MAX_BUFFERED_AMOUNT = 262_144; // 256 KiB backpressure high-water mark
const ICE_GATHER_TIMEOUT_MS = 2_500;
const OFFER_BATCH_SIZE = 4;
const ANNOUNCE_INTERVAL_MS = 15_000;

export type DirectPeerRole = "seeder" | "viewer";

export interface DirectManifestPayload {
  seq: number;
  text: string;
  sig: string;
}

export interface DirectPeerInfo {
  peerId: string;
  role: DirectPeerRole;
  connectedAt: number;
  bytesDownloaded: number;
  bytesUploaded: number;
  haveFiles: Set<string>;
}

export interface DirectSwarmCallbacks {
  onLog?: (level: "info" | "warn" | "error", message: string) => void;
  onPeerChange?: (peers: readonly DirectPeerInfo[]) => void;
  onManifest?: (payload: DirectManifestPayload, fromPeerId: string) => void;
  onBytesUploaded?: (bytes: number, peerId: string) => void;
  onBytesDownloaded?: (bytes: number, peerId: string) => void;
  /** Called on Peer #0 (or any peer) to resolve a requested file if not in local RAM cache. */
  resolveLocalFile?: (file: string) => Promise<Uint8Array | null>;
}

export type ControlMessage =
  | { t: "hello"; role: DirectPeerRole; have: string[] }
  | { t: "manifest"; seq: number; text: string; sig: string }
  | { t: "have"; file: string }
  | { t: "get"; reqId: number; file: string }
  | { t: "start"; reqId: number; file: string; size: number }
  | { t: "end"; reqId: number }
  | { t: "err"; reqId: number; msg: string };

interface PendingIncomingTransfer {
  file: string;
  expectedSize: number;
  chunks: Uint8Array[];
  receivedBytes: number;
  resolve: (data: Uint8Array) => void;
  reject: (err: Error) => void;
  timeoutId: ReturnType<typeof setTimeout>;
  peerId: string;
}

interface PeerConnectionEntry {
  peerId: string;
  pc: RTCPeerConnection;
  dc: RTCDataChannel | null;
  info: DirectPeerInfo;
  pending: Map<number, PendingIncomingTransfer>;
}

interface PendingOffer {
  offerId: string;
  pc: RTCPeerConnection;
  dc: RTCDataChannel;
  createdAt: number;
}

export function isDirectP2POrigin(url: string): boolean {
  try {
    return new URL(url).hostname === DIRECT_P2P_ORIGIN_HOST;
  } catch {
    return url.includes(DIRECT_P2P_ORIGIN_HOST);
  }
}

/**
 * Converts a 64-char hex `swarmId` into the 20-byte binary string `info_hash`
 * expected by WebTorrent WebSocket trackers.
 */
export function swarmIdToInfoHash(swarmIdHex: string): string {
  const clean = swarmIdHex.trim().toLowerCase();
  let out = "";
  for (let i = 0; i < 40 && i + 1 < clean.length; i += 2) {
    out += String.fromCharCode(Number.parseInt(clean.slice(i, i + 2), 16));
  }
  while (out.length < 20) {
    out += "\0";
  }
  return out;
}

export function generatePeerId(role: DirectPeerRole): string {
  const prefix = role === "seeder" ? "-SP0S01-" : "-SP0V01-";
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
  const bytes = new Uint8Array(12);
  globalThis.crypto.getRandomValues(bytes);
  let tail = "";
  for (let i = 0; i < bytes.length; i++) {
    tail += alphabet[bytes[i]! % alphabet.length];
  }
  return prefix + tail;
}

export function encodeBinaryChunkFrame(reqId: number, payload: Uint8Array): ArrayBuffer {
  const buf = new ArrayBuffer(4 + payload.byteLength);
  const view = new DataView(buf);
  view.setUint32(0, reqId >>> 0, true);
  new Uint8Array(buf, 4).set(payload);
  return buf;
}

export function decodeBinaryChunkFrame(
  buf: ArrayBuffer
): { reqId: number; payload: Uint8Array } | null {
  if (buf.byteLength < 4) return null;
  const view = new DataView(buf);
  const reqId = view.getUint32(0, true);
  return { reqId, payload: new Uint8Array(buf, 4) };
}

function waitForIceGathering(pc: RTCPeerConnection, timeoutMs = ICE_GATHER_TIMEOUT_MS): Promise<void> {
  if (pc.iceGatheringState === "complete") {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      pc.removeEventListener("icegatheringstatechange", onState);
      resolve();
    };
    const onState = () => {
      if (pc.iceGatheringState === "complete") {
        finish();
      }
    };
    const timer = setTimeout(finish, timeoutMs);
    pc.addEventListener("icegatheringstatechange", onState);
  });
}

function randomOfferId(): string {
  const bytes = new Uint8Array(10);
  globalThis.crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

export class P2PDirectSwarm {
  public readonly peerId: string;
  public readonly role: DirectPeerRole;
  private readonly infoHash: string;
  private readonly trackers: readonly string[];
  private readonly callbacks: DirectSwarmCallbacks;

  private readonly sockets = new Map<string, WebSocket>();
  private readonly pendingOffers = new Map<string, PendingOffer>();
  private readonly peers = new Map<string, PeerConnectionEntry>();
  private readonly cache = new Map<string, Uint8Array>();
  private readonly cacheOrder: string[] = [];
  private cacheBytes = 0;
  private maxCacheBytes: number;

  private latestManifest: DirectManifestPayload | null = null;
  private nextReqId = 1;
  private destroyed = false;
  private announceTimer: ReturnType<typeof setInterval> | null = null;
  private reconnectTimers: ReturnType<typeof setTimeout>[] = [];

  constructor(options: {
    swarmId: string;
    role: DirectPeerRole;
    maxCacheMiB?: number;
    trackers?: readonly string[];
    callbacks?: DirectSwarmCallbacks;
  }) {
    this.role = options.role;
    this.peerId = generatePeerId(options.role);
    this.infoHash = swarmIdToInfoHash(options.swarmId);
    this.trackers = options.trackers ?? DIRECT_P2P_TRACKERS;
    this.maxCacheBytes = Math.max(64, options.maxCacheMiB ?? 512) * 1024 * 1024;
    this.callbacks = options.callbacks ?? {};
  }

  public start(): void {
    if (this.destroyed) return;
    if (typeof RTCPeerConnection === "undefined") {
      this.log("error", "WebRTC RTCPeerConnection is unavailable in this environment.");
      return;
    }

    for (const url of this.trackers) {
      this.connectTracker(url);
    }

    this.announceTimer = setInterval(() => {
      if (this.destroyed) return;
      this.pruneStaleOffers();
      for (const [url, ws] of this.sockets) {
        if (ws.readyState === WebSocket.OPEN) {
          void this.sendAnnounce(url, ws);
        }
      }
    }, ANNOUNCE_INTERVAL_MS);
  }

  public destroy(): void {
    if (this.destroyed) return;
    this.destroyed = true;

    if (this.announceTimer) {
      clearInterval(this.announceTimer);
      this.announceTimer = null;
    }
    for (const t of this.reconnectTimers) clearTimeout(t);
    this.reconnectTimers = [];

    for (const ws of this.sockets.values()) {
      try {
        ws.close();
      } catch {
        // Ignore
      }
    }
    this.sockets.clear();

    for (const offer of this.pendingOffers.values()) {
      try {
        offer.dc.close();
        offer.pc.close();
      } catch {
        // Ignore
      }
    }
    this.pendingOffers.clear();

    for (const entry of this.peers.values()) {
      for (const req of entry.pending.values()) {
        clearTimeout(req.timeoutId);
        req.reject(new Error("Swarm destroyed"));
      }
      try {
        entry.dc?.close();
        entry.pc.close();
      } catch {
        // Ignore
      }
    }
    this.peers.clear();
    this.cache.clear();
    this.cacheOrder.length = 0;
    this.cacheBytes = 0;
  }

  public setMaxCacheMiB(mib: number): void {
    this.maxCacheBytes = Math.max(64, mib) * 1024 * 1024;
    this.evictIfNeeded();
  }

  public getConnectedPeers(): DirectPeerInfo[] {
    return Array.from(this.peers.values())
      .filter((e) => e.dc?.readyState === "open")
      .map((e) => e.info);
  }

  public getCachedFile(file: string): Uint8Array | null {
    return this.cache.get(file) ?? null;
  }

  public getCacheBytes(): number {
    return this.cacheBytes;
  }

  public putCachedFile(file: string, data: Uint8Array, announce = true): void {
    const existing = this.cache.get(file);
    if (existing) {
      this.cacheBytes -= existing.byteLength;
    } else {
      this.cacheOrder.push(file);
    }
    this.cache.set(file, data);
    this.cacheBytes += data.byteLength;
    this.evictIfNeeded();

    if (announce) {
      this.broadcastControl({ t: "have", file });
    }
  }

  public publishManifest(payload: DirectManifestPayload): void {
    if (
      this.latestManifest &&
      payload.seq <= this.latestManifest.seq &&
      payload.text === this.latestManifest.text
    ) {
      return;
    }
    this.latestManifest = payload;
    this.broadcastControl({
      t: "manifest",
      seq: payload.seq,
      text: payload.text,
      sig: payload.sig,
    });
  }

  public getLatestManifest(): DirectManifestPayload | null {
    return this.latestManifest;
  }

  /**
   * Requests a segment (or file) from connected peers over WebRTC DataChannels.
   * Prefers viewer peers that announced having the file (to offload Peer #0),
   * falling back to Peer #0 (seeder) or any open peer.
   */
  public async requestFile(file: string, timeoutMs = 12_000): Promise<Uint8Array> {
    const cached = this.cache.get(file);
    if (cached) {
      return cached;
    }

    const openPeers = Array.from(this.peers.values()).filter(
      (e) => e.dc?.readyState === "open"
    );
    if (openPeers.length === 0) {
      throw new Error("No WebRTC peers connected yet");
    }

    // Prioritize: 1) viewers that already have this file, 2) seeder (Peer #0), 3) other open peers
    const candidates = [
      ...openPeers.filter((e) => e.info.role === "viewer" && e.info.haveFiles.has(file)),
      ...openPeers.filter((e) => e.info.role === "seeder"),
      ...openPeers.filter((e) => e.info.role === "viewer" && !e.info.haveFiles.has(file)),
    ];

    let lastErr: Error = new Error(`File ${file} unavailable from peers`);
    for (const peer of candidates) {
      try {
        const data = await this.requestFileFromPeer(peer, file, timeoutMs);
        this.putCachedFile(file, data, true);
        return data;
      } catch (err) {
        lastErr = err instanceof Error ? err : new Error(String(err));
      }
    }
    throw lastErr;
  }

  private requestFileFromPeer(
    entry: PeerConnectionEntry,
    file: string,
    timeoutMs: number
  ): Promise<Uint8Array> {
    const dc = entry.dc;
    if (!dc || dc.readyState !== "open") {
      return Promise.reject(new Error("Peer DataChannel not open"));
    }

    const reqId = this.nextReqId++;
    return new Promise<Uint8Array>((resolve, reject) => {
      const timeoutId = setTimeout(() => {
        entry.pending.delete(reqId);
        reject(new Error(`Timed out fetching ${file} from ${entry.peerId.slice(-6)}`));
      }, timeoutMs);

      entry.pending.set(reqId, {
        file,
        expectedSize: 0,
        chunks: [],
        receivedBytes: 0,
        resolve,
        reject,
        timeoutId,
        peerId: entry.peerId,
      });

      this.sendControl(dc, { t: "get", reqId, file });
    });
  }

  private evictIfNeeded(): void {
    while (this.cacheBytes > this.maxCacheBytes && this.cacheOrder.length > 0) {
      const oldest = this.cacheOrder.shift();
      if (!oldest) break;
      const buf = this.cache.get(oldest);
      if (buf) {
        this.cacheBytes -= buf.byteLength;
        this.cache.delete(oldest);
      }
    }
  }

  private connectTracker(url: string): void {
    if (this.destroyed) return;
    let host = url;
    try {
      host = new URL(url).hostname;
    } catch {
      // Keep raw
    }

    let ws: WebSocket;
    try {
      ws = new WebSocket(url);
    } catch (err) {
      this.log("warn", `Tracker ${host} connect failed: ${String(err)}`);
      return;
    }

    this.sockets.set(url, ws);

    ws.onopen = () => {
      if (this.destroyed) {
        ws.close();
        return;
      }
      this.log("info", `Connected to P2P tracker ${host}`);
      void this.sendAnnounce(url, ws);
    };

    ws.onmessage = (ev) => {
      if (this.destroyed || typeof ev.data !== "string") return;
      void this.handleTrackerMessage(url, ws, ev.data);
    };

    ws.onerror = () => {
      if (!this.destroyed) {
        this.log("warn", `Tracker ${host} WebSocket error`);
      }
    };

    ws.onclose = () => {
      if (this.sockets.get(url) === ws) {
        this.sockets.delete(url);
      }
      if (!this.destroyed) {
        const timer = setTimeout(() => this.connectTracker(url), 5_000);
        this.reconnectTimers.push(timer);
      }
    };
  }

  private async sendAnnounce(trackerUrl: string, ws: WebSocket): Promise<void> {
    if (this.destroyed || ws.readyState !== WebSocket.OPEN) return;

    const offers: Array<{ offer_id: string; offer: RTCSessionDescriptionInit }> = [];
    const targetOffers = this.peers.size < 8 ? OFFER_BATCH_SIZE : 1;

    for (let i = 0; i < targetOffers; i++) {
      try {
        const pc = new RTCPeerConnection({ iceServers: [...DIRECT_P2P_ICE_SERVERS] });
        const dc = pc.createDataChannel(P2P_DATA_CHANNEL_LABEL, { ordered: true });
        dc.binaryType = "arraybuffer";
        const offerDesc = await pc.createOffer();
        await pc.setLocalDescription(offerDesc);
        await waitForIceGathering(pc);

        if (this.destroyed || ws.readyState !== WebSocket.OPEN) {
          pc.close();
          return;
        }
        const localDesc = pc.localDescription;
        if (!localDesc) {
          pc.close();
          continue;
        }

        const offerId = randomOfferId();
        this.pendingOffers.set(offerId, {
          offerId,
          pc,
          dc,
          createdAt: Date.now(),
        });
        offers.push({
          offer_id: offerId,
          offer: { type: localDesc.type, sdp: localDesc.sdp },
        });
      } catch (err) {
        this.log(
          "error",
          `WebRTC offer failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }

    if (this.destroyed || ws.readyState !== WebSocket.OPEN) return;

    try {
      ws.send(
        JSON.stringify({
          action: "announce",
          info_hash: this.infoHash,
          peer_id: this.peerId,
          numwant: 10,
          uploaded: 0,
          downloaded: 0,
          offers,
        })
      );
      this.log("info", `Announced ${offers.length} WebRTC offer(s) to ${trackerUrl}`);
    } catch {
      this.log("warn", `Failed sending announce to ${trackerUrl}`);
    }
  }

  private async handleTrackerMessage(
    _trackerUrl: string,
    ws: WebSocket,
    raw: string
  ): Promise<void> {
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }

    if (typeof msg["failure reason"] === "string") {
      this.log("error", `Tracker rejected announce: ${msg["failure reason"]}`);
      return;
    }

    if (typeof msg.info_hash === "string" && msg.info_hash !== this.infoHash) {
      return;
    }

    const remotePeerId = typeof msg.peer_id === "string" ? msg.peer_id : null;
    if (!remotePeerId || remotePeerId === this.peerId) {
      return;
    }

    // Incoming WebRTC offer from another peer
    if (msg.offer && typeof msg.offer_id === "string") {
      if (this.peers.has(remotePeerId)) {
        return; // Already connected to this peer
      }
      this.log("info", `Received WebRTC offer from ${remotePeerId.slice(-6)}`);
      const offerId = msg.offer_id;
      const pc = new RTCPeerConnection({ iceServers: [...DIRECT_P2P_ICE_SERVERS] });
      const entry = this.registerPeer(remotePeerId, pc, null);

      pc.ondatachannel = (ev) => {
        ev.channel.binaryType = "arraybuffer";
        this.attachDataChannel(entry, ev.channel);
      };

      try {
        await pc.setRemoteDescription(msg.offer as RTCSessionDescriptionInit);
        const answer = await pc.createAnswer();
        await pc.setLocalDescription(answer);
        await waitForIceGathering(pc);

        if (this.destroyed || ws.readyState !== WebSocket.OPEN || !pc.localDescription) {
          this.removePeer(remotePeerId);
          return;
        }

        ws.send(
          JSON.stringify({
            action: "announce",
            info_hash: this.infoHash,
            peer_id: this.peerId,
            to_peer_id: remotePeerId,
            offer_id: offerId,
            answer: {
              type: pc.localDescription.type,
              sdp: pc.localDescription.sdp,
            },
          })
        );
        this.log("info", `Sent WebRTC answer to ${remotePeerId.slice(-6)}`);
      } catch (err) {
        this.log(
          "error",
          `WebRTC answer failed for ${remotePeerId.slice(-6)}: ${
            err instanceof Error ? err.message : String(err)
          }`
        );
        this.removePeer(remotePeerId);
      }
      return;
    }

    // Incoming WebRTC answer to one of our offers
    if (msg.answer && typeof msg.offer_id === "string") {
      const pending = this.pendingOffers.get(msg.offer_id);
      if (!pending) return;
      this.pendingOffers.delete(msg.offer_id);

      if (this.peers.has(remotePeerId)) {
        pending.dc.close();
        pending.pc.close();
        return;
      }

      this.log("info", `Received WebRTC answer from ${remotePeerId.slice(-6)}`);
      const entry = this.registerPeer(remotePeerId, pending.pc, pending.dc);
      this.attachDataChannel(entry, pending.dc);
      try {
        await pending.pc.setRemoteDescription(msg.answer as RTCSessionDescriptionInit);
      } catch (err) {
        this.log(
          "error",
          `WebRTC setRemoteDescription failed for ${remotePeerId.slice(-6)}: ${
            err instanceof Error ? err.message : String(err)
          }`
        );
        this.removePeer(remotePeerId);
      }
    }
  }

  private registerPeer(
    peerId: string,
    pc: RTCPeerConnection,
    dc: RTCDataChannel | null
  ): PeerConnectionEntry {
    const entry: PeerConnectionEntry = {
      peerId,
      pc,
      dc,
      info: {
        peerId,
        role: peerId.startsWith("-SP0S") ? "seeder" : "viewer",
        connectedAt: Date.now(),
        bytesDownloaded: 0,
        bytesUploaded: 0,
        haveFiles: new Set(),
      },
      pending: new Map(),
    };
    this.peers.set(peerId, entry);

    pc.onconnectionstatechange = () => {
      if (
        pc.connectionState === "failed" ||
        pc.connectionState === "closed" ||
        pc.connectionState === "disconnected"
      ) {
        this.removePeer(peerId);
      }
    };

    return entry;
  }

  private attachDataChannel(entry: PeerConnectionEntry, dc: RTCDataChannel): void {
    entry.dc = dc;
    dc.binaryType = "arraybuffer";
    dc.bufferedAmountLowThreshold = 65_536;

    dc.onopen = () => {
      if (this.destroyed) {
        dc.close();
        return;
      }
      this.log(
        "info",
        `WebRTC peer ${entry.peerId.slice(-6)} (${entry.info.role}) connected`
      );
      this.sendControl(dc, {
        t: "hello",
        role: this.role,
        have: Array.from(this.cache.keys()),
      });
      if (this.latestManifest) {
        this.sendControl(dc, {
          t: "manifest",
          seq: this.latestManifest.seq,
          text: this.latestManifest.text,
          sig: this.latestManifest.sig,
        });
      }
      this.emitPeers();
    };

    dc.onclose = () => {
      this.removePeer(entry.peerId);
    };

    dc.onerror = () => {
      this.removePeer(entry.peerId);
    };

    dc.onmessage = (ev) => {
      if (this.destroyed) return;
      if (typeof ev.data === "string") {
        this.handleControlMessage(entry, ev.data);
      } else if (ev.data instanceof ArrayBuffer) {
        this.handleBinaryFrame(entry, ev.data);
      } else if (ev.data instanceof Blob) {
        void ev.data.arrayBuffer().then((buf) => this.handleBinaryFrame(entry, buf));
      }
    };
  }

  private handleControlMessage(entry: PeerConnectionEntry, raw: string): void {
    let msg: ControlMessage;
    try {
      msg = JSON.parse(raw) as ControlMessage;
    } catch {
      return;
    }

    switch (msg.t) {
      case "hello":
        entry.info.role = msg.role;
        for (const f of msg.have) entry.info.haveFiles.add(f);
        this.emitPeers();
        break;
      case "manifest":
        this.callbacks.onManifest?.(
          { seq: msg.seq, text: msg.text, sig: msg.sig },
          entry.peerId
        );
        break;
      case "have":
        entry.info.haveFiles.add(msg.file);
        break;
      case "get":
        void this.serveFileRequest(entry, msg.reqId, msg.file);
        break;
      case "start": {
        const req = entry.pending.get(msg.reqId);
        if (req) req.expectedSize = msg.size;
        break;
      }
      case "end": {
        const req = entry.pending.get(msg.reqId);
        if (!req) return;
        entry.pending.delete(msg.reqId);
        clearTimeout(req.timeoutId);
        const merged = new Uint8Array(req.receivedBytes);
        let offset = 0;
        for (const c of req.chunks) {
          merged.set(c, offset);
          offset += c.byteLength;
        }
        req.resolve(merged);
        break;
      }
      case "err": {
        const req = entry.pending.get(msg.reqId);
        if (!req) return;
        entry.pending.delete(msg.reqId);
        clearTimeout(req.timeoutId);
        req.reject(new Error(msg.msg));
        break;
      }
    }
  }

  private handleBinaryFrame(entry: PeerConnectionEntry, buf: ArrayBuffer): void {
    const frame = decodeBinaryChunkFrame(buf);
    if (!frame) return;
    const req = entry.pending.get(frame.reqId);
    if (!req) return;

    req.chunks.push(frame.payload);
    req.receivedBytes += frame.payload.byteLength;
    entry.info.bytesDownloaded += frame.payload.byteLength;
    this.callbacks.onBytesDownloaded?.(frame.payload.byteLength, entry.peerId);
  }

  private async serveFileRequest(
    entry: PeerConnectionEntry,
    reqId: number,
    file: string
  ): Promise<void> {
    const dc = entry.dc;
    if (!dc || dc.readyState !== "open") return;

    let data = this.cache.get(file) ?? null;
    if (!data && this.callbacks.resolveLocalFile) {
      try {
        data = await this.callbacks.resolveLocalFile(file);
        if (data) {
          this.putCachedFile(file, data, false);
        }
      } catch {
        data = null;
      }
    }

    if (!data) {
      this.sendControl(dc, { t: "err", reqId, msg: `Not found: ${file}` });
      return;
    }

    this.sendControl(dc, { t: "start", reqId, file, size: data.byteLength });

    for (let offset = 0; offset < data.byteLength; offset += CHUNK_SIZE) {
      if (this.destroyed || dc.readyState !== "open") return;
      if (dc.bufferedAmount > MAX_BUFFERED_AMOUNT) {
        await this.waitForBufferDrain(dc);
      }
      if (this.destroyed || dc.readyState !== "open") return;

      const slice = data.subarray(offset, Math.min(offset + CHUNK_SIZE, data.byteLength));
      const frame = encodeBinaryChunkFrame(reqId, slice);
      try {
        dc.send(frame);
        entry.info.bytesUploaded += slice.byteLength;
        this.callbacks.onBytesUploaded?.(slice.byteLength, entry.peerId);
      } catch {
        return;
      }
    }

    if (dc.readyState === "open") {
      this.sendControl(dc, { t: "end", reqId });
    }
  }

  private waitForBufferDrain(dc: RTCDataChannel): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        dc.removeEventListener("bufferedamountlow", done);
        dc.removeEventListener("close", done);
        clearTimeout(timer);
        resolve();
      };
      const timer = setTimeout(done, 500);
      dc.addEventListener("bufferedamountlow", done, { once: true });
      dc.addEventListener("close", done, { once: true });
    });
  }

  private removePeer(peerId: string): void {
    const entry = this.peers.get(peerId);
    if (!entry) return;
    this.peers.delete(peerId);

    for (const req of entry.pending.values()) {
      clearTimeout(req.timeoutId);
      req.reject(new Error("Peer disconnected"));
    }
    entry.pending.clear();

    try {
      entry.dc?.close();
    } catch {
      // Ignore
    }
    try {
      entry.pc.close();
    } catch {
      // Ignore
    }
    this.emitPeers();
  }

  private pruneStaleOffers(): void {
    const now = Date.now();
    for (const [id, offer] of this.pendingOffers) {
      if (now - offer.createdAt > 45_000) {
        this.pendingOffers.delete(id);
        try {
          offer.dc.close();
          offer.pc.close();
        } catch {
          // Ignore
        }
      }
    }
  }

  private sendControl(dc: RTCDataChannel, msg: ControlMessage): void {
    if (dc.readyState !== "open") return;
    try {
      dc.send(JSON.stringify(msg));
    } catch {
      // Ignore transient close
    }
  }

  private broadcastControl(msg: ControlMessage): void {
    for (const entry of this.peers.values()) {
      if (entry.dc?.readyState === "open") {
        this.sendControl(entry.dc, msg);
      }
    }
  }

  private emitPeers(): void {
    this.callbacks.onPeerChange?.(this.getConnectedPeers());
  }

  private log(level: "info" | "warn" | "error", message: string): void {
    this.callbacks.onLog?.(level, message);
  }
}
