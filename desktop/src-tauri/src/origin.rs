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
        ConnectInfo, Path as AxumPath, State,
    },
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use ed25519_dalek::SigningKey;
use futures_util::StreamExt;
use serde::Serialize;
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
}

pub struct RunningOrigin {
    pub shutdown_tx: oneshot::Sender<()>,
    pub metrics: Arc<OriginMetrics>,
    pub screencast_tx: Arc<Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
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

    let state = ServerState {
        hls_dir,
        signing_key: Arc::new(signing_key),
        metrics: Arc::clone(&metrics),
        screencast_tx: Arc::clone(&screencast_tx),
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
    if let Some(v) = headers.get("cf-connecting-ip").and_then(|v| v.to_str().ok()) {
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
    remote.ip().to_string()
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

    state.metrics.total_requests.fetch_add(1, Ordering::Relaxed);
    if is_manifest {
        state.metrics.manifest_requests.fetch_add(1, Ordering::Relaxed);
    } else {
        state.metrics.segment_requests.fetch_add(1, Ordering::Relaxed);
    }

    let client_ip = extract_client_ip(&headers, remote);
    if !state.metrics.allow(&client_ip, is_manifest) {
        state.metrics.rate_limited_429.fetch_add(1, Ordering::Relaxed);
        let mut resp = (StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded: use P2P swarm")
            .into_response();
        apply_cors_headers(resp.headers_mut());
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
        return resp;
    }

    let full_path = state.hls_dir.join(&filename);
    let Ok(bytes) = tokio::fs::read(&full_path).await else {
        let mut resp = StatusCode::NOT_FOUND.into_response();
        apply_cors_headers(resp.headers_mut());
        return resp;
    };

    let len = bytes.len() as u64;
    if method != Method::HEAD {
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

async fn ws_screencast_handler(
    ws: WebSocketUpgrade,
    State(state): State<ServerState>,
) -> Response {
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
