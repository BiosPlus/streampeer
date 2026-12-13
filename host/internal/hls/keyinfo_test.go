package hls

import (
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestPrepareSessionDirAndCleanup(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "streampeer-hls")
	key := []byte{0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15}

	session, err := PrepareSessionDir(dir, key)
	if err != nil {
		t.Fatalf("PrepareSessionDir failed: %v", err)
	}

	gotKey, err := os.ReadFile(session.KeyPath)
	if err != nil {
		t.Fatalf("read key file: %v", err)
	}
	if !bytes.Equal(gotKey, key) {
		t.Fatalf("key mismatch: got %x, want %x", gotKey, key)
	}

	keyInfoRaw, err := os.ReadFile(session.KeyInfoPath)
	if err != nil {
		t.Fatalf("read key_info file: %v", err)
	}
	lines := strings.Split(strings.TrimSpace(string(keyInfoRaw)), "\n")
	if len(lines) != 2 {
		t.Fatalf("expected 2 lines in key_info, got %d: %q", len(lines), string(keyInfoRaw))
	}
	if lines[0] != LocalKeyURI {
		t.Errorf("key URI = %q, want %q", lines[0], LocalKeyURI)
	}
	if lines[1] != session.KeyPath {
		t.Errorf("key path = %q, want %q", lines[1], session.KeyPath)
	}

	// Simulate an HLS segment written during streaming
	segPath := filepath.Join(session.Dir, "seg_00001.ts")
	if err := os.WriteFile(segPath, []byte("encrypted-ts"), 0o600); err != nil {
		t.Fatalf("write dummy segment: %v", err)
	}

	if err := session.Cleanup(); err != nil {
		t.Fatalf("Cleanup failed: %v", err)
	}

	entries, err := os.ReadDir(session.Dir)
	if err != nil {
		t.Fatalf("readdir after cleanup: %v", err)
	}
	if len(entries) != 0 {
		t.Fatalf("expected empty directory after cleanup, found %d entries", len(entries))
	}
}
