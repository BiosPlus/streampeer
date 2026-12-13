package config

import (
	"testing"
)

func TestLoadFromEnvAndDefaults(t *testing.T) {
	env := map[string]string{
		"STREAM_PASSWORD": "my-secret-passphrase",
		"PUBLIC_BASE_URL": "https://demo.trycloudflare.com/",
	}
	cfg, err := Load(nil, func(k string) string { return env[k] })
	if err != nil {
		t.Fatalf("Load failed: %v", err)
	}
	if cfg.RTMPListen != DefaultRTMPListen {
		t.Errorf("RTMPListen = %q, want %q", cfg.RTMPListen, DefaultRTMPListen)
	}
	if cfg.HTTPListen != DefaultHTTPListen {
		t.Errorf("HTTPListen = %q, want %q", cfg.HTTPListen, DefaultHTTPListen)
	}
	if cfg.HLSDir != DefaultHLSDir {
		t.Errorf("HLSDir = %q, want %q", cfg.HLSDir, DefaultHLSDir)
	}
	if cfg.ViewerBaseURL != DefaultViewerBaseURL {
		t.Errorf("ViewerBaseURL = %q, want %q", cfg.ViewerBaseURL, DefaultViewerBaseURL)
	}
	if cfg.PublicBaseURL != "https://demo.trycloudflare.com" {
		t.Errorf("PublicBaseURL not trimmed: %q", cfg.PublicBaseURL)
	}
	if cfg.OriginManifestURL() != "https://demo.trycloudflare.com/stream.m3u8" {
		t.Errorf("OriginManifestURL = %q", cfg.OriginManifestURL())
	}
	if cfg.InviteURL("abc123") != "https://streampeer.pages.dev/#abc123" {
		t.Errorf("InviteURL = %q", cfg.InviteURL("abc123"))
	}
}

func TestAutoGeneratePassword(t *testing.T) {
	env := map[string]string{
		"AUTO_GENERATE_PASSWORD": "true",
		"PUBLIC_BASE_URL":        "https://demo.trycloudflare.com",
	}
	cfg, err := Load(nil, func(k string) string { return env[k] })
	if err != nil {
		t.Fatalf("Load failed: %v", err)
	}
	if !cfg.PasswordWasGenerated {
		t.Fatalf("expected PasswordWasGenerated = true")
	}
	if len(cfg.StreamPassword) != 24 {
		t.Fatalf("expected 24-char generated password, got len %d", len(cfg.StreamPassword))
	}
}

func TestCLIFlagsOverrideEnv(t *testing.T) {
	env := map[string]string{
		"STREAM_PASSWORD":             "env-pass",
		"PUBLIC_BASE_URL":             "https://env.example.com",
		"RATE_LIMIT_SEGMENTS_PER_MIN": "6",
	}
	args := []string{
		"--password=cli-pass",
		"--public-base-url=https://cli.example.com",
		"--rate-limit-segments-per-min=12",
		"--rate-limit-burst=4",
		"--hls-list-size=60",
	}
	cfg, err := Load(args, func(k string) string { return env[k] })
	if err != nil {
		t.Fatalf("Load failed: %v", err)
	}
	if cfg.StreamPassword != "cli-pass" {
		t.Errorf("StreamPassword = %q, want cli-pass", cfg.StreamPassword)
	}
	if cfg.PublicBaseURL != "https://cli.example.com" {
		t.Errorf("PublicBaseURL = %q, want https://cli.example.com", cfg.PublicBaseURL)
	}
	if cfg.RateLimitSegmentsPerMin != 12 || cfg.RateLimitBurst != 4 {
		t.Errorf("rate limits = %d/%d, want 12/4", cfg.RateLimitSegmentsPerMin, cfg.RateLimitBurst)
	}
	if cfg.HLSListSize != 60 {
		t.Errorf("HLSListSize = %d, want 60", cfg.HLSListSize)
	}
}

func TestValidationErrors(t *testing.T) {
	if _, err := Load(nil, func(string) string { return "" }); err == nil {
		t.Errorf("expected error when STREAM_PASSWORD and PUBLIC_BASE_URL missing")
	}
	if _, err := Load([]string{"--password=ok"}, func(string) string { return "" }); err == nil {
		t.Errorf("expected error when PUBLIC_BASE_URL missing")
	}
	if _, err := Load([]string{"--password=ok", "--public-base-url=not-a-url"}, func(string) string { return "" }); err == nil {
		t.Errorf("expected error for invalid PUBLIC_BASE_URL")
	}
}
