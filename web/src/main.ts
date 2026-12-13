import "./style.css";
import { type DecryptedInvite, decryptInvite } from "./crypto";
import { inspectLocationHash } from "./ui/inviteState";
import { type UnlockViewController, createUnlockView } from "./ui/unlockView";

let activeInvite: DecryptedInvite | null = null;
let view: UnlockViewController | null = null;

function wipeActiveInvite(): void {
  if (activeInvite) {
    activeInvite.keys.inviteKey.fill(0);
    activeInvite.keys.hlsMediaKey.fill(0);
    activeInvite.salt.fill(0);
    activeInvite = null;
  }

  if (view) {
    const video = view.getVideoElement();
    video.pause();
    video.removeAttribute("src");
    video.load();
  }
}

/**
 * Invoked once the invite fragment is decrypted in memory.
 * Issue #4 will attach the HLS.js + p2p-media-loader v5 player here.
 */
function onSessionUnlocked(invite: DecryptedInvite): void {
  activeInvite = invite;
  if (!view) {
    return;
  }
  view.showPlayerStage();
  view.setPlayerStatus("Unlocked — initializing P2P player...");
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
      wipeActiveInvite();
    },
    onUseDifferentInvite: () => {
      wipeActiveInvite();
      if (window.location.hash) {
        window.history.replaceState(
          null,
          "",
          `${window.location.pathname}${window.location.search}`
        );
      }
    },
  });

  window.addEventListener("hashchange", () => {
    wipeActiveInvite();
    syncFromLocationHash();
  });

  window.addEventListener("pagehide", () => {
    wipeActiveInvite();
  });

  syncFromLocationHash();
}

bootstrap();
