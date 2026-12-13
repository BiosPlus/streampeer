import {
  InvalidFragmentError,
  extractFragmentString,
  parseInviteFragment,
} from "../crypto";

export type LocationHashState =
  | { status: "valid"; fragment: string }
  | { status: "empty" }
  | { status: "malformed" };

export type PastedInviteResult =
  | { ok: true; fragment: string }
  | { ok: false; error: string };

/**
 * Inspects a URL hash string (e.g. `window.location.hash`) and classifies it as
 * empty, structurally valid, or malformed.
 */
export function inspectLocationHash(hash: string): LocationHashState {
  const trimmed = hash.trim();
  if (!trimmed || trimmed === "#") {
    return { status: "empty" };
  }

  try {
    const fragment = extractFragmentString(trimmed);
    parseInviteFragment(fragment);
    return { status: "valid", fragment };
  } catch {
    return { status: "malformed" };
  }
}

/**
 * Validates and normalizes pasted invite input (`https://.../#...`, `#fragment`,
 * or bare `fragment`) into a canonical fragment string.
 */
export function normalizePastedInvite(input: string): PastedInviteResult {
  const trimmed = input.trim();
  if (!trimmed) {
    return {
      ok: false,
      error: "Please paste a StreamPeer invite URL or #fragment.",
    };
  }

  try {
    const fragment = extractFragmentString(trimmed);
    parseInviteFragment(fragment);
    return { ok: true, fragment };
  } catch (err) {
    if (err instanceof InvalidFragmentError) {
      return {
        ok: false,
        error:
          "Invalid invite link or fragment. Paste the full URL (https://.../#...) or #fragment.",
      };
    }
    return {
      ok: false,
      error: "Unable to parse invite link.",
    };
  }
}
