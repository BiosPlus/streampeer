import { describe, expect, it } from "vitest";
import { encodeBase64Url } from "../crypto";
import { inspectLocationHash, normalizePastedInvite } from "./inviteState";

// Canonical valid v1 invite fragment from crypto.test.ts
const VALID_FRAGMENT =
  "AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqvteOHNZMVlYlkVCbazymz8BgyWb9BdY1mC87KB4qpc4KKcv5Lha9oyVW8QGfzEYaCnHQGRbD-mDCThi6XWRZ60UA";

describe("inspectLocationHash", () => {
  it("returns valid for a well-formed #fragment", () => {
    expect(inspectLocationHash(`#${VALID_FRAGMENT}`)).toEqual({
      status: "valid",
      fragment: VALID_FRAGMENT,
    });
  });

  it("returns valid when given a bare fragment with surrounding whitespace", () => {
    expect(inspectLocationHash(`  #${VALID_FRAGMENT}  `)).toEqual({
      status: "valid",
      fragment: VALID_FRAGMENT,
    });
  });

  it("returns empty for empty string, bare #, or whitespace", () => {
    expect(inspectLocationHash("")).toEqual({ status: "empty" });
    expect(inspectLocationHash("#")).toEqual({ status: "empty" });
    expect(inspectLocationHash("   ")).toEqual({ status: "empty" });
    expect(inspectLocationHash("  #  ")).toEqual({ status: "empty" });
  });

  it("returns malformed for invalid base64url, truncated payload, padding, or unknown version", () => {
    expect(inspectLocationHash("#not-valid-base64!!!")).toEqual({
      status: "malformed",
    });
    expect(inspectLocationHash(`#${VALID_FRAGMENT}=`)).toEqual({
      status: "malformed",
    });

    const tooShort = encodeBase64Url(new Uint8Array([0x01, 0x02, 0x03]));
    expect(inspectLocationHash(`#${tooShort}`)).toEqual({
      status: "malformed",
    });

    const wrongVersion = new Uint8Array(60);
    wrongVersion[0] = 0x02;
    expect(inspectLocationHash(`#${encodeBase64Url(wrongVersion)}`)).toEqual({
      status: "malformed",
    });
  });
});

describe("normalizePastedInvite", () => {
  it("accepts a full invite URL", () => {
    const res = normalizePastedInvite(
      `https://streampeer.pages.dev/#${VALID_FRAGMENT}`
    );
    expect(res).toEqual({ ok: true, fragment: VALID_FRAGMENT });
  });

  it("accepts a #-prefixed fragment", () => {
    const res = normalizePastedInvite(`#${VALID_FRAGMENT}`);
    expect(res).toEqual({ ok: true, fragment: VALID_FRAGMENT });
  });

  it("accepts a bare fragment with optional whitespace", () => {
    const res = normalizePastedInvite(`  ${VALID_FRAGMENT}\n`);
    expect(res).toEqual({ ok: true, fragment: VALID_FRAGMENT });
  });

  it("rejects empty or whitespace-only input", () => {
    const empty = normalizePastedInvite("");
    expect(empty.ok).toBe(false);

    const spaces = normalizePastedInvite("   ");
    expect(spaces.ok).toBe(false);
  });

  it("rejects a URL missing a fragment or containing a malformed fragment", () => {
    expect(normalizePastedInvite("https://streampeer.pages.dev/").ok).toBe(
      false
    );
    expect(normalizePastedInvite("https://streampeer.pages.dev/#").ok).toBe(
      false
    );
    expect(normalizePastedInvite("https://streampeer.pages.dev/#bad!").ok).toBe(
      false
    );
    expect(normalizePastedInvite(`${VALID_FRAGMENT}=`).ok).toBe(false);
  });
});
