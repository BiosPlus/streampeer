package crypto

import (
	"bytes"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ed25519"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"testing"
)

type cryptoVectorsFile struct {
	Version       int                   `json:"version"`
	KeyDerivation []keyDerivationVector `json:"keyDerivation"`
	InviteV1      []inviteV1Vector      `json:"inviteV1"`
	InviteV3      []inviteV3Vector      `json:"inviteV3"`
	Ed25519       []ed25519Vector       `json:"ed25519"`
}

type keyDerivationVector struct {
	Name           string `json:"name"`
	Passphrase     string `json:"passphrase"`
	SaltHex        string `json:"saltHex"`
	MasterKeyHex   string `json:"masterKeyHex"`
	InviteKeyHex   string `json:"inviteKeyHex"`
	HLSMediaKeyHex string `json:"hlsMediaKeyHex"`
	SwarmID        string `json:"swarmId"`
}

type inviteV1Vector struct {
	Name           string `json:"name"`
	Passphrase     string `json:"passphrase"`
	SaltHex        string `json:"saltHex"`
	IVHex          string `json:"ivHex"`
	OriginURL      string `json:"originUrl"`
	InviteKeyHex   string `json:"inviteKeyHex"`
	HLSMediaKeyHex string `json:"hlsMediaKeyHex"`
	SwarmID        string `json:"swarmId"`
	RawHex         string `json:"rawHex"`
	Fragment       string `json:"fragment"`
}

type inviteV3Vector struct {
	Name              string `json:"name"`
	Passphrase        string `json:"passphrase"`
	SaltHex           string `json:"saltHex"`
	IVHex             string `json:"ivHex"`
	ManifestPubKeyHex string `json:"manifestPubKeyHex"`
	OriginURL         string `json:"originUrl"`
	InviteKeyHex      string `json:"inviteKeyHex"`
	HLSMediaKeyHex    string `json:"hlsMediaKeyHex"`
	SwarmID           string `json:"swarmId"`
	AADHex            string `json:"aadHex"`
	RawHex            string `json:"rawHex"`
	Fragment          string `json:"fragment"`
}

type ed25519Vector struct {
	Name               string `json:"name"`
	SeedHex            string `json:"seedHex"`
	PublicKeyHex       string `json:"publicKeyHex"`
	ManifestText       string `json:"manifestText"`
	SignatureBase64Url string `json:"signatureBase64Url"`
	SignatureHex       string `json:"signatureHex"`
}

func loadCryptoVectors(t *testing.T) cryptoVectorsFile {
	t.Helper()
	path := filepath.Join("..", "..", "..", "docs", "crypto-vectors.json")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	var vecs cryptoVectorsFile
	if err := json.Unmarshal(data, &vecs); err != nil {
		t.Fatalf("parse %s: %v", path, err)
	}
	if len(vecs.KeyDerivation) == 0 || len(vecs.InviteV1) == 0 || len(vecs.InviteV3) == 0 || len(vecs.Ed25519) == 0 {
		t.Fatalf("expected non-empty vector groups in %s", path)
	}
	return vecs
}

func TestKeyDerivationVectors(t *testing.T) {
	vecs := loadCryptoVectors(t)
	for _, tc := range vecs.KeyDerivation {
		t.Run(tc.Name, func(t *testing.T) {
			salt, err := hex.DecodeString(tc.SaltHex)
			if err != nil {
				t.Fatalf("decode salt: %v", err)
			}
			keys, err := DeriveKeys(tc.Passphrase, salt)
			if err != nil {
				t.Fatalf("DeriveKeys: %v", err)
			}
			if got := hex.EncodeToString(keys.InviteKey); got != tc.InviteKeyHex {
				t.Errorf("inviteKey mismatch: got %s, want %s", got, tc.InviteKeyHex)
			}
			if got := hex.EncodeToString(keys.HLSMediaKey); got != tc.HLSMediaKeyHex {
				t.Errorf("hlsMediaKey mismatch: got %s, want %s", got, tc.HLSMediaKeyHex)
			}
			if keys.SwarmID != tc.SwarmID {
				t.Errorf("swarmID mismatch: got %s, want %s", keys.SwarmID, tc.SwarmID)
			}
		})
	}
}

func TestCanonicalInviteV1Vectors(t *testing.T) {
	vecs := loadCryptoVectors(t)
	for _, tc := range vecs.InviteV1 {
		t.Run(tc.Name, func(t *testing.T) {
			salt, err := hex.DecodeString(tc.SaltHex)
			if err != nil {
				t.Fatalf("decode salt: %v", err)
			}
			iv, err := hex.DecodeString(tc.IVHex)
			if err != nil {
				t.Fatalf("decode iv: %v", err)
			}

			fragment, keys, err := EncryptInviteWithIV(tc.Passphrase, salt, iv, tc.OriginURL)
			if err != nil {
				t.Fatalf("EncryptInviteWithIV failed: %v", err)
			}

			if got := hex.EncodeToString(keys.InviteKey); got != tc.InviteKeyHex {
				t.Errorf("inviteKey mismatch:\n got  %s\n want %s", got, tc.InviteKeyHex)
			}
			if got := hex.EncodeToString(keys.HLSMediaKey); got != tc.HLSMediaKeyHex {
				t.Errorf("hlsMediaKey mismatch:\n got  %s\n want %s", got, tc.HLSMediaKeyHex)
			}
			if keys.SwarmID != tc.SwarmID {
				t.Errorf("swarmID mismatch:\n got  %s\n want %s", keys.SwarmID, tc.SwarmID)
			}
			if fragment != tc.Fragment {
				t.Errorf("fragment mismatch:\n got  %s\n want %s", fragment, tc.Fragment)
			}
			raw, err := base64.RawURLEncoding.DecodeString(fragment)
			if err != nil {
				t.Fatalf("decode fragment: %v", err)
			}
			if got := hex.EncodeToString(raw); got != tc.RawHex {
				t.Errorf("rawHex mismatch:\n got  %s\n want %s", got, tc.RawHex)
			}

			for _, input := range []string{tc.Fragment, "#" + tc.Fragment} {
				dec, err := DecryptInvite(tc.Passphrase, input)
				if err != nil {
					t.Fatalf("DecryptInvite(%q) failed: %v", input, err)
				}
				if dec.OriginURL != tc.OriginURL {
					t.Errorf("OriginURL mismatch: got %q, want %q", dec.OriginURL, tc.OriginURL)
				}
				if !bytes.Equal(dec.Salt, salt) {
					t.Errorf("Salt mismatch")
				}
				if hex.EncodeToString(dec.Keys.HLSMediaKey) != tc.HLSMediaKeyHex {
					t.Errorf("Decrypted HLSMediaKey mismatch")
				}
				if dec.Keys.SwarmID != tc.SwarmID {
					t.Errorf("Decrypted SwarmID mismatch")
				}
				if dec.ManifestPubKey != nil {
					t.Errorf("expected nil ManifestPubKey for v1 invite")
				}
			}
		})
	}
}

func TestRandomRoundTrip(t *testing.T) {
	salt, err := GenerateSalt()
	if err != nil {
		t.Fatalf("GenerateSalt: %v", err)
	}
	originURL := "https://random-session.trycloudflare.com/stream.m3u8"
	passphrase := "my-strong-stream-passphrase"

	frag, encKeys, err := EncryptInvite(passphrase, salt, originURL)
	if err != nil {
		t.Fatalf("EncryptInvite: %v", err)
	}

	dec, err := DecryptInvite(passphrase, frag)
	if err != nil {
		t.Fatalf("DecryptInvite: %v", err)
	}
	if dec.OriginURL != originURL {
		t.Fatalf("got %q, want %q", dec.OriginURL, originURL)
	}
	if !bytes.Equal(dec.Keys.HLSMediaKey, encKeys.HLSMediaKey) {
		t.Fatalf("HLSMediaKey mismatch")
	}
	if dec.Keys.SwarmID != encKeys.SwarmID {
		t.Fatalf("SwarmID mismatch")
	}
}

func TestDecryptFailures(t *testing.T) {
	vecs := loadCryptoVectors(t)
	vec := vecs.InviteV1[0]

	t.Run("wrong passphrase", func(t *testing.T) {
		_, err := DecryptInvite("wrong-passphrase", vec.Fragment)
		if !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("expected ErrDecryptionFailed, got %v", err)
		}
	})

	t.Run("tampered ciphertext", func(t *testing.T) {
		raw, err := base64.RawURLEncoding.DecodeString(vec.Fragment)
		if err != nil {
			t.Fatalf("decode: %v", err)
		}
		raw[len(raw)-1] ^= 0xff
		tampered := base64.RawURLEncoding.EncodeToString(raw)

		_, err = DecryptInvite(vec.Passphrase, tampered)
		if !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("expected ErrDecryptionFailed, got %v", err)
		}
	})

	t.Run("unsupported version", func(t *testing.T) {
		raw, _ := base64.RawURLEncoding.DecodeString(vec.Fragment)
		raw[0] = 0x99
		badVer := base64.RawURLEncoding.EncodeToString(raw)

		_, err := DecryptInvite(vec.Passphrase, badVer)
		if !errors.Is(err, ErrInvalidFragment) {
			t.Fatalf("expected ErrInvalidFragment, got %v", err)
		}
	})

	t.Run("malformed fragments", func(t *testing.T) {
		badInputs := []string{
			"",
			"#",
			"not-valid-base64!!!",
			vec.Fragment + "=", // padded base64url is rejected
			base64.RawURLEncoding.EncodeToString([]byte{0x01, 0x02, 0x03}), // truncated
		}
		for _, bad := range badInputs {
			_, err := DecryptInvite(vec.Passphrase, bad)
			if !errors.Is(err, ErrInvalidFragment) {
				t.Errorf("input %q: expected ErrInvalidFragment, got %v", bad, err)
			}
		}
	})

	t.Run("invalid utf8 plaintext rejected", func(t *testing.T) {
		salt, _ := GenerateSalt()
		iv, _ := GenerateIV()
		passphrase := "utf8-check-pass"
		keys, err := DeriveKeys(passphrase, salt)
		if err != nil {
			t.Fatalf("DeriveKeys: %v", err)
		}
		block, _ := aes.NewCipher(keys.InviteKey)
		gcm, _ := cipher.NewGCM(block)
		invalidUTF8 := []byte{0xff, 0xfe, 0x80}

		// v1 with invalid UTF-8
		ctV1 := gcm.Seal(nil, iv, invalidUTF8, nil)
		rawV1 := append(append(append([]byte{Version}, salt...), iv...), ctV1...)
		if _, err := DecryptInvite(passphrase, base64.RawURLEncoding.EncodeToString(rawV1)); !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("v1 invalid UTF-8: expected ErrDecryptionFailed, got %v", err)
		}

		// v3 with invalid UTF-8 (valid AAD)
		pub := make(ed25519.PublicKey, Ed25519PubKeySize)
		headerV3 := append(append(append([]byte{VersionV3}, salt...), iv...), pub...)
		ctV3 := gcm.Seal(nil, iv, invalidUTF8, headerV3)
		rawV3 := append(headerV3, ctV3...)
		if _, err := DecryptInvite(passphrase, base64.RawURLEncoding.EncodeToString(rawV3)); !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("v3 invalid UTF-8: expected ErrDecryptionFailed, got %v", err)
		}
	})
}

func TestKeyZeroization(t *testing.T) {
	buf := []byte{0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef}
	Zeroize(buf)
	for i, b := range buf {
		if b != 0 {
			t.Fatalf("Zeroize did not clear byte %d: got 0x%02x", i, b)
		}
	}

	// Zeroize handles nil/empty slices safely
	Zeroize(nil)
	Zeroize([]byte{})

	salt, err := GenerateSalt()
	if err != nil {
		t.Fatalf("GenerateSalt: %v", err)
	}
	keys, err := DeriveKeys("zeroize-test-passphrase", salt)
	if err != nil {
		t.Fatalf("DeriveKeys: %v", err)
	}
	if bytes.Equal(keys.InviteKey, make([]byte, InviteKeySize)) {
		t.Fatalf("expected non-zero InviteKey before Zeroize")
	}
	if bytes.Equal(keys.HLSMediaKey, make([]byte, HLSMediaKeySize)) {
		t.Fatalf("expected non-zero HLSMediaKey before Zeroize")
	}
	if keys.SwarmID == "" {
		t.Fatalf("expected non-empty SwarmID before Zeroize")
	}

	keys.Zeroize()
	for i, b := range keys.InviteKey {
		if b != 0 {
			t.Fatalf("DerivedKeys.Zeroize left non-zero InviteKey[%d] = 0x%02x", i, b)
		}
	}
	for i, b := range keys.HLSMediaKey {
		if b != 0 {
			t.Fatalf("DerivedKeys.Zeroize left non-zero HLSMediaKey[%d] = 0x%02x", i, b)
		}
	}
	if keys.SwarmID != "" {
		t.Fatalf("DerivedKeys.Zeroize did not clear SwarmID: %q", keys.SwarmID)
	}

	_, priv, err := GenerateManifestSigner()
	if err != nil {
		t.Fatalf("GenerateManifestSigner: %v", err)
	}
	Zeroize(priv)
	for i, b := range priv {
		if b != 0 {
			t.Fatalf("Zeroize(ed25519.PrivateKey) left non-zero byte[%d] = 0x%02x", i, b)
		}
	}
}
