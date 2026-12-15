package crypto

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"runtime"
	"strings"
	"unicode/utf8"

	"golang.org/x/crypto/hkdf"
	"golang.org/x/crypto/pbkdf2"
)

const (
	// Version is the StreamPeer invite binary protocol version.
	Version byte = 0x01

	// SaltSize is the length of the per-session CSPRNG salt in bytes.
	SaltSize = 16

	// IVSize is the length of the AES-256-GCM nonce in bytes.
	IVSize = 12

	// GCMTagSize is the AES-GCM authentication tag size in bytes.
	GCMTagSize = 16

	// MinPayloadSize is the minimum valid raw invite payload length
	// (1 byte version + 16 byte salt + 12 byte iv + 16 byte GCM tag).
	MinPayloadSize = 1 + SaltSize + IVSize + GCMTagSize

	// PBKDF2Iterations is the iteration count for PBKDF2-HMAC-SHA256.
	PBKDF2Iterations = 310000

	// MasterKeySize is the length of the derived PBKDF2 master key in bytes.
	MasterKeySize = 32

	// InviteKeySize is the length of the AES-256-GCM invite encryption key in bytes.
	InviteKeySize = 32

	// HLSMediaKeySize is the length of the AES-128 HLS segment encryption key in bytes.
	HLSMediaKeySize = 16

	// SwarmIDByteSize is the raw byte length of the derived swarm ID (64 lowercase hex chars).
	SwarmIDByteSize = 32

	infoInviteKey   = "streampeer-v1-invite"
	infoHLSMediaKey = "streampeer-v1-hls-aes128"
	infoSwarmID     = "streampeer-v1-swarm-id"
)

var (
	// ErrInvalidFragment indicates a malformed or unsupported invite fragment.
	ErrInvalidFragment = errors.New("invalid invite fragment")

	// ErrDecryptionFailed indicates AES-GCM authentication failure (wrong passphrase or tampered payload).
	ErrDecryptionFailed = errors.New("decryption failed: invalid passphrase or corrupted invite")

	// ErrInvalidSalt indicates a salt that is not SaltSize bytes.
	ErrInvalidSalt = errors.New("salt must be 16 bytes")

	// ErrInvalidIV indicates an IV/nonce that is not IVSize bytes.
	ErrInvalidIV = errors.New("iv must be 12 bytes")

	// ErrEmptyURL indicates an empty origin URL was provided for encryption.
	ErrEmptyURL = errors.New("origin URL must not be empty")
)

// Zeroize overwrites a sensitive byte slice with zeros and keeps it live
// across the clear to prevent dead-store elimination.
func Zeroize(b []byte) {
	clear(b)
	runtime.KeepAlive(b)
}

// DerivedKeys holds all domain-separated cryptographic material derived from
// a passphrase and session salt.
type DerivedKeys struct {
	InviteKey   []byte // 32 bytes (AES-256-GCM)
	HLSMediaKey []byte // 16 bytes (HLS AES-128)
	SwarmID     string // 64 lowercase hex characters (32 raw bytes)
}

// Zeroize wipes all secret key buffers held by k.
func (k *DerivedKeys) Zeroize() {
	if k == nil {
		return
	}
	Zeroize(k.InviteKey)
	Zeroize(k.HLSMediaKey)
	k.SwarmID = ""
}

// DecryptedInvite holds the decrypted origin URL and all derived session keys.
type DecryptedInvite struct {
	OriginURL      string
	Salt           []byte
	Keys           DerivedKeys
	ManifestPubKey []byte // 32-byte Ed25519 public key for v2/v3 invites (nil for v1)
}

// Zeroize wipes sensitive buffers held by d.
func (d *DecryptedInvite) Zeroize() {
	if d == nil {
		return
	}
	d.Keys.Zeroize()
	Zeroize(d.Salt)
	d.OriginURL = ""
}

// GenerateSalt returns a cryptographically secure random 16-byte salt.
func GenerateSalt() ([]byte, error) {
	salt := make([]byte, SaltSize)
	if _, err := io.ReadFull(rand.Reader, salt); err != nil {
		return nil, fmt.Errorf("generate salt: %w", err)
	}
	return salt, nil
}

// GenerateIV returns a cryptographically secure random 12-byte AES-GCM nonce.
func GenerateIV() ([]byte, error) {
	iv := make([]byte, IVSize)
	if _, err := io.ReadFull(rand.Reader, iv); err != nil {
		return nil, fmt.Errorf("generate iv: %w", err)
	}
	return iv, nil
}

// DeriveKeys derives the invite-key, hls-media-key, and swarm-id from a UTF-8
// passphrase and 16-byte salt using PBKDF2-HMAC-SHA256 + HKDF-SHA256.
func DeriveKeys(passphrase string, salt []byte) (DerivedKeys, error) {
	if len(salt) != SaltSize {
		return DerivedKeys{}, ErrInvalidSalt
	}

	passBytes := []byte(passphrase)
	defer Zeroize(passBytes)

	masterKey := pbkdf2.Key(passBytes, salt, PBKDF2Iterations, MasterKeySize, sha256.New)
	defer Zeroize(masterKey)

	inviteKey, err := hkdfExpand(masterKey, salt, infoInviteKey, InviteKeySize)
	if err != nil {
		return DerivedKeys{}, err
	}

	hlsMediaKey, err := hkdfExpand(masterKey, salt, infoHLSMediaKey, HLSMediaKeySize)
	if err != nil {
		Zeroize(inviteKey)
		return DerivedKeys{}, err
	}

	swarmIDBytes, err := hkdfExpand(masterKey, salt, infoSwarmID, SwarmIDByteSize)
	if err != nil {
		Zeroize(inviteKey)
		Zeroize(hlsMediaKey)
		return DerivedKeys{}, err
	}
	defer Zeroize(swarmIDBytes)

	return DerivedKeys{
		InviteKey:   inviteKey,
		HLSMediaKey: hlsMediaKey,
		SwarmID:     hex.EncodeToString(swarmIDBytes),
	}, nil
}

func hkdfExpand(ikm, salt []byte, info string, length int) ([]byte, error) {
	r := hkdf.New(sha256.New, ikm, salt, []byte(info))
	out := make([]byte, length)
	if _, err := io.ReadFull(r, out); err != nil {
		return nil, fmt.Errorf("hkdf(%s): %w", info, err)
	}
	return out, nil
}

// EncryptInvite encrypts originURL with a fresh random IV using the provided
// passphrase and session salt, returning the unpadded Base64URL fragment string
// (without a leading '#').
func EncryptInvite(passphrase string, salt []byte, originURL string) (string, DerivedKeys, error) {
	iv, err := GenerateIV()
	if err != nil {
		return "", DerivedKeys{}, err
	}
	return EncryptInviteWithIV(passphrase, salt, iv, originURL)
}

// EncryptInviteWithIV encrypts originURL using an explicit salt and IV.
// Intended for deterministic cross-language test vectors; production callers
// should use EncryptInvite.
func EncryptInviteWithIV(passphrase string, salt, iv []byte, originURL string) (string, DerivedKeys, error) {
	if len(salt) != SaltSize {
		return "", DerivedKeys{}, ErrInvalidSalt
	}
	if len(iv) != IVSize {
		return "", DerivedKeys{}, ErrInvalidIV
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

	originBytes := []byte(originURL)
	defer Zeroize(originBytes)
	ciphertext := gcm.Seal(nil, iv, originBytes, nil)

	payload := make([]byte, 0, 1+SaltSize+IVSize+len(ciphertext))
	payload = append(payload, Version)
	payload = append(payload, salt...)
	payload = append(payload, iv...)
	payload = append(payload, ciphertext...)

	return base64.RawURLEncoding.EncodeToString(payload), keys, nil
}

// DecryptInvite parses an unpadded Base64URL fragment (with or without a leading '#'),
// derives the session keys from passphrase, and decrypts the origin URL.
func DecryptInvite(passphrase, fragment string) (DecryptedInvite, error) {
	clean := strings.TrimSpace(fragment)
	clean = strings.TrimPrefix(clean, "#")
	if clean == "" || strings.Contains(clean, "=") {
		return DecryptedInvite{}, ErrInvalidFragment
	}

	raw, err := base64.RawURLEncoding.DecodeString(clean)
	if err != nil || len(raw) < MinPayloadSize {
		return DecryptedInvite{}, ErrInvalidFragment
	}

	version := raw[0]
	if version != Version && version != VersionV2 && version != VersionV3 {
		return DecryptedInvite{}, ErrInvalidFragment
	}

	salt := make([]byte, SaltSize)
	copy(salt, raw[1:1+SaltSize])

	iv := raw[1+SaltSize : 1+SaltSize+IVSize]
	var manifestPubKey []byte
	var aad []byte
	var ciphertext []byte
	if version == VersionV2 || version == VersionV3 {
		if len(raw) < MinPayloadSizeV3 {
			return DecryptedInvite{}, ErrInvalidFragment
		}
		manifestPubKey = make([]byte, Ed25519PubKeySize)
		copy(manifestPubKey, raw[1+SaltSize+IVSize:HeaderSizeV3])
		ciphertext = raw[HeaderSizeV3:]
		if version == VersionV3 {
			aad = raw[:HeaderSizeV3]
		}
	} else {
		ciphertext = raw[1+SaltSize+IVSize:]
	}

	keys, err := DeriveKeys(passphrase, salt)
	if err != nil {
		return DecryptedInvite{}, err
	}

	block, err := aes.NewCipher(keys.InviteKey)
	if err != nil {
		keys.Zeroize()
		return DecryptedInvite{}, ErrDecryptionFailed
	}
	gcm, err := cipher.NewGCM(block)
	if err != nil {
		keys.Zeroize()
		return DecryptedInvite{}, ErrDecryptionFailed
	}

	plaintext, err := gcm.Open(nil, iv, ciphertext, aad)
	if err != nil {
		keys.Zeroize()
		Zeroize(plaintext)
		return DecryptedInvite{}, ErrDecryptionFailed
	}
	defer Zeroize(plaintext)

	if len(plaintext) == 0 || !utf8.Valid(plaintext) {
		keys.Zeroize()
		return DecryptedInvite{}, ErrDecryptionFailed
	}

	return DecryptedInvite{
		OriginURL:      string(plaintext),
		Salt:           salt,
		Keys:           keys,
		ManifestPubKey: manifestPubKey,
	}, nil
}
