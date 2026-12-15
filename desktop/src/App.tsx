import {
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  Activity,
  AlertCircle,
  ArrowUpCircle,
  BarChart3,
  Check,
  CheckCircle2,
  Clock,
  Copy,
  Download,
  ExternalLink,
  Loader2,
  Play,
  Radio,
  Settings,
  Shield,
  ShieldCheck,
  Sliders,
  Square,
  Terminal,
  XCircle,
} from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@streampeer/ui/components/alert";
import { Badge } from "@streampeer/ui/components/badge";
import { Button } from "@streampeer/ui/components/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@streampeer/ui/components/tabs";
import { TooltipProvider } from "@/components/ui/tooltip";
import { BroadcastSourceTab } from "@/components/BroadcastSourceTab";
import { SettingsTab } from "@/components/SettingsTab";
import { StatsKeysTab } from "@/components/StatsKeysTab";
import { TerminalTab } from "@/components/TerminalTab";
import { VpnTab } from "@/components/VpnTab";
import type {
  BroadcastStartConfig,
  BroadcasterStats,
  EgressMode,
  EnvStatus,
  LogEntry,
  ScreencastStatus,
  SessionInfo,
  SourceMode,
  TabId,
  UpdateCheckResult,
  UpdateCheckState,
  VpnConnectConfig,
  VpnStatus,
  YtdlpBitrate,
  YtdlpPipeMode,
  YtdlpQuality,
} from "@/types";
import {
  formatTimeNow,
  isTauriRuntime,
  pickMediaRecorderMimeType,
} from "@/utils";

const INITIAL_STATS: BroadcasterStats = {
  running: false,
  uptimeSec: 0,
  activePeers: 0,
  totalRequests: 0,
  manifestRequests: 0,
  segmentRequests: 0,
  rateLimited429: 0,
  bytesSentTotal: 0,
  uploadBps: 0,
  ramDiskBytes: 0,
  segmentCount: 0,
};

const INITIAL_SCREENCAST_STATUS: ScreencastStatus = {
  hasStream: false,
  wsState: "idle",
  mimeType: null,
  chunksSent: 0,
  bytesSent: 0,
  trackLabel: null,
  hasAudio: false,
  error: null,
};

const TABS: ReadonlyArray<{
  id: TabId;
  label: string;
  icon: typeof Radio;
}> = [
  { id: "broadcast", label: "Broadcast & Source", icon: Sliders },
  { id: "vpn", label: "VPN & Killswitch", icon: Shield },
  { id: "stats", label: "Stats & Keys", icon: BarChart3 },
  { id: "terminal", label: "Terminal View", icon: Terminal },
  { id: "settings", label: "Network & Limits", icon: Settings },
];

const INITIAL_VPN_STATUS: VpnStatus = {
  mode: "disabled",
  state: "disconnected",
  killswitch: false,
  exitIp: null,
  interfaceName: null,
  endpoint: null,
  detail: null,
};

const MAX_LOG_ENTRIES = 1000;
const TUNNEL_COOLDOWN_SECS = 180;

interface ErrorGuidance {
  title: string;
  advice: string;
  isTunnelRateLimit?: boolean;
}

function getErrorGuidance(rawMessage: string): ErrorGuidance {
  const lower = rawMessage.toLowerCase();
  if (
    lower.includes("429") ||
    lower.includes("tunnelstore") ||
    lower.includes("rate-limited")
  ) {
    return {
      title: "Cloudflare Quick Tunnel is temporarily rate-limited (HTTP 429).",
      advice:
        "Don't retry Quick Tunnel immediately — repeated attempts reset Cloudflare's 2–5 minute cooldown. Wait for the timer below, or switch Egress to Custom URL (local or Named Cloudflare Tunnel).",
      isTunnelRateLimit: true,
    };
  }
  if (lower.includes("address already in use") || lower.includes("bind http origin")) {
    return {
      title: "Local port is already in use.",
      advice:
        "Another broadcaster or service is bound to this port. Stop the other process or change the HTTP/RTMP port in the Network & Limits tab.",
    };
  }
  if (
    lower.includes("not a bot") ||
    lower.includes("sign in to confirm") ||
    lower.includes("cookies-from-browser")
  ) {
    return {
      title: "YouTube blocked this request with a bot check.",
      advice:
        "Add `--cookies-from-browser firefox` (or `chrome` / `brave` / `chromium`) in Extra yt-dlp Flags in the Broadcast Source tab, or switch VPN exit servers.",
    };
  }
  if (lower.includes("yt-dlp") || lower.includes("sign in") || lower.includes("video unavailable")) {
    return {
      title: "yt-dlp could not open that media URL.",
      advice:
        "Make sure the link is public (not private/age-gated) and try updating yt-dlp (`yt-dlp -U`). Check the Terminal View tab for the exact yt-dlp output.",
    };
  }
  if (lower.includes("getdisplaymedia") || lower.includes("screen capture")) {
    return {
      title: "Screen capture is unavailable or was denied.",
      advice:
        "On Wayland, ensure xdg-desktop-portal and PipeWire are running and allow screen sharing when prompted — or use Pipe-In RTMP with OBS/FFmpeg.",
    };
  }
  if (lower.includes("failed to spawn") || lower.includes("no such file or directory")) {
    return {
      title: "A required CLI tool could not be launched.",
      advice:
        "Check the ffmpeg / cloudflared / yt-dlp badges in the top bar and install any missing package on your system PATH.",
    };
  }
  return {
    title: rawMessage,
    advice: "Check the Terminal View tab for full process output (you can use Copy Logs to share it).",
  };
}

function formatCooldown(secs: number): string {
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function App() {
  const [activeTab, setActiveTab] = useState<TabId>("broadcast");
  const [envStatus, setEnvStatus] = useState<EnvStatus | null>(null);
  const [stats, setStats] = useState<BroadcasterStats>(INITIAL_STATS);
  const [session, setSession] = useState<SessionInfo | null>(null);
  const [logs, setLogs] = useState<LogEntry[]>([]);

  // Broadcast configuration state
  const [passphrase, setPassphrase] = useState("");
  const [sourceMode, setSourceMode] = useState<SourceMode>("screencast");
  const [egressMode, setEgressMode] = useState<EgressMode>("p2p");
  const [publicBaseUrl, setPublicBaseUrl] = useState("");
  const [viewerBaseUrl, setViewerBaseUrl] = useState("https://streampeer.pages.dev");
  const [httpPort, setHttpPort] = useState(8080);
  const [rtmpPort, setRtmpPort] = useState(11935);
  const [ytdlpUrl, setYtdlpUrl] = useState("");
  const [ytdlpStartTime, setYtdlpStartTime] = useState("");
  const [ytdlpQuality, setYtdlpQuality] = useState<YtdlpQuality>("720p");
  const [ytdlpCustomFormat, setYtdlpCustomFormat] = useState("");
  const [ytdlpPipeMode, setYtdlpPipeMode] = useState<YtdlpPipeMode>("dual-pipe");
  const [ytdlpBitrate, setYtdlpBitrate] = useState<YtdlpBitrate>("2000k");
  const [ytdlpExtraArgs, setYtdlpExtraArgs] = useState("");
  const [hlsSegmentTime, setHlsSegmentTime] = useState(10);
  const [hlsListSize, setHlsListSize] = useState(12);
  const [rateLimitPerMin, setRateLimitPerMin] = useState(120);
  const [rateLimitBurst, setRateLimitBurst] = useState(30);
  const [requireVpn, setRequireVpn] = useState(false);
  const [vpnStatus, setVpnStatus] = useState<VpnStatus>(INITIAL_VPN_STATUS);
  const [vpnBusy, setVpnBusy] = useState(false);

  // UI operational state
  const [isBusy, setIsBusy] = useState(false);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [copiedInvite, setCopiedInvite] = useState(false);
  const [tunnelCooldownSec, setTunnelCooldownSec] = useState(0);
  const [previewEnabled, setPreviewEnabled] = useState(true);
  const [appVersion, setAppVersion] = useState("0.1.0");
  const [updateState, setUpdateState] = useState<UpdateCheckState>("idle");
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [updateDismissed, setUpdateDismissed] = useState(false);

  // Screencast capture & WebSocket/MediaRecorder pipeline state
  const [screencastStream, setScreencastStream] = useState<MediaStream | null>(null);
  const [screencastStatus, setScreencastStatus] = useState<ScreencastStatus>(
    INITIAL_SCREENCAST_STATUS
  );

  const screencastStreamRef = useRef<MediaStream | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const sendChainRef = useRef<Promise<void>>(Promise.resolve());
  const sessionRef = useRef<SessionInfo | null>(null);

  sessionRef.current = session;
  const isRunning = Boolean(session?.running || stats.running);

  const appendLog = useCallback(
    (
      source: LogEntry["source"],
      level: LogEntry["level"],
      message: string
    ) => {
      const entry: LogEntry = {
        time: formatTimeNow(),
        source,
        level,
        message,
      };
      setLogs((prev) => {
        const next = [...prev, entry];
        return next.length > MAX_LOG_ENTRIES
          ? next.slice(next.length - MAX_LOG_ENTRIES)
          : next;
      });
    },
    []
  );

  const stopScreencastPipe = useCallback(() => {
    const rec = recorderRef.current;
    recorderRef.current = null;
    if (rec && rec.state !== "inactive") {
      try {
        rec.stop();
      } catch {
        // Ignore already-stopped recorder
      }
    }

    const ws = wsRef.current;
    wsRef.current = null;
    if (
      ws &&
      (ws.readyState === WebSocket.OPEN ||
        ws.readyState === WebSocket.CONNECTING)
    ) {
      try {
        ws.close(1000, "Broadcast stopped");
      } catch {
        // Ignore close errors
      }
    }

    sendChainRef.current = Promise.resolve();
    setScreencastStatus((prev) => ({
      ...prev,
      wsState: prev.hasStream ? "idle" : "idle",
    }));
  }, []);

  const releaseMediaStream = useCallback(() => {
    const stream = screencastStreamRef.current;
    screencastStreamRef.current = null;
    if (stream) {
      for (const track of stream.getTracks()) {
        track.onended = null;
        track.stop();
      }
    }
    setScreencastStream(null);
    setScreencastStatus(INITIAL_SCREENCAST_STATUS);
  }, []);

  const refreshEnvironment = useCallback(async () => {
    if (!isTauriRuntime()) {
      appendLog(
        "host",
        "warn",
        "Tauri IPC runtime not detected (running in browser preview mode)."
      );
      return;
    }
    try {
      const status = await invoke<EnvStatus>("check_environment");
      setEnvStatus(status);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      appendLog("host", "error", `Environment check failed: ${msg}`);
    }
  }, [appendLog]);

  const handleGeneratePassphrase = useCallback(async () => {
    if (!isTauriRuntime()) {
      const bytes = new Uint8Array(18);
      crypto.getRandomValues(bytes);
      const fallback = btoa(String.fromCharCode(...bytes))
        .replaceAll("+", "-")
        .replaceAll("/", "_")
        .slice(0, 24);
      setPassphrase(fallback);
      return;
    }
    try {
      const generated = await invoke<string>("generate_passphrase");
      setPassphrase(generated);
      setErrorBanner(null);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setErrorBanner(`Failed to generate passphrase: ${msg}`);
    }
  }, []);

  const handleStopBroadcast = useCallback(async () => {
    setIsBusy(true);
    setErrorBanner(null);
    stopScreencastPipe();
    releaseMediaStream();

    try {
      if (isTauriRuntime()) {
        await invoke<void>("stop_broadcast");
        const latest = await invoke<BroadcasterStats>("get_stats");
        setStats(latest);
      } else {
        setStats((prev) => ({ ...prev, running: false }));
      }
      setSession((prev) => (prev ? { ...prev, running: false } : null));
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setErrorBanner(`Failed to stop broadcast: ${msg}`);
      appendLog("host", "error", `Stop broadcast error: ${msg}`);
    } finally {
      setIsBusy(false);
    }
  }, [appendLog, releaseMediaStream, stopScreencastPipe]);

  const handleStopRef = useRef(handleStopBroadcast);
  handleStopRef.current = handleStopBroadcast;

  const acquireScreenCapture = useCallback(async (): Promise<MediaStream | null> => {
    if (!navigator.mediaDevices?.getDisplayMedia) {
      const msg = "Screen capture (getDisplayMedia) is not available in this webview.";
      setErrorBanner(msg);
      setScreencastStatus((prev) => ({ ...prev, error: msg }));
      appendLog("screencast", "error", msg);
      return null;
    }

    try {
      const stream = await navigator.mediaDevices.getDisplayMedia({
        video: { frameRate: 30 },
        audio: true,
      });

      // Release any previous stream cleanly before assigning the new one
      if (screencastStreamRef.current) {
        for (const t of screencastStreamRef.current.getTracks()) {
          t.onended = null;
          t.stop();
        }
      }

      screencastStreamRef.current = stream;
      setScreencastStream(stream);

      const videoTrack = stream.getVideoTracks()[0];
      const audioTracks = stream.getAudioTracks();
      const label = videoTrack?.label || "Screen Capture";

      setScreencastStatus({
        hasStream: true,
        wsState: "idle",
        mimeType: pickMediaRecorderMimeType() ?? "browser-default",
        chunksSent: 0,
        bytesSent: 0,
        trackLabel: label,
        hasAudio: audioTracks.length > 0,
        error: null,
      });

      appendLog(
        "screencast",
        "info",
        `Captured "${label}" (${audioTracks.length > 0 ? "with audio" : "video only"}).`
      );

      if (videoTrack) {
        videoTrack.onended = () => {
          if (screencastStreamRef.current !== stream) return;
          appendLog("screencast", "warn", "Screen share ended by user.");
          stopScreencastPipe();
          releaseMediaStream();
          if (
            sessionRef.current?.running &&
            sessionRef.current.sourceMode === "screencast"
          ) {
            void handleStopRef.current();
          }
        };
      }

      return stream;
    } catch (err) {
      const msg =
        err instanceof Error
          ? err.message
          : "Screen capture permission was cancelled or denied.";
      setScreencastStatus((prev) => ({ ...prev, error: msg }));
      appendLog("screencast", "warn", `Capture cancelled/failed: ${msg}`);
      return null;
    }
  }, [appendLog, releaseMediaStream, stopScreencastPipe]);

  const startScreencastPipe = useCallback(
    (wsUrl: string, stream: MediaStream) => {
      stopScreencastPipe();

      const mimeType = pickMediaRecorderMimeType();
      setScreencastStatus((prev) => ({
        ...prev,
        wsState: "connecting",
        mimeType: mimeType ?? "browser-default",
        chunksSent: 0,
        bytesSent: 0,
        error: null,
      }));

      appendLog("screencast", "info", `Connecting WebSocket pipe to ${wsUrl}`);

      const ws = new WebSocket(wsUrl);
      ws.binaryType = "arraybuffer";
      wsRef.current = ws;

      ws.onopen = () => {
        if (wsRef.current !== ws) return;

        let recorder: MediaRecorder;
        try {
          recorder = new MediaRecorder(
            stream,
            mimeType
              ? { mimeType, videoBitsPerSecond: 3_500_000 }
              : { videoBitsPerSecond: 3_500_000 }
          );
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          setScreencastStatus((prev) => ({
            ...prev,
            wsState: "error",
            error: `MediaRecorder init failed: ${msg}`,
          }));
          appendLog("screencast", "error", `MediaRecorder init failed: ${msg}`);
          ws.close();
          return;
        }

        recorderRef.current = recorder;

        recorder.ondataavailable = (ev: BlobEvent) => {
          if (!ev.data || ev.data.size === 0) return;
          const chunk = ev.data;
          // Serialize arrayBuffer reads so binary WebM chunks preserve exact order
          sendChainRef.current = sendChainRef.current.then(async () => {
            if (wsRef.current !== ws || ws.readyState !== WebSocket.OPEN) {
              return;
            }
            const buffer = await chunk.arrayBuffer();
            if (wsRef.current !== ws || ws.readyState !== WebSocket.OPEN) {
              return;
            }
            ws.send(buffer);
            setScreencastStatus((prev) => ({
              ...prev,
              chunksSent: prev.chunksSent + 1,
              bytesSent: prev.bytesSent + buffer.byteLength,
            }));
          });
        };

        recorder.onerror = () => {
          appendLog("screencast", "error", "MediaRecorder encountered an error.");
          setScreencastStatus((prev) => ({
            ...prev,
            wsState: "error",
            error: "MediaRecorder streaming error",
          }));
        };

        recorder.start(1000);
        setScreencastStatus((prev) => ({
          ...prev,
          wsState: "streaming",
          mimeType: recorder.mimeType || mimeType || "video/webm",
        }));
        appendLog(
          "screencast",
          "info",
          `Streaming MediaRecorder (${recorder.mimeType || mimeType || "default"}, 1000ms timeslice).`
        );
      };

      ws.onerror = () => {
        if (wsRef.current !== ws) return;
        setScreencastStatus((prev) => ({
          ...prev,
          wsState: "error",
          error: "WebSocket connection error to local FFmpeg ingest",
        }));
        appendLog("screencast", "error", "Screencast WebSocket error.");
      };

      ws.onclose = () => {
        if (wsRef.current !== ws) return;
        wsRef.current = null;
        if (recorderRef.current && recorderRef.current.state !== "inactive") {
          try {
            recorderRef.current.stop();
          } catch {
            // Ignore
          }
        }
        recorderRef.current = null;
        setScreencastStatus((prev) => ({
          ...prev,
          wsState: prev.wsState === "error" ? "error" : "closed",
        }));
      };
    },
    [appendLog, stopScreencastPipe]
  );

  const handleStartBroadcast = useCallback(async () => {
    setErrorBanner(null);

    if (passphrase.trim().length < 8) {
      setErrorBanner("Please enter or generate a passphrase (at least 8 characters).");
      return;
    }

    if (egressMode === "custom") {
      const trimmedUrl = publicBaseUrl.trim();
      if (!/^https?:\/\/.+/i.test(trimmedUrl)) {
        setErrorBanner("Custom egress mode requires a valid http:// or https:// Public Base URL.");
        return;
      }
    }

    if (sourceMode === "ytdlp" && ytdlpUrl.trim().length === 0) {
      setErrorBanner("Please paste a video or stream URL for yt-dlp mode.");
      return;
    }

    let activeStream = screencastStreamRef.current;
    if (sourceMode === "screencast" && !activeStream) {
      activeStream = await acquireScreenCapture();
      if (!activeStream) {
        return;
      }
    }

    const config: BroadcastStartConfig = {
      passphrase: passphrase.trim(),
      sourceMode,
      egressMode,
      publicBaseUrl:
        egressMode === "custom" ? publicBaseUrl.trim() : undefined,
      viewerBaseUrl: viewerBaseUrl.trim() || "https://streampeer.pages.dev",
      httpPort,
      rtmpPort,
      ytdlpUrl: sourceMode === "ytdlp" ? ytdlpUrl.trim() : undefined,
      ytdlpStartTime:
        sourceMode === "ytdlp" && ytdlpStartTime.trim()
          ? ytdlpStartTime.trim()
          : undefined,
      ytdlpQuality: sourceMode === "ytdlp" ? ytdlpQuality : undefined,
      ytdlpCustomFormat:
        sourceMode === "ytdlp" && ytdlpQuality === "custom" && ytdlpCustomFormat.trim()
          ? ytdlpCustomFormat.trim()
          : undefined,
      ytdlpPipeMode: sourceMode === "ytdlp" ? ytdlpPipeMode : undefined,
      ytdlpBitrate: sourceMode === "ytdlp" ? ytdlpBitrate : undefined,
      ytdlpExtraArgs:
        sourceMode === "ytdlp" && ytdlpExtraArgs.trim()
          ? ytdlpExtraArgs.trim()
          : undefined,
      hlsSegmentTime,
      hlsListSize,
      rateLimitPerMin,
      rateLimitBurst,
      requireVpn,
    };

    setIsBusy(true);
    try {
      if (!isTauriRuntime()) {
        throw new Error(
          "Tauri backend is not attached. Run inside `cargo tauri dev` or the desktop binary."
        );
      }

      const info = await invoke<SessionInfo>("start_broadcast", { config });
      setSession(info);

      if (sourceMode === "screencast" && activeStream && info.screencastWsUrl) {
        startScreencastPipe(info.screencastWsUrl, activeStream);
      }

      const latestStats = await invoke<BroadcasterStats>("get_stats");
      setStats(latestStats);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      const guidance = getErrorGuidance(msg);
      if (guidance.isTunnelRateLimit) {
        setTunnelCooldownSec(TUNNEL_COOLDOWN_SECS);
      }
      setErrorBanner(msg);
      appendLog("host", "error", `Start broadcast failed: ${msg}`);
    } finally {
      setIsBusy(false);
    }
  }, [
    acquireScreenCapture,
    appendLog,
    egressMode,
    hlsListSize,
    hlsSegmentTime,
    httpPort,
    passphrase,
    publicBaseUrl,
    rateLimitBurst,
    rateLimitPerMin,
    requireVpn,
    rtmpPort,
    sourceMode,
    startScreencastPipe,
    viewerBaseUrl,
    ytdlpBitrate,
    ytdlpCustomFormat,
    ytdlpExtraArgs,
    ytdlpPipeMode,
    ytdlpQuality,
    ytdlpStartTime,
    ytdlpUrl,
  ]);

  const handleStopScreenCapture = useCallback(() => {
    if (isRunning && session?.sourceMode === "screencast") {
      void handleStopBroadcast();
    } else {
      stopScreencastPipe();
      releaseMediaStream();
    }
  }, [
    handleStopBroadcast,
    isRunning,
    releaseMediaStream,
    session?.sourceMode,
    stopScreencastPipe,
  ]);

  const handleRunTerminalCommand = useCallback(
    async (command: string) => {
      appendLog("host", "info", `> ${command}`);
      if (!isTauriRuntime()) {
        appendLog(
          "host",
          "warn",
          "Cannot execute backend command outside Tauri runtime."
        );
        return;
      }

      try {
        const output = await invoke<string>("run_terminal_command", { command });
        if (output && output.trim().length > 0) {
          appendLog("host", "info", output.trimEnd());
        }

        // Sync UI state if terminal command stopped or started/updated session
        const latest = await invoke<BroadcasterStats>("get_stats");
        setStats(latest);
        if (!latest.running && sessionRef.current?.running) {
          stopScreencastPipe();
          releaseMediaStream();
          setSession((prev) => (prev ? { ...prev, running: false } : null));
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        appendLog("host", "error", msg);
      }
    },
    [appendLog, releaseMediaStream, stopScreencastPipe]
  );

  // Initial environment + passphrase + Tauri event subscriptions
  useEffect(() => {
    void refreshEnvironment();
    void handleGeneratePassphrase();

    let unlistenLog: UnlistenFn | null = null;
    let unlistenStats: UnlistenFn | null = null;
    let unlistenVpn: UnlistenFn | null = null;
    let unlistenSessionEnded: UnlistenFn | null = null;
    let cancelled = false;

    if (isTauriRuntime()) {
      void getVersion()
        .then((v) => {
          if (!cancelled && v) setAppVersion(v);
        })
        .catch(() => {});

      void invoke<BroadcasterStats>("get_stats")
        .then((s) => {
          if (!cancelled) setStats(s);
        })
        .catch(() => {});

      void invoke<VpnStatus>("get_vpn_status")
        .then((v) => {
          if (!cancelled) setVpnStatus(v);
        })
        .catch(() => {});

      void listen<VpnStatus>("streampeer://vpn-status", (event) => {
        if (cancelled) return;
        setVpnStatus(event.payload);
        if (event.payload.state === "killswitch_tripped") {
          setSession((prev) => (prev ? { ...prev, running: false } : null));
          setErrorBanner(
            `VPN Killswitch tripped: ${event.payload.detail ?? "Broadcast terminated to prevent IP leak."}`
          );
        }
      }).then((fn) => {
        if (cancelled) fn();
        else unlistenVpn = fn;
      });

      void listen<LogEntry>("streampeer://log", (event) => {
        if (cancelled) return;
        setLogs((prev) => {
          const next = [...prev, event.payload];
          return next.length > MAX_LOG_ENTRIES
            ? next.slice(next.length - MAX_LOG_ENTRIES)
            : next;
        });
      }).then((fn) => {
        if (cancelled) fn();
        else unlistenLog = fn;
      });

      void listen<BroadcasterStats>("streampeer://stats", (event) => {
        if (cancelled) return;
        setStats(event.payload);
      }).then((fn) => {
        if (cancelled) fn();
        else unlistenStats = fn;
      });

      void listen<{ reason: string; isError: boolean }>(
        "streampeer://session-ended",
        (event) => {
          if (cancelled) return;
          setSession(null);
          setStats(INITIAL_STATS);
          stopScreencastPipe();
          if (event.payload.isError) {
            setErrorBanner(`Broadcast stopped: ${event.payload.reason}`);
          }
        }
      ).then((fn) => {
        if (cancelled) fn();
        else unlistenSessionEnded = fn;
      });
    }

    return () => {
      cancelled = true;
      unlistenLog?.();
      unlistenStats?.();
      unlistenVpn?.();
      unlistenSessionEnded?.();
      stopScreencastPipe();
      releaseMediaStream();
    };
  }, [
    handleGeneratePassphrase,
    refreshEnvironment,
    releaseMediaStream,
    stopScreencastPipe,
  ]);

  // Tick down Cloudflare Quick Tunnel 429 cooldown
  useEffect(() => {
    if (tunnelCooldownSec <= 0) return;
    const id = window.setInterval(() => {
      setTunnelCooldownSec((prev) => (prev <= 1 ? 0 : prev - 1));
    }, 1000);
    return () => window.clearInterval(id);
  }, [tunnelCooldownSec]);

  const handleSwitchToLocalEgress = useCallback(() => {
    setEgressMode("custom");
    setPublicBaseUrl(`http://127.0.0.1:${httpPort}`);
    setErrorBanner(null);
  }, [httpPort]);

  const quickTunnelBlocked = egressMode === "quicktunnel" && tunnelCooldownSec > 0;
  const errorGuidance = errorBanner ? getErrorGuidance(errorBanner) : null;

  const handleConnectVpn = useCallback(
    async (config: VpnConnectConfig) => {
      setVpnBusy(true);
      setErrorBanner(null);
      try {
        if (!isTauriRuntime()) {
          throw new Error("Tauri backend is required to manage VPN connections.");
        }
        const st = await invoke<VpnStatus>("connect_vpn", { config });
        setVpnStatus(st);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setErrorBanner(msg);
        appendLog("host", "error", `[VPN] Connect failed: ${msg}`);
      } finally {
        setVpnBusy(false);
      }
    },
    [appendLog]
  );

  const handleDisconnectVpn = useCallback(async () => {
    setVpnBusy(true);
    setErrorBanner(null);
    try {
      if (isTauriRuntime()) {
        const st = await invoke<VpnStatus>("disconnect_vpn");
        setVpnStatus(st);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setErrorBanner(msg);
    } finally {
      setVpnBusy(false);
    }
  }, []);

  const handleCopyInvite = () => {
    if (!session?.inviteUrl) return;
    void navigator.clipboard?.writeText(session.inviteUrl).then(() => {
      setCopiedInvite(true);
      setTimeout(() => setCopiedInvite(false), 1800);
    });
  };

  const handleCheckForUpdates = useCallback(async () => {
    if (!isTauriRuntime()) {
      setUpdateState("error");
      setUpdateError("Update checks require the desktop Tauri runtime.");
      return;
    }
    setUpdateState("checking");
    setUpdateError(null);
    try {
      const result = await invoke<UpdateCheckResult>("check_for_updates");
      setUpdateInfo(result);
      if (result.updateAvailable) {
        setUpdateState("available");
        setUpdateDismissed(false);
        appendLog(
          "host",
          "info",
          `Update available: v${result.latestVersion} (current v${result.currentVersion}).`
        );
      } else {
        setUpdateState("up-to-date");
        appendLog(
          "host",
          "info",
          `StreamPeer Broadcaster v${result.currentVersion} is up to date.`
        );
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setUpdateState("error");
      setUpdateError(msg);
      appendLog("host", "warn", `Update check failed: ${msg}`);
    }
  }, [appendLog]);

  const envBadges: ReadonlyArray<{ key: string; label: string; ok: boolean | null }> = [
    { key: "ffmpeg", label: "ffmpeg", ok: envStatus ? envStatus.ffmpeg : null },
    {
      key: "cloudflared",
      label: "cloudflared",
      ok: envStatus ? envStatus.cloudflared : null,
    },
    { key: "yt-dlp", label: "yt-dlp", ok: envStatus ? envStatus.ytdlp : null },
  ];

  return (
    <TooltipProvider>
      <Tabs
        value={activeTab}
        onValueChange={(value) => setActiveTab(value as TabId)}
        className="flex min-h-dvh flex-col gap-0 bg-zinc-950 text-zinc-100"
      >
        {/* Header */}
        <header className="sticky top-0 z-20 border-b border-border/80 bg-zinc-950/90 backdrop-blur-md">
          <div className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-3 px-4 py-3 sm:px-6">
            {/* Brand + Status Pill */}
            <div className="flex items-center gap-3">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-500/30">
                <Radio className="h-5 w-5" aria-hidden="true" />
              </div>
              <div>
                <div className="flex items-center gap-2.5">
                  <h1 className="text-sm font-bold tracking-tight text-foreground sm:text-base">
                    StreamPeer Broadcaster
                  </h1>
                  {isRunning ? (
                    <Badge
                      variant="outline"
                      className="gap-1.5 rounded-full border-emerald-500/30 bg-emerald-500/15 px-2.5 text-[11px] font-semibold tracking-wide text-emerald-400"
                    >
                      <span className="h-2 w-2 animate-pulse rounded-full bg-emerald-400" />
                      LIVE
                    </Badge>
                  ) : (
                    <Badge
                      variant="secondary"
                      className="gap-1.5 rounded-full border-zinc-700 bg-zinc-800/80 px-2.5 text-[11px] font-semibold tracking-wide text-zinc-400"
                    >
                      <span className="h-2 w-2 rounded-full bg-zinc-500" />
                      IDLE
                    </Badge>
                  )}
                </div>
                <p className="text-[11px] text-muted-foreground">
                  Zero-Knowledge P2P HLS Origin · v{appVersion}
                </p>
              </div>
            </div>

            {/* Right: Env Badges + VPN Pill + Update Check + Primary Start/Stop */}
            <div className="flex flex-wrap items-center gap-2.5">
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onClick={() => void handleCheckForUpdates()}
                disabled={updateState === "checking"}
                title="Check GitHub Releases for a signed desktop update"
                className="text-[11px] text-zinc-400 hover:bg-zinc-800/80 hover:text-zinc-100"
              >
                {updateState === "checking" ? (
                  <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <ArrowUpCircle className="size-3.5" aria-hidden="true" />
                )}
                {updateState === "available" && updateInfo
                  ? `v${updateInfo.latestVersion} available`
                  : "Check Updates"}
              </Button>
              {vpnStatus.state === "connected" && (
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  onClick={() => setActiveTab("vpn")}
                  className="border-emerald-500/35 bg-emerald-500/12 font-mono text-emerald-300 hover:bg-emerald-500/20 hover:text-emerald-200"
                >
                  <ShieldCheck className="size-3.5" aria-hidden="true" />
                  VPN {vpnStatus.exitIp ?? vpnStatus.mode}
                </Button>
              )}
              <div
                className="hidden items-center gap-1.5 md:flex"
                aria-label="Environment tool checks"
              >
                {envBadges.map((b) => (
                  <Badge
                    key={b.key}
                    variant={
                      b.ok === true
                        ? "outline"
                        : b.ok === false
                          ? "destructive"
                          : "secondary"
                    }
                    className={
                      b.ok === true
                        ? "border-emerald-500/30 bg-emerald-500/15 py-1 font-mono text-[11px] text-emerald-400"
                        : "py-1 font-mono text-[11px]"
                    }
                  >
                    {b.ok === true ? (
                      <CheckCircle2 aria-hidden="true" />
                    ) : b.ok === false ? (
                      <XCircle aria-hidden="true" />
                    ) : (
                      <Activity aria-hidden="true" />
                    )}
                    {b.label}
                  </Badge>
                ))}
              </div>

              {isRunning ? (
                <Button
                  type="button"
                  variant="destructive"
                  size="default"
                  onClick={() => void handleStopBroadcast()}
                  disabled={isBusy}
                  className="text-xs font-semibold shadow-sm"
                >
                  {isBusy ? (
                    <Loader2 className="size-4 animate-spin" aria-hidden="true" />
                  ) : (
                    <Square className="size-3.5 fill-current" aria-hidden="true" />
                  )}
                  Stop Broadcast
                </Button>
              ) : (
                <Button
                  type="button"
                  size="default"
                  onClick={() => void handleStartBroadcast()}
                  disabled={isBusy || quickTunnelBlocked}
                  title={
                    quickTunnelBlocked
                      ? `Cloudflare Quick Tunnel on cooldown (${formatCooldown(tunnelCooldownSec)}). Switch to Custom URL to broadcast immediately.`
                      : undefined
                  }
                  className="bg-emerald-600 text-xs font-semibold text-white shadow-sm hover:bg-emerald-500"
                >
                  {isBusy ? (
                    <Loader2 className="size-4 animate-spin" aria-hidden="true" />
                  ) : quickTunnelBlocked ? (
                    <Clock className="size-3.5" aria-hidden="true" />
                  ) : (
                    <Play className="size-3.5 fill-current" aria-hidden="true" />
                  )}
                  {quickTunnelBlocked
                    ? `Cooldown ${formatCooldown(tunnelCooldownSec)}`
                    : "Start Broadcast"}
                </Button>
              )}
            </div>
          </div>

          {/* Navigation Tabs */}
          <div className="mx-auto max-w-6xl px-4 pb-2 sm:px-6">
            <TabsList
              aria-label="Broadcaster workspace"
              className="h-auto w-full justify-start gap-1 overflow-x-auto bg-zinc-900/80 p-1 sm:w-fit"
            >
              {TABS.map((tab) => {
                const Icon = tab.icon;
                return (
                  <TabsTrigger
                    key={tab.id}
                    value={tab.id}
                    className="flex-none gap-2 px-3 py-1.5 text-xs data-[state=active]:border-emerald-500/30 data-[state=active]:bg-zinc-950 data-[state=active]:text-emerald-300"
                  >
                    <Icon className="size-3.5" aria-hidden="true" />
                    <span>{tab.label}</span>
                    {tab.id === "vpn" && vpnStatus.state === "connected" && (
                      <span className="h-2 w-2 rounded-full bg-emerald-400" />
                    )}
                    {tab.id === "stats" && isRunning && (
                      <Badge
                        variant="outline"
                        className="rounded-full border-emerald-500/30 bg-emerald-500/15 px-1.5 py-0 font-mono text-[10px] tabular-nums text-emerald-400"
                      >
                        {stats.activePeers}
                      </Badge>
                    )}
                    {tab.id === "terminal" && logs.length > 0 && (
                      <Badge
                        variant="secondary"
                        className="rounded-full px-1.5 py-0 font-mono text-[10px] tabular-nums"
                      >
                        {logs.length}
                      </Badge>
                    )}
                  </TabsTrigger>
                );
              })}
            </TabsList>
          </div>
        </header>

        {/* Main Content */}
        <main className="mx-auto w-full max-w-6xl flex-1 space-y-4 px-4 py-5 sm:px-6">
          {/* Update Available Notification Banner */}
          {updateState === "available" && updateInfo && !updateDismissed && (
            <Alert
              role="status"
              className="flex flex-wrap items-center justify-between gap-3 border-sky-500/35 bg-sky-500/10 py-2.5 text-sky-200 [&>svg]:text-sky-400"
            >
              <div className="flex items-start gap-2.5">
                <ArrowUpCircle
                  className="mt-0.5 size-4 shrink-0 text-sky-400"
                  aria-hidden="true"
                />
                <div className="space-y-0.5">
                  <AlertTitle className="flex flex-wrap items-center gap-2 text-sky-100">
                    <span>
                      Update available: v{updateInfo.latestVersion} (installed v
                      {updateInfo.currentVersion})
                    </span>
                    {updateInfo.signaturePresent && (
                      <Badge
                        variant="outline"
                        className="border-emerald-500/35 bg-emerald-500/15 text-[10px] text-emerald-300"
                      >
                        Signed
                      </Badge>
                    )}
                  </AlertTitle>
                  {updateInfo.notes && (
                    <AlertDescription className="text-sky-200/80">
                      {updateInfo.notes}
                    </AlertDescription>
                  )}
                </div>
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
                    Release
                  </a>
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  onClick={() => setUpdateDismissed(true)}
                  className="text-sky-300 hover:bg-sky-500/20 hover:text-sky-100"
                >
                  Dismiss
                </Button>
              </div>
            </Alert>
          )}

          {/* Live Invite Banner */}
          {isRunning && session?.inviteUrl && (
            <Alert
              role="status"
              className="flex flex-wrap items-center justify-between gap-3 border-emerald-500/30 bg-emerald-500/10 py-2.5 text-emerald-200 [&>svg]:text-emerald-400"
            >
              <div className="flex min-w-0 flex-1 items-center gap-2">
                <span className="shrink-0 font-semibold text-emerald-300">
                  Invite Ready:
                </span>
                <code className="truncate font-mono text-zinc-200">
                  {session.inviteUrl}
                </code>
              </div>
              <Button
                type="button"
                size="xs"
                onClick={handleCopyInvite}
                className="shrink-0 bg-emerald-600 text-white hover:bg-emerald-500"
              >
                {copiedInvite ? (
                  <>
                    <Check className="size-3.5" aria-hidden="true" />
                    Copied Link
                  </>
                ) : (
                  <>
                    <Copy className="size-3.5" aria-hidden="true" />
                    Copy Invite Link
                  </>
                )}
              </Button>
            </Alert>
          )}

          {/* Cloudflare Quick Tunnel Cooldown Banner */}
          {quickTunnelBlocked && (
            <Alert
              role="status"
              className="flex flex-wrap items-center justify-between gap-3 border-amber-500/35 bg-amber-500/10 text-amber-200 [&>svg]:text-amber-400"
            >
              <div className="flex items-start gap-2.5">
                <Clock className="mt-0.5 size-4 shrink-0 text-amber-400" aria-hidden="true" />
                <div className="space-y-0.5">
                  <AlertTitle className="text-amber-200">
                    Cloudflare Quick Tunnel cooldown: {formatCooldown(tunnelCooldownSec)} remaining
                  </AlertTitle>
                  <AlertDescription className="text-amber-200/80">
                    Rapid retries extend Cloudflare&apos;s HTTP 429 rate limit. Wait for the timer or switch to Custom URL for immediate local/named-tunnel testing.
                  </AlertDescription>
                </div>
              </div>
              <Button
                type="button"
                size="xs"
                variant="outline"
                onClick={handleSwitchToLocalEgress}
                className="shrink-0 border-amber-400/40 bg-amber-500/20 text-amber-100 hover:bg-amber-500/30 hover:text-amber-50"
              >
                Use Local URL (127.0.0.1:{httpPort})
              </Button>
            </Alert>
          )}

          {/* Error Alert Banner */}
          {errorBanner && errorGuidance && !(quickTunnelBlocked && errorGuidance.isTunnelRateLimit) && (
            <Alert
              variant="destructive"
              className="flex items-start justify-between gap-3"
            >
              <div className="flex items-start gap-2">
                <AlertCircle
                  className="mt-0.5 size-4 shrink-0 text-red-400"
                  aria-hidden="true"
                />
                <div className="space-y-1">
                  <AlertTitle className="text-red-200">{errorGuidance.title}</AlertTitle>
                  <AlertDescription className="text-red-200/80">
                    {errorGuidance.advice}
                  </AlertDescription>
                </div>
              </div>
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onClick={() => setErrorBanner(null)}
                className="shrink-0 text-red-300 hover:bg-red-500/20 hover:text-red-200"
              >
                Dismiss
              </Button>
            </Alert>
          )}

          {/* Active Tab Panels */}
          <TabsContent value="broadcast" className="mt-0">
            <BroadcastSourceTab
              isRunning={isRunning}
              isBusy={isBusy}
              passphrase={passphrase}
              onPassphraseChange={setPassphrase}
              onGeneratePassphrase={() => void handleGeneratePassphrase()}
              egressMode={egressMode}
              onEgressModeChange={setEgressMode}
              publicBaseUrl={publicBaseUrl}
              onPublicBaseUrlChange={setPublicBaseUrl}
              hlsSegmentTime={hlsSegmentTime}
              onHlsSegmentTimeChange={setHlsSegmentTime}
              hlsListSize={hlsListSize}
              onHlsListSizeChange={setHlsListSize}
              sourceMode={sourceMode}
              onSourceModeChange={setSourceMode}
              rtmpPort={rtmpPort}
              onRtmpPortChange={setRtmpPort}
              ytdlpUrl={ytdlpUrl}
              onYtdlpUrlChange={setYtdlpUrl}
              ytdlpStartTime={ytdlpStartTime}
              onYtdlpStartTimeChange={setYtdlpStartTime}
              ytdlpQuality={ytdlpQuality}
              onYtdlpQualityChange={setYtdlpQuality}
              ytdlpCustomFormat={ytdlpCustomFormat}
              onYtdlpCustomFormatChange={setYtdlpCustomFormat}
              ytdlpPipeMode={ytdlpPipeMode}
              onYtdlpPipeModeChange={setYtdlpPipeMode}
              ytdlpBitrate={ytdlpBitrate}
              onYtdlpBitrateChange={setYtdlpBitrate}
              ytdlpExtraArgs={ytdlpExtraArgs}
              onYtdlpExtraArgsChange={setYtdlpExtraArgs}
              session={session}
              previewEnabled={previewEnabled}
              onPreviewEnabledChange={setPreviewEnabled}
              screencastStream={screencastStream}
              screencastStatus={screencastStatus}
              onStartScreenCapture={() => void acquireScreenCapture()}
              onStopScreenCapture={handleStopScreenCapture}
            />
          </TabsContent>

          <TabsContent value="vpn" className="mt-0">
            <VpnTab
              isRunning={isRunning}
              vpnStatus={vpnStatus}
              vpnBusy={vpnBusy}
              requireVpn={requireVpn}
              onRequireVpnChange={setRequireVpn}
              envStatus={envStatus}
              onConnectVpn={handleConnectVpn}
              onDisconnectVpn={handleDisconnectVpn}
            />
          </TabsContent>

          <TabsContent value="stats" className="mt-0">
            <StatsKeysTab
              stats={stats}
              session={session}
              passphrase={passphrase}
              envStatus={envStatus}
            />
          </TabsContent>

          <TabsContent value="terminal" className="mt-0">
            <TerminalTab
              logs={logs}
              onClearLogs={() => setLogs([])}
              onRunCommand={handleRunTerminalCommand}
            />
          </TabsContent>

          <TabsContent value="settings" className="mt-0">
            <SettingsTab
              isRunning={isRunning}
              isBusy={isBusy}
              viewerBaseUrl={viewerBaseUrl}
              onViewerBaseUrlChange={setViewerBaseUrl}
              httpPort={httpPort}
              onHttpPortChange={setHttpPort}
              rateLimitPerMin={rateLimitPerMin}
              onRateLimitPerMinChange={setRateLimitPerMin}
              rateLimitBurst={rateLimitBurst}
              onRateLimitBurstChange={setRateLimitBurst}
              envStatus={envStatus}
              onRefreshEnv={() => void refreshEnvironment()}
              appVersion={appVersion}
              updateState={updateState}
              updateInfo={updateInfo}
              updateError={updateError}
              onCheckForUpdates={() => void handleCheckForUpdates()}
            />
          </TabsContent>
        </main>
      </Tabs>
    </TooltipProvider>
  );
}

export default App;
