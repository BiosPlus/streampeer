use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use ed25519_dalek::SigningKey;
use futures_util::StreamExt;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::crypto::sign_manifest;

pub const MANIFEST_SIG_HEADER: &str = "X-StreamPeer-Sig";

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BroadcasterStats {
    pub running: bool,
    pub uptime_sec: u64,
    pub active_peers: usize,
    pub total_requests: u64,
    pub manifest_requests: u64,
    pub segment_requests: u64,
    pub rate_limited_429: u64,
    pub bytes_sent_total: u64,
    pub upload_bps: u64,
    pub ram_disk_bytes: u64,
    pub segment_count: usize,
}

struct TokenBucket {
    tokens: f64,
    capacity: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(rate_per_sec: f64, burst: usize) -> Self {
        let cap = burst.max(1) as f64;
        Self {
            tokens: cap,
            capacity: cap,
            refill_per_sec: rate_per_sec,
            last_refill: Instant::now(),
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct IpState {
    segment_bucket: TokenBucket,
    manifest_bucket: TokenBucket,
    last_seen: Instant,
}

pub struct OriginMetrics {
    pub started_at: Instant,
    pub total_requests: AtomicU64,
    pub manifest_requests: AtomicU64,
    pub segment_requests: AtomicU64,
    pub rate_limited_429: AtomicU64,
    pub bytes_sent_total: AtomicU64,
    pub prev_sample_bytes: AtomicU64,
    pub last_upload_bps: AtomicU64,
    ip_table: Mutex<HashMap<String, IpState>>,
    seg_rate_per_min: u32,
    seg_burst: u32,
}

impl OriginMetrics {
    pub fn new(seg_rate_per_min: u32, seg_burst: u32) -> Self {
        Self {
            started_at: Instant::now(),
            total_requests: AtomicU64::new(0),
            manifest_requests: AtomicU64::new(0),
            segment_requests: AtomicU64::new(0),
            rate_limited_429: AtomicU64::new(0),
            bytes_sent_total: AtomicU64::new(0),
            prev_sample_bytes: AtomicU64::new(0),
            last_upload_bps: AtomicU64::new(0),
            ip_table: Mutex::new(HashMap::new()),
            seg_rate_per_min: seg_rate_per_min.max(1),
            seg_burst: seg_burst.max(1),
        }
    }

    pub fn allow(&self, ip: &str, is_manifest: bool) -> bool {
        let now = Instant::now();
        let mut map = self.ip_table.lock().unwrap();
        let entry = map.entry(ip.to_string()).or_insert_with(|| IpState {
            segment_bucket: TokenBucket::new(
                f64::from(self.seg_rate_per_min) / 60.0,
                self.seg_burst as usize,
            ),
            manifest_bucket: TokenBucket::new(1.5, 4),
            last_seen: now,
        });
        entry.last_seen = now;
        if is_manifest {
            entry.manifest_bucket.allow(now)
        } else {
            entry.segment_bucket.allow(now)
        }
    }

    pub fn sample_snapshot(&self, hls_dir: &Path, running: bool) -> BroadcasterStats {
        let total_bytes = self.bytes_sent_total.load(Ordering::Relaxed);
        let prev = self.prev_sample_bytes.swap(total_bytes, Ordering::Relaxed);
        let delta = total_bytes.saturating_sub(prev);
        self.last_upload_bps.store(delta, Ordering::Relaxed);

        let now = Instant::now();
        let active_peers = {
            let mut map = self.ip_table.lock().unwrap();
            map.retain(|_, v| now.duration_since(v.last_seen) < Duration::from_secs(300));
            map.values()
                .filter(|v| now.duration_since(v.last_seen) < Duration::from_secs(30))
                .count()
        };

        let (ram_disk_bytes, segment_count) = inspect_hls_dir(hls_dir);

        BroadcasterStats {
            running,
            uptime_sec: self.started_at.elapsed().as_secs(),
            active_peers,
            total_requests: self.total_requests.load(Ordering::Relaxed),
            manifest_requests: self.manifest_requests.load(Ordering::Relaxed),
            segment_requests: self.segment_requests.load(Ordering::Relaxed),
            rate_limited_429: self.rate_limited_429.load(Ordering::Relaxed),
            bytes_sent_total: total_bytes,
            upload_bps: delta,
            ram_disk_bytes,
            segment_count,
        }
    }
}

fn inspect_hls_dir(dir: &Path) -> (u64, usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut total = 0u64;
    let mut segs = 0usize;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total += meta.len();
                if let Some(name) = entry.file_name().to_str() {
                    if name.ends_with(".ts") || name.ends_with(".m4s") {
                        segs += 1;
                    }
                }
            }
        }
    }
    (total, segs)
}

#[derive(Clone)]
struct ServerState {
    hls_dir: PathBuf,
    signing_key: Arc<SigningKey>,
    metrics: Arc<OriginMetrics>,
    screencast_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
    screencast_token: String,
}

pub struct RunningOrigin {
    pub shutdown_tx: oneshot::Sender<()>,
    pub metrics: Arc<OriginMetrics>,
    pub screencast_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
    pub screencast_token: String,
}

fn generate_screencast_token() -> String {
    let mut buf = [0u8; 16];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub async fn start_origin_server(
    port: u16,
    hls_dir: PathBuf,
    signing_key: SigningKey,
    seg_rate_per_min: u32,
    seg_burst: u32,
) -> Result<RunningOrigin, String> {
    let metrics = Arc::new(OriginMetrics::new(seg_rate_per_min, seg_burst));
    let screencast_tx = Arc::new(Mutex::new(None));
    let screencast_token = generate_screencast_token();

    let state = ServerState {
        hls_dir,
        signing_key: Arc::new(signing_key),
        metrics: Arc::clone(&metrics),
        screencast_tx: Arc::clone(&screencast_tx),
        screencast_token: screencast_token.clone(),
    };

    let app = Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/_screencast", get(ws_screencast_handler))
        .route("/{filename}", get(serve_hls_file).options(cors_preflight))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind http origin {addr}: {e}"))?;

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        })
        .await;
    });

    Ok(RunningOrigin {
        shutdown_tx,
        metrics,
        screencast_tx,
        screencast_token,
    })
}

async fn cors_preflight() -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    apply_cors_headers(resp.headers_mut());
    resp
}

fn apply_cors_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Range, Origin, Accept"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Content-Length, Content-Range, X-StreamPeer-Sig"),
    );
    headers.insert(
        header::HeaderName::from_static("access-control-allow-private-network"),
        HeaderValue::from_static("true"),
    );
}

fn extract_client_ip(headers: &HeaderMap, remote: SocketAddr) -> String {
    // Only trust proxy forwarding headers when the TCP peer is local loopback (e.g. cloudflared).
    if remote.ip().is_loopback() {
        if let Some(v) = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
        {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if let Some(v) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(first) = v.split(',').next() {
                let trimmed = first.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }
    remote.ip().to_string()
}

/// Validates that a `/_screencast` WebSocket `Origin` header comes strictly from
/// loopback (`localhost`, `127.0.0.1`, `[::1]`) or the Tauri desktop WebView (`tauri://localhost`, `http(s)://tauri.localhost`).
pub fn is_allowed_screencast_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return false;
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if rest.contains('/') || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return false;
    }

    if scheme_lower == "tauri" {
        return rest.eq_ignore_ascii_case("localhost");
    }
    if scheme_lower != "http" && scheme_lower != "https" {
        return false;
    }

    let host = if rest.starts_with('[') {
        match rest.find(']') {
            Some(end) => {
                let after = &rest[end + 1..];
                if !after.is_empty()
                    && !after
                        .strip_prefix(':')
                        .map(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
                        .unwrap_or(false)
                {
                    return false;
                }
                &rest[..=end]
            }
            None => return false,
        }
    } else if let Some((h, port)) = rest.rsplit_once(':') {
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        h
    } else {
        rest
    };

    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "[::1]"
        || host.eq_ignore_ascii_case("tauri.localhost")
}

/// Identifies direct loopback requests coming from the local Tauri desktop host
/// preview player (never proxied through `cloudflared` or external viewers) so
/// local preview polling does not trip `OriginMetrics` 429 rate limits or
/// inflate viewer `activePeers` / `bytesSentTotal` stats.
pub fn is_host_preview_request(remote: SocketAddr, headers: &HeaderMap) -> bool {
    if !remote.ip().is_loopback() {
        return false;
    }
    if headers.contains_key("cf-connecting-ip") || headers.contains_key("x-forwarded-for") {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let trimmed = origin.trim();
    trimmed.eq_ignore_ascii_case("tauri://localhost")
        || trimmed.eq_ignore_ascii_case("http://tauri.localhost")
        || trimmed.eq_ignore_ascii_case("https://tauri.localhost")
        || trimmed.eq_ignore_ascii_case("http://localhost:1420")
        || trimmed.eq_ignore_ascii_case("http://127.0.0.1:1420")
}

async fn serve_hls_file(
    State(state): State<ServerState>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    method: Method,
    headers: HeaderMap,
    AxumPath(filename): AxumPath<String>,
) -> Response {
    // Reject dotfiles (.streampeer.key, .streampeer.keyinfo), traversal, or non-HLS files
    if filename.starts_with('.') || filename.contains('/') || filename.contains('\\') {
        let mut resp = StatusCode::NOT_FOUND.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    }

    let lower = filename.to_lowercase();
    let is_manifest = lower.ends_with(".m3u8");
    let is_segment = lower.ends_with(".ts") || lower.ends_with(".m4s") || lower.ends_with(".mp4");
    if !is_manifest && !is_segment {
        let mut resp = StatusCode::NOT_FOUND.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    }

    let is_host_preview = is_host_preview_request(remote, &headers);

    if !is_host_preview {
        state.metrics.total_requests.fetch_add(1, Ordering::Relaxed);
        if is_manifest {
            state
                .metrics
                .manifest_requests
                .fetch_add(1, Ordering::Relaxed);
        } else {
            state
                .metrics
                .segment_requests
                .fetch_add(1, Ordering::Relaxed);
        }

        let client_ip = extract_client_ip(&headers, remote);
        if !state.metrics.allow(&client_ip, is_manifest) {
            state
                .metrics
                .rate_limited_429
                .fetch_add(1, Ordering::Relaxed);
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                "rate limit exceeded: use P2P swarm",
            )
                .into_response();
            apply_cors_headers(resp.headers_mut());
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
            return resp;
        }
    }

    let full_path = state.hls_dir.join(&filename);
    let Ok(bytes) = tokio::fs::read(&full_path).await else {
        let mut resp = StatusCode::NOT_FOUND.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    };

    let len = bytes.len() as u64;
    if method != Method::HEAD && !is_host_preview {
        state
            .metrics
            .bytes_sent_total
            .fetch_add(len, Ordering::Relaxed);
    }

    let mut resp = if method == Method::HEAD {
        StatusCode::OK.into_response()
    } else {
        (StatusCode::OK, bytes.clone()).into_response()
    };

    apply_cors_headers(resp.headers_mut());
    if is_manifest {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store"),
        );
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        let sig = sign_manifest(&state.signing_key, &bytes);
        if let Ok(hv) = HeaderValue::from_str(&sig) {
            resp.headers_mut().insert(MANIFEST_SIG_HEADER, hv);
        }
    } else {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=60"),
        );
        let ct = if lower.ends_with(".ts") {
            "video/mp2t"
        } else {
            "video/iso.segment"
        };
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    }

    resp
}

#[derive(Deserialize)]
struct ScreencastQuery {
    token: Option<String>,
}

async fn ws_screencast_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<ScreencastQuery>,
    State(state): State<ServerState>,
) -> Response {
    if !remote.ip().is_loopback() {
        return (
            StatusCode::FORBIDDEN,
            "screencast requires loopback connection",
        )
            .into_response();
    }

    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_allowed_screencast_origin(origin) {
        return (StatusCode::FORBIDDEN, "screencast origin not allowed").into_response();
    }

    let token_ok = query
        .token
        .as_deref()
        .map(|t| t == state.screencast_token)
        .unwrap_or(false);
    if !token_ok {
        return (StatusCode::FORBIDDEN, "invalid screencast session token").into_response();
    }

    ws.on_upgrade(move |socket| handle_screencast_socket(socket, state))
}

async fn handle_screencast_socket(mut socket: WebSocket, state: ServerState) {
    while let Some(Ok(msg)) = socket.next().await {
        if let Message::Binary(data) = msg {
            let tx_opt = state.screencast_tx.lock().unwrap().clone();
            if let Some(tx) = tx_opt {
                if tx.send(data.to_vec()).await.is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screencast_origin_allows_only_loopback_and_tauri() {
        assert!(is_allowed_screencast_origin("tauri://localhost"));
        assert!(is_allowed_screencast_origin("http://tauri.localhost"));
        assert!(is_allowed_screencast_origin("https://tauri.localhost"));
        assert!(is_allowed_screencast_origin("http://localhost:1420"));
        assert!(is_allowed_screencast_origin("http://127.0.0.1:8080"));
        assert!(is_allowed_screencast_origin("https://[::1]:1420"));

        assert!(!is_allowed_screencast_origin(""));
        assert!(!is_allowed_screencast_origin("null"));
        assert!(!is_allowed_screencast_origin("https://evil.example"));
        assert!(!is_allowed_screencast_origin(
            "http://localhost.evil.example"
        ));
        assert!(!is_allowed_screencast_origin(
            "http://127.0.0.1.evil.example:1420"
        ));
        assert!(!is_allowed_screencast_origin(
            "http://localhost@evil.example"
        ));
        assert!(!is_allowed_screencast_origin("file:///etc/passwd"));
    }

    #[test]
    fn extract_client_ip_ignores_proxy_headers_from_non_loopback() {
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.5"));

        let loopback: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        assert_eq!(extract_client_ip(&headers, loopback), "203.0.113.5");

        let external: SocketAddr = "198.51.100.9:54321".parse().unwrap();
        assert_eq!(extract_client_ip(&headers, external), "198.51.100.9");
    }

    #[test]
    fn host_preview_request_matches_only_direct_desktop_loopback() {
        let loopback: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        let external: SocketAddr = "198.51.100.9:54321".parse().unwrap();

        for allowed in [
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "http://localhost:1420",
            "http://127.0.0.1:1420",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, HeaderValue::from_static(allowed));
            assert!(is_host_preview_request(loopback, &headers));
            assert!(!is_host_preview_request(external, &headers));

            // Proxied requests via cloudflared must NOT bypass metrics/rate limits
            headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.5"));
            assert!(!is_host_preview_request(loopback, &headers));
        }

        // Local web viewer origin should still be counted as a real viewer
        let mut viewer_headers = HeaderMap::new();
        viewer_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:5173"),
        );
        assert!(!is_host_preview_request(loopback, &viewer_headers));

        // Missing origin is not treated as host preview
        assert!(!is_host_preview_request(loopback, &HeaderMap::new()));
    }
}
