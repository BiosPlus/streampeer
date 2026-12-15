package rtmp

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/BiosPlus/streampeer/host/internal/hls"
)

func hasArgPair(args []string, key, val string) bool {
	for i := 0; i < len(args)-1; i++ {
		if args[i] == key && args[i+1] == val {
			return true
		}
	}
	return false
}

func TestBuildFFmpegArgs(t *testing.T) {
	remuxer, err := NewRemuxer(Options{
		RTMPListen:  "127.0.0.1:1935",
		HLSDir:      "/dev/shm/streampeer",
		KeyInfoPath: "/dev/shm/streampeer/.streampeer.keyinfo",
	})
	if err != nil {
		t.Fatalf("NewRemuxer failed: %v", err)
	}

	args := remuxer.BuildFFmpegArgs()
	joined := strings.Join(args, " ")

	expectedPairs := [][2]string{
		{"-listen", "1"},
		{"-i", "rtmp://127.0.0.1:1935/live"},
		{"-c", "copy"},
		{"-map_metadata", "-1"},
		{"-fflags", "+bitexact"},
		{"-metadata", "service_provider="},
		{"-metadata", "service_name="},
		{"-f", "hls"},
		{"-hls_time", "2"},
		{"-hls_list_size", "10"},
		{"-hls_flags", "delete_segments+independent_segments"},
		{"-hls_key_info_file", "/dev/shm/streampeer/.streampeer.keyinfo"},
		{"-hls_segment_filename", "/dev/shm/streampeer/seg_%05d.ts"},
	}

	for _, pair := range expectedPairs {
		if !hasArgPair(args, pair[0], pair[1]) {
			t.Errorf("missing expected arg pair %q %q in: %s", pair[0], pair[1], joined)
		}
	}

	if args[len(args)-1] != "/dev/shm/streampeer/stream.m3u8" {
		t.Errorf("last arg = %q, want /dev/shm/streampeer/stream.m3u8", args[len(args)-1])
	}
}

func TestFFmpegAES128HLSIntegration(t *testing.T) {
	ffmpegPath, err := exec.LookPath("ffmpeg")
	if err != nil {
		t.Skip("ffmpeg not installed; skipping integration test")
	}

	hlsDir := filepath.Join(t.TempDir(), "hls")
	key := []byte{0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10}
	session, err := hls.PrepareSessionDir(hlsDir, key)
	if err != nil {
		t.Fatalf("PrepareSessionDir: %v", err)
	}
	defer session.Cleanup()

	manifestPath := filepath.Join(session.Dir, "stream.m3u8")
	segmentPattern := filepath.Join(session.Dir, "seg_%05d.ts")

	// Generate a 4-second synthetic test video and mux into AES-128 HLS using the generated key_info
	cmd := exec.Command(
		ffmpegPath,
		"-hide_banner", "-loglevel", "error",
		"-f", "lavfi", "-i", "testsrc=duration=4:size=320x180:rate=30",
		"-c:v", "libx264", "-g", "60", "-keyint_min", "60", "-preset", "ultrafast",
		"-f", "hls",
		"-hls_time", "2",
		"-hls_list_size", "10",
		"-hls_flags", "delete_segments+independent_segments",
		"-hls_key_info_file", session.KeyInfoPath,
		"-hls_segment_filename", segmentPattern,
		manifestPath,
	)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("ffmpeg synthetic HLS failed: %v\n%s", err, string(out))
	}

	manifestBytes, err := os.ReadFile(manifestPath)
	if err != nil {
		t.Fatalf("read manifest: %v", err)
	}
	manifest := string(manifestBytes)

	if !strings.Contains(manifest, `METHOD=AES-128`) {
		t.Errorf("manifest missing AES-128 encryption tag:\n%s", manifest)
	}
	if !strings.Contains(manifest, `URI="streampeer://local"`) {
		t.Errorf("manifest missing streampeer://local key URI:\n%s", manifest)
	}
	if !strings.Contains(manifest, "seg_00000.ts") {
		t.Errorf("manifest missing encrypted segment:\n%s", manifest)
	}
}
