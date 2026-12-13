package config

import (
	"crypto/rand"
	"errors"
	"flag"
	"fmt"
	"io"
	"math/big"
	"net/url"
	"os"
	"strconv"
	"strings"
)

const (
	DefaultRTMPListen             = "127.0.0.1:1935"
	DefaultHTTPListen             = "127.0.0.1:8080"
	DefaultHLSDir                 = "/dev/shm/streampeer"
	DefaultViewerBaseURL          = "https://streampeer.pages.dev"
	DefaultRateLimitSegmentsPerMn = 24
	DefaultRateLimitBurst         = 6
	DefaultHLSSegmentTimeSec      = 10
	DefaultHLSListSize            = 12
	DefaultFFmpegBin              = "ffmpeg"
)

// Config holds runtime configuration for streampeer-host.
type Config struct {
	StreamPassword          string
	AutoGeneratePassword    bool
	PasswordWasGenerated    bool
	RTMPListen              string
	HTTPListen              string
	HLSDir                  string
	ViewerBaseURL           string
	PublicBaseURL           string
	RateLimitSegmentsPerMin int
	RateLimitBurst          int
	HLSSegmentTimeSec       int
	HLSListSize             int
	FFmpegBin               string
}

// Load parses configuration from environment variables and CLI flags.
// CLI flags take precedence over environment variables, which take precedence over defaults.
func Load(args []string, getenv func(string) string) (Config, error) {
	if getenv == nil {
		getenv = os.Getenv
	}

	fs := flag.NewFlagSet("streampeer-host", flag.ContinueOnError)
	fs.SetOutput(io.Discard)

	cfg := Config{
		StreamPassword:          getenv("STREAM_PASSWORD"),
		AutoGeneratePassword:    parseBoolEnv(getenv("AUTO_GENERATE_PASSWORD"), false),
		RTMPListen:              envOrDefault(getenv, "RTMP_LISTEN", DefaultRTMPListen),
		HTTPListen:              envOrDefault(getenv, "HTTP_LISTEN", DefaultHTTPListen),
		HLSDir:                  envOrDefault(getenv, "HLS_DIR", DefaultHLSDir),
		ViewerBaseURL:           envOrDefault(getenv, "VIEWER_BASE_URL", DefaultViewerBaseURL),
		PublicBaseURL:           strings.TrimSpace(getenv("PUBLIC_BASE_URL")),
		RateLimitSegmentsPerMin: parseIntEnv(getenv("RATE_LIMIT_SEGMENTS_PER_MIN"), DefaultRateLimitSegmentsPerMn),
		RateLimitBurst:          parseIntEnv(getenv("RATE_LIMIT_BURST"), DefaultRateLimitBurst),
		HLSSegmentTimeSec:       parseIntEnv(getenv("HLS_SEGMENT_TIME"), DefaultHLSSegmentTimeSec),
		HLSListSize:             parseIntEnv(getenv("HLS_LIST_SIZE"), DefaultHLSListSize),
		FFmpegBin:               envOrDefault(getenv, "FFMPEG_BIN", DefaultFFmpegBin),
	}

	fs.StringVar(&cfg.StreamPassword, "password", cfg.StreamPassword, "Stream passphrase (env: STREAM_PASSWORD)")
	fs.BoolVar(&cfg.AutoGeneratePassword, "auto-generate-password", cfg.AutoGeneratePassword, "Auto-generate a strong passphrase if empty (env: AUTO_GENERATE_PASSWORD)")
	fs.StringVar(&cfg.RTMPListen, "rtmp-listen", cfg.RTMPListen, "Local RTMP listen address (env: RTMP_LISTEN)")
	fs.StringVar(&cfg.HTTPListen, "http-listen", cfg.HTTPListen, "Local HTTP origin listen address (env: HTTP_LISTEN)")
	fs.StringVar(&cfg.HLSDir, "hls-dir", cfg.HLSDir, "RAM-disk directory for HLS output (env: HLS_DIR)")
	fs.StringVar(&cfg.ViewerBaseURL, "viewer-base-url", cfg.ViewerBaseURL, "Static viewer base URL (env: VIEWER_BASE_URL)")
	fs.StringVar(&cfg.PublicBaseURL, "public-base-url", cfg.PublicBaseURL, "Public HTTPS origin base URL (env: PUBLIC_BASE_URL)")
	fs.IntVar(&cfg.RateLimitSegmentsPerMin, "rate-limit-segments-per-min", cfg.RateLimitSegmentsPerMin, "Per-IP segment requests allowed per minute (env: RATE_LIMIT_SEGMENTS_PER_MIN)")
	fs.IntVar(&cfg.RateLimitBurst, "rate-limit-burst", cfg.RateLimitBurst, "Per-IP segment rate-limiter burst size (env: RATE_LIMIT_BURST)")
	fs.IntVar(&cfg.HLSSegmentTimeSec, "hls-segment-time", cfg.HLSSegmentTimeSec, "HLS segment duration in seconds (env: HLS_SEGMENT_TIME)")
	fs.IntVar(&cfg.HLSListSize, "hls-list-size", cfg.HLSListSize, "Number of HLS segments retained in RAM playlist (env: HLS_LIST_SIZE)")
	fs.StringVar(&cfg.FFmpegBin, "ffmpeg-bin", cfg.FFmpegBin, "Path to ffmpeg binary (env: FFMPEG_BIN)")

	if err := fs.Parse(args); err != nil {
		return Config{}, fmt.Errorf("parse flags: %w", err)
	}

	cfg.ViewerBaseURL = strings.TrimRight(strings.TrimSpace(cfg.ViewerBaseURL), "/")
	cfg.PublicBaseURL = strings.TrimRight(strings.TrimSpace(cfg.PublicBaseURL), "/")

	if cfg.StreamPassword == "" {
		if !cfg.AutoGeneratePassword {
			return Config{}, errors.New("STREAM_PASSWORD is required (or set AUTO_GENERATE_PASSWORD=true)")
		}
		pw, err := GeneratePassphrase(24)
		if err != nil {
			return Config{}, fmt.Errorf("generate passphrase: %w", err)
		}
		cfg.StreamPassword = pw
		cfg.PasswordWasGenerated = true
	}

	if cfg.PublicBaseURL == "" {
		return Config{}, errors.New("PUBLIC_BASE_URL is required")
	}
	if err := validateBaseURL(cfg.PublicBaseURL, "PUBLIC_BASE_URL"); err != nil {
		return Config{}, err
	}
	if err := validateBaseURL(cfg.ViewerBaseURL, "VIEWER_BASE_URL"); err != nil {
		return Config{}, err
	}
	if cfg.RateLimitSegmentsPerMin <= 0 {
		return Config{}, errors.New("RATE_LIMIT_SEGMENTS_PER_MIN must be > 0")
	}
	if cfg.RateLimitBurst <= 0 {
		return Config{}, errors.New("RATE_LIMIT_BURST must be > 0")
	}
	if cfg.HLSSegmentTimeSec < 1 {
		return Config{}, errors.New("HLS_SEGMENT_TIME must be >= 1")
	}
	if cfg.HLSListSize < 4 {
		return Config{}, errors.New("HLS_LIST_SIZE must be >= 4")
	}

	return cfg, nil
}

// OriginManifestURL returns the full public .m3u8 manifest URL.
func (c Config) OriginManifestURL() string {
	return c.PublicBaseURL + "/stream.m3u8"
}

// InviteURL returns the full zero-knowledge viewer invite URL with `#<fragment>`.
func (c Config) InviteURL(fragment string) string {
	return c.ViewerBaseURL + "/#" + strings.TrimPrefix(fragment, "#")
}

// GeneratePassphrase produces a cryptographically random URL/shell-safe passphrase.
func GeneratePassphrase(length int) (string, error) {
	const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789"
	max := big.NewInt(int64(len(alphabet)))
	b := make([]byte, length)
	for i := range b {
		n, err := rand.Int(rand.Reader, max)
		if err != nil {
			return "", err
		}
		b[i] = alphabet[n.Int64()]
	}
	return string(b), nil
}

func validateBaseURL(raw, field string) error {
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return fmt.Errorf("%s must be a valid http(s) URL", field)
	}
	return nil
}

func envOrDefault(getenv func(string) string, key, def string) string {
	if v := strings.TrimSpace(getenv(key)); v != "" {
		return v
	}
	return def
}

func parseBoolEnv(raw string, def bool) bool {
	if strings.TrimSpace(raw) == "" {
		return def
	}
	v, err := strconv.ParseBool(strings.TrimSpace(raw))
	if err != nil {
		return def
	}
	return v
}

func parseIntEnv(raw string, def int) int {
	if strings.TrimSpace(raw) == "" {
		return def
	}
	v, err := strconv.Atoi(strings.TrimSpace(raw))
	if err != nil {
		return def
	}
	return v
}
