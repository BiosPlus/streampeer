package crypto

import (
	"bytes"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"testing"
)

type testVector struct {
	name           string
	passphrase     string
	saltHex        string
	ivHex          string
	originURL      string
	inviteKeyHex   string
	hlsMediaKeyHex string
	swarmID        string
	fragment       string
}

// Canonical cross-language test vectors (must match web/src/crypto.test.ts and docs/CRYPTO_SPEC.md).
var canonicalVectors = []testVector{
	{
		name:           "vector-1-ascii",
		passphrase:     "correct-horse-battery-staple",
		saltHex:        "000102030405060708090a0b0c0d0e0f",
		ivHex:          "a0a1a2a3a4a5a6a7a8a9aaab",
		originURL:      "https://demo-stream.trycloudflare.com/stream.m3u8",
		inviteKeyHex:   "51ae3e7b36a7fa72fe30ff5da6df8eb724c12418698c8e9ba32cd5a3e360ef51",
		hlsMediaKeyHex: "b2c077675cfe90606f673a18bba78188",
		swarmID:        "358e56093ad8fddfabd4b998c45d66f23e24de5505bacd2654f942ad226e35b2",
		fragment:       "AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqvteOHNZMVlYlkVCbazymz8BgyWb9BdY1mC87KB4qpc4KKcv5Lha9oyVW8QGfzEYaCnHQGRbD-mDCThi6XWRZ60UA",
	},
	{
		name:           "vector-2-unicode",
		passphrase:     "s3cr3t-p@ss-🚀-日本語",
		saltHex:        "f0e1d2c3b4a5968778695a4b3c2d1e0f",
		ivHex:          "112233445566778899aabbcc",
		originURL:      "https://origin.example.org:8443/live/stream.m3u8",
		inviteKeyHex:   "6c0b814bc5fb31742cfe29a4f7096e7542b64d769bebfb6c6521319038316bde",
		hlsMediaKeyHex: "2fbe5d44742323016ceec016d3cbcba7",
		swarmID:        "58c9340e8e1890432bc708883a84f981e2ab32c5c4e07c3c55c24bd18e84bae3",
		fragment:       "AfDh0sO0pZaHeGlaSzwtHg8RIjNEVWZ3iJmqu8wz7wmwAaFQF1H-4RFJQWtjsVgs0LxAvGS0S5KQ9AGCDq0kLSFwS-n1L4d0hPuzL7H-xs_Q5XmSk9fEuEr7ODqp",
	},
}

func TestCanonicalVectors(t *testing.T) {
	for _, tc := range canonicalVectors {
		t.Run(tc.name, func(t *testing.T) {
			salt, err := hex.DecodeString(tc.saltHex)
			if err != nil {
				t.Fatalf("decode salt: %v", err)
			}
			iv, err := hex.DecodeString(tc.ivHex)
			if err != nil {
				t.Fatalf("decode iv: %v", err)
			}

			fragment, keys, err := EncryptInviteWithIV(tc.passphrase, salt, iv, tc.originURL)
			if err != nil {
				t.Fatalf("EncryptInviteWithIV failed: %v", err)
			}

			if got := hex.EncodeToString(keys.InviteKey); got != tc.inviteKeyHex {
				t.Errorf("inviteKey mismatch:\n got  %s\n want %s", got, tc.inviteKeyHex)
			}
			if got := hex.EncodeToString(keys.HLSMediaKey); got != tc.hlsMediaKeyHex {
				t.Errorf("hlsMediaKey mismatch:\n got  %s\n want %s", got, tc.hlsMediaKeyHex)
			}
			if keys.SwarmID != tc.swarmID {
				t.Errorf("swarmID mismatch:\n got  %s\n want %s", keys.SwarmID, tc.swarmID)
			}
			if fragment != tc.fragment {
				t.Errorf("fragment mismatch:\n got  %s\n want %s", fragment, tc.fragment)
			}

			// Verify DecryptInvite both with and without leading '#'
			for _, input := range []string{tc.fragment, "#" + tc.fragment} {
				dec, err := DecryptInvite(tc.passphrase, input)
				if err != nil {
					t.Fatalf("DecryptInvite(%q) failed: %v", input, err)
				}
				if dec.OriginURL != tc.originURL {
					t.Errorf("OriginURL mismatch: got %q, want %q", dec.OriginURL, tc.originURL)
				}
				if !bytes.Equal(dec.Salt, salt) {
					t.Errorf("Salt mismatch")
				}
				if hex.EncodeToString(dec.Keys.HLSMediaKey) != tc.hlsMediaKeyHex {
					t.Errorf("Decrypted HLSMediaKey mismatch")
				}
				if dec.Keys.SwarmID != tc.swarmID {
					t.Errorf("Decrypted SwarmID mismatch")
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
	vec := canonicalVectors[0]

	t.Run("wrong passphrase", func(t *testing.T) {
		_, err := DecryptInvite("wrong-passphrase", vec.fragment)
		if !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("expected ErrDecryptionFailed, got %v", err)
		}
	})

	t.Run("tampered ciphertext", func(t *testing.T) {
		raw, err := base64.RawURLEncoding.DecodeString(vec.fragment)
		if err != nil {
			t.Fatalf("decode: %v", err)
		}
		raw[len(raw)-1] ^= 0xff
		tampered := base64.RawURLEncoding.EncodeToString(raw)

		_, err = DecryptInvite(vec.passphrase, tampered)
		if !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("expected ErrDecryptionFailed, got %v", err)
		}
	})

	t.Run("unsupported version", func(t *testing.T) {
		raw, _ := base64.RawURLEncoding.DecodeString(vec.fragment)
		raw[0] = 0x99
		badVer := base64.RawURLEncoding.EncodeToString(raw)

		_, err := DecryptInvite(vec.passphrase, badVer)
		if !errors.Is(err, ErrInvalidFragment) {
			t.Fatalf("expected ErrInvalidFragment, got %v", err)
		}
	})

	t.Run("malformed fragments", func(t *testing.T) {
		badInputs := []string{
			"",
			"#",
			"not-valid-base64!!!",
			vec.fragment + "=", // padded base64url is rejected
			base64.RawURLEncoding.EncodeToString([]byte{0x01, 0x02, 0x03}), // truncated
		}
		for _, bad := range badInputs {
			_, err := DecryptInvite(vec.passphrase, bad)
			if !errors.Is(err, ErrInvalidFragment) {
				t.Errorf("input %q: expected ErrInvalidFragment, got %v", bad, err)
			}
		}
	})
}
