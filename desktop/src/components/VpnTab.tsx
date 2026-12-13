import { type ChangeEvent, useRef, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  Eye,
  EyeOff,
  FileUp,
  Globe,
  Loader2,
  Lock,
  Power,
  Shield,
  ShieldAlert,
  ShieldCheck,
  ShieldOff,
} from "lucide-react";
import type { EnvStatus, VpnConnectConfig, VpnMode, VpnStatus } from "@/types";

interface VpnTabProps {
  isRunning: boolean;
  vpnStatus: VpnStatus;
  vpnBusy: boolean;
  requireVpn: boolean;
  onRequireVpnChange: (val: boolean) => void;
  envStatus: EnvStatus | null;
  onConnectVpn: (config: VpnConnectConfig) => Promise<void>;
  onDisconnectVpn: () => Promise<void>;
}

const VPN_MODES: ReadonlyArray<{
  id: VpnMode;
  label: string;
  subtitle: string;
}> = [
  {
    id: "wireguard",
    label: "WireGuard (.conf)",
    subtitle: "Import or paste WireGuard profile (spwg0)",
  },
  {
    id: "openvpn",
    label: "OpenVPN (.ovpn)",
    subtitle: "Import .ovpn + optional user/pass auth",
  },
  {
    id: "proxy",
    label: "Manual Proxy / Auth",
    subtitle: "SOCKS5 / HTTP proxy (unprivileged, no root)",
  },
  {
    id: "disabled",
    label: "Disabled",
    subtitle: "Use system default route / external VPN",
  },
];

export function VpnTab({
  isRunning,
  vpnStatus,
  vpnBusy,
  requireVpn,
  onRequireVpnChange,
  envStatus,
  onConnectVpn,
  onDisconnectVpn,
}: VpnTabProps) {
  const [mode, setMode] = useState<VpnMode>(
    vpnStatus.mode !== "disabled" ? vpnStatus.mode : "proxy"
  );
  const [killswitch, setKillswitch] = useState(true);
  const [configText, setConfigText] = useState("");
  const [configFileName, setConfigFileName] = useState<string | null>(null);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [proxyProtocol, setProxyProtocol] = useState<"socks5" | "http">("socks5");
  const [proxyHost, setProxyHost] = useState("");
  const [proxyPort, setProxyPort] = useState(1080);

  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const isConnected = vpnStatus.state === "connected";
  const isTripped = vpnStatus.state === "killswitch_tripped";
  const locked = isRunning || vpnBusy || isConnected;

  const handleFileUpload = (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        setConfigText(reader.result);
        setConfigFileName(file.name);
      }
    };
    reader.readAsText(file);
    e.target.value = "";
  };

  const handleConnect = () => {
    void onConnectVpn({
      mode,
      killswitch,
      configText: mode === "wireguard" || mode === "openvpn" ? configText : undefined,
      username: username.trim() || undefined,
      password: password || undefined,
      proxyProtocol: mode === "proxy" ? proxyProtocol : undefined,
      proxyHost: mode === "proxy" ? proxyHost.trim() : undefined,
      proxyPort: mode === "proxy" ? proxyPort : undefined,
    });
  };

  return (
    <div className="space-y-5">
      {/* Live VPN Status & Killswitch Header Card */}
      <section className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm">
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-center gap-3">
            <div
              className={`flex h-10 w-10 items-center justify-center rounded-xl ${
                isConnected
                  ? "bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-500/30"
                  : isTripped
                    ? "bg-red-500/15 text-red-400 ring-1 ring-red-500/30"
                    : "bg-zinc-800 text-zinc-400"
              }`}
            >
              {isConnected ? (
                <ShieldCheck className="h-5 w-5" aria-hidden="true" />
              ) : isTripped ? (
                <ShieldAlert className="h-5 w-5" aria-hidden="true" />
              ) : (
                <ShieldOff className="h-5 w-5" aria-hidden="true" />
              )}
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-foreground">
                  Client VPN &amp; Fail-Closed Killswitch
                </h2>
                <span
                  className={`rounded-full px-2 py-0.5 font-mono text-[10px] font-semibold uppercase ${
                    isConnected
                      ? "bg-emerald-500/15 text-emerald-300 ring-1 ring-emerald-500/30"
                      : isTripped
                        ? "bg-red-500/15 text-red-300 ring-1 ring-red-500/30"
                        : "bg-zinc-800 text-zinc-400"
                  }`}
                >
                  {vpnStatus.state.replace("_", " ")}
                </span>
              </div>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {isConnected
                  ? `Exit IP: ${vpnStatus.exitIp ?? "verifying…"} · ${
                      vpnStatus.interfaceName
                        ? `Interface: ${vpnStatus.interfaceName}`
                        : vpnStatus.endpoint ?? "App-scoped proxy"
                    }`
                  : isTripped
                    ? `Killswitch tripped: ${vpnStatus.detail ?? "VPN dropped — broadcast aborted to prevent IP leak."}`
                    : "Credentials stay strictly in RAM (zeroized on disconnect/exit). Local 127.0.0.1 ingest is never interrupted."}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            {isConnected ? (
              <button
                type="button"
                onClick={() => void onDisconnectVpn()}
                disabled={vpnBusy}
                className="inline-flex h-9 items-center gap-2 rounded-lg bg-red-600 px-4 text-xs font-semibold text-white transition hover:bg-red-500 disabled:opacity-60"
              >
                {vpnBusy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Power className="h-3.5 w-3.5" />
                )}
                Disconnect VPN
              </button>
            ) : (
              <button
                type="button"
                onClick={handleConnect}
                disabled={vpnBusy || isRunning || mode === "disabled"}
                className="inline-flex h-9 items-center gap-2 rounded-lg bg-emerald-600 px-4 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {vpnBusy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Shield className="h-3.5 w-3.5" />
                )}
                Connect VPN
              </button>
            )}
          </div>
        </div>

        {/* Killswitch & Pre-flight Require VPN toggles */}
        <div className="mt-4 grid gap-3 border-t border-border/70 pt-4 sm:grid-cols-2">
          <label className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs">
            <input
              type="checkbox"
              checked={killswitch}
              onChange={(e) => setKillswitch(e.target.checked)}
              disabled={locked}
              className="mt-0.5 h-4 w-4 rounded border-zinc-700 accent-emerald-500"
            />
            <div>
              <div className="font-medium text-zinc-200">
                Auto-abort broadcast if VPN drops (Killswitch)
              </div>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                Immediately stops Peer #0 WebRTC, yt-dlp, and cloudflared if the tunnel fails health checks.
              </p>
            </div>
          </label>

          <label className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs">
            <input
              type="checkbox"
              checked={requireVpn}
              onChange={(e) => onRequireVpnChange(e.target.checked)}
              disabled={isRunning}
              className="mt-0.5 h-4 w-4 rounded border-zinc-700 accent-emerald-500"
            />
            <div>
              <div className="font-medium text-zinc-200">
                Block Start Broadcast unless VPN is connected
              </div>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                Fail-closed pre-flight guard — prevents accidentally starting Direct P2P on your real IP.
              </p>
            </div>
          </label>
        </div>
      </section>

      {/* Protocol Selector & Configuration */}
      <section className="rounded-xl border border-border/90 bg-card/85 p-5 shadow-sm space-y-4">
        <div className="flex items-center justify-between">
          <div>
            <h3 className="text-sm font-semibold text-foreground">VPN Profile &amp; Protocol</h3>
            <p className="text-xs text-muted-foreground">
              Choose WireGuard, OpenVPN, or manual SOCKS5/HTTP proxy authentication
            </p>
          </div>
          {locked && (
            <span className="inline-flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-300">
              <Lock className="h-3 w-3" />
              {isConnected ? "Disconnect to edit" : "Locked while live"}
            </span>
          )}
        </div>

        <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
          {VPN_MODES.map((item) => {
            const active = mode === item.id;
            return (
              <button
                key={item.id}
                type="button"
                disabled={locked}
                aria-pressed={active}
                onClick={() => setMode(item.id)}
                className={`rounded-lg border p-3 text-left text-xs transition disabled:cursor-not-allowed disabled:opacity-60 ${
                  active
                    ? "border-emerald-500/60 bg-emerald-500/12 text-emerald-200"
                    : "border-border bg-zinc-950/60 text-zinc-300 hover:bg-zinc-900"
                }`}
              >
                <div className="font-semibold">{item.label}</div>
                <div className="mt-0.5 text-[11px] text-muted-foreground">{item.subtitle}</div>
              </button>
            );
          })}
        </div>

        {/* WireGuard / OpenVPN Config Upload + Paste */}
        {(mode === "wireguard" || mode === "openvpn") && (
          <div className="space-y-3 pt-1">
            {mode === "wireguard" && envStatus && !envStatus.wgQuick && (
              <div className="flex items-start gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
                <span>
                  <code>wg-quick</code> was not found on PATH. Install{" "}
                  <code>wireguard-tools</code> (e.g. <code>sudo pacman -S wireguard-tools</code>) or use OpenVPN / Manual Proxy.
                </span>
              </div>
            )}
            {mode === "openvpn" && envStatus && !envStatus.openvpn && (
              <div className="flex items-start gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
                <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
                <span>
                  <code>openvpn</code> was not found on PATH. Install it (e.g.{" "}
                  <code>sudo pacman -S openvpn</code>) or use Manual Proxy.
                </span>
              </div>
            )}

            <div className="flex items-center justify-between">
              <label className="text-xs font-medium text-zinc-300">
                {mode === "wireguard" ? "WireGuard .conf Profile" : "OpenVPN .ovpn Profile"}
              </label>
              <div>
                <input
                  ref={fileInputRef}
                  type="file"
                  accept={mode === "wireguard" ? ".conf,.txt" : ".ovpn,.conf,.txt"}
                  onChange={handleFileUpload}
                  className="hidden"
                />
                <button
                  type="button"
                  disabled={locked}
                  onClick={() => fileInputRef.current?.click()}
                  className="inline-flex items-center gap-1.5 rounded-md border border-border bg-secondary px-2.5 py-1 text-[11px] font-medium text-secondary-foreground hover:bg-accent disabled:opacity-50"
                >
                  <FileUp className="h-3.5 w-3.5" />
                  {configFileName ? `Loaded: ${configFileName}` : "Import File"}
                </button>
              </div>
            </div>

            <textarea
              rows={6}
              value={configText}
              onChange={(e) => setConfigText(e.target.value)}
              disabled={locked}
              spellCheck={false}
              placeholder={
                mode === "wireguard"
                  ? "[Interface]\nPrivateKey = ...\nAddress = 10.64.0.2/32\n\n[Peer]\nPublicKey = ...\nEndpoint = vpn.example.com:51820\nAllowedIPs = 0.0.0.0/0"
                  : "client\ndev tun\nproto udp\nremote vpn.example.com 1194\n..."
              }
              className="w-full rounded-lg border border-input bg-zinc-950/80 p-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:opacity-60"
            />
          </div>
        )}

        {/* Manual Proxy Settings */}
        {mode === "proxy" && (
          <div className="grid gap-3 pt-1 sm:grid-cols-12">
            <div className="sm:col-span-3">
              <label className="mb-1.5 block text-xs font-medium text-zinc-300">
                Protocol
              </label>
              <select
                value={proxyProtocol}
                onChange={(e) => setProxyProtocol(e.target.value as "socks5" | "http")}
                disabled={locked}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-2.5 text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:opacity-60"
              >
                <option value="socks5">SOCKS5 (DNS via proxy)</option>
                <option value="http">HTTP CONNECT</option>
              </select>
            </div>
            <div className="sm:col-span-6">
              <label className="mb-1.5 block text-xs font-medium text-zinc-300">
                Proxy Host / IP
              </label>
              <input
                type="text"
                value={proxyHost}
                onChange={(e) => setProxyHost(e.target.value)}
                disabled={locked}
                placeholder="10.64.0.1 or proxy.provider.net"
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:opacity-60"
              />
            </div>
            <div className="sm:col-span-3">
              <label className="mb-1.5 block text-xs font-medium text-zinc-300">
                Port
              </label>
              <input
                type="number"
                min={1}
                max={65535}
                value={proxyPort}
                onChange={(e) => setProxyPort(Number(e.target.value) || 1080)}
                disabled={locked}
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:opacity-60"
              />
            </div>
          </div>
        )}

        {/* Username / Password auth for OpenVPN or Manual Proxy */}
        {(mode === "openvpn" || mode === "proxy") && (
          <div className="grid gap-3 sm:grid-cols-2">
            <div>
              <label className="mb-1.5 block text-xs font-medium text-zinc-300">
                Username (optional)
              </label>
              <input
                type="text"
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                disabled={locked}
                autoComplete="off"
                placeholder="VPN / proxy username"
                className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:opacity-60"
              />
            </div>
            <div>
              <label className="mb-1.5 block text-xs font-medium text-zinc-300">
                Password (optional, zeroized on disconnect)
              </label>
              <div className="relative">
                <input
                  type={showPassword ? "text" : "password"}
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  disabled={locked}
                  autoComplete="off"
                  placeholder="••••••••••••"
                  className="h-9 w-full rounded-lg border border-input bg-zinc-950/80 px-3 pr-9 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500/70 focus:outline-none focus:ring-2 focus:ring-emerald-500/25 disabled:opacity-60"
                />
                <button
                  type="button"
                  onClick={() => setShowPassword((v) => !v)}
                  className="absolute inset-y-0 right-0 flex items-center px-2.5 text-zinc-400 hover:text-zinc-100"
                >
                  {showPassword ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                </button>
              </div>
            </div>
          </div>
        )}

        {mode === "disabled" && (
          <div className="flex items-start gap-2 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs text-zinc-400">
            <Globe className="mt-0.5 h-4 w-4 shrink-0 text-zinc-500" />
            <span>
              In-app VPN is disabled. If you use Direct P2P mode, make sure a system-level VPN (e.g., Mullvad, ProtonVPN, Tailscale Exit Node) is active so WebRTC ICE candidates do not expose your residential IP.
            </span>
          </div>
        )}

        {isConnected && (
          <div className="flex items-center gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-200">
            <CheckCircle2 className="h-4 w-4 shrink-0 text-emerald-400" />
            <span>
              Outbound WebRTC ICE (when TUN active), WebTorrent tracker announces, yt-dlp, and cloudflared are now protected by this VPN session.
            </span>
          </div>
        )}
      </section>
    </div>
  );
}
