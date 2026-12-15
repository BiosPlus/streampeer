package server

import (
	"context"
	"crypto/ed25519"
	"errors"
	"net"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strings"
	"sync"
	"time"

	spcrypto "github.com/BiosPlus/streampeer/host/internal/crypto"
	"golang.org/x/time/rate"
)

const (
	// ManifestSigHeader carries the unpadded Base64URL Ed25519 signature over the
	// exact stream.m3u8 response body bytes.
	ManifestSigHeader = "X-StreamPeer-Sig"

	// DefaultManifestRatePerSec is the default per-IP manifest token refill rate.
	DefaultManifestRatePerSec = 1.5

	// DefaultManifestBurst is the default per-IP manifest burst capacity.
	DefaultManifestBurst = 4
)

// Options configures the rate-limited HLS HTTP origin server.
type Options struct {
	ListenAddr              string
	HLSDir                  string
	RateLimitSegmentsPerMin int                // default 24
	RateLimitBurst          int                // default 6
	ManifestRatePerSec      float64            // default 1.5
	ManifestBurst           int                // default 4
	LimiterTTL              time.Duration      // default 5m
	ManifestSigner          ed25519.PrivateKey // optional Ed25519 key for signing .m3u8
	TrustedProxies          []*net.IPNet       // optional CIDRs trusted for proxy headers (loopback is always trusted)
}

type ipLimiterEntry struct {
	segmentLimiter  *rate.Limiter
	manifestLimiter *rate.Limiter
	lastSeen        time.Time
}

// OriginServer serves AES-128 encrypted HLS manifests and segments from RAM disk
// with strict CORS, caching, file-type allowlisting, and per-IP token-bucket rate limiting.
type OriginServer struct {
	opts     Options
	mu       sync.Mutex
	limiters map[string]*ipLimiterEntry
	httpSrv  *http.Server
}

// New creates a new OriginServer.
func New(opts Options) (*OriginServer, error) {
	if strings.TrimSpace(opts.HLSDir) == "" {
		return nil, errors.New("HLSDir is required")
	}
	if opts.RateLimitSegmentsPerMin <= 0 {
		opts.RateLimitSegmentsPerMin = 35
	}
	if opts.RateLimitBurst <= 0 {
		opts.RateLimitBurst = 6
	}
	if opts.ManifestRatePerSec <= 0 {
		opts.ManifestRatePerSec = DefaultManifestRatePerSec
	}
	if opts.ManifestBurst <= 0 {
		opts.ManifestBurst = DefaultManifestBurst
	}
	if opts.LimiterTTL <= 0 {
		opts.LimiterTTL = 5 * time.Minute
	}

	s := &OriginServer{
		opts:     opts,
		limiters: make(map[string]*ipLimiterEntry),
	}

	s.httpSrv = &http.Server{
		Addr:              opts.ListenAddr,
		Handler:           s.Handler(),
		ReadHeaderTimeout: 10 * time.Second,
	}

	return s, nil
}

// Handler returns the http.Handler for serving HLS files (useful for unit testing).
func (s *OriginServer) Handler() http.Handler {
	return http.HandlerFunc(s.serveHTTP)
}

// Run starts the HTTP origin server and shuts down gracefully when ctx is cancelled.
func (s *OriginServer) Run(ctx context.Context) error {
	ln, err := net.Listen("tcp", s.opts.ListenAddr)
	if err != nil {
		return err
	}

	cleanupDone := make(chan struct{})
	go func() {
		defer close(cleanupDone)
		ticker := time.NewTicker(time.Minute)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				s.pruneLimiters(time.Now())
			}
		}
	}()

	errCh := make(chan error, 1)
	go func() {
		if err := s.httpSrv.Serve(ln); err != nil && !errors.Is(err, http.ErrServerClosed) {
			errCh <- err
			return
		}
		errCh <- nil
	}()

	select {
	case <-ctx.Done():
		shutdownCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		_ = s.httpSrv.Shutdown(shutdownCtx)
		<-cleanupDone
		return <-errCh
	case err := <-errCh:
		return err
	}
}

func (s *OriginServer) serveHTTP(w http.ResponseWriter, r *http.Request) {
	setCORSHeaders(w)

	if r.Method == http.MethodOptions {
		w.WriteHeader(http.StatusNoContent)
		return
	}

	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}

	if r.URL.Path == "/healthz" {
		w.Header().Set("Cache-Control", "no-cache, no-store")
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte("ok\n"))
		return
	}

	cleanPath := path.Clean("/" + r.URL.Path)
	base := path.Base(cleanPath)

	// Reject directory requests, hidden dotfiles (such as .streampeer.key), and nested paths.
	if cleanPath == "/" || strings.HasPrefix(base, ".") || path.Dir(cleanPath) != "/" {
		http.NotFound(w, r)
		return
	}

	ext := strings.ToLower(filepath.Ext(base))
	isManifest := ext == ".m3u8"
	isSegment := ext == ".ts" || ext == ".m4s" || ext == ".mp4"
	if !isManifest && !isSegment {
		http.NotFound(w, r)
		return
	}

	clientIP := ExtractClientIPWithTrustedProxies(r, s.opts.TrustedProxies)
	if !s.allowRequest(clientIP, isManifest, time.Now()) {
		w.Header().Set("Retry-After", "10")
		http.Error(w, "rate limit exceeded: use P2P swarm", http.StatusTooManyRequests)
		return
	}

	fullPath := filepath.Join(s.opts.HLSDir, base)
	info, err := os.Stat(fullPath)
	if err != nil || info.IsDir() {
		http.NotFound(w, r)
		return
	}

	if isManifest {
		w.Header().Set("Cache-Control", "no-cache, no-store")
		w.Header().Set("Content-Type", "application/vnd.apple.mpegurl")
		if len(s.opts.ManifestSigner) == ed25519.PrivateKeySize {
			body, err := os.ReadFile(fullPath)
			if err != nil {
				http.NotFound(w, r)
				return
			}
			w.Header().Set(ManifestSigHeader, spcrypto.SignManifest(s.opts.ManifestSigner, body))
			w.WriteHeader(http.StatusOK)
			if r.Method != http.MethodHead {
				_, _ = w.Write(body)
			}
			return
		}
	} else {
		w.Header().Set("Cache-Control", "public, max-age=60")
		if ext == ".ts" {
			w.Header().Set("Content-Type", "video/mp2t")
		} else {
			w.Header().Set("Content-Type", "video/iso.segment")
		}
	}

	http.ServeFile(w, r, fullPath)
}

func setCORSHeaders(w http.ResponseWriter) {
	w.Header().Set("Access-Control-Allow-Origin", "*")
	w.Header().Set("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
	w.Header().Set("Access-Control-Allow-Headers", "Range, Origin, Accept")
	w.Header().Set("Access-Control-Expose-Headers", "Content-Length, Content-Range, "+ManifestSigHeader)
	w.Header().Set("Access-Control-Allow-Private-Network", "true")
}

// ExtractClientIP determines the client IP from CF-Connecting-IP, X-Forwarded-For,
// or RemoteAddr. Forwarding headers are only trusted when the direct TCP peer
// (r.RemoteAddr) is a loopback IP (e.g. local cloudflared).
func ExtractClientIP(r *http.Request) string {
	return ExtractClientIPWithTrustedProxies(r, nil)
}

// ExtractClientIPWithTrustedProxies determines the client IP from CF-Connecting-IP,
// X-Forwarded-For, or RemoteAddr. Forwarding headers are only trusted when the
// direct peer (r.RemoteAddr) is a loopback address or within trustedProxies.
func ExtractClientIPWithTrustedProxies(r *http.Request, trustedProxies []*net.IPNet) string {
	host, remoteIP := parseRemoteHost(r.RemoteAddr)
	if isTrustedProxy(remoteIP, trustedProxies) {
		if cfIP := strings.TrimSpace(r.Header.Get("CF-Connecting-IP")); cfIP != "" {
			return cfIP
		}
		if xff := strings.TrimSpace(r.Header.Get("X-Forwarded-For")); xff != "" {
			first, _, _ := strings.Cut(xff, ",")
			if trimmed := strings.TrimSpace(first); trimmed != "" {
				return trimmed
			}
		}
	}
	return host
}

func parseRemoteHost(remoteAddr string) (string, net.IP) {
	trimmed := strings.TrimSpace(remoteAddr)
	host, _, err := net.SplitHostPort(trimmed)
	if err == nil && host != "" {
		return host, net.ParseIP(host)
	}
	unbracketed := strings.TrimPrefix(strings.TrimSuffix(trimmed, "]"), "[")
	return unbracketed, net.ParseIP(unbracketed)
}

func isTrustedProxy(remoteIP net.IP, trustedProxies []*net.IPNet) bool {
	if remoteIP == nil {
		return false
	}
	if remoteIP.IsLoopback() {
		return true
	}
	for _, cidr := range trustedProxies {
		if cidr != nil && cidr.Contains(remoteIP) {
			return true
		}
	}
	return false
}

func (s *OriginServer) allowRequest(ip string, isManifest bool, now time.Time) bool {
	s.mu.Lock()
	entry, ok := s.limiters[ip]
	if !ok {
		segRate := rate.Limit(float64(s.opts.RateLimitSegmentsPerMin) / 60.0)
		entry = &ipLimiterEntry{
			segmentLimiter:  rate.NewLimiter(segRate, s.opts.RateLimitBurst),
			manifestLimiter: rate.NewLimiter(rate.Limit(s.opts.ManifestRatePerSec), s.opts.ManifestBurst),
			lastSeen:        now,
		}
		s.limiters[ip] = entry
	} else {
		entry.lastSeen = now
	}
	s.mu.Unlock()

	if isManifest {
		return entry.manifestLimiter.AllowN(now, 1)
	}
	return entry.segmentLimiter.AllowN(now, 1)
}

func (s *OriginServer) pruneLimiters(now time.Time) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for ip, entry := range s.limiters {
		if now.Sub(entry.lastSeen) > s.opts.LimiterTTL {
			delete(s.limiters, ip)
		}
	}
}
