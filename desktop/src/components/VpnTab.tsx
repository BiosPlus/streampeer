import { type ChangeEvent, useId, useRef, useState } from "react";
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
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
  const killswitchId = useId();
  const requireVpnId = useId();
  const proxyProtoId = useId();
  const proxyHostId = useId();
  const proxyPortId = useId();
  const vpnUserId = useId();
  const vpnPassId = useId();
  const configTextId = useId();

  const isConnected = vpnStatus.state === "connected";
  const isTripped = vpnStatus.state === "killswitch_tripped";
  const locked = isRunning || vpnBusy || isConnected;
  const tunnelUnsupportedOnOs =
    Boolean(envStatus && !envStatus.vpnTunnelSupported) &&
    (mode === "wireguard" || mode === "openvpn");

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
      <Card className="gap-4 border-border/90 bg-card/85 p-5">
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
                <Badge
                  variant={
                    isConnected
                      ? "outline"
                      : isTripped
                        ? "destructive"
                        : "secondary"
                  }
                  className={
                    isConnected
                      ? "rounded-full border-emerald-500/30 bg-emerald-500/15 font-mono text-[10px] font-semibold uppercase text-emerald-400"
                      : "rounded-full font-mono text-[10px] font-semibold uppercase"
                  }
                >
                  {vpnStatus.state.replace("_", " ")}
                </Badge>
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
              <Button
                type="button"
                variant="destructive"
                onClick={() => void onDisconnectVpn()}
                disabled={vpnBusy}
                className="text-xs font-semibold"
              >
                {vpnBusy ? (
                  <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Power className="size-3.5" aria-hidden="true" />
                )}
                Disconnect VPN
              </Button>
            ) : (
              <Button
                type="button"
                onClick={handleConnect}
                disabled={vpnBusy || isRunning || mode === "disabled" || tunnelUnsupportedOnOs}
                className="bg-emerald-600 text-xs font-semibold text-white hover:bg-emerald-500"
              >
                {vpnBusy ? (
                  <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Shield className="size-3.5" aria-hidden="true" />
                )}
                Connect VPN
              </Button>
            )}
          </div>
        </div>

        {/* Killswitch & Pre-flight Require VPN toggles */}
        <div className="grid gap-3 border-t border-border/70 pt-4 sm:grid-cols-2">
          <div className="flex items-start justify-between gap-3 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs">
            <label htmlFor={killswitchId} className="cursor-pointer">
              <div className="font-medium text-zinc-200">
                Auto-abort broadcast if VPN drops (Killswitch)
              </div>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                Immediately stops Peer #0 WebRTC, yt-dlp, and cloudflared if the tunnel fails health checks.
              </p>
            </label>
            <Switch
              id={killswitchId}
              checked={killswitch}
              onCheckedChange={setKillswitch}
              disabled={locked}
              className="mt-0.5"
            />
          </div>

          <div className="flex items-start justify-between gap-3 rounded-lg border border-border/70 bg-zinc-950/60 p-3 text-xs">
            <label htmlFor={requireVpnId} className="cursor-pointer">
              <div className="font-medium text-zinc-200">
                Block Start Broadcast unless VPN is connected
              </div>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                Fail-closed pre-flight guard — prevents accidentally starting Direct P2P on your real IP.
              </p>
            </label>
            <Switch
              id={requireVpnId}
              checked={requireVpn}
              onCheckedChange={onRequireVpnChange}
              disabled={isRunning}
              className="mt-0.5"
            />
          </div>
        </div>
      </Card>

      {/* Protocol Selector & Configuration */}
      <Card className="gap-4 border-border/90 bg-card/85 py-5">
        <CardHeader className="flex flex-row items-center justify-between gap-2 px-5">
          <div>
            <CardTitle className="text-sm">VPN Profile &amp; Protocol</CardTitle>
            <CardDescription className="text-xs">
              Choose WireGuard, OpenVPN, or manual SOCKS5/HTTP proxy authentication
            </CardDescription>
          </div>
          {locked && (
            <Badge
              variant="outline"
              className="border-amber-500/30 bg-amber-500/15 text-[11px] text-amber-400"
            >
              <Lock aria-hidden="true" />
              {isConnected ? "Disconnect to edit" : "Locked while live"}
            </Badge>
          )}
        </CardHeader>

        <CardContent className="space-y-4 px-5">
          <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
            {VPN_MODES.map((item) => {
              const active = mode === item.id;
              return (
                <Button
                  key={item.id}
                  type="button"
                  variant="outline"
                  disabled={locked}
                  aria-pressed={active}
                  onClick={() => setMode(item.id)}
                  className={`h-auto flex-col items-start justify-start gap-0.5 whitespace-normal rounded-lg p-3 text-left text-xs ${
                    active
                      ? "border-emerald-500/60 bg-emerald-500/12 text-emerald-200 hover:bg-emerald-500/18 hover:text-emerald-100"
                      : "border-border bg-zinc-950/60 text-zinc-300 hover:bg-zinc-900"
                  }`}
                >
                  <div className="font-semibold">{item.label}</div>
                  <div className="text-[11px] font-normal text-muted-foreground">
                    {item.subtitle}
                  </div>
                </Button>
              );
            })}
          </div>

          {/* WireGuard / OpenVPN Config Upload + Paste */}
          {(mode === "wireguard" || mode === "openvpn") && (
            <div className="space-y-3 pt-1">
              {tunnelUnsupportedOnOs && (
                <Alert className="rounded-lg border-amber-500/35 bg-amber-500/10 px-3 py-2 text-amber-200 [&>svg]:text-amber-400">
                  <AlertTriangle aria-hidden="true" />
                  <AlertDescription className="text-xs text-amber-200">
                    <span>
                      Built-in {mode === "wireguard" ? "WireGuard" : "OpenVPN"} tunnel elevation is currently Linux-only (
                      <code>{envStatus?.platform ?? "this OS"}</code> does not support <code>pkexec</code>). Connect via your external VPN client (and leave this tab on <strong>Disabled</strong>), or use{" "}
                      <strong>Manual Proxy / Auth</strong> (SOCKS5 / HTTP) which works cross-platform without root privileges.
                    </span>
                  </AlertDescription>
                </Alert>
              )}
              {!tunnelUnsupportedOnOs && mode === "wireguard" && envStatus && !envStatus.wgQuick && (
                <Alert className="rounded-lg border-amber-500/35 bg-amber-500/10 px-3 py-2 text-amber-200 [&>svg]:text-amber-400">
                  <AlertTriangle aria-hidden="true" />
                  <AlertDescription className="text-xs text-amber-200">
                    <span>
                      Trusted root-owned <code>wg-quick</code> was not found in system paths (<code>/usr/bin</code>, <code>/usr/sbin</code>, <code>/bin</code>, <code>/sbin</code>). Install{" "}
                      <code>wireguard-tools</code> (e.g.{" "}
                      <code>sudo pacman -S wireguard-tools</code>) or use OpenVPN / Manual Proxy.
                    </span>
                  </AlertDescription>
                </Alert>
              )}
              {!tunnelUnsupportedOnOs && mode === "openvpn" && envStatus && !envStatus.openvpn && (
                <Alert className="rounded-lg border-amber-500/35 bg-amber-500/10 px-3 py-2 text-amber-200 [&>svg]:text-amber-400">
                  <AlertTriangle aria-hidden="true" />
                  <AlertDescription className="text-xs text-amber-200">
                    <span>
                      Trusted root-owned <code>openvpn</code> was not found in system paths (<code>/usr/bin</code>, <code>/usr/sbin</code>, <code>/bin</code>, <code>/sbin</code>). Install it (e.g.{" "}
                      <code>sudo pacman -S openvpn</code>) or use Manual Proxy.
                    </span>
                  </AlertDescription>
                </Alert>
              )}

              <div className="flex items-center justify-between">
                <label
                  htmlFor={configTextId}
                  className="text-xs font-medium text-zinc-300"
                >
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
                  <Button
                    type="button"
                    size="xs"
                    variant="secondary"
                    disabled={locked}
                    onClick={() => fileInputRef.current?.click()}
                    className="border border-border"
                  >
                    <FileUp className="size-3.5" aria-hidden="true" />
                    {configFileName ? `Loaded: ${configFileName}` : "Import File"}
                  </Button>
                </div>
              </div>

              <Textarea
                id={configTextId}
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
                className="font-mono"
              />
            </div>
          )}

          {/* Manual Proxy Settings */}
          {mode === "proxy" && (
            <div className="grid gap-3 pt-1 sm:grid-cols-12">
              <div className="sm:col-span-3">
                <label
                  htmlFor={proxyProtoId}
                  className="mb-1.5 block text-xs font-medium text-zinc-300"
                >
                  Protocol
                </label>
                <Select
                  value={proxyProtocol}
                  onValueChange={(v) => setProxyProtocol(v as "socks5" | "http")}
                  disabled={locked}
                >
                  <SelectTrigger id={proxyProtoId}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="socks5">SOCKS5 (DNS via proxy)</SelectItem>
                    <SelectItem value="http">HTTP CONNECT</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="sm:col-span-6">
                <label
                  htmlFor={proxyHostId}
                  className="mb-1.5 block text-xs font-medium text-zinc-300"
                >
                  Proxy Host / IP
                </label>
                <Input
                  id={proxyHostId}
                  type="text"
                  value={proxyHost}
                  onChange={(e) => setProxyHost(e.target.value)}
                  disabled={locked}
                  placeholder="10.64.0.1 or proxy.provider.net"
                  className="font-mono"
                />
              </div>
              <div className="sm:col-span-3">
                <label
                  htmlFor={proxyPortId}
                  className="mb-1.5 block text-xs font-medium text-zinc-300"
                >
                  Port
                </label>
                <Input
                  id={proxyPortId}
                  type="number"
                  min={1}
                  max={65535}
                  value={proxyPort}
                  onChange={(e) => setProxyPort(Number(e.target.value) || 1080)}
                  disabled={locked}
                  className="font-mono tabular-nums"
                />
              </div>
            </div>
          )}

          {/* Username / Password auth for OpenVPN or Manual Proxy */}
          {(mode === "openvpn" || mode === "proxy") && (
            <div className="grid gap-3 sm:grid-cols-2">
              <div>
                <label
                  htmlFor={vpnUserId}
                  className="mb-1.5 block text-xs font-medium text-zinc-300"
                >
                  Username (optional)
                </label>
                <Input
                  id={vpnUserId}
                  type="text"
                  value={username}
                  onChange={(e) => setUsername(e.target.value)}
                  disabled={locked}
                  autoComplete="off"
                  placeholder="VPN / proxy username"
                  className="font-mono"
                />
              </div>
              <div>
                <label
                  htmlFor={vpnPassId}
                  className="mb-1.5 block text-xs font-medium text-zinc-300"
                >
                  Password (optional, zeroized on disconnect)
                </label>
                <div className="relative">
                  <Input
                    id={vpnPassId}
                    type={showPassword ? "text" : "password"}
                    value={password}
                    onChange={(e) => setPassword(e.target.value)}
                    disabled={locked}
                    autoComplete="off"
                    placeholder="••••••••••••"
                    className="pr-9 font-mono"
                  />
                  <Button
                    type="button"
                    size="icon"
                    variant="ghost"
                    onClick={() => setShowPassword((v) => !v)}
                    aria-label={showPassword ? "Hide password" : "Show password"}
                    className="absolute inset-y-0 right-0.5 my-auto size-8 text-zinc-400 hover:text-zinc-100"
                  >
                    {showPassword ? (
                      <EyeOff className="size-4" aria-hidden="true" />
                    ) : (
                      <Eye className="size-4" aria-hidden="true" />
                    )}
                  </Button>
                </div>
              </div>
            </div>
          )}

          {mode === "disabled" && (
            <Alert className="rounded-lg border-border/70 bg-zinc-950/60 p-3 text-zinc-400">
              <Globe className="text-zinc-500" aria-hidden="true" />
              <AlertDescription className="text-xs text-zinc-400">
                In-app VPN is disabled. If you use Direct P2P mode, make sure a system-level VPN (e.g., Mullvad, ProtonVPN, Tailscale Exit Node) is active so WebRTC ICE candidates do not expose your residential IP.
              </AlertDescription>
            </Alert>
          )}

          {isConnected && (
            <Alert className="rounded-lg border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-emerald-200 [&>svg]:text-emerald-400">
              <CheckCircle2 aria-hidden="true" />
              <AlertDescription className="text-xs text-emerald-200">
                Outbound WebRTC ICE (when TUN active), WebTorrent tracker announces, yt-dlp, and cloudflared are now protected by this VPN session.
              </AlertDescription>
            </Alert>
          )}
        </CardContent>
      </Card>
    </div>
  );
}
