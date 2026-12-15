package crypto

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"strings"
)

const (
	// VersionV2 is the legacy signed StreamPeer invite protocol version that embeds
	// a 32-byte Ed25519 public key without AAD header authentication.
	//
	// Deprecated: Invite v2 leaves the 61-byte header unauthenticated. Broadcasters
	// must emit VersionV3 (0x03). Retained for backwards-compatible decryption only.
	VersionV2 byte = 0x02

	// VersionV3 is the StreamPeer invite protocol version that embeds a 32-byte
	// Ed25519 public key and authenticates the entire 61-byte header via AES-GCM AAD.
	VersionV3 byte = 0x03

	// Ed25519PubKeySize is the length of a raw Ed25519 public key in bytes.
	Ed25519PubKeySize = ed25519.PublicKeySize

	// HeaderSizeV3 is the 61-byte authenticated header length for v2/v3 invites
	// (1B version + 16B salt + 12B iv + 32B pubKey).
	HeaderSizeV3 = 1 + SaltSize + IVSize + Ed25519PubKeySize

	// MinPayloadSizeV2 is 1B version + 16B salt + 12B iv + 32B pubKey + 16B GCM tag.
	MinPayloadSizeV2 = HeaderSizeV3 + GCMTagSize

	// MinPayloadSizeV3 is 1B version + 16B salt + 12B iv + 32B pubKey + 16B GCM tag.
	MinPayloadSizeV3 = HeaderSizeV3 + GCMTagSize
)

// ErrInvalidPublicKey indicates an Ed25519 public key that is not 32 bytes.
var ErrInvalidPublicKey = errors.New("ed25519 public key must be 32 bytes")

// GenerateManifestSigner creates an ephemeral Ed25519 keypair for signing
// stream.m3u8 manifests in RAM.
func GenerateManifestSigner() (ed25519.PublicKey, ed25519.PrivateKey, error) {
	pub, priv, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		return nil, nil, fmt.Errorf("generate ed25519 keypair: %w", err)
	}
	return pub, priv, nil
}

// SignManifest signs raw manifest bytes with Ed25519 and returns an unpadded
// Base64URL-encoded 64-byte signature.
func SignManifest(privKey ed25519.PrivateKey, manifestBytes []byte) string {
	sig := ed25519.Sign(privKey, manifestBytes)
	return base64.RawURLEncoding.EncodeToString(sig)
}

// VerifyManifest verifies an unpadded Base64URL-encoded Ed25519 signature
// over manifestBytes.
func VerifyManifest(pubKey ed25519.PublicKey, manifestBytes []byte, sigBase64URL string) bool {
	if len(pubKey) != Ed25519PubKeySize {
		return false
	}
	clean := strings.TrimSpace(sigBase64URL)
	if clean == "" || strings.Contains(clean, "=") {
		return false
	}
	sig, err := base64.RawURLEncoding.DecodeString(clean)
	if err != nil || len(sig) != ed25519.SignatureSize {
		return false
	}
	return ed25519.Verify(pubKey, manifestBytes, sig)
}

// EncryptInviteV3 encrypts originURL with a fresh random IV, embeds the 32-byte
// Ed25519 manifest public key, and binds the 61-byte header via AES-GCM AAD.
func EncryptInviteV3(
	passphrase string,
	salt []byte,
	manifestPubKey ed25519.PublicKey,
	originURL string,
) (string, DerivedKeys, error) {
	iv, err := GenerateIV()
	if err != nil {
		return "", DerivedKeys{}, err
	}
	return EncryptInviteV3WithIV(passphrase, salt, iv, manifestPubKey, originURL)
}

// EncryptInviteV3WithIV encrypts a v3 invite with explicit salt and IV (for
// deterministic cross-language test vectors), authenticating the 61-byte header
// via AES-256-GCM AAD.
func EncryptInviteV3WithIV(
	passphrase string,
	salt, iv []byte,
	manifestPubKey ed25519.PublicKey,
	originURL string,
) (string, DerivedKeys, error) {
	return encryptSignedInviteWithIV(VersionV3, passphrase, salt, iv, manifestPubKey, originURL, true)
}

// EncryptInviteV2 encrypts originURL with a fresh random IV and embeds the
// 32-byte Ed25519 manifest public key in a legacy v2 invite fragment.
//
// Deprecated: Use EncryptInviteV3 so the header and manifest public key are
// authenticated by AES-GCM AAD.
func EncryptInviteV2(
	passphrase string,
	salt []byte,
	manifestPubKey ed25519.PublicKey,
	originURL string,
) (string, DerivedKeys, error) {
	iv, err := GenerateIV()
	if err != nil {
		return "", DerivedKeys{}, err
	}
	return EncryptInviteV2WithIV(passphrase, salt, iv, manifestPubKey, originURL)
}

// EncryptInviteV2WithIV encrypts a legacy v2 invite with explicit salt and IV.
//
// Deprecated: Use EncryptInviteV3WithIV instead.
func EncryptInviteV2WithIV(
	passphrase string,
	salt, iv []byte,
	manifestPubKey ed25519.PublicKey,
	originURL string,
) (string, DerivedKeys, error) {
	return encryptSignedInviteWithIV(VersionV2, passphrase, salt, iv, manifestPubKey, originURL, false)
}

func encryptSignedInviteWithIV(
	version byte,
	passphrase string,
	salt, iv []byte,
	manifestPubKey ed25519.PublicKey,
	originURL string,
	bindAAD bool,
) (string, DerivedKeys, error) {
	if len(salt) != SaltSize {
		return "", DerivedKeys{}, ErrInvalidSalt
	}
	if len(iv) != IVSize {
		return "", DerivedKeys{}, ErrInvalidIV
	}
	if len(manifestPubKey) != Ed25519PubKeySize {
		return "", DerivedKeys{}, ErrInvalidPublicKey
	}
	if originURL == "" {
		return "", DerivedKeys{}, ErrEmptyURL
	}

	keys, err := DeriveKeys(passphrase, salt)
	if err != nil {
		return "", DerivedKeys{}, err
	}

	block, err := aes.NewCipher(keys.InviteKey)
	if err != nil {
		keys.Zeroize()
		return "", DerivedKeys{}, fmt.Errorf("aes cipher: %w", err)
	}
	gcm, err := cipher.NewGCM(block)
	if err != nil {
		keys.Zeroize()
		return "", DerivedKeys{}, fmt.Errorf("aes-gcm: %w", err)
	}

	header := make([]byte, 0, HeaderSizeV3)
	header = append(header, version)
	header = append(header, salt...)
	header = append(header, iv...)
	header = append(header, manifestPubKey...)

	var aad []byte
	if bindAAD {
		aad = header
	}
	originBytes := []byte(originURL)
	defer Zeroize(originBytes)
	ciphertext := gcm.Seal(nil, iv, originBytes, aad)

	payload := make([]byte, 0, len(header)+len(ciphertext))
	payload = append(payload, header...)
	payload = append(payload, ciphertext...)

	return base64.RawURLEncoding.EncodeToString(payload), keys, nil
}
