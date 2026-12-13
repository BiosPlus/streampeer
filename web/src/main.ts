import "./style.css";
import { type DecryptedInvite, decryptInvite } from "./crypto";
import {
  type NatDiagnosticsMonitor,
  createNatDiagnosticsMonitor,
} from "./p2p/diagnostics";
import {
  DEFAULT_RAM_LIMIT_MIB,
  type StreamPlayerController,
  createStreamPlayer,
} from "./player/streamPlayer";
import { inspectLocationHash } from "./ui/inviteState";
import { type SwarmDrawerController, createSwarmDrawer } from "./ui/swarmDrawer";
import { type SwarmHudController, createSwarmHud } from "./ui/swarmHud";
import { type UnlockViewController, createUnlockView } from "./ui/unlockView";

let activeInvite: DecryptedInvite | null = null;
let activePlayer: StreamPlayerController | null = null;
let activeNatMonitor: NatDiagnosticsMonitor | null = null;
let view: UnlockViewController | null = null;
let swarmHud: SwarmHudController | null = null;
let swarmDrawer: SwarmDrawerController | null = null;
let currentRamLimitMiB = DEFAULT_RAM_LIMIT_MIB;

function stopActivePlayer(): void {
  if (activeNatMonitor) {
    activeNatMonitor.destroy();
    activeNatMonitor = null;
  }

  if (activePlayer) {
    activePlayer.destroy();
    activePlayer = null;
  }

  if (view) {
    const video = view.getVideoElement();
    video.pause();
    video.removeAttribute("src");
    video.load();
  }
}

function wipeActiveSession(): void {
  stopActivePlayer();

  if (activeInvite) {
    activeInvite.keys.inviteKey.fill(0);
    activeInvite.keys.hlsMediaKey.fill(0);
    activeInvite.salt.fill(0);
    activeInvite = null;
  }

  swarmHud?.reset();
  swarmDrawer?.reset();

  if (view) {
    view.setHudVisible(false);
  }
}

function startPlayerForActiveInvite(): void {
  if (!activeInvite || !view) {
    return;
  }

  stopActivePlayer();
  view.showPlayerStage();
  view.setPlayerStatus(
    `Unlocked — connecting to P2P swarm (${currentRamLimitMiB} MB RAM cache)...`
  );

  const videoEl = view.getVideoElement();
  activePlayer = createStreamPlayer(videoEl, activeInvite, {
    ramLimitMiB: currentRamLimitMiB,
    onStatusChange: (status) => {
      view?.setPlayerStatus(status);
    },
    onStatsUpdate: (stats) => {
      swarmHud?.update(stats);
      swarmDrawer?.update(stats);
      activeNatMonitor?.update(stats);
    },
    onFatalError: (message) => {
      view?.setPlayerStatus(message);
    },
  });

  const player = activePlayer;
  activeNatMonitor = createNatDiagnosticsMonitor(
    () => player.getStats(),
    (warning) => {
      swarmHud?.setNatWarning(warning);
      swarmDrawer?.setNatWarning(warning);
    }
  );
  activeNatMonitor.update(player.getStats());
}

function onSessionUnlocked(invite: DecryptedInvite): void {
  wipeActiveSession();
  activeInvite = invite;
  startPlayerForActiveInvite();
}

function syncFromLocationHash(): void {
  if (!view) {
    return;
  }

  const state = inspectLocationHash(window.location.hash);
  if (state.status === "valid") {
    view.openUnlockModal(state.fragment);
    return;
  }

  view.showLanding({ malformedHash: state.status === "malformed" });
}

function bootstrap(): void {
  const app = document.querySelector<HTMLDivElement>("#app");
  if (!app) {
    return;
  }

  view = createUnlockView(app, {
    onUnlock: async (fragment, passphrase) => {
      const invite = await decryptInvite(passphrase, fragment);
      onSessionUnlocked(invite);
    },
    onLock: () => {
      wipeActiveSession();
    },
    onUseDifferentInvite: () => {
      wipeActiveSession();
      if (window.location.hash) {
        window.history.replaceState(
          null,
          "",
          `${window.location.pathname}${window.location.search}`
        );
      }
    },
  });

  swarmHud = createSwarmHud(view.getSwarmHudSlot());
  swarmDrawer = createSwarmDrawer(view.getSwarmDrawerSlot(), {
    initialRamLimitMiB: currentRamLimitMiB,
    getShareUrl: () => window.location.href,
    onApplyRamLimit: (ramLimitMiB) => {
      currentRamLimitMiB = ramLimitMiB;
      if (activeInvite) {
        startPlayerForActiveInvite();
      }
    },
  });

  window.addEventListener("hashchange", () => {
    wipeActiveSession();
    syncFromLocationHash();
  });

  window.addEventListener("pagehide", () => {
    wipeActiveSession();
  });

  syncFromLocationHash();
}

bootstrap();
