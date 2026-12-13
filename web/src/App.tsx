import { type FormEvent, useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  Eye,
  EyeOff,
  Loader2,
  Lock,
  Play,
  Radio,
  ShieldCheck,
  KeyRound,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { SwarmBottomPanel } from "@/components/SwarmBottomPanel";
import { SwarmHudOverlay } from "@/components/SwarmHudOverlay";
import {
  DecryptionError,
  type DecryptedInvite,
  InvalidFragmentError,
  decryptInvite,
} from "@/crypto";
import {
  type NatDiagnosticsMonitor,
  createNatDiagnosticsMonitor,
} from "@/p2p/diagnostics";
import {
  DEFAULT_RAM_LIMIT_MIB,
  type StreamPlayerController,
  type SwarmStatsSnapshot,
  computeSwarmSnapshot,
  createStreamPlayer,
} from "@/player/streamPlayer";
import { inspectLocationHash, normalizePastedInvite } from "@/ui/inviteState";

type ViewMode = "landing" | "unlock" | "player";

function createInitialStats(ramLimitMiB: number): SwarmStatsSnapshot {
  return computeSwarmSnapshot(0, 0, 0, 0, 0, Date.now(), { ramLimitMiB });
}

export function App() {
  const [viewMode, setViewMode] = useState<ViewMode>("landing");
  const [malformedHash, setMalformedHash] = useState(false);
  const [activeFragment, setActiveFragment] = useState<string | null>(null);
  const [inviteInput, setInviteInput] = useState("");
  const [inviteError, setInviteError] = useState<string | null>(null);

  const [passphrase, setPassphrase] = useState("");
  const [showPassphrase, setShowPassphrase] = useState(false);
  const [isDeriving, setIsDeriving] = useState(false);
  const [unlockError, setUnlockError] = useState<string | null>(null);

  const [playerStatus, setPlayerStatus] = useState("Locked");
  const [hudVisible, setHudVisible] = useState(false);
  const [ramLimitMiB, setRamLimitMiB] = useState<number>(DEFAULT_RAM_LIMIT_MIB);
  const [stats, setStats] = useState<SwarmStatsSnapshot>(() =>
    createInitialStats(DEFAULT_RAM_LIMIT_MIB)
  );
  const [natWarning, setNatWarning] = useState<string | null>(null);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const activeInviteRef = useRef<DecryptedInvite | null>(null);
  const playerRef = useRef<StreamPlayerController | null>(null);
  const natMonitorRef = useRef<NatDiagnosticsMonitor | null>(null);
  const ramLimitRef = useRef<number>(DEFAULT_RAM_LIMIT_MIB);

  const stopPlayerOnly = useCallback(() => {
    if (natMonitorRef.current) {
      natMonitorRef.current.destroy();
      natMonitorRef.current = null;
    }
    if (playerRef.current) {
      playerRef.current.destroy();
      playerRef.current = null;
    }
    if (videoRef.current) {
      videoRef.current.pause();
      videoRef.current.removeAttribute("src");
      videoRef.current.load();
    }
  }, []);

  const wipeSession = useCallback(() => {
    stopPlayerOnly();
    if (activeInviteRef.current) {
      activeInviteRef.current.keys.inviteKey.fill(0);
      activeInviteRef.current.keys.hlsMediaKey.fill(0);
      activeInviteRef.current.salt.fill(0);
      activeInviteRef.current = null;
    }
    setNatWarning(null);
    setHudVisible(false);
    setStats(createInitialStats(ramLimitRef.current));
  }, [stopPlayerOnly]);

  const mountPlayer = useCallback(
    (invite: DecryptedInvite, nextRamMiB: number) => {
      const videoEl = videoRef.current;
      if (!videoEl) return;

      stopPlayerOnly();
      setPlayerStatus(`Unlocked — connecting to P2P swarm (${nextRamMiB} MB RAM cache)...`);

      const controller = createStreamPlayer(videoEl, invite, {
        ramLimitMiB: nextRamMiB,
        onStatusChange: (status) => setPlayerStatus(status),
        onStatsUpdate: (nextStats) => {
          setStats(nextStats);
          natMonitorRef.current?.update(nextStats);
        },
        onFatalError: (msg) => setPlayerStatus(msg),
      });
      playerRef.current = controller;

      const monitor = createNatDiagnosticsMonitor(
        () => controller.getStats(),
        (warning) => setNatWarning(warning)
      );
      natMonitorRef.current = monitor;
      monitor.update(controller.getStats());
    },
    [stopPlayerOnly]
  );

  // Mount player once player stage is visible and video element is attached
  useEffect(() => {
    if (viewMode === "player" && activeInviteRef.current && videoRef.current) {
      mountPlayer(activeInviteRef.current, ramLimitMiB);
    }
  }, [viewMode, ramLimitMiB, mountPlayer]);

  const syncFromLocationHash = useCallback(() => {
    const inspected = inspectLocationHash(window.location.hash);
    if (inspected.status === "valid") {
      setActiveFragment(inspected.fragment);
      setMalformedHash(false);
      setUnlockError(null);
      setPassphrase("");
      setViewMode("unlock");
    } else {
      setActiveFragment(null);
      setMalformedHash(inspected.status === "malformed");
      setViewMode("landing");
    }
  }, []);

  useEffect(() => {
    syncFromLocationHash();

    const handleHashChange = () => {
      wipeSession();
      syncFromLocationHash();
    };
    const handlePageHide = () => {
      wipeSession();
    };

    window.addEventListener("hashchange", handleHashChange);
    window.addEventListener("pagehide", handlePageHide);
    return () => {
      window.removeEventListener("hashchange", handleHashChange);
      window.removeEventListener("pagehide", handlePageHide);
      wipeSession();
    };
  }, [syncFromLocationHash, wipeSession]);

  const handlePasteSubmit = (e: FormEvent) => {
    e.preventDefault();
    const res = normalizePastedInvite(inviteInput);
    if (!res.ok) {
      setInviteError(res.error);
      return;
    }
    setInviteError(null);
    window.history.replaceState(
      null,
      "",
      `${window.location.pathname}${window.location.search}#${res.fragment}`
    );
    setActiveFragment(res.fragment);
    setMalformedHash(false);
    setPassphrase("");
    setUnlockError(null);
    setViewMode("unlock");
  };

  const handleUnlockSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!activeFragment || !passphrase) {
      setUnlockError("Please enter the stream passphrase.");
      return;
    }

    setIsDeriving(true);
    setUnlockError(null);

    try {
      const decrypted = await decryptInvite(passphrase, activeFragment);
      setPassphrase("");
      activeInviteRef.current = decrypted;
      setViewMode("player");
    } catch (err) {
      if (err instanceof DecryptionError || err instanceof InvalidFragmentError) {
        setUnlockError("Invalid passphrase or corrupted invite link.");
      } else {
        setUnlockError("Unable to decrypt stream invite.");
      }
      setPassphrase("");
    } finally {
      setIsDeriving(false);
    }
  };

  const handleUseDifferentInvite = () => {
    wipeSession();
    if (window.location.hash) {
      window.history.replaceState(
        null,
        "",
        `${window.location.pathname}${window.location.search}`
      );
    }
    setActiveFragment(null);
    setMalformedHash(false);
    setPassphrase("");
    setUnlockError(null);
    setViewMode("landing");
  };

  const handleLockStream = () => {
    wipeSession();
    setPlayerStatus("Locked");
    if (activeFragment) {
      setPassphrase("");
      setUnlockError(null);
      setViewMode("unlock");
    } else {
      setViewMode("landing");
    }
  };

  const handleApplyRamLimit = (nextMiB: number) => {
    ramLimitRef.current = nextMiB;
    setRamLimitMiB(nextMiB);
  };

  return (
    <div className="min-h-dvh flex flex-col bg-background text-foreground">
      {/* Header */}
      <header className="sticky top-0 z-20 border-b border-border/80 bg-background/85 backdrop-blur">
        <div className="mx-auto flex w-full max-w-6xl flex-wrap items-center justify-between gap-3 px-4 py-3 sm:px-6">
          <div className="flex items-center gap-2.5">
            <span className="inline-flex h-8 w-8 items-center justify-center rounded-lg bg-primary/15 text-primary ring-1 ring-inset ring-primary/30">
              {viewMode === "player" ? (
                <Play className="h-4 w-4 fill-current" />
              ) : (
                <Lock className="h-4 w-4" />
              )}
            </span>
            <span className="text-base font-semibold tracking-tight">StreamPeer</span>
            <Badge variant="success" className="gap-1.5 text-[11px]">
              <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
              Zero-Knowledge P2P
            </Badge>
          </div>

          {viewMode === "player" && (
            <div className="flex items-center gap-2">
              <Button
                type="button"
                size="sm"
                variant={hudVisible ? "secondary" : "outline"}
                aria-pressed={hudVisible}
                onClick={() => setHudVisible((v) => !v)}
                className="gap-1.5"
              >
                <Activity className="h-3.5 w-3.5" />
                Swarm HUD
              </Button>
              <Button
                type="button"
                size="sm"
                variant="destructive"
                onClick={handleLockStream}
                className="gap-1.5"
              >
                <Lock className="h-3.5 w-3.5" />
                Lock / Leave
              </Button>
            </div>
          )}
        </div>
      </header>

      {/* Landing View */}
      {viewMode !== "player" ? (
        <main className="mx-auto flex w-full max-w-5xl flex-1 flex-col justify-center px-4 py-12 sm:px-6">
          <div className="grid gap-10 lg:grid-cols-12 lg:items-center">
            <section className="space-y-6 lg:col-span-7">
              <div className="space-y-3">
                <h1 className="text-3xl font-bold tracking-tight sm:text-4xl">
                  Private live streams, unlocked only in your browser.
                </h1>
                <p className="max-w-xl text-base leading-relaxed text-muted-foreground">
                  StreamPeer delivers encrypted live video without accounts, key servers, or
                  tracking. Everything needed to decrypt and join the P2P swarm stays strictly
                  in RAM.
                </p>
              </div>

              <div className="grid gap-3 sm:grid-cols-3">
                <Card className="bg-card/60">
                  <CardHeader className="p-4 pb-1.5">
                    <CardTitle className="flex items-center gap-1.5 text-sm">
                      <ShieldCheck className="h-4 w-4 text-primary" />
                      Zero-Knowledge
                    </CardTitle>
                  </CardHeader>
                  <CardContent className="p-4 pt-0 text-xs text-muted-foreground">
                    Origin URLs live in the <code className="text-foreground">#fragment</code>,
                    never sent to Cloudflare Pages.
                  </CardContent>
                </Card>

                <Card className="bg-card/60">
                  <CardHeader className="p-4 pb-1.5">
                    <CardTitle className="flex items-center gap-1.5 text-sm">
                      <KeyRound className="h-4 w-4 text-primary" />
                      Password-as-Key
                    </CardTitle>
                  </CardHeader>
                  <CardContent className="p-4 pt-0 text-xs text-muted-foreground">
                    WebCrypto derives invite, AES-128 media, and swarm keys locally from one
                    passphrase.
                  </CardContent>
                </Card>

                <Card className="bg-card/60">
                  <CardHeader className="p-4 pb-1.5">
                    <CardTitle className="flex items-center gap-1.5 text-sm">
                      <Radio className="h-4 w-4 text-primary" />
                      P2P-First Swarm
                    </CardTitle>
                  </CardHeader>
                  <CardContent className="p-4 pt-0 text-xs text-muted-foreground">
                    Viewers exchange encrypted HLS segments over WebRTC with tit-for-tat
                    anti-leeching.
                  </CardContent>
                </Card>
              </div>
            </section>

            <section className="lg:col-span-5">
              <Card className="shadow-xl">
                <CardHeader>
                  <CardTitle className="text-lg">Open a Stream Invite</CardTitle>
                  <CardDescription>
                    Paste the invite link or fragment shared by the broadcaster.
                  </CardDescription>
                </CardHeader>
                <CardContent className="space-y-4">
                  {malformedHash && (
                    <div
                      role="status"
                      aria-live="polite"
                      className="rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-200"
                    >
                      The invite link in the URL appears malformed or incomplete.
                    </div>
                  )}

                  <form onSubmit={handlePasteSubmit} className="space-y-3" noValidate>
                    <div className="space-y-1.5">
                      <label htmlFor="invite-paste" className="text-xs font-medium">
                        Invite URL or #fragment
                      </label>
                      <Input
                        id="invite-paste"
                        type="text"
                        autoComplete="off"
                        placeholder="https://streampeer.pages.dev/#..."
                        value={inviteInput}
                        onChange={(e) => {
                          setInviteInput(e.target.value);
                          if (inviteError) setInviteError(null);
                        }}
                      />
                      {inviteError && (
                        <p role="status" aria-live="polite" className="text-xs text-rose-400">
                          {inviteError}
                        </p>
                      )}
                    </div>
                    <Button type="submit" className="w-full">
                      Continue
                    </Button>
                  </form>
                </CardContent>
              </Card>
            </section>
          </div>
        </main>
      ) : (
        /* Player Stage */
        <main className="mx-auto flex w-full max-w-6xl flex-1 flex-col gap-4 px-4 py-5 sm:px-6">
          <div className="relative aspect-video w-full overflow-hidden rounded-xl border border-border bg-black shadow-2xl">
            <video
              ref={videoRef}
              id="stream-video"
              className="h-full w-full bg-black object-contain"
              controls
              playsInline
              autoPlay
              muted
            />
            {hudVisible && (
              <div className="pointer-events-none absolute inset-x-3 top-3 z-10 flex justify-end">
                <SwarmHudOverlay stats={stats} natWarning={natWarning} />
              </div>
            )}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/80 bg-card/60 px-4 py-2 text-xs">
            <p role="status" aria-live="polite" className="text-foreground">
              {playerStatus}
            </p>
            <span className="text-muted-foreground">
              In-memory WebCrypto session • AES-128 local key
            </span>
          </div>

          {/* Collapsible Bottom Swarm Drawer (qBittorrent-inspired piece bar + speed graph + RAM config) */}
          <SwarmBottomPanel
            stats={stats}
            natWarning={natWarning}
            shareUrl={window.location.href}
            ramLimitMiB={ramLimitMiB}
            onApplyRamLimit={handleApplyRamLimit}
          />
        </main>
      )}

      {/* Passphrase Unlock Dialog (shadcn/ui Dialog) */}
      <Dialog
        open={viewMode === "unlock"}
        onOpenChange={(isOpen) => {
          if (!isOpen && !isDeriving) {
            setViewMode("landing");
          }
        }}
      >
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <div className="mb-1">
              <Badge variant="success" className="gap-1.5 text-[11px]">
                <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                Stream Invite Detected
              </Badge>
            </div>
            <DialogTitle>Unlock Live Stream</DialogTitle>
            <DialogDescription>
              Enter the stream passphrase to decrypt the invite and derive swarm keys in memory.
            </DialogDescription>
          </DialogHeader>

          <form onSubmit={handleUnlockSubmit} className="space-y-4" noValidate>
            <div className="space-y-1.5">
              <label htmlFor="passphrase-input" className="text-sm font-medium">
                Passphrase
              </label>
              <p className="text-xs text-muted-foreground">
                Never stored or transmitted. Cleared when you lock or close this tab.
              </p>
              <div className="relative">
                <Input
                  id="passphrase-input"
                  type={showPassphrase ? "text" : "password"}
                  autoComplete="off"
                  autoFocus
                  required
                  placeholder="Enter stream passphrase"
                  value={passphrase}
                  disabled={isDeriving}
                  onChange={(e) => setPassphrase(e.target.value)}
                  className="pr-10"
                />
                <button
                  type="button"
                  aria-label={showPassphrase ? "Hide passphrase" : "Show passphrase"}
                  onClick={() => setShowPassphrase((v) => !v)}
                  className="absolute inset-y-0 right-1 my-auto inline-flex h-8 w-8 items-center justify-center rounded-md text-muted-foreground transition hover:bg-accent hover:text-foreground cursor-pointer"
                >
                  {showPassphrase ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                </button>
              </div>
              {unlockError && (
                <p role="status" aria-live="polite" className="text-sm text-rose-400">
                  {unlockError}
                </p>
              )}
            </div>

            <div className="flex flex-col gap-2">
              <Button type="submit" disabled={isDeriving} className="w-full gap-2">
                {isDeriving ? (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin" />
                    Deriving keys…
                  </>
                ) : (
                  "Unlock Stream"
                )}
              </Button>
              <Button
                type="button"
                variant="outline"
                disabled={isDeriving}
                onClick={handleUseDifferentInvite}
                className="w-full"
              >
                Use Different Invite
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}
