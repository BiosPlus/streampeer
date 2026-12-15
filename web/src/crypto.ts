/**
 * StreamPeer v1 Cryptographic Module (WebCrypto API)
 *
 * Implements docs/CRYPTO_SPEC.md bit-for-bit identically to host/internal/crypto/crypto.go.
 * All key material and decrypted URLs remain strictly in memory — never persisted or logged.
 */

export const CRYPTO_VERSION = 0x01;
/**
 * @deprecated Invite v2 leaves the 61-byte header unauthenticated.
 * Broadcasters must emit CRYPTO_VERSION_V3 (0x03). Retained for backwards-compatible decryption only.
 */
export const CRYPTO_VERSION_V2 = 0x02;
export const CRYPTO_VERSION_V3 = 0x03;
export const SALT_SIZE = 16;
export const IV_SIZE = 12;
export const ED25519_PUBKEY_SIZE = 32;
export const GCM_TAG_SIZE = 16;
export const HEADER_SIZE_V3 = 1 + SALT_SIZE + IV_SIZE + ED25519_PUBKEY_SIZE;
export const MIN_PAYLOAD_SIZE = 1 + SALT_SIZE + IV_SIZE + GCM_TAG_SIZE;
export const MIN_PAYLOAD_SIZE_V2 = HEADER_SIZE_V3 + GCM_TAG_SIZE;
export const MIN_PAYLOAD_SIZE_V3 = HEADER_SIZE_V3 + GCM_TAG_SIZE;
export const PBKDF2_ITERATIONS = 310_000;
export const MASTER_KEY_SIZE = 32;
export const INVITE_KEY_SIZE = 32;
export const HLS_MEDIA_KEY_SIZE = 16;
export const SWARM_ID_BYTE_SIZE = 32;

const INFO_INVITE_KEY = "streampeer-v1-invite";
const INFO_HLS_MEDIA_KEY = "streampeer-v1-hls-aes128";
const INFO_SWARM_ID = "streampeer-v1-swarm-id";

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8", { fatal: true });

export interface DerivedKeys {
  /** 32-byte AES-256-GCM key for invite encryption/decryption */
  inviteKey: Uint8Array<ArrayBuffer>;
  /** 16-byte raw AES-128 key for HLS #EXT-X-KEY segment decryption */
  hlsMediaKey: Uint8Array<ArrayBuffer>;
  /** 64-char lowercase hex string (32 raw bytes) for p2p-media-loader v5 swarmId */
  swarmId: string;
}

export interface ParsedInviteFragment {
  version: number;
  salt: Uint8Array<ArrayBuffer>;
  iv: Uint8Array<ArrayBuffer>;
  manifestPubKey?: Uint8Array<ArrayBuffer>;
  aad?: Uint8Array<ArrayBuffer>;
  ciphertext: Uint8Array<ArrayBuffer>;
}

export interface DecryptedInvite {
  originUrl: string;
  salt: Uint8Array<ArrayBuffer>;
  keys: DerivedKeys;
  /** 32-byte Ed25519 public key for authenticating .m3u8 manifests (v2/v3 invites). */
  manifestPubKey?: Uint8Array<ArrayBuffer>;
}

export class InvalidFragmentError extends Error {
  constructor(message = "Invalid or malformed invite link.") {
    super(message);
    this.name = "InvalidFragmentError";
  }
}

export class DecryptionError extends Error {
  constructor(message = "Invalid passphrase or malformed invite link.") {
    super(message);
    this.name = "DecryptionError";
  }
}

function getSubtle(): SubtleCrypto {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) {
    throw new Error("WebCrypto SubtleCrypto is unavailable in this environment.");
  }
  return subtle;
}

export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i]!.toString(16).padStart(2, "0");
  }
  return out;
}

export function hexToBytes(hex: string): Uint8Array<ArrayBuffer> {
  if (hex.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hex)) {
    throw new Error("Invalid hex string");
  }
  const buf = new ArrayBuffer(hex.length / 2);
  const out = new Uint8Array(buf);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

export function encodeBase64Url(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i++) {
    binary += String.fromCharCode(bytes[i]!);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function decodeBase64Url(input: string): Uint8Array<ArrayBuffer> {
  if (!input || !/^[A-Za-z0-9_-]+$/.test(input)) {
    throw new InvalidFragmentError();
  }
  const padLen = (4 - (input.length % 4)) % 4;
  if (padLen === 3) {
    throw new InvalidFragmentError();
  }
  const base64 = input.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat(padLen);
  let binary: string;
  try {
    binary = atob(base64);
  } catch {
    throw new InvalidFragmentError();
  }
  const buf = new ArrayBuffer(binary.length);
  const out = new Uint8Array(buf);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/**
 * Extracts and validates the binary structure of an invite fragment.
 * Accepts either a raw fragment (`abc...`), `#abc...`, or a full URL (`https://.../#abc...`).
 */
export function extractFragmentString(rawInput: string): string {
  const trimmed = rawInput.trim();
  if (!trimmed) {
    throw new InvalidFragmentError();
  }
  const hashIdx = trimmed.indexOf("#");
  const fragment = hashIdx >= 0 ? trimmed.slice(hashIdx + 1) : trimmed;
  if (!fragment) {
    throw new InvalidFragmentError();
  }
  return fragment;
}

export function parseInviteFragment(rawInput: string): ParsedInviteFragment {
  const fragment = extractFragmentString(rawInput);
  const raw = decodeBase64Url(fragment);

  if (raw.length < MIN_PAYLOAD_SIZE) {
    throw new InvalidFragmentError();
  }

  const version = raw[0]!;
  if (
    version !== CRYPTO_VERSION &&
    version !== CRYPTO_VERSION_V2 &&
    version !== CRYPTO_VERSION_V3
  ) {
    throw new InvalidFragmentError();
  }

  const saltBuf = new ArrayBuffer(SALT_SIZE);
  const salt = new Uint8Array(saltBuf);
  salt.set(raw.subarray(1, 1 + SALT_SIZE));

  const ivBuf = new ArrayBuffer(IV_SIZE);
  const iv = new Uint8Array(ivBuf);
  iv.set(raw.subarray(1 + SALT_SIZE, 1 + SALT_SIZE + IV_SIZE));

  let manifestPubKey: Uint8Array<ArrayBuffer> | undefined;
  let aad: Uint8Array<ArrayBuffer> | undefined;
  let ctOffset = 1 + SALT_SIZE + IV_SIZE;

  if (version === CRYPTO_VERSION_V2 || version === CRYPTO_VERSION_V3) {
    if (raw.length < MIN_PAYLOAD_SIZE_V3) {
      throw new InvalidFragmentError();
    }
    const pubBuf = new ArrayBuffer(ED25519_PUBKEY_SIZE);
    manifestPubKey = new Uint8Array(pubBuf);
    manifestPubKey.set(raw.subarray(ctOffset, ctOffset + ED25519_PUBKEY_SIZE));
    ctOffset = HEADER_SIZE_V3;
    if (version === CRYPTO_VERSION_V3) {
      aad = toArrayBufferCopy(raw.subarray(0, HEADER_SIZE_V3));
    }
  }

  const ctSlice = raw.subarray(ctOffset);
  const ctBuf = new ArrayBuffer(ctSlice.length);
  const ciphertext = new Uint8Array(ctBuf);
  ciphertext.set(ctSlice);

  return { version, salt, iv, manifestPubKey, aad, ciphertext };
}

function toArrayBufferCopy(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  const buf = new ArrayBuffer(bytes.byteLength);
  const copy = new Uint8Array(buf);
  copy.set(bytes);
  return copy;
}

async function hkdfDeriveBytes(
  hkdfKey: CryptoKey,
  salt: Uint8Array<ArrayBuffer>,
  info: string,
  lengthBytes: number
): Promise<Uint8Array<ArrayBuffer>> {
  const subtle = getSubtle();
  const infoBytes = toArrayBufferCopy(textEncoder.encode(info));
  const bits = await subtle.deriveBits(
    {
      name: "HKDF",
      hash: "SHA-256",
      salt,
      info: infoBytes,
    },
    hkdfKey,
    lengthBytes * 8
  );
  return new Uint8Array(bits);
}

/**
 * Derives invite-key (32B), hls-media-key (16B), and swarm-id (64-char hex)
 * from a UTF-8 passphrase and 16-byte salt.
 */
export async function deriveKeys(
  passphrase: string,
  saltInput: Uint8Array
): Promise<DerivedKeys> {
  if (saltInput.byteLength !== SALT_SIZE) {
    throw new Error("Salt must be exactly 16 bytes.");
  }

  const subtle = getSubtle();
  const salt = toArrayBufferCopy(saltInput);
  const passwordBytes = toArrayBufferCopy(textEncoder.encode(passphrase));

  const pbkdf2Key = await subtle.importKey(
    "raw",
    passwordBytes,
    "PBKDF2",
    false,
    ["deriveBits"]
  );

  const masterKeyBits = await subtle.deriveBits(
    {
      name: "PBKDF2",
      hash: "SHA-256",
      salt,
      iterations: PBKDF2_ITERATIONS,
    },
    pbkdf2Key,
    MASTER_KEY_SIZE * 8
  );

  const hkdfKey = await subtle.importKey(
    "raw",
    masterKeyBits,
    "HKDF",
    false,
    ["deriveBits"]
  );

  const [inviteKey, hlsMediaKey, swarmIdBytes] = await Promise.all([
    hkdfDeriveBytes(hkdfKey, salt, INFO_INVITE_KEY, INVITE_KEY_SIZE),
    hkdfDeriveBytes(hkdfKey, salt, INFO_HLS_MEDIA_KEY, HLS_MEDIA_KEY_SIZE),
    hkdfDeriveBytes(hkdfKey, salt, INFO_SWARM_ID, SWARM_ID_BYTE_SIZE),
  ]);

  return {
    inviteKey,
    hlsMediaKey,
    swarmId: bytesToHex(swarmIdBytes),
  };
}

async function aesGcmEncrypt(
  inviteKey: Uint8Array<ArrayBuffer>,
  iv: Uint8Array<ArrayBuffer>,
  plaintext: Uint8Array<ArrayBuffer>,
  aad?: Uint8Array<ArrayBuffer>
): Promise<Uint8Array<ArrayBuffer>> {
  const subtle = getSubtle();
  const aesKey = await subtle.importKey(
    "raw",
    inviteKey,
    { name: "AES-GCM" },
    false,
    ["encrypt"]
  );
  const params: AesGcmParams = aad
    ? { name: "AES-GCM", iv, additionalData: aad, tagLength: GCM_TAG_SIZE * 8 }
    : { name: "AES-GCM", iv, tagLength: GCM_TAG_SIZE * 8 };
  const encryptedBuf = await subtle.encrypt(params, aesKey, plaintext);
  return new Uint8Array(encryptedBuf);
}

/**
 * Encrypts an origin .m3u8 URL as Invite v1 using an explicit salt and IV (for deterministic test vectors).
 */
export async function encryptInviteWithIV(
  passphrase: string,
  saltInput: Uint8Array,
  ivInput: Uint8Array,
  originUrl: string
): Promise<{ fragment: string; keys: DerivedKeys }> {
  if (saltInput.byteLength !== SALT_SIZE) {
    throw new Error("Salt must be exactly 16 bytes.");
  }
  if (ivInput.byteLength !== IV_SIZE) {
    throw new Error("IV must be exactly 12 bytes.");
  }
  if (!originUrl) {
    throw new Error("Origin URL must not be empty.");
  }

  const salt = toArrayBufferCopy(saltInput);
  const iv = toArrayBufferCopy(ivInput);
  const keys = await deriveKeys(passphrase, salt);
  const plaintext = toArrayBufferCopy(textEncoder.encode(originUrl));
  const ciphertext = await aesGcmEncrypt(keys.inviteKey, iv, plaintext);

  const payload = new Uint8Array(1 + SALT_SIZE + IV_SIZE + ciphertext.byteLength);
  payload[0] = CRYPTO_VERSION;
  payload.set(salt, 1);
  payload.set(iv, 1 + SALT_SIZE);
  payload.set(ciphertext, 1 + SALT_SIZE + IV_SIZE);

  return {
    fragment: encodeBase64Url(payload),
    keys,
  };
}

/**
 * Encrypts an origin .m3u8 URL as Invite v1 with a freshly generated CSPRNG salt and IV.
 */
export async function encryptInvite(
  passphrase: string,
  originUrl: string
): Promise<{ fragment: string; salt: Uint8Array<ArrayBuffer>; keys: DerivedKeys }> {
  const salt = new Uint8Array(new ArrayBuffer(SALT_SIZE));
  const iv = new Uint8Array(new ArrayBuffer(IV_SIZE));
  globalThis.crypto.getRandomValues(salt);
  globalThis.crypto.getRandomValues(iv);

  const { fragment, keys } = await encryptInviteWithIV(passphrase, salt, iv, originUrl);
  return { fragment, salt, keys };
}

/**
 * Encrypts an origin .m3u8 URL as Invite v3 using an explicit salt, IV, and Ed25519
 * public key, binding the entire 61-byte header into AES-256-GCM AAD.
 */
export async function encryptInviteV3WithIV(
  passphrase: string,
  saltInput: Uint8Array,
  ivInput: Uint8Array,
  manifestPubKeyInput: Uint8Array,
  originUrl: string
): Promise<{ fragment: string; keys: DerivedKeys }> {
  if (saltInput.byteLength !== SALT_SIZE) {
    throw new Error("Salt must be exactly 16 bytes.");
  }
  if (ivInput.byteLength !== IV_SIZE) {
    throw new Error("IV must be exactly 12 bytes.");
  }
  if (manifestPubKeyInput.byteLength !== ED25519_PUBKEY_SIZE) {
    throw new Error("Ed25519 public key must be exactly 32 bytes.");
  }
  if (!originUrl) {
    throw new Error("Origin URL must not be empty.");
  }

  const salt = toArrayBufferCopy(saltInput);
  const iv = toArrayBufferCopy(ivInput);
  const manifestPubKey = toArrayBufferCopy(manifestPubKeyInput);
  const keys = await deriveKeys(passphrase, salt);

  const headerBuf = new ArrayBuffer(HEADER_SIZE_V3);
  const header = new Uint8Array(headerBuf);
  header[0] = CRYPTO_VERSION_V3;
  header.set(salt, 1);
  header.set(iv, 1 + SALT_SIZE);
  header.set(manifestPubKey, 1 + SALT_SIZE + IV_SIZE);

  const plaintext = toArrayBufferCopy(textEncoder.encode(originUrl));
  const ciphertext = await aesGcmEncrypt(keys.inviteKey, iv, plaintext, header);

  const payload = new Uint8Array(HEADER_SIZE_V3 + ciphertext.byteLength);
  payload.set(header, 0);
  payload.set(ciphertext, HEADER_SIZE_V3);

  return {
    fragment: encodeBase64Url(payload),
    keys,
  };
}

/**
 * Encrypts an origin .m3u8 URL as Invite v3 with a freshly generated CSPRNG salt and IV,
 * authenticating the 61-byte header (including manifestPubKey) via AES-256-GCM AAD.
 */
export async function encryptInviteV3(
  passphrase: string,
  manifestPubKeyInput: Uint8Array,
  originUrl: string
): Promise<{ fragment: string; salt: Uint8Array<ArrayBuffer>; keys: DerivedKeys }> {
  const salt = new Uint8Array(new ArrayBuffer(SALT_SIZE));
  const iv = new Uint8Array(new ArrayBuffer(IV_SIZE));
  globalThis.crypto.getRandomValues(salt);
  globalThis.crypto.getRandomValues(iv);

  const { fragment, keys } = await encryptInviteV3WithIV(
    passphrase,
    salt,
    iv,
    manifestPubKeyInput,
    originUrl
  );
  return { fragment, salt, keys };
}

/**
 * Parses an invite fragment (or full invite URL) and decrypts the origin .m3u8 URL.
 * Any AES-GCM authentication failure throws a generic, non-leaky DecryptionError.
 */
export async function decryptInvite(
  passphrase: string,
  rawInput: string
): Promise<DecryptedInvite> {
  const parsed = parseInviteFragment(rawInput);
  const subtle = getSubtle();
  const keys = await deriveKeys(passphrase, parsed.salt);

  const aesKey = await subtle.importKey(
    "raw",
    keys.inviteKey,
    { name: "AES-GCM" },
    false,
    ["decrypt"]
  );

  let plaintextBuf: ArrayBuffer;
  try {
    const decryptParams: AesGcmParams = parsed.aad
      ? {
          name: "AES-GCM",
          iv: parsed.iv,
          additionalData: parsed.aad,
          tagLength: GCM_TAG_SIZE * 8,
        }
      : {
          name: "AES-GCM",
          iv: parsed.iv,
          tagLength: GCM_TAG_SIZE * 8,
        };
    plaintextBuf = await subtle.decrypt(decryptParams, aesKey, parsed.ciphertext);
  } catch {
    throw new DecryptionError();
  }

  let originUrl: string;
  try {
    originUrl = textDecoder.decode(new Uint8Array(plaintextBuf));
  } catch {
    throw new DecryptionError();
  }

  if (!originUrl) {
    throw new DecryptionError();
  }

  return {
    originUrl,
    salt: parsed.salt,
    keys,
    manifestPubKey: parsed.manifestPubKey,
  };
}

/**
 * Verifies an unpadded Base64URL Ed25519 signature over raw UTF-8 manifest text
 * using the 32-byte Ed25519 public key embedded in a v2/v3 invite.
 */
export async function verifyManifestSignature(
  pubKeyInput: Uint8Array,
  manifestText: string,
  sigBase64Url: string
): Promise<boolean> {
  if (pubKeyInput.byteLength !== ED25519_PUBKEY_SIZE || !sigBase64Url) {
    return false;
  }
  let sigBytes: Uint8Array<ArrayBuffer>;
  try {
    sigBytes = decodeBase64Url(sigBase64Url.trim());
  } catch {
    return false;
  }
  if (sigBytes.byteLength !== 64) {
    return false;
  }

  try {
    const subtle = getSubtle();
    const pubKey = toArrayBufferCopy(pubKeyInput);
    const cryptoKey = await subtle.importKey(
      "raw",
      pubKey,
      { name: "Ed25519" },
      false,
      ["verify"]
    );
    const data = toArrayBufferCopy(textEncoder.encode(manifestText));
    return await subtle.verify("Ed25519", cryptoKey, sigBytes, data);
  } catch {
    return false;
  }
}
