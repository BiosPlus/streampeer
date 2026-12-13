package hls

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
)

const (
	// LocalKeyURI is the sentinel URI written into the HLS manifest (#EXT-X-KEY).
	// Viewers intercept this URI locally and never fetch it over HTTP.
	LocalKeyURI = "streampeer://local"

	keyFileName     = ".streampeer.key"
	keyInfoFileName = ".streampeer.keyinfo"
)

// SessionFiles represents the RAM-disk HLS directory and FFmpeg key_info files.
type SessionFiles struct {
	Dir         string
	KeyPath     string
	KeyInfoPath string
}

// PrepareSessionDir creates/cleans hlsDir and writes the 16-byte AES-128 media
// key and FFmpeg key_info file pointing to streampeer://local.
func PrepareSessionDir(hlsDir string, hlsMediaKey []byte) (*SessionFiles, error) {
	if len(hlsMediaKey) != 16 {
		return nil, errors.New("hlsMediaKey must be exactly 16 bytes")
	}

	absDir, err := filepath.Abs(hlsDir)
	if err != nil {
		return nil, fmt.Errorf("resolve hls dir: %w", err)
	}

	if err := os.MkdirAll(absDir, 0o700); err != nil {
		return nil, fmt.Errorf("create hls dir: %w", err)
	}

	// Wipe any stale files from a previous run.
	if err := cleanDirContents(absDir); err != nil {
		return nil, fmt.Errorf("clean stale hls files: %w", err)
	}

	keyPath := filepath.Join(absDir, keyFileName)
	if err := os.WriteFile(keyPath, hlsMediaKey, 0o600); err != nil {
		return nil, fmt.Errorf("write aes-128 key file: %w", err)
	}

	keyInfoPath := filepath.Join(absDir, keyInfoFileName)
	keyInfoContent := fmt.Sprintf("%s\n%s\n", LocalKeyURI, keyPath)
	if err := os.WriteFile(keyInfoPath, []byte(keyInfoContent), 0o600); err != nil {
		return nil, fmt.Errorf("write ffmpeg key_info file: %w", err)
	}

	return &SessionFiles{
		Dir:         absDir,
		KeyPath:     keyPath,
		KeyInfoPath: keyInfoPath,
	}, nil
}

// Cleanup overwrites the key file with zeros and wipes all files inside Dir.
func (s *SessionFiles) Cleanup() error {
	if s == nil {
		return nil
	}
	// Best-effort zero-overwrite of the raw 16-byte key file before removal.
	_ = os.WriteFile(s.KeyPath, make([]byte, 16), 0o600)
	return cleanDirContents(s.Dir)
}

func cleanDirContents(dir string) error {
	entries, err := os.ReadDir(dir)
	if err != nil {
		if os.IsNotExist(err) {
			return nil
		}
		return err
	}
	for _, entry := range entries {
		if err := os.RemoveAll(filepath.Join(dir, entry.Name())); err != nil {
			return err
		}
	}
	return nil
}
