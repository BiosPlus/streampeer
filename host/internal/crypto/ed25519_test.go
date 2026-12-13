package crypto

import (
	"bytes"
	"testing"
)

func TestEd25519ManifestSigningAndInviteV2(t *testing.T) {
	pub, priv, err := GenerateManifestSigner()
	if err != nil {
		t.Fatalf("GenerateManifestSigner: %v", err)
	}

	manifest := []byte("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\nseg_00042.ts\n")
	sig := SignManifest(priv, manifest)

	if !VerifyManifest(pub, manifest, sig) {
		t.Fatalf("expected valid Ed25519 signature to verify")
	}

	// Tampered manifest must fail verification
	tampered := []byte("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:42\nevil_00042.ts\n")
	if VerifyManifest(pub, tampered, sig) {
		t.Fatalf("expected tampered manifest to fail verification")
	}

	// Invite v2 round-trip embeds ManifestPubKey
	salt, err := GenerateSalt()
	if err != nil {
		t.Fatalf("GenerateSalt: %v", err)
	}
	originURL := "https://v2-demo.trycloudflare.com/stream.m3u8"
	frag, keys, err := EncryptInviteV2("v2-passphrase", salt, pub, originURL)
	if err != nil {
		t.Fatalf("EncryptInviteV2: %v", err)
	}

	dec, err := DecryptInvite("v2-passphrase", frag)
	if err != nil {
		t.Fatalf("DecryptInvite v2: %v", err)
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
}
