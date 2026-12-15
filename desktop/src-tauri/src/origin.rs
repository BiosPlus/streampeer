use std::{
    collections::HashMap,
    io::SeekFrom,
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
        ConnectInfo, FromRequestParts, Path as AxumPath, Query, State,
    },
    http::{header, request::Parts, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use ed25519_dalek::SigningKey;
use futures_util::StreamExt;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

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
        let mut map = self.ip_table.lock().unwrap_or_else(|e| e.into_inner());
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

    pub async fn sample_snapshot(&self, hls_dir: &Path, running: bool) -> BroadcasterStats {
        let total_bytes = self.bytes_sent_total.load(Ordering::Relaxed);
        let prev = self.prev_sample_bytes.swap(total_bytes, Ordering::Relaxed);
        let delta = total_bytes.saturating_sub(prev);
        self.last_upload_bps.store(delta, Ordering::Relaxed);

        let now = Instant::now();
        let active_peers = {
            let mut map = self.ip_table.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, v| now.duration_since(v.last_seen) < Duration::from_secs(300));
            map.values()
                .filter(|v| now.duration_since(v.last_seen) < Duration::from_secs(30))
                .count()
        };

        let (ram_disk_bytes, segment_count) = inspect_hls_dir(hls_dir).await;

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

async fn inspect_hls_dir(dir: &Path) -> (u64, usize) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return (0, 0);
    };
    let mut total = 0u64;
    let mut segs = 0usize;
    while let Ok(Some(entry)) = entries.next_entry().await {
        if let Ok(meta) = entry.metadata().await {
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
    pub local_addr: SocketAddr,
    pub shutdown_tx: Option<oneshot::Sender<()>>,
    pub server_task: Option<JoinHandle<()>>,
    pub metrics: Arc<OriginMetrics>,
    pub screencast_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
    pub screencast_token: String,
}

pub struct OriginRouterBundle {
    pub router: Router,
    pub metrics: Arc<OriginMetrics>,
    pub screencast_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
    pub screencast_token: String,
}

impl RunningOrigin {
    pub fn signal_shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }

    pub async fn stop(mut self) {
        self.signal_shutdown();
        if let Some(task) = self.server_task.take() {
            let _ = task.await;
        }
    }
}

fn generate_screencast_token() -> String {
    let mut buf = [0u8; 16];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Builds the Axum origin `Router` along with its shared metrics, screencast channel slot,
/// and per-session screencast WebSocket token.
pub fn create_origin_router(
    hls_dir: PathBuf,
    signing_key: SigningKey,
    seg_rate_per_min: u32,
    seg_burst: u32,
) -> OriginRouterBundle {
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

    OriginRouterBundle {
        router: build_origin_router(state),
        metrics,
        screencast_tx,
        screencast_token,
    }
}

pub async fn start_origin_server(
    port: u16,
    hls_dir: PathBuf,
    signing_key: SigningKey,
    seg_rate_per_min: u32,
    seg_burst: u32,
) -> Result<RunningOrigin, String> {
    let bundle = create_origin_router(hls_dir, signing_key, seg_rate_per_min, seg_burst);
    let app = bundle.router;

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind http origin {addr}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("origin local_addr {addr}: {e}"))?;

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let server_task = tokio::spawn(async move {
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
        local_addr,
        shutdown_tx: Some(shutdown_tx),
        server_task: Some(server_task),
        metrics: bundle.metrics,
        screencast_tx: bundle.screencast_tx,
        screencast_token: bundle.screencast_token,
    })
}

fn build_origin_router(state: ServerState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/_screencast", get(ws_screencast_handler))
        .route("/{filename}", get(serve_hls_file).options(cors_preflight))
        .with_state(state)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRangeOutcome {
    Satisfiable { start: u64, end: u64 },
    Unsatisfiable,
    Ignore,
}

fn parse_ascii_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

/// Parses a single HTTP `Range: bytes=...` header (RFC 9110 §14.1.2) against `total` bytes.
/// Supports `bytes=start-end`, `bytes=start-`, and `bytes=-suffix`.
pub fn parse_byte_range(header_val: &str, total: u64) -> ByteRangeOutcome {
    let trimmed = header_val.trim();
    if trimmed.len() < 6 || !trimmed[..6].eq_ignore_ascii_case("bytes=") {
        return ByteRangeOutcome::Ignore;
    }
    let spec = trimmed[6..].trim();
    // Multi-range requests (comma-separated) are ignored per RFC 9110 (serve full 200 OK).
    if spec.contains(',') {
        return ByteRangeOutcome::Ignore;
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return ByteRangeOutcome::Unsatisfiable;
    };

    if total == 0 {
        return ByteRangeOutcome::Unsatisfiable;
    }

    match (start_str.is_empty(), end_str.is_empty()) {
        (true, true) => ByteRangeOutcome::Unsatisfiable,
        (true, false) => {
            // Suffix range: bytes=-suffix
            let Some(suffix) = parse_ascii_u64(end_str) else {
                return ByteRangeOutcome::Unsatisfiable;
            };
            if suffix == 0 {
                return ByteRangeOutcome::Unsatisfiable;
            }
            let start = total.saturating_sub(suffix);
            ByteRangeOutcome::Satisfiable {
                start,
                end: total - 1,
            }
        }
        (false, true) => {
            // Open-ended range: bytes=start-
            let Some(start) = parse_ascii_u64(start_str) else {
                return ByteRangeOutcome::Unsatisfiable;
            };
            if start >= total {
                return ByteRangeOutcome::Unsatisfiable;
            }
            ByteRangeOutcome::Satisfiable {
                start,
                end: total - 1,
            }
        }
        (false, false) => {
            // Explicit range: bytes=start-end
            let (Some(start), Some(end)) = (parse_ascii_u64(start_str), parse_ascii_u64(end_str))
            else {
                return ByteRangeOutcome::Unsatisfiable;
            };
            if start > end || start >= total {
                return ByteRangeOutcome::Unsatisfiable;
            }
            ByteRangeOutcome::Satisfiable {
                start,
                end: end.min(total - 1),
            }
        }
    }
}

fn apply_segment_headers(headers: &mut HeaderMap, lower_filename: &str) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let ct = if lower_filename.ends_with(".ts") {
        "video/mp2t"
    } else {
        "video/iso.segment"
    };
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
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

    if is_manifest {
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

        let sig = sign_manifest(&state.signing_key, &bytes);
        let mut resp = if method == Method::HEAD {
            StatusCode::OK.into_response()
        } else {
            (StatusCode::OK, bytes).into_response()
        };

        apply_cors_headers(resp.headers_mut());
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store"),
        );
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        if let Ok(hv) = HeaderValue::from_str(&len.to_string()) {
            resp.headers_mut().insert(header::CONTENT_LENGTH, hv);
        }
        if let Ok(hv) = HeaderValue::from_str(&sig) {
            resp.headers_mut().insert(MANIFEST_SIG_HEADER, hv);
        }
        return resp;
    }

    // Segment response (.ts, .m4s, .mp4) with HTTP Range support
    let Ok(meta) = tokio::fs::metadata(&full_path).await else {
        let mut resp = StatusCode::NOT_FOUND.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    };
    if !meta.is_file() {
        let mut resp = StatusCode::NOT_FOUND.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    }
    let total = meta.len();

    let range_outcome = headers.get(header::RANGE).map(|hv| match hv.to_str() {
        Ok(s) => parse_byte_range(s, total),
        Err(_) => ByteRangeOutcome::Unsatisfiable,
    });

    match range_outcome {
        Some(ByteRangeOutcome::Unsatisfiable) => {
            let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            apply_cors_headers(resp.headers_mut());
            apply_segment_headers(resp.headers_mut(), &lower);
            if let Ok(hv) = HeaderValue::from_str(&format!("bytes */{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, hv);
            }
            resp
        }
        Some(ByteRangeOutcome::Satisfiable { start, end }) => {
            let slice_len = end - start + 1;
            let mut resp = if method == Method::HEAD {
                StatusCode::PARTIAL_CONTENT.into_response()
            } else {
                let Ok(mut file) = tokio::fs::File::open(&full_path).await else {
                    let mut r = StatusCode::NOT_FOUND.into_response();
                    apply_cors_headers(r.headers_mut());
                    return r;
                };
                if file.seek(SeekFrom::Start(start)).await.is_err() {
                    let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                    apply_cors_headers(r.headers_mut());
                    apply_segment_headers(r.headers_mut(), &lower);
                    if let Ok(hv) = HeaderValue::from_str(&format!("bytes */{total}")) {
                        r.headers_mut().insert(header::CONTENT_RANGE, hv);
                    }
                    return r;
                }
                let mut buf = vec![0u8; slice_len as usize];
                if file.read_exact(&mut buf).await.is_err() {
                    let mut r = StatusCode::NOT_FOUND.into_response();
                    apply_cors_headers(r.headers_mut());
                    return r;
                }
                if !is_host_preview {
                    state
                        .metrics
                        .bytes_sent_total
                        .fetch_add(slice_len, Ordering::Relaxed);
                }
                (StatusCode::PARTIAL_CONTENT, buf).into_response()
            };

            apply_cors_headers(resp.headers_mut());
            apply_segment_headers(resp.headers_mut(), &lower);
            if let Ok(hv) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, hv);
            }
            if let Ok(hv) = HeaderValue::from_str(&slice_len.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, hv);
            }
            resp
        }
        None | Some(ByteRangeOutcome::Ignore) => {
            let mut resp = if method == Method::HEAD {
                StatusCode::OK.into_response()
            } else {
                let Ok(bytes) = tokio::fs::read(&full_path).await else {
                    let mut r = StatusCode::NOT_FOUND.into_response();
                    apply_cors_headers(r.headers_mut());
                    return r;
                };
                if !is_host_preview {
                    state
                        .metrics
                        .bytes_sent_total
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
                (StatusCode::OK, bytes).into_response()
            };

            apply_cors_headers(resp.headers_mut());
            apply_segment_headers(resp.headers_mut(), &lower);
            if let Ok(hv) = HeaderValue::from_str(&total.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, hv);
            }
            resp
        }
    }
}

#[derive(Deserialize)]
struct ScreencastQuery {
    token: Option<String>,
}

struct OptionalWebSocketUpgrade(Option<WebSocketUpgrade>);

impl<S: Send + Sync> FromRequestParts<S> for OptionalWebSocketUpgrade {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            WebSocketUpgrade::from_request_parts(parts, state)
                .await
                .ok(),
        ))
    }
}

async fn ws_screencast_handler(
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<ScreencastQuery>,
    State(state): State<ServerState>,
    OptionalWebSocketUpgrade(ws): OptionalWebSocketUpgrade,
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

    let Some(ws) = ws else {
        return (StatusCode::UPGRADE_REQUIRED, "websocket upgrade required").into_response();
    };

    ws.on_upgrade(move |socket| handle_screencast_socket(socket, state))
}

async fn handle_screencast_socket(mut socket: WebSocket, state: ServerState) {
    while let Some(Ok(msg)) = socket.next().await {
        if let Message::Binary(data) = msg {
            let tx_opt = state
                .screencast_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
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

    #[test]
    fn parse_byte_range_handles_explicit_open_suffix_and_invalid_ranges() {
        assert_eq!(
            parse_byte_range("bytes=0-3", 10),
            ByteRangeOutcome::Satisfiable { start: 0, end: 3 }
        );
        assert_eq!(
            parse_byte_range("bytes=5-999", 10),
            ByteRangeOutcome::Satisfiable { start: 5, end: 9 }
        );
        assert_eq!(
            parse_byte_range("BYTES=4-", 10),
            ByteRangeOutcome::Satisfiable { start: 4, end: 9 }
        );
        assert_eq!(
            parse_byte_range("bytes=-3", 10),
            ByteRangeOutcome::Satisfiable { start: 7, end: 9 }
        );
        assert_eq!(
            parse_byte_range("bytes=-50", 10),
            ByteRangeOutcome::Satisfiable { start: 0, end: 9 }
        );

        for invalid in [
            "bytes=10-12",
            "bytes=10-",
            "bytes=5-2",
            "bytes=-0",
            "bytes=-",
            "bytes=abc-def",
            "bytes=+1-2",
            "bytes=",
        ] {
            assert_eq!(
                parse_byte_range(invalid, 10),
                ByteRangeOutcome::Unsatisfiable,
                "expected `{invalid}` to be unsatisfiable"
            );
        }
        assert_eq!(
            parse_byte_range("bytes=0-0", 0),
            ByteRangeOutcome::Unsatisfiable
        );
        assert_eq!(parse_byte_range("items=0-5", 10), ByteRangeOutcome::Ignore);
        assert_eq!(
            parse_byte_range("bytes=0-1, 4-5", 10),
            ByteRangeOutcome::Ignore
        );
    }

    async fn send_raw_http(addr: SocketAddr, req: &str) -> (String, Vec<u8>) {
        use tokio::io::AsyncWriteExt;

        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let split = buf
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("missing HTTP header terminator");
        let head = String::from_utf8_lossy(&buf[..split]).to_string();
        let body = buf[split + 4..].to_vec();
        (head, body)
    }

    #[tokio::test]
    async fn origin_http_range_serves_200_206_and_416() {
        let dir = std::env::temp_dir().join(format!(
            "streampeer-origin-range-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seg_00001.ts"), b"0123456789").unwrap();

        let metrics = Arc::new(OriginMetrics::new(120, 20));
        let state = ServerState {
            hls_dir: dir.clone(),
            signing_key: Arc::new(crate::crypto::generate_manifest_signer()),
            metrics: Arc::clone(&metrics),
            screencast_tx: Arc::new(Mutex::new(None)),
            screencast_token: "test-token".to_string(),
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let app = build_origin_router(state);
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
        });

        // 1. Full 200 OK without Range
        let (head, body) = send_raw_http(
            addr,
            &format!("GET /seg_00001.ts HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        let head_lower = head.to_ascii_lowercase();
        assert!(head.starts_with("HTTP/1.1 200 OK"), "head: {head}");
        assert!(head_lower.contains("accept-ranges: bytes"));
        assert!(head_lower.contains("content-length: 10"));
        assert_eq!(body, b"0123456789");

        // 2. Partial 206 with explicit range
        let (head, body) = send_raw_http(
            addr,
            &format!(
                "GET /seg_00001.ts HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=2-5\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        let head_lower = head.to_ascii_lowercase();
        assert!(
            head.starts_with("HTTP/1.1 206 Partial Content"),
            "head: {head}"
        );
        assert!(head_lower.contains("accept-ranges: bytes"));
        assert!(head_lower.contains("content-range: bytes 2-5/10"));
        assert!(head_lower.contains("content-length: 4"));
        assert_eq!(body, b"2345");

        // 3. Partial 206 with suffix range
        let (head, body) = send_raw_http(
            addr,
            &format!(
                "GET /seg_00001.ts HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=-4\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        let head_lower = head.to_ascii_lowercase();
        assert!(
            head.starts_with("HTTP/1.1 206 Partial Content"),
            "head: {head}"
        );
        assert!(head_lower.contains("content-range: bytes 6-9/10"));
        assert_eq!(body, b"6789");

        // 4. HEAD with range returns 206 and empty body
        let (head, body) = send_raw_http(
            addr,
            &format!(
                "HEAD /seg_00001.ts HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=1-3\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        let head_lower = head.to_ascii_lowercase();
        assert!(
            head.starts_with("HTTP/1.1 206 Partial Content"),
            "head: {head}"
        );
        assert!(head_lower.contains("content-range: bytes 1-3/10"));
        assert!(head_lower.contains("content-length: 3"));
        assert!(body.is_empty());

        // 5. Invalid range returns 416 Range Not Satisfiable
        let (head, _body) = send_raw_http(
            addr,
            &format!(
                "GET /seg_00001.ts HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=50-60\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        let head_lower = head.to_ascii_lowercase();
        assert!(
            head.starts_with("HTTP/1.1 416 Range Not Satisfiable"),
            "head: {head}"
        );
        assert!(head_lower.contains("content-range: bytes */10"));

        let _ = shutdown_tx.send(());
        let _ = server.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn poisoned_mutex_recovers_without_panicking() {
        let metrics = Arc::new(OriginMetrics::new(60, 10));
        let metrics_clone = Arc::clone(&metrics);
        let _ = std::thread::spawn(move || {
            let _guard = metrics_clone.ip_table.lock().unwrap();
            panic!("intentional poison");
        })
        .join();

        assert!(metrics.allow("127.0.0.1", false));
        let dir =
            std::env::temp_dir().join(format!("streampeer-poison-test-{}", std::process::id()));
        let snap = metrics.sample_snapshot(&dir, true).await;
        assert_eq!(snap.active_peers, 1);
    }
}
