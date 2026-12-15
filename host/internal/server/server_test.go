package server

import (
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

func setupTestOrigin(t *testing.T, segPerMin, burst int) (*OriginServer, string) {
	t.Helper()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "stream.m3u8"), []byte("#EXTM3U\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "seg_00001.ts"), []byte("encrypted-ts-data"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, ".streampeer.key"), []byte("0123456789abcdef"), 0o600); err != nil {
		t.Fatal(err)
	}

	srv, err := New(Options{
		ListenAddr:              "127.0.0.1:0",
		HLSDir:                  dir,
		RateLimitSegmentsPerMin: segPerMin,
		RateLimitBurst:          burst,
	})
	if err != nil {
		t.Fatalf("New server: %v", err)
	}
	return srv, dir
}

func TestCORSAndCacheHeaders(t *testing.T) {
	srv, _ := setupTestOrigin(t, 6, 2)
	h := srv.Handler()

	// OPTIONS preflight
	req := httptest.NewRequest(http.MethodOptions, "/stream.m3u8", nil)
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusNoContent {
		t.Fatalf("OPTIONS status = %d, want 204", rec.Code)
	}
	if got := rec.Header().Get("Access-Control-Allow-Origin"); got != "*" {
		t.Errorf("ACAO = %q, want *", got)
	}
	if got := rec.Header().Get("Access-Control-Allow-Private-Network"); got != "true" {
		t.Errorf("OPTIONS ACAPN = %q, want true", got)
	}

	// Manifest caching
	req = httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
	req.RemoteAddr = "203.0.113.10:12345"
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET manifest status = %d, want 200", rec.Code)
	}
	if got := rec.Header().Get("Cache-Control"); got != "no-cache, no-store" {
		t.Errorf("manifest Cache-Control = %q, want no-cache, no-store", got)
	}
	if got := rec.Header().Get("Access-Control-Allow-Private-Network"); got != "true" {
		t.Errorf("GET manifest ACAPN = %q, want true", got)
	}

	// Segment caching
	req = httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
	req.RemoteAddr = "203.0.113.10:12345"
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET segment status = %d, want 200", rec.Code)
	}
	if got := rec.Header().Get("Cache-Control"); got != "public, max-age=60" {
		t.Errorf("segment Cache-Control = %q, want public, max-age=60", got)
	}
	if got := rec.Header().Get("Access-Control-Allow-Private-Network"); got != "true" {
		t.Errorf("GET segment ACAPN = %q, want true", got)
	}
}

func TestBlocksKeyFilesAndNonAllowlistedPaths(t *testing.T) {
	srv, _ := setupTestOrigin(t, 6, 2)
	h := srv.Handler()

	blockedPaths := []string{
		"/.streampeer.key",
		"/.streampeer.keyinfo",
		"/",
		"/../etc/passwd",
		"/secret.txt",
	}
	for _, p := range blockedPaths {
		req := httptest.NewRequest(http.MethodGet, p, nil)
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != http.StatusNotFound {
			t.Errorf("path %q: status = %d, want 404", p, rec.Code)
		}
	}
}

func TestPerIPSegmentRateLimitingAndManifestExemption(t *testing.T) {
	srv, _ := setupTestOrigin(t, 6, 2)
	h := srv.Handler()

	// IP A (arriving via loopback proxy) uses its burst of 2 segment requests -> 3rd returns 429
	for i := 1; i <= 2; i++ {
		req := httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
		req.RemoteAddr = "127.0.0.1:45000"
		req.Header.Set("CF-Connecting-IP", "198.51.100.1")
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("IP A segment req %d: got %d, want 200", i, rec.Code)
		}
	}

	req := httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
	req.RemoteAddr = "127.0.0.1:45000"
	req.Header.Set("CF-Connecting-IP", "198.51.100.1")
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("IP A 3rd segment req: got %d, want 429", rec.Code)
	}

	// Manifest requests from IP A remain allowed via separate manifest bucket
	req = httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
	req.RemoteAddr = "127.0.0.1:45000"
	req.Header.Set("CF-Connecting-IP", "198.51.100.1")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("IP A manifest req after segment 429: got %d, want 200", rec.Code)
	}

	// Independent IP B (via X-Forwarded-For from loopback) still gets its own segment bucket
	req = httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
	req.RemoteAddr = "127.0.0.1:45001"
	req.Header.Set("X-Forwarded-For", "198.51.100.2, 10.0.0.1")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("IP B segment req: got %d, want 200", rec.Code)
	}

	// Non-loopback peer spoofing a new CF-Connecting-IP per request cannot bypass rate limiting
	for i := 1; i <= 2; i++ {
		req := httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
		req.RemoteAddr = "203.0.113.55:34567"
		req.Header.Set("CF-Connecting-IP", "198.51.100."+string(rune('5'+i)))
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("direct peer req %d: got %d, want 200", i, rec.Code)
		}
	}
	req = httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
	req.RemoteAddr = "203.0.113.55:34568"
	req.Header.Set("CF-Connecting-IP", "198.51.100.99")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("direct peer spoofed CF-Connecting-IP bypass attempt: got %d, want 429", rec.Code)
	}
}

func TestDefaultManifestRateLimitDefaults(t *testing.T) {
	srv, _ := setupTestOrigin(t, 24, 6)
	if srv.opts.ManifestRatePerSec != 1.5 {
		t.Errorf("ManifestRatePerSec = %v, want 1.5", srv.opts.ManifestRatePerSec)
	}
	if srv.opts.ManifestBurst != 4 {
		t.Errorf("ManifestBurst = %d, want 4", srv.opts.ManifestBurst)
	}

	h := srv.Handler()
	// Default manifest burst is 4; 5th immediate manifest request from same IP should be rate limited.
	for i := 1; i <= 4; i++ {
		req := httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
		req.RemoteAddr = "203.0.113.77:12345"
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("manifest burst req %d: got %d, want 200", i, rec.Code)
		}
	}
	req := httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
	req.RemoteAddr = "203.0.113.77:12345"
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("5th immediate manifest req: got %d, want 429", rec.Code)
	}
}

func TestExtractClientIPPriorityAndLoopbackTrust(t *testing.T) {
	// IPv4 loopback honors CF-Connecting-IP and X-Forwarded-For
	for _, remoteAddr := range []string{"127.0.0.1:9999", "[::1]:9999"} {
		req := httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
		req.RemoteAddr = remoteAddr
		req.Header.Set("X-Forwarded-For", "203.0.113.5, 10.0.0.1")
		req.Header.Set("CF-Connecting-IP", "198.51.100.99")

		if got := ExtractClientIP(req); got != "198.51.100.99" {
			t.Errorf("remote %s CF-Connecting-IP priority failed: got %q", remoteAddr, got)
		}

		req.Header.Del("CF-Connecting-IP")
		if got := ExtractClientIP(req); got != "203.0.113.5" {
			t.Errorf("remote %s X-Forwarded-For priority failed: got %q", remoteAddr, got)
		}

		req.Header.Del("X-Forwarded-For")
		wantFallback := "127.0.0.1"
		if remoteAddr == "[::1]:9999" {
			wantFallback = "::1"
		}
		if got := ExtractClientIP(req); got != wantFallback {
			t.Errorf("remote %s fallback failed: got %q, want %q", remoteAddr, got, wantFallback)
		}
	}

	// Non-loopback peers MUST ignore spoofed CF-Connecting-IP and X-Forwarded-For
	for _, tc := range []struct {
		remoteAddr string
		wantIP     string
	}{
		{remoteAddr: "203.0.113.5:12345", wantIP: "203.0.113.5"},
		{remoteAddr: "[2001:db8::1]:12345", wantIP: "2001:db8::1"},
	} {
		req := httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
		req.RemoteAddr = tc.remoteAddr
		req.Header.Set("CF-Connecting-IP", "198.51.100.99")
		req.Header.Set("X-Forwarded-For", "198.51.100.88, 10.0.0.1")

		if got := ExtractClientIP(req); got != tc.wantIP {
			t.Errorf("non-loopback %s trusted spoofed headers: got %q, want %q", tc.remoteAddr, got, tc.wantIP)
		}
	}
}

func TestExtractClientIPWithTrustedProxies(t *testing.T) {
	_, dockerBridge, err := net.ParseCIDR("172.17.0.0/16")
	if err != nil {
		t.Fatal(err)
	}
	trusted := []*net.IPNet{dockerBridge}

	req := httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
	req.RemoteAddr = "172.17.0.2:41234"
	req.Header.Set("CF-Connecting-IP", "198.51.100.42")
	if got := ExtractClientIPWithTrustedProxies(req, trusted); got != "198.51.100.42" {
		t.Errorf("trusted proxy CIDR failed: got %q, want 198.51.100.42", got)
	}

	req.RemoteAddr = "203.0.113.5:41234"
	if got := ExtractClientIPWithTrustedProxies(req, trusted); got != "203.0.113.5" {
		t.Errorf("untrusted peer with trusted proxy config: got %q, want 203.0.113.5", got)
	}
}
