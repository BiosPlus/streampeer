import { DecryptionError, InvalidFragmentError } from "../crypto";
import { normalizePastedInvite } from "./inviteState";

export interface UnlockViewOptions {
  onUnlock: (fragment: string, passphrase: string) => Promise<void>;
  onLock: () => void;
  onUseDifferentInvite?: () => void;
}

export interface UnlockViewController {
  showLanding: (options?: { malformedHash?: boolean }) => void;
  openUnlockModal: (fragment: string) => void;
  showPlayerStage: () => void;
  setPlayerStatus: (message: string) => void;
  getVideoElement: () => HTMLVideoElement;
  getSwarmHudSlot: () => HTMLElement;
  getSwarmDrawerSlot: () => HTMLElement;
  setHudVisible: (visible: boolean) => void;
  getActiveFragment: () => string | null;
}

const EYE_ICON_SVG = `
  <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="h-4 w-4">
    <path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" />
    <circle cx="12" cy="12" r="3" />
  </svg>
`;

const EYE_OFF_ICON_SVG = `
  <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="h-4 w-4">
    <path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49" />
    <path d="M14.084 14.158a3 3 0 0 1-4.242-4.242" />
    <path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143" />
    <path d="m2 2 20 20" />
  </svg>
`;

const SPINNER_SVG = `
  <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" class="h-4 w-4 animate-spin">
    <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-opacity="0.25" stroke-width="3" />
    <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
  </svg>
`;

function queryRequired<T extends HTMLElement>(
  root: ParentNode,
  selector: string
): T {
  const el = root.querySelector<T>(selector);
  if (!el) {
    throw new Error(`Missing required UI element: ${selector}`);
  }
  return el;
}

export function createUnlockView(
  root: HTMLElement,
  options: UnlockViewOptions
): UnlockViewController {
  root.innerHTML = `
    <div id="landing-view" class="min-h-dvh flex flex-col">
      <header class="border-b border-zinc-800/80 bg-zinc-950/80 backdrop-blur">
        <div class="mx-auto flex w-full max-w-5xl items-center justify-between px-4 py-4 sm:px-6">
          <div class="flex items-center gap-2.5">
            <span class="inline-flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400 ring-1 ring-inset ring-emerald-500/30">
              <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="h-4 w-4">
                <rect width="18" height="11" x="3" y="11" rx="2" ry="2" />
                <path d="M7 11V7a5 5 0 0 1 10 0v4" />
              </svg>
            </span>
            <span class="text-base font-semibold tracking-tight text-zinc-100">StreamPeer</span>
          </div>
          <span class="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-3 py-1 text-xs font-medium text-emerald-300">
            <span class="h-1.5 w-1.5 rounded-full bg-emerald-400" aria-hidden="true"></span>
            Zero-Knowledge P2P
          </span>
        </div>
      </header>

      <main class="mx-auto flex w-full max-w-5xl flex-1 flex-col justify-center px-4 py-12 sm:px-6">
        <div class="grid gap-10 lg:grid-cols-12 lg:items-center">
          <section class="space-y-6 lg:col-span-7" aria-labelledby="landing-title">
            <div class="space-y-3">
              <h1 id="landing-title" class="text-3xl font-bold tracking-tight text-zinc-50 sm:text-4xl">
                Private live streams, unlocked only in your browser.
              </h1>
              <p class="max-w-xl text-base leading-relaxed text-zinc-400">
                StreamPeer delivers encrypted live video without accounts, key servers, or tracking. Everything needed to decrypt and join the swarm stays strictly in RAM.
              </p>
            </div>

            <dl class="grid gap-4 sm:grid-cols-3">
              <div class="rounded-xl border border-zinc-800/80 bg-zinc-900/50 p-4">
                <dt class="text-sm font-semibold text-zinc-100">Zero-Knowledge</dt>
                <dd class="mt-1 text-xs leading-relaxed text-zinc-400">
                  Origin URLs live in the <code class="text-zinc-300">#fragment</code>, which browsers never send to the static host.
                </dd>
              </div>
              <div class="rounded-xl border border-zinc-800/80 bg-zinc-900/50 p-4">
                <dt class="text-sm font-semibold text-zinc-100">Password-as-Key</dt>
                <dd class="mt-1 text-xs leading-relaxed text-zinc-400">
                  WebCrypto derives invite, AES-128 media, and swarm keys locally from one passphrase.
                </dd>
              </div>
              <div class="rounded-xl border border-zinc-800/80 bg-zinc-900/50 p-4">
                <dt class="text-sm font-semibold text-zinc-100">P2P-First Swarm</dt>
                <dd class="mt-1 text-xs leading-relaxed text-zinc-400">
                  Viewers exchange encrypted HLS segments over WebRTC so the broadcaster origin stays protected.
                </dd>
              </div>
            </dl>
          </section>

          <section class="lg:col-span-5" aria-labelledby="invite-form-title">
            <div class="rounded-2xl border border-zinc-800 bg-zinc-900/80 p-6 shadow-xl">
              <h2 id="invite-form-title" class="text-lg font-semibold text-zinc-100">
                Open a Stream Invite
              </h2>
              <p class="mt-1 text-sm text-zinc-400">
                Paste the invite link or fragment shared by the broadcaster.
              </p>

              <div
                id="malformed-hash-notice"
                role="alert"
                hidden
                class="mt-4 rounded-xl border border-amber-500/30 bg-amber-500/10 px-3.5 py-2.5 text-sm text-amber-200"
              >
                The invite link in the URL appears malformed or incomplete.
              </div>

              <form id="invite-paste-form" class="mt-5 space-y-4" novalidate>
                <div>
                  <label for="invite-input" class="block text-sm font-medium text-zinc-200">
                    Invite URL or Fragment
                  </label>
                  <p id="invite-input-hint" class="mt-1 text-xs text-zinc-400">
                    Accepts <code class="text-zinc-300">https://.../#...</code> or a raw <code class="text-zinc-300">#fragment</code>.
                  </p>
                  <input
                    id="invite-input"
                    type="text"
                    autocomplete="off"
                    spellcheck="false"
                    placeholder="https://streampeer.pages.dev/#..."
                    aria-describedby="invite-input-hint"
                    class="mt-2 block w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3.5 py-2.5 text-sm text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500 focus:outline-none focus:ring-2 focus:ring-emerald-500/30"
                  />
                  <p
                    id="invite-paste-error"
                    role="status"
                    aria-live="polite"
                    class="mt-2 min-h-5 text-sm text-rose-400"
                  ></p>
                </div>

                <button
                  type="submit"
                  class="inline-flex w-full items-center justify-center rounded-xl bg-emerald-500 px-4 py-2.5 text-sm font-semibold text-zinc-950 transition hover:bg-emerald-400 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-emerald-400 cursor-pointer"
                >
                  Continue
                </button>
              </form>
            </div>
          </section>
        </div>
      </main>
    </div>

    <div id="player-stage" class="min-h-dvh flex flex-col" hidden>
      <header class="border-b border-zinc-800/80 bg-zinc-950/90 backdrop-blur">
        <div class="mx-auto flex w-full max-w-6xl flex-wrap items-center justify-between gap-3 px-4 py-3 sm:px-6">
          <div class="flex items-center gap-3">
            <div class="flex items-center gap-2">
              <span class="inline-flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400 ring-1 ring-inset ring-emerald-500/30">
                <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="h-4 w-4">
                  <polygon points="6 3 20 12 6 21 6 3" />
                </svg>
              </span>
              <span class="text-base font-semibold tracking-tight text-zinc-100">StreamPeer</span>
            </div>
            <span class="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-0.5 text-xs font-medium text-emerald-300">
              <span class="h-1.5 w-1.5 rounded-full bg-emerald-400" aria-hidden="true"></span>
              Zero-Knowledge P2P
            </span>
          </div>

          <div class="flex items-center gap-2">
            <button
              id="hud-toggle-btn"
              type="button"
              aria-pressed="false"
              aria-controls="swarm-hud-slot"
              class="inline-flex items-center gap-1.5 rounded-lg border border-zinc-700 bg-zinc-900 px-3 py-1.5 text-xs font-medium text-zinc-200 transition hover:border-zinc-600 hover:bg-zinc-800 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-emerald-400 aria-pressed:border-emerald-500/50 aria-pressed:bg-emerald-500/15 aria-pressed:text-emerald-200 cursor-pointer"
            >
              Swarm HUD
            </button>
            <button
              id="lock-stream-btn"
              type="button"
              class="inline-flex items-center gap-1.5 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-1.5 text-xs font-medium text-rose-200 transition hover:bg-rose-500/20 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-rose-400 cursor-pointer"
            >
              Lock / Leave
            </button>
          </div>
        </div>
      </header>

      <main class="mx-auto flex w-full max-w-6xl flex-1 flex-col justify-center px-4 py-6 sm:px-6">
        <div class="relative aspect-video w-full overflow-hidden rounded-2xl border border-zinc-800 bg-black shadow-2xl">
          <video
            id="stream-video"
            class="h-full w-full bg-black object-contain"
            controls
            playsinline
            autoplay
            muted
          ></video>
          <div
            id="swarm-hud-slot"
            class="pointer-events-none absolute inset-x-3 top-3 z-10 flex justify-end"
            hidden
          ></div>
        </div>

        <div class="mt-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-zinc-800/80 bg-zinc-900/70 px-4 py-2.5 text-sm">
          <p id="player-status" role="status" aria-live="polite" class="text-zinc-300">
            Locked
          </p>
          <span class="text-xs text-zinc-500">In-memory WebCrypto session</span>
        </div>

        <div id="swarm-drawer-slot" class="mt-4"></div>
      </main>
    </div>

    <dialog
      id="unlock-dialog"
      aria-labelledby="unlock-title"
      class="m-auto w-[calc(100%-2rem)] max-w-md rounded-2xl border border-zinc-800 bg-zinc-900 p-0 text-zinc-100 shadow-2xl backdrop:bg-zinc-950/80 backdrop:backdrop-blur-sm"
    >
      <div class="p-6">
        <div class="flex items-center justify-between gap-2">
          <span class="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 text-xs font-medium text-emerald-300">
            <span class="h-1.5 w-1.5 rounded-full bg-emerald-400" aria-hidden="true"></span>
            Stream Invite Detected
          </span>
        </div>

        <h1 id="unlock-title" class="mt-4 text-xl font-semibold tracking-tight text-zinc-50">
          Unlock Live Stream
        </h1>
        <p class="mt-1 text-sm text-zinc-400">
          Enter the stream passphrase to decrypt the invite and derive swarm keys in memory.
        </p>

        <form id="unlock-form" class="mt-5 space-y-4" novalidate>
          <div>
            <label for="passphrase-input" class="block text-sm font-medium text-zinc-200">
              Passphrase
            </label>
            <p id="passphrase-hint" class="mt-1 text-xs text-zinc-400">
              Never stored or transmitted. Cleared when you lock or close this tab.
            </p>
            <div class="relative mt-2">
              <input
                id="passphrase-input"
                type="password"
                autocomplete="off"
                autofocus
                required
                placeholder="Enter stream passphrase"
                aria-describedby="passphrase-hint"
                class="block w-full rounded-xl border border-zinc-700 bg-zinc-950 py-2.5 pl-3.5 pr-11 text-sm text-zinc-100 placeholder:text-zinc-500 focus:border-emerald-500 focus:outline-none focus:ring-2 focus:ring-emerald-500/30"
              />
              <button
                id="toggle-passphrase-btn"
                type="button"
                aria-label="Show passphrase"
                aria-pressed="false"
                class="absolute inset-y-0 right-1 my-auto inline-flex h-9 w-9 items-center justify-center rounded-lg text-zinc-400 transition hover:bg-zinc-800 hover:text-zinc-200 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-emerald-400 cursor-pointer"
              >
                ${EYE_ICON_SVG}
              </button>
            </div>
            <div
              id="unlock-error"
              aria-live="polite"
              role="status"
              class="mt-2 min-h-5 text-sm text-rose-400"
            ></div>
          </div>

          <div class="flex flex-col gap-2.5 pt-1">
            <button
              id="unlock-submit-btn"
              type="submit"
              class="inline-flex w-full items-center justify-center gap-2 rounded-xl bg-emerald-500 px-4 py-2.5 text-sm font-semibold text-zinc-950 transition hover:bg-emerald-400 disabled:cursor-not-allowed disabled:opacity-60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-emerald-400 cursor-pointer"
            >
              Unlock Stream
            </button>
            <button
              id="use-different-invite-btn"
              type="button"
              class="inline-flex w-full items-center justify-center rounded-xl border border-zinc-700 bg-zinc-950 px-4 py-2.5 text-sm font-medium text-zinc-300 transition hover:border-zinc-600 hover:bg-zinc-800 disabled:cursor-not-allowed disabled:opacity-60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-zinc-400 cursor-pointer"
            >
              Use Different Invite
            </button>
          </div>
        </form>
      </div>
    </dialog>
  `;

  const landingView = queryRequired<HTMLDivElement>(root, "#landing-view");
  const malformedNotice = queryRequired<HTMLDivElement>(
    root,
    "#malformed-hash-notice"
  );
  const invitePasteForm = queryRequired<HTMLFormElement>(
    root,
    "#invite-paste-form"
  );
  const inviteInput = queryRequired<HTMLInputElement>(root, "#invite-input");
  const invitePasteError = queryRequired<HTMLParagraphElement>(
    root,
    "#invite-paste-error"
  );

  const playerStage = queryRequired<HTMLDivElement>(root, "#player-stage");
  const hudToggleBtn = queryRequired<HTMLButtonElement>(
    root,
    "#hud-toggle-btn"
  );
  const lockStreamBtn = queryRequired<HTMLButtonElement>(
    root,
    "#lock-stream-btn"
  );
  const streamVideo = queryRequired<HTMLVideoElement>(root, "#stream-video");
  const swarmHudSlot = queryRequired<HTMLDivElement>(root, "#swarm-hud-slot");
  const swarmDrawerSlot = queryRequired<HTMLDivElement>(root, "#swarm-drawer-slot");
  const playerStatus = queryRequired<HTMLParagraphElement>(
    root,
    "#player-status"
  );

  const unlockDialog = queryRequired<HTMLDialogElement>(root, "#unlock-dialog");
  const unlockForm = queryRequired<HTMLFormElement>(root, "#unlock-form");
  const passphraseInput = queryRequired<HTMLInputElement>(
    root,
    "#passphrase-input"
  );
  const togglePassphraseBtn = queryRequired<HTMLButtonElement>(
    root,
    "#toggle-passphrase-btn"
  );
  const unlockError = queryRequired<HTMLDivElement>(root, "#unlock-error");
  const unlockSubmitBtn = queryRequired<HTMLButtonElement>(
    root,
    "#unlock-submit-btn"
  );
  const useDifferentInviteBtn = queryRequired<HTMLButtonElement>(
    root,
    "#use-different-invite-btn"
  );

  let activeFragment: string | null = null;
  let isDeriving = false;
  let hudVisible = false;

  function setPassphraseVisible(visible: boolean): void {
    passphraseInput.type = visible ? "text" : "password";
    togglePassphraseBtn.setAttribute("aria-pressed", String(visible));
    togglePassphraseBtn.setAttribute(
      "aria-label",
      visible ? "Hide passphrase" : "Show passphrase"
    );
    togglePassphraseBtn.innerHTML = visible ? EYE_OFF_ICON_SVG : EYE_ICON_SVG;
  }

  function clearUnlockError(): void {
    unlockError.textContent = "";
    passphraseInput.removeAttribute("aria-invalid");
    passphraseInput.setAttribute("aria-describedby", "passphrase-hint");
  }

  function showUnlockError(message: string): void {
    unlockError.textContent = message;
    passphraseInput.setAttribute("aria-invalid", "true");
    passphraseInput.setAttribute(
      "aria-describedby",
      "passphrase-hint unlock-error"
    );
  }

  function clearInvitePasteError(): void {
    invitePasteError.textContent = "";
    inviteInput.removeAttribute("aria-invalid");
    inviteInput.setAttribute("aria-describedby", "invite-input-hint");
  }

  function showInvitePasteError(message: string): void {
    invitePasteError.textContent = message;
    inviteInput.setAttribute("aria-invalid", "true");
    inviteInput.setAttribute(
      "aria-describedby",
      "invite-input-hint invite-paste-error"
    );
  }

  function setDerivingState(deriving: boolean): void {
    isDeriving = deriving;
    unlockSubmitBtn.disabled = deriving;
    useDifferentInviteBtn.disabled = deriving;
    passphraseInput.readOnly = deriving;
    if (deriving) {
      unlockSubmitBtn.innerHTML = `${SPINNER_SVG}<span>Deriving keys…</span>`;
    } else {
      unlockSubmitBtn.textContent = "Unlock Stream";
    }
  }

  function setHudVisible(visible: boolean): void {
    hudVisible = visible;
    hudToggleBtn.setAttribute("aria-pressed", String(visible));
    swarmHudSlot.hidden = !visible;
  }

  function showLanding(opts?: { malformedHash?: boolean }): void {
    if (unlockDialog.open) {
      unlockDialog.close("landing");
    }
    playerStage.hidden = true;
    landingView.hidden = false;
    malformedNotice.hidden = !opts?.malformedHash;
  }

  function openUnlockModal(fragment: string): void {
    activeFragment = fragment;
    playerStage.hidden = true;
    landingView.hidden = false;
    malformedNotice.hidden = true;
    clearInvitePasteError();
    clearUnlockError();
    setDerivingState(false);
    setPassphraseVisible(false);
    passphraseInput.value = "";

    if (!unlockDialog.open) {
      unlockDialog.showModal();
    }
    passphraseInput.focus();
  }

  function showPlayerStage(): void {
    setDerivingState(false);
    setPassphraseVisible(false);
    passphraseInput.value = "";
    clearUnlockError();
    if (unlockDialog.open) {
      unlockDialog.close("unlocked");
    }
    landingView.hidden = true;
    playerStage.hidden = false;
  }

  function setPlayerStatus(message: string): void {
    playerStatus.textContent = message;
  }

  inviteInput.addEventListener("input", () => {
    if (invitePasteError.textContent) {
      clearInvitePasteError();
    }
  });

  invitePasteForm.addEventListener("submit", (event) => {
    event.preventDefault();
    const result = normalizePastedInvite(inviteInput.value);
    if (!result.ok) {
      showInvitePasteError(result.error);
      inviteInput.focus();
      return;
    }

    clearInvitePasteError();
    inviteInput.value = "";

    const targetHash = `#${result.fragment}`;
    if (window.location.hash !== targetHash) {
      window.history.replaceState(null, "", targetHash);
    }

    openUnlockModal(result.fragment);
  });

  togglePassphraseBtn.addEventListener("click", () => {
    const nextVisible = passphraseInput.type === "password";
    setPassphraseVisible(nextVisible);
    passphraseInput.focus();
  });

  unlockForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isDeriving || !activeFragment) {
      return;
    }

    const passphrase = passphraseInput.value;
    if (!passphrase) {
      showUnlockError("Please enter the stream passphrase.");
      passphraseInput.focus();
      return;
    }

    clearUnlockError();
    setDerivingState(true);

    try {
      await options.onUnlock(activeFragment, passphrase);
    } catch (err) {
      setDerivingState(false);
      setPassphraseVisible(false);
      passphraseInput.value = "";

      if (err instanceof DecryptionError) {
        showUnlockError("Invalid passphrase or corrupted invite link.");
      } else if (err instanceof InvalidFragmentError) {
        showUnlockError("The invite link appears malformed or incomplete.");
      } else {
        showUnlockError("Unable to unlock stream in this browser environment.");
      }
      passphraseInput.focus();
    }
  });

  useDifferentInviteBtn.addEventListener("click", () => {
    if (isDeriving) {
      return;
    }
    activeFragment = null;
    passphraseInput.value = "";
    setPassphraseVisible(false);
    clearUnlockError();
    if (unlockDialog.open) {
      unlockDialog.close("different-invite");
    }
    options.onUseDifferentInvite?.();
    showLanding({ malformedHash: false });
    inviteInput.focus();
  });

  unlockDialog.addEventListener("cancel", (event) => {
    if (isDeriving) {
      event.preventDefault();
    }
  });

  unlockDialog.addEventListener("close", () => {
    const returnVal = unlockDialog.returnValue;
    unlockDialog.returnValue = "";
    passphraseInput.value = "";
    setPassphraseVisible(false);
    clearUnlockError();
    setDerivingState(false);

    if (returnVal !== "unlocked" && returnVal !== "landing") {
      showLanding({ malformedHash: false });
    }
  });

  hudToggleBtn.addEventListener("click", () => {
    setHudVisible(!hudVisible);
  });

  lockStreamBtn.addEventListener("click", () => {
    options.onLock();
    setHudVisible(false);
    setPlayerStatus("Locked");
    if (activeFragment) {
      openUnlockModal(activeFragment);
    } else {
      showLanding({ malformedHash: false });
    }
  });

  return {
    showLanding,
    openUnlockModal,
    showPlayerStage,
    setPlayerStatus,
    getVideoElement: () => streamVideo,
    getSwarmHudSlot: () => swarmHudSlot,
    getSwarmDrawerSlot: () => swarmDrawerSlot,
    setHudVisible,
    getActiveFragment: () => activeFragment,
  };
}
