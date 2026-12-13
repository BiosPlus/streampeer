import "./style.css";
import { type DecryptedInvite, decryptInvite } from "./crypto";
import {
  type NatDiagnosticsMonitor,
  createNatDiagnosticsMonitor,
} from "./p2p/diagnostics";
import {
  type StreamPlayerController,
  createStreamPlayer,
} from "./player/streamPlayer";
import { inspectLocationHash } from "./ui/inviteState";
import { type SwarmHudController, createSwarmHud } from "./ui/swarmHud";
import { type UnlockViewController, createUnlockView } from "./ui/unlockView";

let activeInvite: DecryptedInvite | null = null;
let activePlayer: StreamPlayerController | null = null;
let activeNatMonitor: NatDiagnosticsMonitor | null = null;
let view: UnlockViewController | null = null;
let swarmHud: SwarmHudController | null = null;

function wipeActiveSession(): void {
  if (activeNatMonitor) {
    activeNatMonitor.destroy();
    activeNatMonitor = null;
  }

  if (activePlayer) {
    activePlayer.destroy();
    activePlayer = null;
  }

  if (activeInvite) {
    activeInvite.keys.inviteKey.fill(0);
    activeInvite.keys.hlsMediaKey.fill(0);
    activeInvite.salt.fill(0);
    activeInvite = null;
  }

  swarmHud?.reset();

  if (view) {
    view.setHudVisible(false);
    const video = view.getVideoElement();
    video.pause();
    video.removeAttribute("src");
    video.load();
  }
}

function onSessionUnlocked(invite: DecryptedInvite): void {
  wipeActiveSession();
  activeInvite = invite;
  if (!view) {
    return;
  }

  view.showPlayerStage();
  view.setPlayerStatus("Unlocked — connecting to P2P swarm...");

  const videoEl = view.getVideoElement();
  activePlayer = createStreamPlayer(videoEl, invite, {
    onStatusChange: (status) => {
      view?.setPlayerStatus(status);
    },
    onStatsUpdate: (stats) => {
      swarmHud?.update(stats);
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
    }
  );
  activeNatMonitor.update(player.getStats());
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
