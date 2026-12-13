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
	// VersionV2 is the StreamPeer invite protocol version that embeds a 32-byte
	// Ed25519 public key for authenticating P2P-gossiped .m3u8 manifests.
	VersionV2 byte = 0x02

	// Ed25519PubKeySize is the length of a raw Ed25519 public key in bytes.
	Ed25519PubKeySize = ed25519.PublicKeySize

	// MinPayloadSizeV2 is 1B version + 16B salt + 12B iv + 32B pubKey + 16B GCM tag.
	MinPayloadSizeV2 = 1 + SaltSize + IVSize + Ed25519PubKeySize + GCMTagSize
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

// EncryptInviteV2 encrypts originURL with a fresh random IV and embeds the
// 32-byte Ed25519 manifest public key in a v2 invite fragment.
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

// EncryptInviteV2WithIV encrypts a v2 invite with explicit salt and IV (for
// deterministic cross-language test vectors).
func EncryptInviteV2WithIV(
	passphrase string,
	salt, iv []byte,
	manifestPubKey ed25519.PublicKey,
	originURL string,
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
		return "", DerivedKeys{}, fmt.Errorf("aes cipher: %w", err)
	}
	gcm, err := cipher.NewGCM(block)
	if err != nil {
		return "", DerivedKeys{}, fmt.Errorf("aes-gcm: %w", err)
	}

	ciphertext := gcm.Seal(nil, iv, []byte(originURL), nil)

	payload := make([]byte, 0, 1+SaltSize+IVSize+Ed25519PubKeySize+len(ciphertext))
	payload = append(payload, VersionV2)
	payload = append(payload, salt...)
	payload = append(payload, iv...)
	payload = append(payload, manifestPubKey...)
	payload = append(payload, ciphertext...)

	return base64.RawURLEncoding.EncodeToString(payload), keys, nil
}
