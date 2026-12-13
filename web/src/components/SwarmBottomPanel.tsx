import { useState } from "react";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  Check,
  ChevronRight,
  Copy,
  Globe,
  HardDrive,
  Link2,
  Terminal,
  Users,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Slider } from "@/components/ui/slider";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import {
  DEFAULT_ANNOUNCE_TRACKERS,
  MAX_RAM_LIMIT_MIB,
  MIN_RAM_LIMIT_MIB,
  clampRamLimitMiB,
  type CustomNetworkConfig,
  type PeerTelemetryRow,
  type SwarmStatsSnapshot,
} from "@/player/streamPlayer";
import {
  evaluateUploadHealth,
  formatBytes,
  formatDurationSec,
  formatPercent,
  formatShareRatio,
  formatSpeed,
} from "@/ui/swarmHud";
import { SwarmSpeedGraph } from "./SwarmSpeedGraph";

const RAM_PRESETS = [128, 256, 512, 1024, 2048] as const;

interface SwarmBottomPanelProps {
  stats: SwarmStatsSnapshot;
  natWarning: string | null;
  shareUrl: string;
  ramLimitMiB: number;
  networkConfig: CustomNetworkConfig;
  onApplyRamLimit: (ramLimitMiB: number) => void;
  onApplyNetworkConfig: (config: CustomNetworkConfig) => void;
}

const PEER_STATUS_BADGE: Record<
  PeerTelemetryRow["status"],
  { label: string; variant: "success" | "secondary" | "warning" | "destructive" }
> = {
  active: { label: "Active", variant: "success" },
  grace: { label: "Grace", variant: "secondary" },
  optimistic: { label: "Optimistic", variant: "warning" },
  choked: { label: "Choked", variant: "destructive" },
};

export function SwarmBottomPanel({
  stats,
  natWarning,
  shareUrl,
  ramLimitMiB,
  networkConfig,
  onApplyRamLimit,
  onApplyNetworkConfig,
}: SwarmBottomPanelProps) {
  const [open, setOpen] = useState(true);
  const [draftRamMiB, setDraftRamMiB] = useState<number>(ramLimitMiB);
  const [copied, setCopied] = useState(false);

  const [trackersText, setTrackersText] = useState<string>(() =>
    (networkConfig.announceTrackers?.length
      ? networkConfig.announceTrackers
      : [...DEFAULT_ANNOUNCE_TRACKERS]
    ).join("\n")
  );
  const [turnUrl, setTurnUrl] = useState<string>(networkConfig.turnUrl ?? "");
  const [turnUsername, setTurnUsername] = useState<string>(
    networkConfig.turnUsername ?? ""
  );
  const [turnCredential, setTurnCredential] = useState<string>(
    networkConfig.turnCredential ?? ""
  );
  const [networkApplied, setNetworkApplied] = useState(false);

  const totalDl = stats.bytesDownloadedP2P + stats.bytesDownloadedHttp;
  const p2pPct = totalDl > 0 ? Math.min(100, Math.max(0, stats.p2pRatioPercent)) : 0;
  const health = evaluateUploadHealth(stats);
  const activeWarning =
    natWarning ?? (health.level === "warning" ? (health.detail ?? health.label) : null);

  const elapsedSec = Math.max(0, Math.floor((Date.now() - stats.startedAtMs) / 1000));
  const avgDlBps = elapsedSec > 0 ? totalDl / elapsedSec : 0;
  const avgUlBps = elapsedSec > 0 ? stats.bytesUploaded / elapsedSec : 0;

  const handleCopy = () => {
    if (!shareUrl) return;
    void navigator.clipboard?.writeText(shareUrl).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    });
  };

  const handleApplyRam = () => {
    const clamped = clampRamLimitMiB(draftRamMiB);
    setDraftRamMiB(clamped);
    if (clamped !== ramLimitMiB) {
      onApplyRamLimit(clamped);
    }
  };

  const handleApplyNetwork = () => {
    const parsedTrackers = trackersText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.startsWith("wss://") || line.startsWith("ws://"));
    onApplyNetworkConfig({
      announceTrackers:
        parsedTrackers.length > 0 ? parsedTrackers : [...DEFAULT_ANNOUNCE_TRACKERS],
      turnUrl: turnUrl.trim() || undefined,
      turnUsername: turnUsername.trim() || undefined,
      turnCredential: turnCredential || undefined,
    });
    setNetworkApplied(true);
    setTimeout(() => setNetworkApplied(false), 2000);
  };

  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <Card className="overflow-hidden border-border/90 bg-card/85 shadow-lg">
        <CollapsibleTrigger asChild>
          <button
            type="button"
            className="flex w-full flex-wrap items-center justify-between gap-3 px-4 py-3 text-left text-sm transition hover:bg-accent/40 cursor-pointer"
          >
            <div className="flex items-center gap-2">
              <ChevronRight
                className={`h-4 w-4 text-muted-foreground transition-transform duration-200 ${
                  open ? "rotate-90" : ""
                }`}
              />
              <span className="font-semibold text-foreground">
                Swarm Inspector, Piece Timeline &amp; Config
              </span>
              <Badge
                variant={
                  health.level === "healthy"
                    ? "success"
                    : health.level === "warning"
                      ? "warning"
                      : "secondary"
                }
                className="text-[11px]"
              >
                {health.label}
              </Badge>
            </div>

            <div className="flex flex-wrap items-center gap-2 text-xs tabular-nums">
              <Badge variant="outline" className="gap-1 font-normal">
                <Users className="h-3 w-3 text-muted-foreground" />
                {stats.connectedPeers}
              </Badge>
              <Badge variant="success" className="font-mono text-[11px]">
                P2P {formatPercent(p2pPct)}
              </Badge>
              <Badge variant="outline" className="gap-1 font-mono text-[11px] text-emerald-300">
                <ArrowDown className="h-3 w-3" />
                {formatSpeed(stats.downloadBps)}
              </Badge>
              <Badge variant="outline" className="gap-1 font-mono text-[11px] text-blue-300">
                <ArrowUp className="h-3 w-3" />
                {formatSpeed(stats.uploadBps)}
              </Badge>
            </div>
          </button>
        </CollapsibleTrigger>

        <CollapsibleContent className="border-t border-border/80 px-4 py-4 space-y-4">
          {activeWarning && (
            <div
              role="status"
              aria-live="polite"
              className="rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-200"
            >
              {activeWarning}
            </div>
          )}

          {/* Combined Piece Timeline (single horizontal line) + Speed & Piece Horizon Graph */}
          <SwarmSpeedGraph stats={stats} />

          {/* qBittorrent-inspired tabbed details section */}
          <Tabs defaultValue="transfer" className="w-full">
            <TabsList className="grid w-full grid-cols-4 sm:w-auto sm:inline-grid">
              <TabsTrigger value="transfer" className="gap-1.5 text-xs">
                <Activity className="h-3.5 w-3.5" />
                Transfer
              </TabsTrigger>
              <TabsTrigger value="peers" className="gap-1.5 text-xs">
                <Users className="h-3.5 w-3.5" />
                Peers ({stats.peers.length})
              </TabsTrigger>
              <TabsTrigger value="config" className="gap-1.5 text-xs">
                <HardDrive className="h-3.5 w-3.5" />
                Config &amp; Share
              </TabsTrigger>
              <TabsTrigger value="log" className="gap-1.5 text-xs">
                <Terminal className="h-3.5 w-3.5" />
                Swarm Log ({stats.recentEvents.length})
              </TabsTrigger>
            </TabsList>

            {/* Tab 1: qBittorrent-style 3-column Transfer table */}
            <TabsContent value="transfer" className="mt-3">
              <div className="rounded-lg border border-border bg-zinc-950/70 p-3.5">
                <div className="mb-2.5 text-center text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
                  Transfer &amp; Swarm Telemetry
                </div>
                <dl className="grid gap-x-6 gap-y-2 text-xs sm:grid-cols-3">
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Time Active:</dt>
                    <dd className="font-mono tabular-nums text-foreground">
                      {formatDurationSec(elapsedSec)}
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Piece History:</dt>
                    <dd className="font-mono tabular-nums text-cyan-300">
                      -{formatDurationSec(stats.pieceHistorySec)}
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Connections:</dt>
                    <dd className="font-mono tabular-nums text-foreground">
                      {stats.connectedPeers} ({stats.chokedPeers} choked)
                    </dd>
                  </div>

                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Downloaded:</dt>
                    <dd className="font-mono tabular-nums text-foreground">
                      {formatBytes(totalDl)}{" "}
                      <span className="text-muted-foreground">
                        ({formatBytes(stats.bytesDownloadedP2P)} P2P)
                      </span>
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Uploaded:</dt>
                    <dd className="font-mono tabular-nums text-foreground">
                      {formatBytes(stats.bytesUploaded)}
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">HTTP Fallback:</dt>
                    <dd className="font-mono tabular-nums text-amber-300">
                      {formatBytes(stats.bytesDownloadedHttp)}
                    </dd>
                  </div>

                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Download Speed:</dt>
                    <dd className="font-mono tabular-nums text-emerald-300">
                      {formatSpeed(stats.downloadBps)}{" "}
                      <span className="text-muted-foreground">
                        ({formatSpeed(avgDlBps)} avg)
                      </span>
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Upload Speed:</dt>
                    <dd className="font-mono tabular-nums text-blue-300">
                      {formatSpeed(stats.uploadBps)}{" "}
                      <span className="text-muted-foreground">
                        ({formatSpeed(avgUlBps)} avg)
                      </span>
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">RAM Cache:</dt>
                    <dd className="font-mono tabular-nums text-foreground">
                      {formatBytes(stats.cachedBytesApprox)} / {stats.ramLimitMiB} MB
                    </dd>
                  </div>

                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Share Ratio:</dt>
                    <dd className="font-mono font-semibold tabular-nums text-emerald-300">
                      {formatShareRatio(stats.shareRatio)}
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">Swarm Hash:</dt>
                    <dd className="font-mono text-foreground">
                      {stats.infoHash ? `${stats.infoHash}…` : "waiting…"}
                    </dd>
                  </div>
                  <div className="flex justify-between gap-2">
                    <dt className="text-muted-foreground">ICE / Tracker Fails:</dt>
                    <dd className="font-mono tabular-nums text-foreground">
                      {stats.peerConnectErrors} / {stats.trackerErrors}
                    </dd>
                  </div>
                </dl>
              </div>
            </TabsContent>

            {/* Tab 2: Live Peers Table (qBittorrent Peers style) */}
            <TabsContent value="peers" className="mt-3">
              <div className="overflow-x-auto rounded-lg border border-border bg-zinc-950/70">
                <table className="w-full border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-border/80 text-[11px] text-muted-foreground">
                      <th className="px-3 py-2 font-medium">Peer ID</th>
                      <th className="px-3 py-2 font-medium">Status</th>
                      <th className="px-3 py-2 text-right font-medium">Downloaded</th>
                      <th className="px-3 py-2 text-right font-medium">Uploaded</th>
                      <th className="px-3 py-2 text-right font-medium">Ratio</th>
                      <th className="px-3 py-2 text-right font-medium">Connected</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border/50 font-mono text-[11px]">
                    {stats.peers.length === 0 ? (
                      <tr>
                        <td
                          colSpan={6}
                          className="px-3 py-4 text-center font-sans text-muted-foreground"
                        >
                          No WebRTC peers connected yet. Open the invite link on another device or tab to seed.
                        </td>
                      </tr>
                    ) : (
                      stats.peers.map((peer) => {
                        const badge = PEER_STATUS_BADGE[peer.status];
                        const peerRatio =
                          peer.bytesUploadedToPeer > 0
                            ? peer.bytesDownloadedFromPeer / peer.bytesUploadedToPeer
                            : peer.bytesDownloadedFromPeer > 0
                              ? Infinity
                              : 0;
                        const ageSec = Math.max(
                          0,
                          Math.floor((Date.now() - peer.connectedAt) / 1000)
                        );
                        return (
                          <tr key={peer.peerId} className="hover:bg-accent/20">
                            <td className="px-3 py-2 text-foreground">
                              …{peer.peerId.slice(-10)}
                            </td>
                            <td className="px-3 py-2 font-sans">
                              <Badge variant={badge.variant} className="text-[10px]">
                                {badge.label}
                              </Badge>
                            </td>
                            <td className="px-3 py-2 text-right tabular-nums text-emerald-300">
                              {formatBytes(peer.bytesDownloadedFromPeer)}
                            </td>
                            <td className="px-3 py-2 text-right tabular-nums text-blue-300">
                              {formatBytes(peer.bytesUploadedToPeer)}
                            </td>
                            <td className="px-3 py-2 text-right tabular-nums text-zinc-200">
                              {formatShareRatio(peerRatio)}
                            </td>
                            <td className="px-3 py-2 text-right tabular-nums text-muted-foreground">
                              {formatDurationSec(ageSec)}
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            </TabsContent>

            {/* Tab 3: Share Invite Link + RAM Cache Budget + STUN/TURN & Trackers */}
            <TabsContent value="config" className="mt-3 space-y-4">
              <div className="grid gap-4 lg:grid-cols-2">
                <div className="space-y-2.5 rounded-lg border border-border bg-zinc-950/70 p-3.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-foreground">
                      <Link2 className="h-3.5 w-3.5 text-primary" />
                      Share Invite Link
                    </span>
                    <span className="text-[11px] text-muted-foreground">
                      Zero-knowledge #fragment
                    </span>
                  </div>
                  <div className="flex items-center gap-2">
                    <Input
                      readOnly
                      value={shareUrl}
                      aria-label="Shareable invite link"
                      className="h-8 font-mono text-xs"
                    />
                    <Button
                      type="button"
                      size="sm"
                      variant="secondary"
                      onClick={handleCopy}
                      className="h-8 shrink-0 gap-1.5"
                    >
                      {copied ? (
                        <>
                          <Check className="h-3.5 w-3.5 text-emerald-400" />
                          Copied
                        </>
                      ) : (
                        <>
                          <Copy className="h-3.5 w-3.5" />
                          Copy
                        </>
                      )}
                    </Button>
                  </div>
                  <p className="text-[11px] text-muted-foreground">
                    Send the passphrase separately — it is never stored in the invite URL.
                  </p>
                </div>

                <div className="space-y-3 rounded-lg border border-border bg-zinc-950/70 p-3.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-foreground">
                      <HardDrive className="h-3.5 w-3.5 text-primary" />
                      RAM Seeding Cache Limit
                    </span>
                    <span className="font-mono text-[11px] tabular-nums text-muted-foreground">
                      {formatBytes(stats.cachedBytesApprox)} / {ramLimitMiB} MB
                    </span>
                  </div>

                  <div className="flex items-center gap-3">
                    <Slider
                      value={[draftRamMiB]}
                      min={MIN_RAM_LIMIT_MIB}
                      max={MAX_RAM_LIMIT_MIB}
                      step={64}
                      onValueChange={(vals) => {
                        if (vals[0] !== undefined) setDraftRamMiB(vals[0]);
                      }}
                      aria-label="RAM cache budget in megabytes"
                      className="flex-1"
                    />
                    <div className="flex items-center gap-1">
                      <Input
                        type="number"
                        min={MIN_RAM_LIMIT_MIB}
                        max={MAX_RAM_LIMIT_MIB}
                        step={64}
                        value={draftRamMiB}
                        onChange={(e) => setDraftRamMiB(Number(e.target.value))}
                        onBlur={() => setDraftRamMiB((v) => clampRamLimitMiB(v))}
                        className="h-8 w-20 text-right font-mono text-xs"
                        aria-label="RAM cache budget numeric MB"
                      />
                      <span className="text-xs text-muted-foreground">MB</span>
                    </div>
                    <Button
                      type="button"
                      size="sm"
                      disabled={clampRamLimitMiB(draftRamMiB) === ramLimitMiB}
                      onClick={handleApplyRam}
                      className="h-8"
                    >
                      Apply
                    </Button>
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {RAM_PRESETS.map((mb) => (
                      <Button
                        key={mb}
                        type="button"
                        size="sm"
                        variant={draftRamMiB === mb ? "secondary" : "outline"}
                        onClick={() => setDraftRamMiB(mb)}
                        className="h-6 px-2 text-[11px]"
                      >
                        {mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`}
                      </Button>
                    ))}
                  </div>
                </div>
              </div>

              {/* Custom STUN/TURN & Tracker Settings (In-Memory Only) */}
              <div className="space-y-3 rounded-lg border border-border bg-zinc-950/70 p-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-foreground">
                    <Globe className="h-3.5 w-3.5 text-primary" />
                    Custom Trackers &amp; TURN Relay (Optional — In-Memory Only)
                  </span>
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    onClick={handleApplyNetwork}
                    className="h-7 gap-1.5 text-xs"
                  >
                    {networkApplied ? (
                      <>
                        <Check className="h-3.5 w-3.5 text-emerald-400" />
                        Applied
                      </>
                    ) : (
                      "Apply & Reconnect"
                    )}
                  </Button>
                </div>

                <div className="grid gap-3 lg:grid-cols-2">
                  <div className="space-y-1">
                    <label
                      htmlFor="custom-trackers-input"
                      className="text-[11px] font-medium text-muted-foreground"
                    >
                      WebTorrent WebSocket Trackers (one `wss://` URL per line)
                    </label>
                    <textarea
                      id="custom-trackers-input"
                      rows={3}
                      value={trackersText}
                      onChange={(e) => setTrackersText(e.target.value)}
                      className="w-full rounded-md border border-input bg-transparent px-3 py-1.5 font-mono text-xs text-foreground shadow-xs focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                    />
                  </div>

                  <div className="space-y-2">
                    <div className="space-y-1">
                      <label
                        htmlFor="custom-turn-url"
                        className="text-[11px] font-medium text-muted-foreground"
                      >
                        TURN / STUN URL (for strict cellular CGNAT)
                      </label>
                      <Input
                        id="custom-turn-url"
                        type="text"
                        autoComplete="off"
                        placeholder="turns:turn.cloudflare.com:5349?transport=tcp"
                        value={turnUrl}
                        onChange={(e) => setTurnUrl(e.target.value)}
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                    <div className="grid grid-cols-2 gap-2">
                      <Input
                        type="text"
                        autoComplete="off"
                        placeholder="TURN username"
                        aria-label="TURN username"
                        value={turnUsername}
                        onChange={(e) => setTurnUsername(e.target.value)}
                        className="h-8 font-mono text-xs"
                      />
                      <Input
                        type="password"
                        autoComplete="off"
                        placeholder="TURN credential"
                        aria-label="TURN credential"
                        value={turnCredential}
                        onChange={(e) => setTurnCredential(e.target.value)}
                        className="h-8 font-mono text-xs"
                      />
                    </div>
                  </div>
                </div>
              </div>
            </TabsContent>

            {/* Tab 3: Live Swarm Event Log */}
            <TabsContent value="log" className="mt-3">
              <div className="rounded-lg border border-border bg-zinc-950/70 p-3">
                <ul className="max-h-40 space-y-1 overflow-y-auto font-mono text-[11px] leading-snug">
                  {stats.recentEvents.length === 0 ? (
                    <li className="text-muted-foreground">Waiting for swarm events…</li>
                  ) : (
                    [...stats.recentEvents].reverse().map((ev, i) => (
                      <li
                        key={`${ev.time}-${i}`}
                        className={
                          ev.level === "error"
                            ? "text-rose-300"
                            : ev.level === "warn"
                              ? "text-amber-300"
                              : "text-zinc-300"
                        }
                      >
                        [{ev.time}] {ev.message}
                      </li>
                    ))
                  )}
                </ul>
              </div>
            </TabsContent>
          </Tabs>
        </CollapsibleContent>
      </Card>
    </Collapsible>
  );
}
