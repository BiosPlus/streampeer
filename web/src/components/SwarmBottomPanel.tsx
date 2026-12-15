import { useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Check,
  ChevronRight,
  Copy,
  HardDrive,
  Link2,
  ShieldAlert,
  Terminal,
  Users,
} from "lucide-react";
import { Alert, AlertDescription } from "@streampeer/ui/components/alert";
import { Badge } from "@streampeer/ui/components/badge";
import { Button } from "@streampeer/ui/components/button";
import { Card } from "@streampeer/ui/components/card";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { Input } from "@streampeer/ui/components/input";
import { Slider } from "@streampeer/ui/components/slider";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@streampeer/ui/components/tabs";
import {
  MAX_RAM_LIMIT_MIB,
  MIN_RAM_LIMIT_MIB,
  clampRamLimitMiB,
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
  onApplyRamLimit: (ramLimitMiB: number) => void;
}

const PEER_STATUS_BADGE: Record<
  PeerTelemetryRow["status"],
  {
    label: string;
    variant: "outline" | "secondary" | "destructive";
    className?: string;
  }
> = {
  active: {
    label: "Active",
    variant: "outline",
    className: "border-emerald-500/30 bg-emerald-500/15 text-emerald-400",
  },
  grace: { label: "Grace", variant: "secondary" },
  optimistic: {
    label: "Optimistic",
    variant: "outline",
    className: "border-amber-500/30 bg-amber-500/15 text-amber-400",
  },
  choked: { label: "Choked", variant: "destructive" },
};

export function SwarmBottomPanel({
  stats,
  natWarning,
  shareUrl,
  ramLimitMiB,
  onApplyRamLimit,
}: SwarmBottomPanelProps) {
  const [open, setOpen] = useState(true);
  const [draftRamMiB, setDraftRamMiB] = useState<number>(ramLimitMiB);
  const [copied, setCopied] = useState(false);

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

  return (
    <Collapsible open={open} onOpenChange={setOpen}>
      <Card className="overflow-hidden border-border/90 bg-card/85 shadow-lg">
        <CollapsibleTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            className="flex h-auto w-full flex-wrap items-center justify-between gap-3 rounded-none px-4 py-3 text-left text-sm font-normal hover:bg-accent/40"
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
                variant={health.level === "healthy" || health.level === "warning" ? "outline" : "secondary"}
                className={
                  health.level === "healthy"
                    ? "border-emerald-500/30 bg-emerald-500/15 text-[11px] text-emerald-400"
                    : health.level === "warning"
                      ? "border-amber-500/30 bg-amber-500/15 text-[11px] text-amber-400"
                      : "text-[11px]"
                }
              >
                {health.label}
              </Badge>
            </div>

            <div className="flex flex-wrap items-center gap-2 text-xs tabular-nums">
              <Badge variant="outline" className="gap-1 font-normal">
                <Users className="h-3 w-3 text-muted-foreground" />
                {stats.connectedPeers}
              </Badge>
              <Badge
                variant="outline"
                className="border-emerald-500/30 bg-emerald-500/15 font-mono text-[11px] text-emerald-400"
              >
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
          </Button>
        </CollapsibleTrigger>

        <CollapsibleContent className="border-t border-border/80 px-4 py-4 space-y-4">
          {activeWarning && (
            <Alert
              className="border-amber-500/35 bg-amber-500/10 text-amber-200 [&>svg]:text-amber-400"
              role="status"
              aria-live="polite"
            >
              <AlertTriangle aria-hidden="true" />
              <AlertDescription className="text-amber-200">
                {activeWarning}
              </AlertDescription>
            </Alert>
          )}

          {/* Non-intrusive WebRTC P2P IP visibility notice */}
          <Alert className="py-2">
            <ShieldAlert className="text-amber-400/90" aria-hidden="true" />
            <AlertDescription className="text-[11px] leading-relaxed">
              <span>
                <strong className="font-medium text-foreground">P2P Privacy Notice:</strong>{" "}
                WebRTC peer-to-peer streaming exposes your IP address to connected swarm peers and
                signaling trackers. Use a trusted VPN if you require network anonymity.
              </span>
            </AlertDescription>
          </Alert>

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
                              <Badge
                                variant={badge.variant}
                                className={
                                  badge.className ? `text-[10px] ${badge.className}` : "text-[10px]"
                                }
                              >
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
