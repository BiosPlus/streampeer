pub mod crypto;
pub mod origin;
pub mod p2p_seeder;
pub mod pipeline;
pub mod vpn;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEndedEvent {
    pub reason: String,
    pub is_error: bool,
}

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::{
    process::Child,
    sync::{mpsc, oneshot, Mutex},
    task::JoinHandle,
};
use zeroize::Zeroize;

use crate::{
    crypto::{encrypt_invite_v3, generate_manifest_signer, generate_salt},
    origin::{start_origin_server, BroadcasterStats, OriginMetrics, RunningOrigin},
    p2p_seeder::{start_p2p_seeder, RunningP2PSeeder},
    pipeline::{
        binary_exists, cleanup_hls_dir, default_ram_disk_dir, is_ram_backed_dir, prepare_hls_dir,
        spawn_rtmp_ffmpeg, spawn_screencast_ffmpeg, spawn_ytdlp_pipeline, start_cloudflared_tunnel,
        unmount_macos_ram_disk, LogEvent, YtdlpOptions,
    },
    vpn::{
        connect_vpn as vpn_connect_impl, redact_secret_url, wipe_vpn_shm_dir, ActiveVpn,
        VpnConnectConfig, VpnRoutingContext, VpnStatus,
    },
};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvStatus {
    pub ffmpeg: bool,
    pub cloudflared: bool,
    pub ytdlp: bool,
    pub openvpn: bool,
    pub wg_quick: bool,
    pub vpn_tunnel_supported: bool,
    pub platform: String,
    pub ram_disk_path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastStartConfig {
    pub passphrase: String,
    pub source_mode: String, // "screencast" | "rtmp" | "ytdlp"
    pub egress_mode: String, // "quicktunnel" | "custom"
    pub public_base_url: Option<String>,
    pub viewer_base_url: String,
    pub http_port: u16,
    pub rtmp_port: u16,
    pub rtmp_username: Option<String>,
    pub rtmp_password: Option<String>,
    pub ytdlp_url: Option<String>,
    pub ytdlp_start_time: Option<String>,
    #[serde(default)]
    pub ytdlp_quality: Option<String>,
    #[serde(default)]
    pub ytdlp_custom_format: Option<String>,
    #[serde(default)]
    pub ytdlp_pipe_mode: Option<String>,
    #[serde(default)]
    pub ytdlp_bitrate: Option<String>,
    #[serde(default)]
    pub ytdlp_extra_args: Option<String>,
    pub hls_segment_time: u32,
    pub hls_list_size: u32,
    pub rate_limit_per_min: u32,
    pub rate_limit_burst: u32,
    #[serde(default)]
    pub require_vpn: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub running: bool,
    pub source_mode: String,
    pub egress_mode: String,
    pub invite_url: String,
    pub public_base_url: String,
    pub local_origin_url: String,
    pub swarm_id: String,
    pub swarm_id_short: String,
    pub ed25519_fingerprint: String,
    pub rtmp_ingest_url: String,
    pub screencast_ws_url: String,
    pub hls_dir: String,
}

struct ManagedChild {
    stop_tx: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

impl ManagedChild {
    fn spawn(child: Child, source: &'static str, log_tx: mpsc::UnboundedSender<LogEvent>) -> Self {
        Self::spawn_inner(child, source, log_tx, None)
    }

    fn spawn_with_on_exit<F>(
        child: Child,
        source: &'static str,
        log_tx: mpsc::UnboundedSender<LogEvent>,
        on_exit: F,
    ) -> Self
    where
        F: FnOnce(String, bool) + Send + 'static,
    {
        Self::spawn_inner(child, source, log_tx, Some(Box::new(on_exit)))
    }

    fn spawn_inner(
        mut child: Child,
        source: &'static str,
        log_tx: mpsc::UnboundedSender<LogEvent>,
        on_exit: Option<Box<dyn FnOnce(String, bool) + Send>>,
    ) -> Self {
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            tokio::select! {
                _ = stop_rx => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                }
                res = child.wait() => {
                    let (reason, is_error) = match res {
                        Ok(status) => {
                            let is_err = !status.success();
                            let level = if is_err { "error" } else { "info" };
                            let msg = format!("{source} exited ({status}).");
                            let _ = log_tx.send(LogEvent::now(source, level, msg.clone()));
                            (msg, is_err)
                        }
                        Err(e) => {
                            let msg = format!("Failed waiting on {source}: {e}");
                            let _ = log_tx.send(LogEvent::now(source, "error", msg.clone()));
                            (msg, true)
                        }
                    };
                    if let Some(cb) = on_exit {
                        cb(reason, is_error);
                    }
                }
            }
        });
        Self {
            stop_tx: Some(stop_tx),
            handle,
        }
    }

    async fn stop(mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.handle.await;
    }
}

struct RamDiskGuard {
    device: Option<String>,
}

impl RamDiskGuard {
    fn new(device: Option<String>) -> Self {
        Self { device }
    }

    fn take(mut self) -> Option<String> {
        self.device.take()
    }
}

impl Drop for RamDiskGuard {
    fn drop(&mut self) {
        if let Some(dev) = self.device.take() {
            unmount_macos_ram_disk(Some(&dev));
        }
    }
}

struct ActiveSession {
    id: u64,
    info: SessionInfo,
    hls_dir: PathBuf,
    ram_disk_device: Option<String>,
    hls_media_key: [u8; 16],
    origin: Option<RunningOrigin>,
    p2p_seeder: Option<Arc<RunningP2PSeeder>>,
    metrics: Arc<OriginMetrics>,
    tunnel_child: Option<ManagedChild>,
    ytdlp_children: Vec<ManagedChild>,
    ffmpeg_child: Option<ManagedChild>,
    stats_task: JoinHandle<()>,
    log_task: JoinHandle<()>,
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        self.hls_media_key.zeroize();
    }
}

impl ActiveSession {
    async fn stop(mut self) {
        self.hls_media_key.zeroize();
        self.stats_task.abort();
        if let Some(seeder) = self.p2p_seeder.take() {
            if let Ok(owned) = Arc::try_unwrap(seeder) {
                owned.stop().await;
            }
        }
        for yt in self.ytdlp_children.drain(..) {
            yt.stop().await;
        }
        if let Some(ff) = self.ffmpeg_child.take() {
            ff.stop().await;
        }
        if let Some(cf) = self.tunnel_child.take() {
            cf.stop().await;
        }
        if let Some(origin) = self.origin.take() {
            let _ = origin.shutdown_tx.send(());
        }
        self.log_task.abort();
        cleanup_hls_dir(&self.hls_dir);
        unmount_macos_ram_disk(self.ram_disk_device.as_deref());
    }
}

pub struct AppState {
    session: Mutex<Option<ActiveSession>>,
    vpn: Mutex<Option<ActiveVpn>>,
    vpn_status: Mutex<VpnStatus>,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            vpn: Mutex::new(None),
            vpn_status: Mutex::new(VpnStatus {
                mode: "disabled".into(),
                state: "disconnected".into(),
                killswitch: false,
                exit_ip: None,
                interface_name: None,
                endpoint: None,
                detail: None,
            }),
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

#[tauri::command]
fn check_environment() -> EnvStatus {
    let vpn_tunnel_supported = cfg!(target_os = "linux");
    EnvStatus {
        ffmpeg: binary_exists("ffmpeg"),
        cloudflared: binary_exists("cloudflared"),
        ytdlp: binary_exists("yt-dlp"),
        openvpn: vpn_tunnel_supported
            && crate::vpn::resolve_system_privileged_binary("openvpn").is_ok(),
        wg_quick: vpn_tunnel_supported
            && crate::vpn::resolve_system_privileged_binary("wg-quick").is_ok(),
        vpn_tunnel_supported,
        platform: std::env::consts::OS.to_string(),
        ram_disk_path: default_ram_disk_dir().display().to_string(),
    }
}

#[tauri::command]
async fn get_vpn_status(state: State<'_, AppState>) -> Result<VpnStatus, String> {
    Ok(state.vpn_status.lock().await.clone())
}

#[tauri::command]
async fn connect_vpn(
    app: AppHandle,
    state: State<'_, AppState>,
    config: VpnConnectConfig,
) -> Result<VpnStatus, String> {
    if state.session.lock().await.is_some() {
        return Err("Stop the active broadcast before changing VPN connections.".into());
    }

    if let Some(prev) = state.vpn.lock().await.take() {
        prev.disconnect().await;
    }

    if config.mode == "disabled" {
        let status = VpnStatus {
            mode: "disabled".into(),
            state: "disconnected".into(),
            killswitch: false,
            exit_ip: None,
            interface_name: None,
            endpoint: None,
            detail: None,
        };
        *state.vpn_status.lock().await = status.clone();
        let _ = app.emit("streampeer://vpn-status", status.clone());
        return Ok(status);
    }

    let (log_tx, mut log_rx) = mpsc::unbounded_channel::<LogEvent>();
    let app_for_logs = app.clone();
    tokio::spawn(async move {
        while let Some(ev) = log_rx.recv().await {
            let _ = app_for_logs.emit("streampeer://log", ev);
        }
    });

    let (ks_tx, ks_rx) = oneshot::channel::<String>();
    let active = vpn_connect_impl(&config, log_tx, ks_tx).await?;
    let status = active.status.clone();

    *state.vpn.lock().await = Some(active);
    *state.vpn_status.lock().await = status.clone();
    let _ = app.emit("streampeer://vpn-status", status.clone());

    // Fail-closed killswitch watcher: tears down any active broadcast immediately if VPN drops
    let app_ks = app.clone();
    tokio::spawn(async move {
        if let Ok(reason) = ks_rx.await {
            let app_state = app_ks.state::<AppState>();
            if let Some(sess) = app_state.session.lock().await.take() {
                sess.stop().await;
                let _ = app_ks.emit("streampeer://stats", BroadcasterStats::default());
                let _ = app_ks.emit(
                    "streampeer://log",
                    LogEvent::now(
                        "host",
                        "error",
                        format!(
                            "[KILLSWITCH] Broadcast terminated immediately to prevent IP leak: {reason}"
                        ),
                    ),
                );
            }
            if let Some(vpn_handle) = app_state.vpn.lock().await.take() {
                vpn_handle.disconnect().await;
            }
            let tripped = VpnStatus {
                mode: config.mode.clone(),
                state: "killswitch_tripped".into(),
                killswitch: true,
                exit_ip: None,
                interface_name: None,
                endpoint: None,
                detail: Some(reason),
            };
            *app_state.vpn_status.lock().await = tripped.clone();
            let _ = app_ks.emit("streampeer://vpn-status", tripped);
        }
    });

    Ok(status)
}

#[tauri::command]
async fn disconnect_vpn(app: AppHandle, state: State<'_, AppState>) -> Result<VpnStatus, String> {
    // Fail-closed: if killswitch is active and broadcast is live, stop broadcast BEFORE disconnecting VPN
    let ks_active = state.vpn_status.lock().await.killswitch;
    if ks_active {
        if let Some(sess) = state.session.lock().await.take() {
            sess.stop().await;
            let _ = app.emit("streampeer://stats", BroadcasterStats::default());
            let _ = app.emit(
                "streampeer://log",
                LogEvent::now(
                    "host",
                    "warn",
                    "[KILLSWITCH] Stopped active broadcast before disconnecting VPN.",
                ),
            );
        }
    }

    if let Some(vpn_handle) = state.vpn.lock().await.take() {
        vpn_handle.disconnect().await;
    }

    let status = VpnStatus {
        mode: "disabled".into(),
        state: "disconnected".into(),
        killswitch: false,
        exit_ip: None,
        interface_name: None,
        endpoint: None,
        detail: Some("VPN disconnected and credentials zeroized.".into()),
    };
    *state.vpn_status.lock().await = status.clone();
    let _ = app.emit("streampeer://vpn-status", status.clone());
    Ok(status)
}

#[tauri::command]
fn generate_passphrase() -> String {
    crypto::generate_passphrase(24)
}

#[tauri::command]
async fn start_broadcast(
    app: AppHandle,
    state: State<'_, AppState>,
    config: BroadcastStartConfig,
) -> Result<SessionInfo, String> {
    if config.passphrase.trim().is_empty() {
        return Err("Passphrase is required.".into());
    }

    let vpn_routing: VpnRoutingContext = {
        let guard = state.vpn.lock().await;
        guard
            .as_ref()
            .map(|v| v.routing.clone())
            .unwrap_or_default()
    };

    if config.require_vpn && !vpn_routing.connected {
        return Err(
            "Fail-Closed Killswitch active: connect VPN in the VPN & Killswitch tab before starting broadcast."
                .into(),
        );
    }

    let proxy_secret_url = vpn_routing.proxy.as_ref().map(|p| p.to_secret_url());

    // Stop any previous session cleanly
    if let Some(prev) = state.session.lock().await.take() {
        prev.stop().await;
    }

    let (log_tx, mut log_rx) = tokio::sync::mpsc::unbounded_channel::<LogEvent>();
    let app_for_logs = app.clone();
    let log_task = tokio::spawn(async move {
        while let Some(ev) = log_rx.recv().await {
            let _ = app_for_logs.emit("streampeer://log", ev);
        }
    });

    let _ = log_tx.send(LogEvent::now(
        "host",
        "info",
        format!(
            "Starting StreamPeer broadcaster ({} mode, {}x{}s HLS)…",
            config.source_mode, config.hls_list_size, config.hls_segment_time
        ),
    ));

    #[cfg(target_os = "macos")]
    let (hls_dir, ram_disk_guard) = match crate::pipeline::mount_macos_ram_disk() {
        Ok((dir, dev)) => {
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!("Mounted 256 MiB macOS RAM disk at {}", dir.display()),
            ));
            (dir, RamDiskGuard::new(dev))
        }
        Err(err) => {
            let fallback = std::env::temp_dir().join("streampeer-desktop");
            let _ = log_tx.send(LogEvent::now(
                "host",
                "warn",
                format!(
                    "SECURITY WARNING: Failed to mount macOS RAM disk ({err}) — falling back to disk-backed directory ({}). Encrypted segments and AES-128 key may touch disk.",
                    fallback.display()
                ),
            ));
            (fallback, RamDiskGuard::new(None))
        }
    };
    #[cfg(not(target_os = "macos"))]
    let (hls_dir, ram_disk_guard) = {
        let dir = default_ram_disk_dir();
        if !is_ram_backed_dir(&dir) {
            let _ = log_tx.send(LogEvent::now(
                "host",
                "warn",
                format!(
                    "SECURITY WARNING: /dev/shm RAM disk unavailable — falling back to disk-backed directory ({}). Encrypted segments and AES-128 key may touch disk.",
                    dir.display()
                ),
            ));
        }
        (dir, RamDiskGuard::new(None))
    };
    let salt = generate_salt();
    let signing_key = generate_manifest_signer();
    let pub_key_bytes = signing_key.verifying_key().to_bytes();

    // Start egress tunnel or configure Direct P2P / custom URL
    let (public_base_url, tunnel_child) = if config.egress_mode == "p2p" {
        let _ = log_tx.send(LogEvent::now(
            "host",
            "info",
            "Direct P2P mode (tunnel-free) — Peer #0 WebRTC seeder will distribute signed manifests & segments directly.",
        ));
        ("https://p2p.streampeer.invalid".to_string(), None)
    } else if config.egress_mode == "custom" {
        let raw = config
            .public_base_url
            .clone()
            .unwrap_or_default()
            .trim()
            .trim_end_matches('/')
            .to_string();
        if raw.is_empty() {
            return Err("Public Base URL is required in custom egress mode.".into());
        }
        (raw, None)
    } else {
        let _ = log_tx.send(LogEvent::now(
            "cloudflared",
            "info",
            format!(
                "Starting Cloudflare Quick Tunnel -> http://127.0.0.1:{}",
                config.http_port
            ),
        ));
        let (url, child) = start_cloudflared_tunnel(
            config.http_port,
            proxy_secret_url.as_deref(),
            log_tx.clone(),
        )
        .await?;
        let _ = log_tx.send(LogEvent::now(
            "cloudflared",
            "info",
            format!("Quick Tunnel ready: {url}"),
        ));
        (url, Some(child))
    };

    let origin_manifest_url = format!("{public_base_url}/stream.m3u8");
    let (fragment, keys) = encrypt_invite_v3(
        &config.passphrase,
        &salt,
        &pub_key_bytes,
        &origin_manifest_url,
    )
    .map_err(|e| format!("encrypt invite: {e}"))?;

    let keyinfo_path = prepare_hls_dir(&hls_dir, &keys.hls_media_key)?;

    let signing_key_for_p2p = signing_key.clone();
    let origin = start_origin_server(
        config.http_port,
        hls_dir.clone(),
        signing_key,
        config.rate_limit_per_min,
        config.rate_limit_burst,
    )
    .await?;

    let metrics = Arc::clone(&origin.metrics);

    // Build RTMP ingest URL with optional username/password credentials
    let rtmp_auth = match (
        config
            .rtmp_username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        config.rtmp_password.as_deref().filter(|s| !s.is_empty()),
    ) {
        (Some(u), Some(p)) => format!("{u}:{p}@"),
        (Some(u), None) => format!("{u}@"),
        _ => String::new(),
    };
    let rtmp_ingest_url = format!(
        "rtmp://{rtmp_auth}127.0.0.1:{}/live/stream",
        config.rtmp_port
    );
    let rtmp_listen_url = format!("rtmp://127.0.0.1:{}/live", config.rtmp_port);

    let seg_time = config.hls_segment_time.max(2);
    let list_size = config.hls_list_size.max(4);
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);

    let make_ffmpeg_exit_handler = |app_handle: AppHandle, sid: u64| {
        move |reason: String, is_error: bool| {
            tokio::spawn(async move {
                // Brief grace period so trailing yt-dlp/ffmpeg stderr lines flush to the log task.
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                let state = app_handle.state::<AppState>();
                let taken = {
                    let mut guard = state.session.lock().await;
                    if guard.as_ref().map(|s| s.id) == Some(sid) {
                        guard.take()
                    } else {
                        None
                    }
                };
                if let Some(sess) = taken {
                    sess.stop().await;
                    let level = if is_error { "error" } else { "info" };
                    let _ = app_handle.emit(
                        "streampeer://log",
                        LogEvent::now(
                            "host",
                            level,
                            format!("Broadcast ended automatically ({reason}) — RAM disk wiped."),
                        ),
                    );
                    let _ = app_handle.emit("streampeer://stats", BroadcasterStats::default());
                    let _ = app_handle.emit(
                        "streampeer://session-ended",
                        SessionEndedEvent { reason, is_error },
                    );
                }
            });
        }
    };

    let pipeline_result: Result<(Vec<ManagedChild>, Option<ManagedChild>), String> =
        match config.source_mode.as_str() {
            "screencast" => match spawn_screencast_ffmpeg(
                &hls_dir,
                &keyinfo_path,
                seg_time,
                list_size,
                log_tx.clone(),
            ) {
                Ok((child, tx)) => {
                    *origin.screencast_tx.lock().unwrap() = Some(tx);
                    let _ = log_tx.send(LogEvent::now(
                    "screencast",
                    "info",
                    "Screencast WebSocket pipe ready — select a screen/window to begin streaming.",
                ));
                    Ok((
                        Vec::new(),
                        Some(ManagedChild::spawn_with_on_exit(
                            child,
                            "ffmpeg",
                            log_tx.clone(),
                            make_ffmpeg_exit_handler(app.clone(), session_id),
                        )),
                    ))
                }
                Err(e) => Err(e),
            },
            "ytdlp" => {
                let url_res = config
                    .ytdlp_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "yt-dlp URL is required in yt-dlp mode.".to_string());
                match url_res {
                    Ok(url) => {
                        let yt_opts = YtdlpOptions {
                            url: url.to_string(),
                            start_time: config.ytdlp_start_time.clone(),
                            quality: config
                                .ytdlp_quality
                                .clone()
                                .unwrap_or_else(|| "720p".to_string()),
                            custom_format: config.ytdlp_custom_format.clone(),
                            pipe_mode: config
                                .ytdlp_pipe_mode
                                .clone()
                                .unwrap_or_else(|| "dual-pipe".to_string()),
                            bitrate: config
                                .ytdlp_bitrate
                                .clone()
                                .unwrap_or_else(|| "2000k".to_string()),
                            extra_args: config.ytdlp_extra_args.clone(),
                            proxy_url: proxy_secret_url.clone(),
                        };
                        match spawn_ytdlp_pipeline(
                            &yt_opts,
                            &hls_dir,
                            &keyinfo_path,
                            seg_time,
                            list_size,
                            log_tx.clone(),
                        )
                        .await
                        {
                            Ok((yt_children, ff_child)) => {
                                let _ = log_tx.send(LogEvent::now(
                                    "ffmpeg",
                                    "info",
                                    format!(
                                        "Piping yt-dlp ({}, {}, {}) into encrypted RAM-disk HLS.",
                                        yt_opts.pipe_mode, yt_opts.quality, yt_opts.bitrate
                                    ),
                                ));
                                let managed_yt = yt_children
                                    .into_iter()
                                    .map(|c| ManagedChild::spawn(c, "yt-dlp", log_tx.clone()))
                                    .collect();
                                Ok((
                                    managed_yt,
                                    Some(ManagedChild::spawn_with_on_exit(
                                        ff_child,
                                        "ffmpeg",
                                        log_tx.clone(),
                                        make_ffmpeg_exit_handler(app.clone(), session_id),
                                    )),
                                ))
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            _ => match spawn_rtmp_ffmpeg(
                &rtmp_listen_url,
                &hls_dir,
                &keyinfo_path,
                seg_time,
                list_size,
                log_tx.clone(),
            ) {
                Ok(child) => {
                    let _ = log_tx.send(LogEvent::now(
                        "host",
                        "info",
                        format!(
                            "Listening for OBS / FFmpeg RTMP push on {}",
                            redact_secret_url(&rtmp_ingest_url)
                        ),
                    ));
                    Ok((
                        Vec::new(),
                        Some(ManagedChild::spawn_with_on_exit(
                            child,
                            "ffmpeg",
                            log_tx.clone(),
                            make_ffmpeg_exit_handler(app.clone(), session_id),
                        )),
                    ))
                }
                Err(e) => Err(e),
            },
        };

    let (ytdlp_children, ffmpeg_child) = match pipeline_result {
        Ok(pair) => pair,
        Err(err) => {
            let _ = origin.shutdown_tx.send(());
            if let Some(mut cf) = tunnel_child {
                let _ = cf.kill().await;
                let _ = cf.wait().await;
            }
            cleanup_hls_dir(&hls_dir);
            log_task.abort();
            return Err(err);
        }
    };

    let p2p_seeder = if config.egress_mode == "p2p" {
        Some(Arc::new(start_p2p_seeder(
            keys.swarm_id.clone(),
            hls_dir.clone(),
            signing_key_for_p2p,
            Arc::clone(&metrics),
            vpn_routing.clone(),
            log_tx.clone(),
        )))
    } else {
        None
    };

    let viewer_base = config.viewer_base_url.trim().trim_end_matches('/');
    let invite_url = format!("{viewer_base}/#{fragment}");

    let info = SessionInfo {
        running: true,
        source_mode: config.source_mode.clone(),
        egress_mode: config.egress_mode.clone(),
        invite_url: invite_url.clone(),
        public_base_url,
        local_origin_url: format!("http://127.0.0.1:{}", config.http_port),
        swarm_id: keys.swarm_id.clone(),
        swarm_id_short: keys.swarm_id.chars().take(12).collect(),
        ed25519_fingerprint: hex::encode(pub_key_bytes).chars().take(12).collect(),
        rtmp_ingest_url,
        screencast_ws_url: format!(
            "ws://127.0.0.1:{}/_screencast?token={}",
            config.http_port, origin.screencast_token
        ),
        hls_dir: hls_dir.display().to_string(),
    };

    let _ = log_tx.send(LogEvent::now(
        "host",
        "info",
        format!(
            "Broadcast live! Invite ready (swarm {}…)",
            info.swarm_id_short
        ),
    ));

    let app_for_stats = app.clone();
    let metrics_for_stats = Arc::clone(&metrics);
    let hls_dir_for_stats = hls_dir.clone();
    let seeder_for_stats = p2p_seeder.clone();
    let stats_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            interval.tick().await;
            let mut snap = metrics_for_stats.sample_snapshot(&hls_dir_for_stats, true);
            if let Some(ref seeder) = seeder_for_stats {
                snap.active_peers += seeder.connected_peers();
            }
            let _ = app_for_stats.emit("streampeer://stats", snap);
        }
    });

    let tunnel_child = tunnel_child.map(|c| ManagedChild::spawn(c, "cloudflared", log_tx.clone()));

    *state.session.lock().await = Some(ActiveSession {
        id: session_id,
        info: info.clone(),
        hls_dir,
        ram_disk_device: ram_disk_guard.take(),
        hls_media_key: keys.hls_media_key,
        origin: Some(origin),
        p2p_seeder,
        metrics,
        tunnel_child,
        ytdlp_children,
        ffmpeg_child,
        stats_task,
        log_task,
    });

    Ok(info)
}

#[tauri::command]
async fn stop_broadcast(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if let Some(sess) = state.session.lock().await.take() {
        sess.stop().await;
        let _ = app.emit(
            "streampeer://log",
            LogEvent::now("host", "info", "Broadcast stopped and RAM disk wiped."),
        );
        let _ = app.emit("streampeer://stats", BroadcasterStats::default());
    }
    Ok(())
}

#[tauri::command]
async fn get_preview_key(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let guard = state.session.lock().await;
    Ok(guard
        .as_ref()
        .map(|sess| BASE64_STANDARD.encode(sess.hls_media_key)))
}

#[tauri::command]
async fn get_stats(state: State<'_, AppState>) -> Result<BroadcasterStats, String> {
    let guard = state.session.lock().await;
    if let Some(sess) = guard.as_ref() {
        let mut snap = sess.metrics.sample_snapshot(&sess.hls_dir, true);
        if let Some(ref seeder) = sess.p2p_seeder {
            snap.active_peers += seeder.connected_peers();
        }
        Ok(snap)
    } else {
        Ok(BroadcasterStats::default())
    }
}

#[tauri::command]
async fn run_terminal_command(
    app: AppHandle,
    state: State<'_, AppState>,
    command: String,
) -> Result<String, String> {
    let trimmed = command.trim();
    let mut parts = trimmed.split_whitespace();
    let Some(cmd) = parts.next() else {
        return Ok(String::new());
    };

    match cmd {
        "help" => Ok([
            "Available StreamPeer CLI commands:",
            "  status            Show live broadcast status, peers, and bandwidth",
            "  invite            Print the current zero-knowledge Invite Link",
            "  env               Check system binaries (ffmpeg, cloudflared, yt-dlp)",
            "  stop              Stop active broadcast and wipe RAM disk",
            "  clear             Clear terminal output",
            "  help              Show this help message",
        ]
        .join("\n")),
        "env" => {
            let e = check_environment();
            Ok(format!(
                "ffmpeg: {}\ncloudflared: {}\nyt-dlp: {}\nram_disk: {}",
                e.ffmpeg, e.cloudflared, e.ytdlp, e.ram_disk_path
            ))
        }
        "status" => {
            let guard = state.session.lock().await;
            if let Some(sess) = guard.as_ref() {
                let s = sess.metrics.sample_snapshot(&sess.hls_dir, true);
                Ok(format!(
                    "RUNNING ({}) | uptime: {}s | active peers: {} | out: {} bytes ({} B/s) | segs: {} | 429s: {} | swarm: {}…",
                    sess.info.source_mode,
                    s.uptime_sec,
                    s.active_peers,
                    s.bytes_sent_total,
                    s.upload_bps,
                    s.segment_count,
                    s.rate_limited_429,
                    sess.info.swarm_id_short
                ))
            } else {
                Ok("IDLE — no active broadcast.".into())
            }
        }
        "invite" => {
            let guard = state.session.lock().await;
            if let Some(sess) = guard.as_ref() {
                Ok(sess.info.invite_url.clone())
            } else {
                Ok("No active broadcast. Start a broadcast first.".into())
            }
        }
        "stop" => {
            stop_broadcast(app, state).await?;
            Ok("Broadcast stopped and RAM disk wiped.".into())
        }
        other => Ok(format!(
            "Unknown command '{other}'. Type 'help' for available commands."
        )),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            check_environment,
            generate_passphrase,
            start_broadcast,
            stop_broadcast,
            get_preview_key,
            get_stats,
            run_terminal_command,
            connect_vpn,
            disconnect_vpn,
            get_vpn_status
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                let app = window.app_handle().clone();
                tauri::async_runtime::block_on(async move {
                    let state = app.state::<AppState>();
                    let sess = state.session.lock().await.take();
                    if let Some(s) = sess {
                        s.stop().await;
                    }
                    let vpn = state.vpn.lock().await.take();
                    if let Some(v) = vpn {
                        v.disconnect().await;
                    }
                    wipe_vpn_shm_dir();
                    unmount_macos_ram_disk(None);
                });
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running StreamPeer desktop broadcaster");
}
