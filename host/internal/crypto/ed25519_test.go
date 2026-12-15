package crypto

import (
	"bytes"
	"crypto/ed25519"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"testing"
)

func TestEd25519Vectors(t *testing.T) {
	vecs := loadCryptoVectors(t)
	for _, tc := range vecs.Ed25519 {
		t.Run(tc.Name, func(t *testing.T) {
			seed, err := hex.DecodeString(tc.SeedHex)
			if err != nil {
				t.Fatalf("decode seed: %v", err)
			}
			priv := ed25519.NewKeyFromSeed(seed)
			pub := priv.Public().(ed25519.PublicKey)
			if got := hex.EncodeToString(pub); got != tc.PublicKeyHex {
				t.Fatalf("publicKey mismatch: got %s, want %s", got, tc.PublicKeyHex)
			}

			sigB64 := SignManifest(priv, []byte(tc.ManifestText))
			if sigB64 != tc.SignatureBase64Url {
				t.Fatalf("signatureBase64Url mismatch: got %s, want %s", sigB64, tc.SignatureBase64Url)
			}
			sigRaw, err := base64.RawURLEncoding.DecodeString(sigB64)
			if err != nil {
				t.Fatalf("decode sig: %v", err)
			}
			if got := hex.EncodeToString(sigRaw); got != tc.SignatureHex {
				t.Fatalf("signatureHex mismatch: got %s, want %s", got, tc.SignatureHex)
			}

			if !VerifyManifest(pub, []byte(tc.ManifestText), sigB64) {
				t.Fatalf("expected valid Ed25519 signature to verify")
			}
			if VerifyManifest(pub, []byte(tc.ManifestText+"tampered"), sigB64) {
				t.Fatalf("expected tampered manifest to fail verification")
			}
		})
	}
}

func TestInviteV3VectorsAndAADTamper(t *testing.T) {
	vecs := loadCryptoVectors(t)
	for _, tc := range vecs.InviteV3 {
		t.Run(tc.Name, func(t *testing.T) {
			salt, err := hex.DecodeString(tc.SaltHex)
			if err != nil {
				t.Fatalf("decode salt: %v", err)
			}
			iv, err := hex.DecodeString(tc.IVHex)
			if err != nil {
				t.Fatalf("decode iv: %v", err)
			}
			pub, err := hex.DecodeString(tc.ManifestPubKeyHex)
			if err != nil {
				t.Fatalf("decode pubkey: %v", err)
			}

			frag, keys, err := EncryptInviteV3WithIV(tc.Passphrase, salt, iv, pub, tc.OriginURL)
			if err != nil {
				t.Fatalf("EncryptInviteV3WithIV: %v", err)
			}
			if frag != tc.Fragment {
				t.Fatalf("fragment mismatch:\n got  %s\n want %s", frag, tc.Fragment)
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

			raw, err := base64.RawURLEncoding.DecodeString(frag)
			if err != nil {
				t.Fatalf("decode fragment: %v", err)
			}
			if got := hex.EncodeToString(raw); got != tc.RawHex {
				t.Errorf("rawHex mismatch:\n got  %s\n want %s", got, tc.RawHex)
			}
			if got := hex.EncodeToString(raw[:HeaderSizeV3]); got != tc.AADHex {
				t.Errorf("aadHex mismatch:\n got  %s\n want %s", got, tc.AADHex)
			}

			for _, input := range []string{tc.Fragment, "#" + tc.Fragment} {
				dec, err := DecryptInvite(tc.Passphrase, input)
				if err != nil {
					t.Fatalf("DecryptInvite(%q) failed: %v", input, err)
				}
				if dec.OriginURL != tc.OriginURL {
					t.Errorf("OriginURL = %q, want %q", dec.OriginURL, tc.OriginURL)
				}
				if !bytes.Equal(dec.Salt, salt) {
					t.Errorf("Salt mismatch")
				}
				if !bytes.Equal(dec.ManifestPubKey, pub) {
					t.Errorf("ManifestPubKey mismatch")
				}
				if dec.Keys.SwarmID != tc.SwarmID {
					t.Errorf("SwarmID mismatch")
				}
			}
		})
	}

	t.Run("tamper header fields fail AAD authentication", func(t *testing.T) {
		tc := vecs.InviteV3[0]
		orig, err := base64.RawURLEncoding.DecodeString(tc.Fragment)
		if err != nil {
			t.Fatalf("decode: %v", err)
		}

		// Flipping version 0x03 -> 0x02 (downgrade attempt) must fail GCM authentication
		downgrade := append([]byte(nil), orig...)
		downgrade[0] ^= 0x01
		if _, err := DecryptInvite(tc.Passphrase, base64.RawURLEncoding.EncodeToString(downgrade)); !errors.Is(err, ErrDecryptionFailed) {
			t.Fatalf("version downgrade: expected ErrDecryptionFailed, got %v", err)
		}

		// Flipping version 0x03 -> 0x07 (unsupported version) must fail fragment validation
		unknownVer := append([]byte(nil), orig...)
		unknownVer[0] ^= 0x04
		if _, err := DecryptInvite(tc.Passphrase, base64.RawURLEncoding.EncodeToString(unknownVer)); !errors.Is(err, ErrInvalidFragment) {
			t.Fatalf("unsupported version: expected ErrInvalidFragment, got %v", err)
		}

		// Flipping 1 bit in salt (1, 16), iv (17, 28), manifestPubKey (29, 45, 60), and tag (last)
		for _, offset := range []int{1, 16, 17, 28, 29, 45, 60, len(orig) - 1} {
			tampered := append([]byte(nil), orig...)
			tampered[offset] ^= 0x01
			if _, err := DecryptInvite(tc.Passphrase, base64.RawURLEncoding.EncodeToString(tampered)); !errors.Is(err, ErrDecryptionFailed) {
				t.Fatalf("offset %d: expected ErrDecryptionFailed, got %v", offset, err)
			}
		}
	})
}

func TestEd25519ManifestSigningAndInviteV3RoundTrip(t *testing.T) {
	pub, priv, err := GenerateManifestSigner()
	if err != nil {
		t.Fatalf("GenerateManifestSigner: %v", err)
	}

	manifest := []byte("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\nseg_00042.ts\n")
	sig := SignManifest(priv, manifest)
	if !VerifyManifest(pub, manifest, sig) {
		t.Fatalf("expected valid Ed25519 signature to verify")
	}

	salt, err := GenerateSalt()
	if err != nil {
		t.Fatalf("GenerateSalt: %v", err)
	}
	originURL := "https://v3-demo.trycloudflare.com/stream.m3u8"
	frag, keys, err := EncryptInviteV3("v3-passphrase", salt, pub, originURL)
	if err != nil {
		t.Fatalf("EncryptInviteV3: %v", err)
	}

	raw, err := base64.RawURLEncoding.DecodeString(frag)
	if err != nil || raw[0] != VersionV3 {
		t.Fatalf("expected VersionV3 (0x03) byte in emitted invite")
	}

	dec, err := DecryptInvite("v3-passphrase", frag)
	if err != nil {
		t.Fatalf("DecryptInvite v3: %v", err)
	}
	if dec.OriginURL != originURL {
		t.Errorf("OriginURL = %q, want %q", dec.OriginURL, originURL)
	}
	if !bytes.Equal(dec.ManifestPubKey, pub) {
		t.Errorf("ManifestPubKey mismatch")
	}
	if dec.Keys.SwarmID != keys.SwarmID {
		t.Errorf("SwarmID mismatch")
	}

	// Legacy v2 backwards compatibility
	fragV2, _, err := EncryptInviteV2("v2-passphrase", salt, pub, originURL)
	if err != nil {
		t.Fatalf("EncryptInviteV2: %v", err)
	}
	decV2, err := DecryptInvite("v2-passphrase", fragV2)
	if err != nil {
		t.Fatalf("DecryptInvite v2: %v", err)
	}
	if decV2.OriginURL != originURL || !bytes.Equal(decV2.ManifestPubKey, pub) {
		t.Errorf("legacy v2 decrypt mismatch")
	}
}
