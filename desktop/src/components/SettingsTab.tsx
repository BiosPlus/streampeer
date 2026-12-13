import { useId } from "react";
import {
  CheckCircle2,
  Cpu,
  HardDrive,
  Network,
  RefreshCw,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import type { EnvStatus } from "@/types";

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
      <section
        aria-labelledby="network-limits-heading"
        className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm lg:col-span-7"
      >
        <div className="mb-4 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-sky-500/15 text-sky-400">
              <Network className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <h2
                id="network-limits-heading"
                className="text-sm font-semibold text-foreground"
              >
                Network &amp; Rate Limiting
              </h2>
              <p className="text-xs text-muted-foreground">
                Local origin listener, viewer web app URL, and per-IP HTTP rate limits
              </p>
            </div>
          </div>
          {isRunning && (
            <span className="rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] font-medium text-amber-300">
              Locked while live
            </span>
          )}
        </div>

        <div className="space-y-4">
          <div>
            <label
              htmlFor={viewerUrlId}
              className="mb-1.5 block text-xs font-medium text-zinc-300"
            >
              Viewer Base URL
            </label>
            <input
              id={viewerUrlId}
              type="url"
              value={viewerBaseUrl}
              onChange={(e) => onViewerBaseUrlChange(e.target.value)}
              disabled={isRunning || isBusy}
              placeholder="https://streampeer.pages.dev"
              className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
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
              <input
                id={httpPortId}
                type="number"
                min={1024}
                max={65535}
                value={httpPort}
                onChange={(e) =>
                  onHttpPortChange(Number(e.target.value) || 8080)
                }
                disabled={isRunning || isBusy}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
              />
            </div>

            <div>
              <label
                htmlFor={rateMinId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Rate Limit (req / min)
              </label>
              <input
                id={rateMinId}
                type="number"
                min={10}
                max={10000}
                value={rateLimitPerMin}
                onChange={(e) =>
                  onRateLimitPerMinChange(Math.max(10, Number(e.target.value) || 120))
                }
                disabled={isRunning || isBusy}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
              />
            </div>

            <div>
              <label
                htmlFor={rateBurstId}
                className="mb-1.5 block text-xs font-medium text-zinc-300"
              >
                Burst Allowance
              </label>
              <input
                id={rateBurstId}
                type="number"
                min={1}
                max={1000}
                value={rateLimitBurst}
                onChange={(e) =>
                  onRateLimitBurstChange(Math.max(1, Number(e.target.value) || 30))
                }
                disabled={isRunning || isBusy}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:cursor-not-allowed disabled:opacity-60"
              />
            </div>
          </div>

          <div className="flex items-start gap-2.5 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs text-zinc-400">
            <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" aria-hidden="true" />
            <p className="leading-relaxed">
              Rate limiting protects your residential upload tunnel from segment
              floods by returning HTTP <code className="font-mono text-zinc-200">429</code>{" "}
              when an IP exceeds {rateLimitPerMin} req/min (burst {rateLimitBurst}).
            </p>
          </div>
        </div>
      </section>

      {/* Environment Diagnostics */}
      <section
        aria-labelledby="env-diag-heading"
        className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm lg:col-span-5"
      >
        <div className="mb-4 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-zinc-800 text-zinc-300">
              <Cpu className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <h2
                id="env-diag-heading"
                className="text-sm font-semibold text-foreground"
              >
                Linux Environment Check
              </h2>
              <p className="text-xs text-muted-foreground">
                Required host binaries &amp; RAM disk path
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onRefreshEnv}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-secondary px-2.5 text-xs font-medium text-secondary-foreground transition hover:bg-accent"
          >
            <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
            Re-check
          </button>
        </div>

        <div className="space-y-2.5">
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
                <span className="inline-flex shrink-0 items-center gap-1 rounded-full border border-emerald-500/30 bg-emerald-500/15 px-2 py-0.5 text-[11px] font-medium text-emerald-400">
                  <CheckCircle2 className="h-3 w-3" aria-hidden="true" />
                  Ready
                </span>
              ) : (
                <span className="inline-flex shrink-0 items-center gap-1 rounded-full border border-red-500/30 bg-red-500/15 px-2 py-0.5 text-[11px] font-medium text-red-400">
                  <XCircle className="h-3 w-3" aria-hidden="true" />
                  Missing
                </span>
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
        </div>
      </section>
    </div>
  );
}
