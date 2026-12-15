import { useId } from "react";
import {
  ArrowUpCircle,
  CheckCircle2,
  Cpu,
  Download,
  ExternalLink,
  HardDrive,
  Loader2,
  Network,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import { Alert, AlertDescription } from "@streampeer/ui/components/alert";
import { Badge } from "@streampeer/ui/components/badge";
import { Button } from "@streampeer/ui/components/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@streampeer/ui/components/card";
import { Input } from "@streampeer/ui/components/input";
import type { EnvStatus, UpdateCheckResult, UpdateCheckState } from "@/types";

interface SettingsTabProps {
  isRunning: boolean;
  isBusy: boolean;
  viewerBaseUrl: string;
  onViewerBaseUrlChange: (url: string) => void;
  httpPort: number;
  onHttpPortChange: (port: number) => void;
  rateLimitPerMin: number;
  onRateLimitPerMinChange: (val: number) => void;
  rateLimitBurst: number;
  onRateLimitBurstChange: (val: number) => void;
  envStatus: EnvStatus | null;
  onRefreshEnv: () => void;
  appVersion: string;
  updateState: UpdateCheckState;
  updateInfo: UpdateCheckResult | null;
  updateError: string | null;
  onCheckForUpdates: () => void;
}

export function SettingsTab({
  isRunning,
  isBusy,
  viewerBaseUrl,
  onViewerBaseUrlChange,
  httpPort,
  onHttpPortChange,
  rateLimitPerMin,
  onRateLimitPerMinChange,
  rateLimitBurst,
  onRateLimitBurstChange,
  envStatus,
  onRefreshEnv,
  appVersion,
  updateState,
  updateInfo,
  updateError,
  onCheckForUpdates,
}: SettingsTabProps) {
  const viewerUrlId = useId();
  const httpPortId = useId();
  const rateMinId = useId();
  const rateBurstId = useId();

  const binaries = [
    {
      name: "ffmpeg",
      ok: envStatus?.ffmpeg ?? false,
      purpose: "HLS fMP4 packaging, screencast WebM transcode, RTMP ingest",
    },
    {
      name: "cloudflared",
      ok: envStatus?.cloudflared ?? false,
      purpose: "Zero-config Cloudflare Quick Tunnel HTTPS egress",
    },
    {
      name: "yt-dlp",
      ok: envStatus?.ytdlp ?? false,
      purpose: "Direct stream extraction for YouTube, Twitch & video links",
    },
  ];

  return (
    <div className="grid gap-5 lg:grid-cols-12">
      {/* Network & Rate Limiting */}
      <Card
        aria-labelledby="network-limits-heading"
        className="gap-4 border-border/90 bg-card/85 py-5 lg:col-span-7"
      >
        <CardHeader className="flex flex-row items-center justify-between gap-2 px-5">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-sky-500/15 text-sky-400">
              <Network className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <CardTitle id="network-limits-heading" className="text-sm">
                Network &amp; Rate Limiting
              </CardTitle>
              <CardDescription className="text-xs">
                Local origin listener, viewer web app URL, and per-IP HTTP rate limits
              </CardDescription>
            </div>
          </div>
          {isRunning && (
            <Badge
              variant="outline"
              className="border-amber-500/30 bg-amber-500/15 text-[11px] text-amber-400"
            >
              Locked while live
            </Badge>
          )}
        </CardHeader>

        <CardContent className="space-y-4 px-5">
          <div>
            <label
              htmlFor={viewerUrlId}
              className="mb-1.5 block text-xs font-medium text-zinc-300"
            >
              Viewer Base URL
            </label>
            <Input
              id={viewerUrlId}
              type="url"
              value={viewerBaseUrl}
              onChange={(e) => onViewerBaseUrlChange(e.target.value)}
              disabled={isRunning || isBusy}
              placeholder="https://streampeer.pages.dev"
              className="font-mono"
            />
            <p className="mt-1 text-[11px] text-muted-foreground">
              Base web player URL used when constructing the invite link fragment.
            </p>
          </div>

          <div className="grid gap-3 sm:grid-cols-3">
            <div>
              <label
                htmlFor={httpPortId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Local HTTP Port
              </label>
              <Input
                id={httpPortId}
                type="number"
                min={1024}
                max={65535}
                value={httpPort}
                onChange={(e) =>
                  onHttpPortChange(Number(e.target.value) || 8080)
                }
                disabled={isRunning || isBusy}
                className="font-mono tabular-nums"
              />
            </div>

            <div>
              <label
                htmlFor={rateMinId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Rate Limit (req / min)
              </label>
              <Input
                id={rateMinId}
                type="number"
                min={10}
                max={10000}
                value={rateLimitPerMin}
                onChange={(e) =>
                  onRateLimitPerMinChange(Math.max(10, Number(e.target.value) || 120))
                }
                disabled={isRunning || isBusy}
                className="font-mono tabular-nums"
              />
            </div>

            <div>
              <label
                htmlFor={rateBurstId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Burst Allowance
              </label>
              <Input
                id={rateBurstId}
                type="number"
                min={1}
                max={1000}
                value={rateLimitBurst}
                onChange={(e) =>
                  onRateLimitBurstChange(Math.max(1, Number(e.target.value) || 30))
                }
                disabled={isRunning || isBusy}
                className="font-mono tabular-nums"
              />
            </div>
          </div>

          <Alert className="rounded-lg border-border/70 bg-zinc-950/60 px-3 py-2.5 text-zinc-400">
            <ShieldAlert className="text-amber-400" aria-hidden="true" />
            <AlertDescription className="text-xs leading-relaxed text-zinc-400">
              <span>
                Rate limiting protects your residential upload tunnel from segment
                floods by returning HTTP{" "}
                <code className="font-mono text-zinc-200">429</code> when an IP
                exceeds <span className="tabular-nums">{rateLimitPerMin}</span>{" "}
                req/min (burst <span className="tabular-nums">{rateLimitBurst}</span>).
              </span>
            </AlertDescription>
          </Alert>
        </CardContent>
      </Card>

      {/* Environment Diagnostics */}
      <Card
        aria-labelledby="env-diag-heading"
        className="gap-4 border-border/90 bg-card/85 py-5 lg:col-span-5"
      >
        <CardHeader className="flex flex-row items-center justify-between gap-2 px-5">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-800 text-zinc-300">
              <Cpu className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <CardTitle id="env-diag-heading" className="text-sm">
                Linux Environment Check
              </CardTitle>
              <CardDescription className="text-xs">
                Required host binaries &amp; RAM disk path
              </CardDescription>
            </div>
          </div>
          <Button
            type="button"
            variant="secondary"
            size="sm"
            onClick={onRefreshEnv}
            className="border border-border"
          >
            <RefreshCw className="size-3.5" aria-hidden="true" />
            Re-check
          </Button>
        </CardHeader>

        <CardContent className="space-y-2.5 px-5">
          {binaries.map((bin) => (
            <div
              key={bin.name}
              className="flex items-start justify-between gap-3 rounded-lg border border-border/80 bg-zinc-950/70 p-3"
            >
              <div>
                <div className="font-mono text-xs font-semibold text-zinc-100">
                  {bin.name}
                </div>
                <div className="mt-0.5 text-[11px] text-muted-foreground">
                  {bin.purpose}
                </div>
              </div>
              {bin.ok ? (
                <Badge
                  variant="outline"
                  className="rounded-full border-emerald-500/30 bg-emerald-500/15 text-[11px] text-emerald-400"
                >
                  <CheckCircle2 aria-hidden="true" />
                  Ready
                </Badge>
              ) : (
                <Badge variant="destructive" className="rounded-full text-[11px]">
                  <XCircle aria-hidden="true" />
                  Missing
                </Badge>
              )}
            </div>
          ))}

          <div className="rounded-lg border border-border/80 bg-zinc-950/70 p-3">
            <div className="flex items-center gap-1.5 text-xs font-medium text-zinc-300">
              <HardDrive className="h-3.5 w-3.5 text-cyan-400" aria-hidden="true" />
              RAM Disk Path
            </div>
            <div className="mt-1 font-mono text-xs text-zinc-200">
              {envStatus?.ramDiskPath || "/dev/shm"}
            </div>
          </div>
        </CardContent>
      </Card>

      {/* Application Updates (Opt-In) */}
      <Card
        aria-labelledby="app-updates-heading"
        className="gap-4 border-border/90 bg-card/85 py-5 lg:col-span-12"
      >
        <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-3 px-5">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400">
              <ArrowUpCircle className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <CardTitle id="app-updates-heading" className="text-sm">
                Application Updates
              </CardTitle>
              <CardDescription className="text-xs">
                Installed version <span className="font-mono text-zinc-300">v{appVersion}</span> · Manual opt-in check against GitHub Releases (zero automatic background requests)
              </CardDescription>
            </div>
          </div>

          <Button
            type="button"
            variant="secondary"
            size="sm"
            onClick={onCheckForUpdates}
            disabled={updateState === "checking"}
            className="border border-border"
          >
            {updateState === "checking" ? (
              <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
            ) : (
              <RefreshCw className="size-3.5" aria-hidden="true" />
            )}
            {updateState === "checking" ? "Checking…" : "Check for Updates"}
          </Button>
        </CardHeader>

        {(updateState === "up-to-date" ||
          updateState === "available" ||
          updateState === "error") && (
          <CardContent className="px-5 pt-0">
            {updateState === "up-to-date" && updateInfo && (
              <div className="flex items-center gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-300">
                <CheckCircle2 className="size-4 shrink-0" aria-hidden="true" />
                <span>
                  You are running the latest release (
                  <span className="font-mono">v{updateInfo.currentVersion}</span>).
                </span>
              </div>
            )}

            {updateState === "available" && updateInfo && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-sky-500/35 bg-sky-500/10 px-3.5 py-2.5 text-xs text-sky-200">
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2 font-medium text-sky-100">
                    <span>
                      Version <span className="font-mono">v{updateInfo.latestVersion}</span> is available
                    </span>
                    {updateInfo.signaturePresent && (
                      <Badge
                        variant="outline"
                        className="border-emerald-500/35 bg-emerald-500/15 text-[10px] text-emerald-300"
                      >
                        <ShieldCheck className="size-3" aria-hidden="true" />
                        Signed manifest
                      </Badge>
                    )}
                  </div>
                  {updateInfo.notes && (
                    <p className="text-[11px] text-sky-200/80">{updateInfo.notes}</p>
                  )}
                </div>
                <div className="flex items-center gap-2">
                  {updateInfo.downloadUrl && (
                    <Button
                      asChild
                      size="xs"
                      className="bg-sky-600 text-white hover:bg-sky-500"
                    >
                      <a
                        href={updateInfo.downloadUrl}
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        <Download className="size-3.5" aria-hidden="true" />
                        Download
                      </a>
                    </Button>
                  )}
                  <Button
                    asChild
                    size="xs"
                    variant="outline"
                    className="border-sky-400/40 bg-sky-500/15 text-sky-100 hover:bg-sky-500/25"
                  >
                    <a
                      href={updateInfo.releaseUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      <ExternalLink className="size-3.5" aria-hidden="true" />
                      Release Notes
                    </a>
                  </Button>
                </div>
              </div>
            )}

            {updateState === "error" && updateError && (
              <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                Update check failed: {updateError}
              </div>
            )}
          </CardContent>
        )}
      </Card>
    </div>
  );
}
