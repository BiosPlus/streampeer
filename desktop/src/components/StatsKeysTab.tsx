import { useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  Check,
  Clock,
  Copy,
  Eye,
  EyeOff,
  FileStack,
  Fingerprint,
  Globe,
  HardDrive,
  KeyRound,
  Link2,
  ShieldCheck,
  Users,
} from "lucide-react";
import { Badge } from "@streampeer/ui/components/badge";
import { Button } from "@streampeer/ui/components/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@streampeer/ui/components/card";
import type { BroadcasterStats, EnvStatus, SessionInfo } from "@/types";
import { formatBps, formatBytes, formatUptime } from "@/utils";

interface StatsKeysTabProps {
  stats: BroadcasterStats;
  session: SessionInfo | null;
  passphrase: string;
  envStatus: EnvStatus | null;
}

export function StatsKeysTab({
  stats,
  session,
  passphrase,
  envStatus,
}: StatsKeysTabProps) {
  const [copiedField, setCopiedField] = useState<string | null>(null);
  const [revealPassphrase, setRevealPassphrase] = useState(false);

  const copyValue = (field: string, value: string) => {
    if (!value) return;
    void navigator.clipboard?.writeText(value).then(() => {
      setCopiedField(field);
      setTimeout(() => setCopiedField((prev) => (prev === field ? null : prev)), 1800);
    });
  };

  const metrics = [
    {
      label: "Active Pulling Peers",
      value: String(stats.activePeers),
      sub: `${stats.totalRequests} total HTTP requests`,
      icon: Users,
      accent: "text-emerald-400",
    },
    {
      label: "Upload Speed",
      value: formatBps(stats.uploadBps),
      sub: "Live tunnel egress rate",
      icon: ArrowUpRight,
      accent: "text-sky-400",
    },
    {
      label: "Total Data Out",
      value: formatBytes(stats.bytesSentTotal),
      sub: `${stats.manifestRequests} manifests · ${stats.segmentRequests} segments`,
      icon: Activity,
      accent: "text-violet-400",
    },
    {
      label: "Segments Served",
      value: String(stats.segmentRequests),
      sub: `${stats.manifestRequests} playlist pulls`,
      icon: FileStack,
      accent: "text-emerald-400",
    },
    {
      label: "429 Rate-Limited",
      value: String(stats.rateLimited429),
      sub: "Blocked burst/abuse requests",
      icon: AlertTriangle,
      accent: stats.rateLimited429 > 0 ? "text-amber-400" : "text-zinc-400",
    },
    {
      label: "RAM Disk Usage",
      value: formatBytes(stats.ramDiskBytes),
      sub: `${stats.segmentCount} active files in ${envStatus?.ramDiskPath || "/dev/shm"}`,
      icon: HardDrive,
      accent: "text-cyan-400",
    },
    {
      label: "Broadcast Uptime",
      value: formatUptime(stats.uptimeSec),
      sub: stats.running ? "Session active" : "Broadcaster idle",
      icon: Clock,
      accent: stats.running ? "text-emerald-400" : "text-zinc-400",
    },
  ];

  return (
    <div className="space-y-5">
      {/* Live Metrics Grid */}
      <section aria-labelledby="live-metrics-heading">
        <div className="mb-3 flex items-center justify-between">
          <h2
            id="live-metrics-heading"
            className="text-sm font-semibold text-foreground"
          >
            Live Broadcaster Telemetry
          </h2>
          <span className="text-xs text-muted-foreground">
            {stats.running ? "Streaming live metrics" : "Waiting for broadcast start"}
          </span>
        </div>

        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
          {metrics.map((m) => {
            const Icon = m.icon;
            return (
              <Card
                key={m.label}
                className="gap-0 border-border/90 bg-card/85 p-4"
              >
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span>{m.label}</span>
                  <Icon className={`h-4 w-4 ${m.accent}`} aria-hidden="true" />
                </div>
                <div className="mt-2 font-mono text-2xl font-semibold tracking-tight tabular-nums text-foreground">
                  {m.value}
                </div>
                <div className="mt-1 truncate text-[11px] text-muted-foreground">
                  {m.sub}
                </div>
              </Card>
            );
          })}
        </div>
      </section>

      {/* Share & Crypto Keys Card */}
      <Card
        aria-labelledby="share-keys-heading"
        className="gap-4 border-border/90 bg-card/85 py-5"
      >
        <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2 px-5">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400">
              <ShieldCheck className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <CardTitle id="share-keys-heading" className="text-sm">
                Share &amp; Cryptographic Keys
              </CardTitle>
              <CardDescription className="text-xs">
                Viewers need both the Invite Link and Passphrase to decrypt and verify the stream
              </CardDescription>
            </div>
          </div>

          {session?.running && (
            <Badge
              variant="outline"
              className="rounded-full border-emerald-500/30 bg-emerald-500/15 px-2.5 text-[11px] text-emerald-400"
            >
              Active Session
            </Badge>
          )}
        </CardHeader>

        <CardContent className="space-y-4 px-5">
          {/* Invite Link */}
          <div className="rounded-lg border border-border/80 bg-zinc-950/75 p-3.5">
            <div className="mb-1.5 flex items-center justify-between">
              <span className="flex items-center gap-1.5 text-xs font-medium text-zinc-300">
                <Link2 className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                Viewer Invite Link
              </span>
              <Button
                type="button"
                size="xs"
                variant="ghost"
                disabled={!session?.inviteUrl}
                onClick={() => copyValue("invite", session?.inviteUrl ?? "")}
                className="bg-emerald-500/15 text-emerald-300 hover:bg-emerald-500/25 hover:text-emerald-200"
              >
                {copiedField === "invite" ? (
                  <>
                    <Check className="size-3.5" aria-hidden="true" />
                    Copied
                  </>
                ) : (
                  <>
                    <Copy className="size-3.5" aria-hidden="true" />
                    Copy Invite Link
                  </>
                )}
              </Button>
            </div>
            <div className="overflow-x-auto rounded border border-border/60 bg-zinc-900/90 px-3 py-2 font-mono text-xs text-emerald-300">
              {session?.inviteUrl ? (
                session.inviteUrl
              ) : (
                <span className="text-zinc-500">
                  Start a broadcast to generate your encrypted invite link (https://streampeer.pages.dev/#...)
                </span>
              )}
            </div>
          </div>

          {/* Passphrase + Public Tunnel URL */}
          <div className="grid gap-3 md:grid-cols-2">
            <div className="rounded-lg border border-border/80 bg-zinc-950/75 p-3.5">
              <div className="mb-1.5 flex items-center justify-between">
                <span className="flex items-center gap-1.5 text-xs font-medium text-zinc-300">
                  <KeyRound className="h-3.5 w-3.5 text-emerald-400" aria-hidden="true" />
                  Passphrase
                </span>
                <div className="flex items-center gap-1">
                  <Button
                    type="button"
                    size="icon"
                    variant="ghost"
                    onClick={() => setRevealPassphrase((v) => !v)}
                    aria-label={revealPassphrase ? "Hide passphrase" : "Reveal passphrase"}
                    className="size-7 text-zinc-400 hover:text-zinc-100"
                  >
                    {revealPassphrase ? (
                      <EyeOff className="size-3.5" aria-hidden="true" />
                    ) : (
                      <Eye className="size-3.5" aria-hidden="true" />
                    )}
                  </Button>
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    disabled={!passphrase}
                    onClick={() => copyValue("passphrase", passphrase)}
                    className="text-zinc-300"
                  >
                    {copiedField === "passphrase" ? (
                      <>
                        <Check className="size-3.5 text-emerald-400" aria-hidden="true" />
                        Copied
                      </>
                    ) : (
                      <>
                        <Copy className="size-3.5" aria-hidden="true" />
                        Copy
                      </>
                    )}
                  </Button>
                </div>
              </div>
              <div className="truncate rounded border border-border/60 bg-zinc-900/90 px-3 py-2 font-mono text-xs text-zinc-200">
                {passphrase
                  ? revealPassphrase
                    ? passphrase
                    : "•".repeat(Math.min(passphrase.length, 28))
                  : "No passphrase set"}
              </div>
            </div>

            <div className="rounded-lg border border-border/80 bg-zinc-950/75 p-3.5">
              <div className="mb-1.5 flex items-center justify-between">
                <span className="flex items-center gap-1.5 text-xs font-medium text-zinc-300">
                  <Globe className="h-3.5 w-3.5 text-sky-400" aria-hidden="true" />
                  Public Tunnel URL
                </span>
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  disabled={!session?.publicBaseUrl}
                  onClick={() => copyValue("tunnel", session?.publicBaseUrl ?? "")}
                  className="text-zinc-300"
                >
                  {copiedField === "tunnel" ? (
                    <>
                      <Check className="size-3.5 text-emerald-400" aria-hidden="true" />
                      Copied
                    </>
                  ) : (
                    <>
                      <Copy className="size-3.5" aria-hidden="true" />
                      Copy
                    </>
                  )}
                </Button>
              </div>
              <div className="truncate rounded border border-border/60 bg-zinc-900/90 px-3 py-2 font-mono text-xs text-zinc-200">
                {session?.publicBaseUrl || (
                  <span className="text-zinc-500">Not active</span>
                )}
              </div>
            </div>
          </div>

          {/* Swarm ID & Ed25519 Fingerprint */}
          <div className="grid gap-3 md:grid-cols-2">
            <div className="rounded-lg border border-border/80 bg-zinc-950/75 p-3.5">
              <div className="mb-1 flex items-center justify-between text-xs">
                <span className="font-medium text-zinc-300">Swarm ID Prefix</span>
                {session?.swarmIdShort && (
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    onClick={() => copyValue("swarmId", session.swarmIdShort)}
                    className="h-6 px-1.5 text-[11px] text-zinc-400 hover:text-zinc-100"
                  >
                    {copiedField === "swarmId" ? (
                      <Check className="size-3 text-emerald-400" aria-hidden="true" />
                    ) : (
                      <Copy className="size-3" aria-hidden="true" />
                    )}
                    Copy
                  </Button>
                )}
              </div>
              <div className="font-mono text-xs text-zinc-200">
                {session?.swarmIdShort || (
                  <span className="text-zinc-500">—</span>
                )}
              </div>
            </div>

            <div className="rounded-lg border border-border/80 bg-zinc-950/75 p-3.5">
              <div className="mb-1 flex items-center justify-between text-xs">
                <span className="flex items-center gap-1.5 font-medium text-zinc-300">
                  <Fingerprint className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                  Ed25519 Manifest PubKey Fingerprint
                </span>
                {session?.ed25519Fingerprint && (
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    onClick={() =>
                      copyValue("fingerprint", session.ed25519Fingerprint)
                    }
                    className="h-6 px-1.5 text-[11px] text-zinc-400 hover:text-zinc-100"
                  >
                    {copiedField === "fingerprint" ? (
                      <Check className="size-3 text-emerald-400" aria-hidden="true" />
                    ) : (
                      <Copy className="size-3" aria-hidden="true" />
                    )}
                    Copy
                  </Button>
                )}
              </div>
              <div className="truncate font-mono text-xs text-zinc-200">
                {session?.ed25519Fingerprint || (
                  <span className="text-zinc-500">—</span>
                )}
              </div>
            </div>
          </div>

          {session?.hlsDir && (
            <div className="flex items-center justify-between rounded-lg border border-border/60 bg-zinc-950/60 px-3 py-2 text-[11px] text-muted-foreground">
              <span>Active HLS RAM Disk Directory</span>
              <code className="font-mono text-zinc-300">{session.hlsDir}</code>
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
