package server

import (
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

	// IP A uses its burst of 2 segment requests -> 3rd returns 429
	for i := 1; i <= 2; i++ {
		req := httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
		req.Header.Set("CF-Connecting-IP", "198.51.100.1")
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("IP A segment req %d: got %d, want 200", i, rec.Code)
		}
	}

	req := httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
	req.Header.Set("CF-Connecting-IP", "198.51.100.1")
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("IP A 3rd segment req: got %d, want 429", rec.Code)
	}

	// Manifest requests from IP A remain allowed via separate manifest bucket
	req = httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
	req.Header.Set("CF-Connecting-IP", "198.51.100.1")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("IP A manifest req after segment 429: got %d, want 200", rec.Code)
	}

	// Independent IP B (via X-Forwarded-For) still gets its own segment bucket
	req = httptest.NewRequest(http.MethodGet, "/seg_00001.ts", nil)
	req.Header.Set("X-Forwarded-For", "198.51.100.2, 10.0.0.1")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("IP B segment req: got %d, want 200", rec.Code)
	}
}

func TestExtractClientIPPriority(t *testing.T) {
	req := httptest.NewRequest(http.MethodGet, "/stream.m3u8", nil)
	req.RemoteAddr = "127.0.0.1:9999"
	req.Header.Set("X-Forwarded-For", "203.0.113.5, 10.0.0.1")
	req.Header.Set("CF-Connecting-IP", "198.51.100.99")

	if got := ExtractClientIP(req); got != "198.51.100.99" {
		t.Errorf("CF-Connecting-IP priority failed: got %q", got)
	}

	req.Header.Del("CF-Connecting-IP")
	if got := ExtractClientIP(req); got != "203.0.113.5" {
		t.Errorf("X-Forwarded-For priority failed: got %q", got)
	}

	req.Header.Del("X-Forwarded-For")
	if got := ExtractClientIP(req); got != "127.0.0.1" {
		t.Errorf("RemoteAddr fallback failed: got %q", got)
	}
}
