use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use thiserror::Error;
use tokio::{
    process::Child,
    sync::{mpsc, oneshot, Mutex},
    task::JoinHandle,
};
use zeroize::Zeroize;

use crate::{
    crypto::{encrypt_invite_v3, generate_manifest_signer, generate_salt, CryptoError},
    origin::{start_origin_server, BroadcasterStats, OriginMetrics, RunningOrigin},
    p2p_seeder::{start_p2p_seeder, RunningP2PSeeder},
    pipeline::{
        binary_exists, cleanup_hls_dir, default_ram_disk_dir, is_ram_backed_dir, prepare_hls_dir,
        spawn_rtmp_ffmpeg, spawn_rtmp_rearm_loop, spawn_screencast_ffmpeg, spawn_ytdlp_pipeline,
        start_cloudflared_tunnel, unmount_macos_ram_disk, CancelToken, LogEvent, YtdlpBitrate,
        YtdlpOptions, YtdlpPipeMode, YtdlpQuality,
    },
    vpn::{
        connect_vpn as vpn_connect_impl, resolve_system_privileged_binary, ActiveVpn,
        VpnConnectConfig, VpnError, VpnMode, VpnRoutingContext, VpnState, VpnStatus,
    },
};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Error)]
pub enum BroadcastError {
    #[error("Passphrase is required.")]
    EmptyPassphrase,
    #[error(
        "Fail-Closed Killswitch active: connect VPN in the VPN & Killswitch tab before starting broadcast."
    )]
    VpnRequired,
    #[error("Public Base URL is required in custom egress mode.")]
    MissingPublicBaseUrl,
    #[error("yt-dlp URL is required in yt-dlp mode.")]
    MissingYtdlpUrl,
    #[error("{0}")]
    InvalidConfig(String),
    #[error("encrypt invite: {0}")]
    Crypto(#[from] CryptoError),
    #[error("{0}")]
    Vpn(#[from] VpnError),
    #[error("{0}")]
    Pipeline(String),
    #[error("{0}")]
    Origin(String),
    #[error("{0}")]
    Tunnel(String),
}

impl Serialize for BroadcastError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceMode {
    Screencast,
    Rtmp,
    Ytdlp,
}

impl SourceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Screencast => "screencast",
            Self::Rtmp => "rtmp",
            Self::Ytdlp => "ytdlp",
        }
    }
}

impl fmt::Display for SourceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EgressMode {
    P2p,
    Quicktunnel,
    Custom,
}

impl EgressMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::P2p => "p2p",
            Self::Quicktunnel => "quicktunnel",
            Self::Custom => "custom",
        }
    }
}

impl fmt::Display for EgressMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEndedEvent {
    pub reason: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastStartConfig {
    pub passphrase: String,
    pub source_mode: SourceMode,
    pub egress_mode: EgressMode,
    pub public_base_url: Option<String>,
    pub viewer_base_url: String,
    pub http_port: u16,
    pub rtmp_port: u16,
    #[serde(default)]
    pub rtmp_username: Option<String>,
    #[serde(default)]
    pub rtmp_password: Option<String>,
    pub ytdlp_url: Option<String>,
    pub ytdlp_start_time: Option<String>,
    #[serde(default)]
    pub ytdlp_quality: Option<YtdlpQuality>,
    #[serde(default)]
    pub ytdlp_custom_format: Option<String>,
    #[serde(default)]
    pub ytdlp_pipe_mode: Option<YtdlpPipeMode>,
    #[serde(default)]
    pub ytdlp_bitrate: Option<YtdlpBitrate>,
    #[serde(default)]
    pub ytdlp_extra_args: Option<String>,
    pub hls_segment_time: u32,
    pub hls_list_size: u32,
    pub rate_limit_per_min: u32,
    pub rate_limit_burst: u32,
    #[serde(default)]
    pub require_vpn: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub running: bool,
    pub source_mode: SourceMode,
    pub egress_mode: EgressMode,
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

pub(crate) struct ManagedChild {
    stop_tx: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

impl ManagedChild {
    pub(crate) fn spawn(
        child: Child,
        source: &'static str,
        log_tx: mpsc::UnboundedSender<LogEvent>,
        cancel: CancelToken,
    ) -> Self {
        Self::spawn_inner(child, source, log_tx, cancel, None)
    }

    pub(crate) fn spawn_with_on_exit<F>(
        child: Child,
        source: &'static str,
        log_tx: mpsc::UnboundedSender<LogEvent>,
        cancel: CancelToken,
        on_exit: F,
    ) -> Self
    where
        F: FnOnce(String, bool) + Send + 'static,
    {
        Self::spawn_inner(child, source, log_tx, cancel, Some(Box::new(on_exit)))
    }

    fn spawn_inner(
        mut child: Child,
        source: &'static str,
        log_tx: mpsc::UnboundedSender<LogEvent>,
        cancel: CancelToken,
        on_exit: Option<Box<dyn FnOnce(String, bool) + Send>>,
    ) -> Self {
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            tokio::select! {
                _ = stop_rx => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                }
                _ = cancel.cancelled() => {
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

async fn join_or_abort_tasks(handles: Vec<JoinHandle<()>>) {
    for mut handle in handles {
        if tokio::time::timeout(std::time::Duration::from_secs(2), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
            let _ = handle.await;
        }
    }
}

struct RamDiskGuard {
    device: Option<String>,
}

impl RamDiskGuard {
    fn new(device: Option<String>) -> Self {
        Self { device }
    }

    fn take(&mut self) -> Option<String> {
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

struct BroadcastStartupGuard {
    cancel: CancelToken,
    hls_dir: Option<PathBuf>,
    hls_dir_prepared: bool,
    ram_disk: RamDiskGuard,
    origin: Option<RunningOrigin>,
    p2p_seeder: Option<Arc<RunningP2PSeeder>>,
    tunnel_child: Option<Child>,
    ytdlp_children: Vec<ManagedChild>,
    ffmpeg_child: Option<ManagedChild>,
    task_handles: Vec<JoinHandle<()>>,
    log_task: Option<JoinHandle<()>>,
    armed: bool,
}

impl BroadcastStartupGuard {
    fn new(cancel: CancelToken) -> Self {
        Self {
            cancel,
            hls_dir: None,
            hls_dir_prepared: false,
            ram_disk: RamDiskGuard::new(None),
            origin: None,
            p2p_seeder: None,
            tunnel_child: None,
            ytdlp_children: Vec::new(),
            ffmpeg_child: None,
            task_handles: Vec::new(),
            log_task: None,
            armed: true,
        }
    }

    async fn cleanup(mut self) {
        self.armed = false;
        self.cancel.cancel();

        if let Some(seeder) = self.p2p_seeder.take() {
            seeder.stop().await;
        }
        for yt in self.ytdlp_children.drain(..) {
            yt.stop().await;
        }
        if let Some(ff) = self.ffmpeg_child.take() {
            ff.stop().await;
        }
        if let Some(mut cf) = self.tunnel_child.take() {
            let _ = cf.kill().await;
            let _ = cf.wait().await;
        }
        if let Some(origin) = self.origin.take() {
            origin.stop().await;
        }
        join_or_abort_tasks(std::mem::take(&mut self.task_handles)).await;
        if let Some(lt) = self.log_task.take() {
            lt.abort();
            let _ = lt.await;
        }
        if self.hls_dir_prepared {
            if let Some(ref dir) = self.hls_dir {
                cleanup_hls_dir(dir);
            }
        }
        if let Some(dev) = self.ram_disk.take() {
            unmount_macos_ram_disk(Some(&dev));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_active_session(
        &mut self,
        id: u64,
        info: SessionInfo,
        hls_dir: PathBuf,
        hls_media_key: [u8; 16],
        metrics: Arc<OriginMetrics>,
        stats_task: JoinHandle<()>,
    ) -> ActiveSession {
        self.armed = false;
        let tunnel_child = self.tunnel_child.take();
        ActiveSession {
            id,
            info,
            hls_dir,
            ram_disk_device: self.ram_disk.take(),
            hls_media_key,
            cancel: self.cancel.clone(),
            origin: self.origin.take(),
            p2p_seeder: self.p2p_seeder.take(),
            metrics,
            tunnel_child: tunnel_child
                .map(|_| unreachable!("tunnel_child must be moved before into_active_session")),
            ytdlp_children: std::mem::take(&mut self.ytdlp_children),
            ffmpeg_child: self.ffmpeg_child.take(),
            task_handles: std::mem::take(&mut self.task_handles),
            stats_task: Some(stats_task),
            log_task: self.log_task.take(),
        }
    }
}

impl Drop for BroadcastStartupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.cancel.cancel();
        if let Some(ref mut origin) = self.origin {
            origin.signal_shutdown();
        }
        for h in &self.task_handles {
            h.abort();
        }
        if let Some(ref lt) = self.log_task {
            lt.abort();
        }
        if let Some(ref mut cf) = self.tunnel_child {
            let _ = cf.start_kill();
        }
        if self.hls_dir_prepared {
            if let Some(ref dir) = self.hls_dir {
                cleanup_hls_dir(dir);
            }
        }
        // self.ram_disk's Drop will unmount any mounted macOS RAM disk.
    }
}

pub(crate) struct ActiveSession {
    pub(crate) id: u64,
    pub(crate) info: SessionInfo,
    pub(crate) hls_dir: PathBuf,
    ram_disk_device: Option<String>,
    pub(crate) hls_media_key: [u8; 16],
    cancel: CancelToken,
    origin: Option<RunningOrigin>,
    pub(crate) p2p_seeder: Option<Arc<RunningP2PSeeder>>,
    pub(crate) metrics: Arc<OriginMetrics>,
    tunnel_child: Option<ManagedChild>,
    ytdlp_children: Vec<ManagedChild>,
    ffmpeg_child: Option<ManagedChild>,
    task_handles: Vec<JoinHandle<()>>,
    stats_task: Option<JoinHandle<()>>,
    log_task: Option<JoinHandle<()>>,
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        self.hls_media_key.zeroize();
    }
}

impl ActiveSession {
    pub(crate) async fn stop(mut self) {
        self.hls_media_key.zeroize();
        self.cancel.cancel();
        if let Some(st) = self.stats_task.take() {
            st.abort();
            let _ = st.await;
        }
        if let Some(seeder) = self.p2p_seeder.take() {
            seeder.stop().await;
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
            origin.stop().await;
        }
        join_or_abort_tasks(std::mem::take(&mut self.task_handles)).await;
        if let Some(lt) = self.log_task.take() {
            lt.abort();
            let _ = lt.await;
        }
        cleanup_hls_dir(&self.hls_dir);
        unmount_macos_ram_disk(self.ram_disk_device.as_deref());
    }
}

pub struct AppState {
    pub(crate) session: Mutex<Option<ActiveSession>>,
    pub(crate) vpn: Mutex<Option<ActiveVpn>>,
    pub(crate) vpn_cancel: Mutex<Option<CancelToken>>,
    pub(crate) vpn_log_task: Mutex<Option<JoinHandle<()>>>,
    pub(crate) vpn_status: Mutex<VpnStatus>,
    pub is_closing: AtomicBool,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            vpn: Mutex::new(None),
            vpn_cancel: Mutex::new(None),
            vpn_log_task: Mutex::new(None),
            vpn_status: Mutex::new(VpnStatus {
                mode: VpnMode::Disabled,
                state: VpnState::Disconnected,
                killswitch: false,
                exit_ip: None,
                interface_name: None,
                endpoint: None,
                detail: None,
            }),
            is_closing: AtomicBool::new(false),
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn check_environment_status() -> EnvStatus {
    let vpn_tunnel_supported = cfg!(target_os = "linux");
    EnvStatus {
        ffmpeg: binary_exists("ffmpeg"),
        cloudflared: binary_exists("cloudflared"),
        ytdlp: binary_exists("yt-dlp"),
        openvpn: vpn_tunnel_supported && resolve_system_privileged_binary("openvpn").is_ok(),
        wg_quick: vpn_tunnel_supported && resolve_system_privileged_binary("wg-quick").is_ok(),
        vpn_tunnel_supported,
        platform: std::env::consts::OS.to_string(),
        ram_disk_path: default_ram_disk_dir().display().to_string(),
    }
}

pub async fn stop_vpn_resources(state: &AppState) {
    if let Some(cancel) = state.vpn_cancel.lock().await.take() {
        cancel.cancel();
    }
    if let Some(log_task) = state.vpn_log_task.lock().await.take() {
        log_task.abort();
        let _ = log_task.await;
    }
    if let Some(prev) = state.vpn.lock().await.take() {
        prev.disconnect().await;
    }
}

pub async fn connect_vpn_session(
    app: &AppHandle,
    state: &AppState,
    config: VpnConnectConfig,
) -> Result<VpnStatus, VpnError> {
    if state.session.lock().await.is_some() {
        return Err(VpnError::BroadcastActive);
    }

    stop_vpn_resources(state).await;

    if config.mode == VpnMode::Disabled {
        let status = VpnStatus {
            mode: VpnMode::Disabled,
            state: VpnState::Disconnected,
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

    let vpn_cancel = CancelToken::new();
    let (log_tx, mut log_rx) = mpsc::unbounded_channel::<LogEvent>();
    let app_for_logs = app.clone();
    let cancel_logs = vpn_cancel.clone();
    let vpn_log_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel_logs.cancelled() => break,
                ev = log_rx.recv() => match ev {
                    Some(e) => {
                        let _ = app_for_logs.emit("streampeer://log", e);
                    }
                    None => break,
                }
            }
        }
    });

    let (ks_tx, ks_rx) = oneshot::channel::<String>();
    let active = match vpn_connect_impl(&config, log_tx, ks_tx).await {
        Ok(a) => a,
        Err(e) => {
            vpn_cancel.cancel();
            vpn_log_task.abort();
            let _ = vpn_log_task.await;
            return Err(e);
        }
    };
    let status = active.status.clone();

    *state.vpn.lock().await = Some(active);
    *state.vpn_cancel.lock().await = Some(vpn_cancel.clone());
    *state.vpn_log_task.lock().await = Some(vpn_log_task);
    *state.vpn_status.lock().await = status.clone();
    let _ = app.emit("streampeer://vpn-status", status.clone());

    // Fail-closed killswitch watcher: tears down any active broadcast immediately if VPN drops
    let app_ks = app.clone();
    let cancel_ks = vpn_cancel;
    let vpn_mode = config.mode;
    tokio::spawn(async move {
        let reason = tokio::select! {
            _ = cancel_ks.cancelled() => return,
            res = ks_rx => match res {
                Ok(r) => r,
                Err(_) => return,
            }
        };
        let app_state = app_ks.state::<AppState>();
        let tripped = handle_killswitch_trip(&app_state, vpn_mode, reason, |event| match event {
            VpnSessionUiEvent::StatsReset => {
                let _ = app_ks.emit("streampeer://stats", BroadcasterStats::default());
            }
            VpnSessionUiEvent::Log(ev) => {
                let _ = app_ks.emit("streampeer://log", ev);
            }
            VpnSessionUiEvent::VpnStatus(st) => {
                let _ = app_ks.emit("streampeer://vpn-status", st);
            }
        })
        .await;
        let _ = tripped;
    });

    Ok(status)
}

pub(crate) enum VpnSessionUiEvent {
    StatsReset,
    Log(LogEvent),
    VpnStatus(VpnStatus),
}

pub(crate) async fn handle_killswitch_trip<F>(
    state: &AppState,
    vpn_mode: VpnMode,
    reason: String,
    mut emit: F,
) -> VpnStatus
where
    F: FnMut(VpnSessionUiEvent),
{
    if let Some(sess) = state.session.lock().await.take() {
        sess.stop().await;
        emit(VpnSessionUiEvent::StatsReset);
        emit(VpnSessionUiEvent::Log(LogEvent::now(
            "host",
            "error",
            format!("[KILLSWITCH] Broadcast terminated immediately to prevent IP leak: {reason}"),
        )));
    }
    stop_vpn_resources(state).await;
    let tripped = VpnStatus {
        mode: vpn_mode,
        state: VpnState::KillswitchTripped,
        killswitch: true,
        exit_ip: None,
        interface_name: None,
        endpoint: None,
        detail: Some(reason),
    };
    *state.vpn_status.lock().await = tripped.clone();
    emit(VpnSessionUiEvent::VpnStatus(tripped.clone()));
    tripped
}

pub(crate) async fn disconnect_vpn_with_emit<F>(
    state: &AppState,
    mut emit: F,
) -> Result<VpnStatus, VpnError>
where
    F: FnMut(VpnSessionUiEvent),
{
    // Fail-closed: if killswitch is active and broadcast is live, stop broadcast BEFORE disconnecting VPN
    let ks_active = state.vpn_status.lock().await.killswitch;
    if ks_active {
        if let Some(sess) = state.session.lock().await.take() {
            sess.stop().await;
            emit(VpnSessionUiEvent::StatsReset);
            emit(VpnSessionUiEvent::Log(LogEvent::now(
                "host",
                "warn",
                "[KILLSWITCH] Stopped active broadcast before disconnecting VPN.",
            )));
        }
    }

    stop_vpn_resources(state).await;

    let status = VpnStatus {
        mode: VpnMode::Disabled,
        state: VpnState::Disconnected,
        killswitch: false,
        exit_ip: None,
        interface_name: None,
        endpoint: None,
        detail: Some("VPN disconnected and credentials zeroized.".into()),
    };
    *state.vpn_status.lock().await = status.clone();
    emit(VpnSessionUiEvent::VpnStatus(status.clone()));
    Ok(status)
}

pub async fn disconnect_vpn_session(
    app: &AppHandle,
    state: &AppState,
) -> Result<VpnStatus, VpnError> {
    disconnect_vpn_with_emit(state, |event| match event {
        VpnSessionUiEvent::StatsReset => {
            let _ = app.emit("streampeer://stats", BroadcasterStats::default());
        }
        VpnSessionUiEvent::Log(ev) => {
            let _ = app.emit("streampeer://log", ev);
        }
        VpnSessionUiEvent::VpnStatus(st) => {
            let _ = app.emit("streampeer://vpn-status", st);
        }
    })
    .await
}

fn spawn_log_forwarder(
    app: &AppHandle,
    cancel: CancelToken,
) -> (mpsc::UnboundedSender<LogEvent>, JoinHandle<()>) {
    let (log_tx, mut log_rx) = mpsc::unbounded_channel::<LogEvent>();
    let app_for_logs = app.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                ev = log_rx.recv() => match ev {
                    Some(e) => {
                        let _ = app_for_logs.emit("streampeer://log", e);
                    }
                    None => break,
                }
            }
        }
    });
    (log_tx, task)
}

fn prepare_session_hls_dir(
    guard: &mut BroadcastStartupGuard,
    log_tx: &mpsc::UnboundedSender<LogEvent>,
) -> PathBuf {
    #[cfg(target_os = "macos")]
    let hls_dir = match crate::pipeline::mount_macos_ram_disk() {
        Ok((dir, dev)) => {
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!("Mounted 256 MiB macOS RAM disk at {}", dir.display()),
            ));
            guard.ram_disk = RamDiskGuard::new(dev);
            dir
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
            fallback
        }
    };
    #[cfg(not(target_os = "macos"))]
    let hls_dir = {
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
        dir
    };
    guard.hls_dir = Some(hls_dir.clone());
    hls_dir
}

async fn resolve_egress_url(
    config: &BroadcastStartConfig,
    proxy_secret_url: Option<&str>,
    guard: &mut BroadcastStartupGuard,
    log_tx: &mpsc::UnboundedSender<LogEvent>,
) -> Result<String, BroadcastError> {
    match config.egress_mode {
        EgressMode::P2p => {
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                "Direct P2P mode (tunnel-free) — Peer #0 WebRTC seeder will distribute signed manifests & segments directly.",
            ));
            Ok("https://p2p.streampeer.invalid".to_string())
        }
        EgressMode::Custom => {
            let raw = config
                .public_base_url
                .clone()
                .unwrap_or_default()
                .trim()
                .trim_end_matches('/')
                .to_string();
            if raw.is_empty() {
                return Err(BroadcastError::MissingPublicBaseUrl);
            }
            Ok(raw)
        }
        EgressMode::Quicktunnel => {
            let _ = log_tx.send(LogEvent::now(
                "cloudflared",
                "info",
                format!(
                    "Starting Cloudflare Quick Tunnel -> http://127.0.0.1:{}",
                    config.http_port
                ),
            ));
            let (url, child, stderr_task) = start_cloudflared_tunnel(
                config.http_port,
                proxy_secret_url,
                log_tx.clone(),
                guard.cancel.clone(),
            )
            .await
            .map_err(BroadcastError::Tunnel)?;
            guard.tunnel_child = Some(child);
            guard.task_handles.push(stderr_task);
            let _ = log_tx.send(LogEvent::now(
                "cloudflared",
                "info",
                format!("Quick Tunnel ready: {url}"),
            ));
            Ok(url)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_source_pipeline(
    app: &AppHandle,
    session_id: u64,
    config: &BroadcastStartConfig,
    hls_dir: &Path,
    keyinfo_path: &Path,
    rtmp_listen_url: String,
    rtmp_ingest_url: &str,
    proxy_secret_url: Option<String>,
    screencast_tx_slot: Arc<std::sync::Mutex<Option<mpsc::Sender<Vec<u8>>>>>,
    guard: &mut BroadcastStartupGuard,
    log_tx: &mpsc::UnboundedSender<LogEvent>,
) -> Result<(), BroadcastError> {
    let seg_time = config.hls_segment_time.max(2);
    let list_size = config.hls_list_size.max(4);
    let cancel = guard.cancel.clone();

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

    match config.source_mode {
        SourceMode::Screencast => {
            let (child, tx, sc_tasks) = spawn_screencast_ffmpeg(
                hls_dir,
                keyinfo_path,
                seg_time,
                list_size,
                log_tx.clone(),
                cancel.clone(),
            )
            .map_err(BroadcastError::Pipeline)?;
            guard.task_handles.extend(sc_tasks);
            *screencast_tx_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
            let _ = log_tx.send(LogEvent::now(
                "screencast",
                "info",
                "Screencast WebSocket pipe ready — select a screen/window to begin streaming.",
            ));
            guard.ffmpeg_child = Some(ManagedChild::spawn_with_on_exit(
                child,
                "ffmpeg",
                log_tx.clone(),
                cancel,
                make_ffmpeg_exit_handler(app.clone(), session_id),
            ));
        }
        SourceMode::Ytdlp => {
            let url = config
                .ytdlp_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or(BroadcastError::MissingYtdlpUrl)?;
            let yt_opts = YtdlpOptions {
                url: url.to_string(),
                start_time: config.ytdlp_start_time.clone(),
                quality: config.ytdlp_quality.unwrap_or(YtdlpQuality::Q720p),
                custom_format: config.ytdlp_custom_format.clone(),
                pipe_mode: config.ytdlp_pipe_mode.unwrap_or(YtdlpPipeMode::DualPipe),
                bitrate: config.ytdlp_bitrate.unwrap_or(YtdlpBitrate::B2000k),
                extra_args: config.ytdlp_extra_args.clone(),
                proxy_url: proxy_secret_url,
            };
            let (yt_children, ff_child, yt_tasks) = spawn_ytdlp_pipeline(
                &yt_opts,
                hls_dir,
                keyinfo_path,
                seg_time,
                list_size,
                log_tx.clone(),
                cancel.clone(),
            )
            .await
            .map_err(BroadcastError::Pipeline)?;
            guard.task_handles.extend(yt_tasks);
            let _ = log_tx.send(LogEvent::now(
                "ffmpeg",
                "info",
                format!(
                    "Piping yt-dlp ({}, {}, {}) into encrypted RAM-disk HLS.",
                    yt_opts.pipe_mode, yt_opts.quality, yt_opts.bitrate
                ),
            ));
            guard.ytdlp_children = yt_children
                .into_iter()
                .map(|c| ManagedChild::spawn(c, "yt-dlp", log_tx.clone(), cancel.clone()))
                .collect();
            guard.ffmpeg_child = Some(ManagedChild::spawn_with_on_exit(
                ff_child,
                "ffmpeg",
                log_tx.clone(),
                cancel,
                make_ffmpeg_exit_handler(app.clone(), session_id),
            ));
        }
        SourceMode::Rtmp => {
            let (initial_child, initial_stderr) = spawn_rtmp_ffmpeg(
                &rtmp_listen_url,
                hls_dir,
                keyinfo_path,
                seg_time,
                list_size,
                log_tx.clone(),
                cancel.clone(),
            )
            .map_err(BroadcastError::Pipeline)?;
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!(
                    "Listening for OBS / FFmpeg RTMP push on {rtmp_ingest_url} (loopback-only, auto-rearm enabled)"
                ),
            ));
            let rearm_task = spawn_rtmp_rearm_loop(
                initial_child,
                initial_stderr,
                rtmp_listen_url,
                hls_dir.to_path_buf(),
                keyinfo_path.to_path_buf(),
                seg_time,
                list_size,
                log_tx.clone(),
                cancel,
            );
            guard.task_handles.push(rearm_task);
        }
    }

    Ok(())
}

/// Validates broadcast startup configuration before stopping an active session or touching disk.
pub fn validate_broadcast_config(
    config: &BroadcastStartConfig,
    vpn_connected: bool,
) -> Result<(), BroadcastError> {
    if config.passphrase.trim().is_empty() {
        return Err(BroadcastError::EmptyPassphrase);
    }

    if config.require_vpn && !vpn_connected {
        return Err(BroadcastError::VpnRequired);
    }

    if config.http_port == 0 {
        return Err(BroadcastError::InvalidConfig(
            "HTTP origin port must be between 1 and 65535.".to_string(),
        ));
    }

    if config.source_mode == SourceMode::Rtmp && config.rtmp_port == 0 {
        return Err(BroadcastError::InvalidConfig(
            "RTMP port must be between 1 and 65535.".to_string(),
        ));
    }

    if config.egress_mode == EgressMode::Custom {
        let raw = config
            .public_base_url
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return Err(BroadcastError::MissingPublicBaseUrl);
        }
        if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(BroadcastError::InvalidConfig(
                "Public Base URL must not contain whitespace or control characters.".to_string(),
            ));
        }
        let lower = raw.to_ascii_lowercase();
        let rest = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))
            .ok_or_else(|| {
                BroadcastError::InvalidConfig(
                    "Public Base URL must start with http:// or https://.".to_string(),
                )
            })?;
        if rest.is_empty() || rest.starts_with('/') {
            return Err(BroadcastError::InvalidConfig(
                "Public Base URL must include a valid host after http(s)://.".to_string(),
            ));
        }
    }

    if config.source_mode == SourceMode::Ytdlp {
        let raw = config.ytdlp_url.as_deref().map(str::trim).unwrap_or("");
        if raw.is_empty() {
            return Err(BroadcastError::MissingYtdlpUrl);
        }
        crate::pipeline::validate_ytdlp_url(raw).map_err(BroadcastError::Pipeline)?;
    }

    Ok(())
}

pub async fn start_broadcast_session(
    app: &AppHandle,
    state: &AppState,
    config: BroadcastStartConfig,
) -> Result<SessionInfo, BroadcastError> {
    let vpn_routing: VpnRoutingContext = {
        let guard = state.vpn.lock().await;
        guard
            .as_ref()
            .map(|v| v.routing.clone())
            .unwrap_or_default()
    };

    validate_broadcast_config(&config, vpn_routing.connected)?;

    // Stop any previous session cleanly
    if let Some(prev) = state.session.lock().await.take() {
        prev.stop().await;
    }

    let cancel = CancelToken::new();
    let mut guard = BroadcastStartupGuard::new(cancel);

    match start_broadcast_inner(app, state, config, vpn_routing, &mut guard).await {
        Ok(info) => Ok(info),
        Err(err) => {
            guard.cleanup().await;
            Err(err)
        }
    }
}

async fn start_broadcast_inner(
    app: &AppHandle,
    state: &AppState,
    config: BroadcastStartConfig,
    vpn_routing: VpnRoutingContext,
    guard: &mut BroadcastStartupGuard,
) -> Result<SessionInfo, BroadcastError> {
    let proxy_secret_url = vpn_routing.proxy.as_ref().map(|p| p.to_secret_url());
    let cancel = guard.cancel.clone();

    let (log_tx, log_task) = spawn_log_forwarder(app, cancel.clone());
    guard.log_task = Some(log_task);

    let _ = log_tx.send(LogEvent::now(
        "host",
        "info",
        format!(
            "Starting StreamPeer broadcaster ({} mode, {}x{}s HLS)…",
            config.source_mode, config.hls_list_size, config.hls_segment_time
        ),
    ));

    let hls_dir = prepare_session_hls_dir(guard, &log_tx);
    let salt = generate_salt();
    let signing_key = generate_manifest_signer();
    let pub_key_bytes = signing_key.verifying_key().to_bytes();

    let public_base_url =
        resolve_egress_url(&config, proxy_secret_url.as_deref(), guard, &log_tx).await?;

    let origin_manifest_url = format!("{public_base_url}/stream.m3u8");
    let (fragment, keys) = encrypt_invite_v3(
        &config.passphrase,
        &salt,
        &pub_key_bytes,
        &origin_manifest_url,
    )?;

    guard.hls_dir_prepared = true;
    let keyinfo_path =
        prepare_hls_dir(&hls_dir, &keys.hls_media_key).map_err(BroadcastError::Pipeline)?;

    let signing_key_for_p2p = signing_key.clone();
    let origin = start_origin_server(
        config.http_port,
        hls_dir.clone(),
        signing_key,
        config.rate_limit_per_min,
        config.rate_limit_burst,
    )
    .await
    .map_err(BroadcastError::Origin)?;

    let metrics = Arc::clone(&origin.metrics);
    let screencast_tx_slot = Arc::clone(&origin.screencast_tx);
    let screencast_token = origin.screencast_token.clone();
    guard.origin = Some(origin);

    // RTMP ingest binds strictly to 127.0.0.1 without RTMP credential auth.
    let has_unused_rtmp_creds = config
        .rtmp_username
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
        || config
            .rtmp_password
            .as_deref()
            .is_some_and(|s| !s.is_empty());
    if has_unused_rtmp_creds && config.source_mode == SourceMode::Rtmp {
        let _ = log_tx.send(LogEvent::now(
            "host",
            "warn",
            format!(
                "RTMP ingest binds loopback-only (127.0.0.1:{}) without credential auth; ignoring unused RTMP username/password.",
                config.rtmp_port
            ),
        ));
    }
    let rtmp_ingest_url = format!("rtmp://127.0.0.1:{}/live/stream", config.rtmp_port);
    let rtmp_listen_url = format!("rtmp://127.0.0.1:{}/live", config.rtmp_port);
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);

    start_source_pipeline(
        app,
        session_id,
        &config,
        &hls_dir,
        &keyinfo_path,
        rtmp_listen_url,
        &rtmp_ingest_url,
        proxy_secret_url,
        screencast_tx_slot,
        guard,
        &log_tx,
    )
    .await?;

    let p2p_seeder = if config.egress_mode == EgressMode::P2p {
        let seeder = Arc::new(start_p2p_seeder(
            keys.swarm_id.clone(),
            hls_dir.clone(),
            signing_key_for_p2p,
            Arc::clone(&metrics),
            vpn_routing.clone(),
            log_tx.clone(),
        ));
        guard.p2p_seeder = Some(Arc::clone(&seeder));
        Some(seeder)
    } else {
        None
    };

    let viewer_base = config.viewer_base_url.trim().trim_end_matches('/');
    let invite_url = format!("{viewer_base}/#{fragment}");

    let info = SessionInfo {
        running: true,
        source_mode: config.source_mode,
        egress_mode: config.egress_mode,
        invite_url: invite_url.clone(),
        public_base_url,
        local_origin_url: format!("http://127.0.0.1:{}", config.http_port),
        swarm_id: keys.swarm_id.clone(),
        swarm_id_short: keys.swarm_id.chars().take(12).collect(),
        ed25519_fingerprint: hex::encode(pub_key_bytes).chars().take(12).collect(),
        rtmp_ingest_url,
        screencast_ws_url: format!(
            "ws://127.0.0.1:{}/_screencast?token={}",
            config.http_port, screencast_token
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
    let seeder_for_stats = p2p_seeder;
    let cancel_stats = cancel.clone();
    let stats_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = cancel_stats.cancelled() => break,
                _ = interval.tick() => {}
            }
            let mut snap = metrics_for_stats
                .sample_snapshot(&hls_dir_for_stats, true)
                .await;
            if let Some(ref seeder) = seeder_for_stats {
                snap.active_peers += seeder.connected_peers();
            }
            let _ = app_for_stats.emit("streampeer://stats", snap);
        }
    });

    let tunnel_child = guard
        .tunnel_child
        .take()
        .map(|c| ManagedChild::spawn(c, "cloudflared", log_tx, cancel));

    let mut session = guard.build_active_session(
        session_id,
        info.clone(),
        hls_dir,
        keys.hls_media_key,
        metrics,
        stats_task,
    );
    session.tunnel_child = tunnel_child;
    *state.session.lock().await = Some(session);

    Ok(info)
}

pub async fn stop_broadcast_session(app: &AppHandle, state: &AppState) {
    if let Some(sess) = state.session.lock().await.take() {
        sess.stop().await;
        let _ = app.emit(
            "streampeer://log",
            LogEvent::now("host", "info", "Broadcast stopped and RAM disk wiped."),
        );
        let _ = app.emit("streampeer://stats", BroadcasterStats::default());
    }
}

pub async fn get_preview_key_b64(state: &AppState) -> Option<String> {
    let guard = state.session.lock().await;
    guard
        .as_ref()
        .map(|sess| BASE64_STANDARD.encode(sess.hls_media_key))
}

pub async fn get_broadcaster_stats(state: &AppState) -> BroadcasterStats {
    let guard = state.session.lock().await;
    if let Some(sess) = guard.as_ref() {
        let mut snap = sess.metrics.sample_snapshot(&sess.hls_dir, true).await;
        if let Some(ref seeder) = sess.p2p_seeder {
            snap.active_peers += seeder.connected_peers();
        }
        snap
    } else {
        BroadcasterStats::default()
    }
}

pub(crate) async fn dispatch_terminal_command<F, Fut>(
    state: &AppState,
    command: &str,
    on_stop: F,
) -> Result<String, BroadcastError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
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
            "  env               Check system binaries, VPN tools, and platform",
            "  stop              Stop active broadcast and wipe RAM disk",
            "  clear             Clear terminal output",
            "  help              Show this help message",
        ]
        .join("\n")),
        "env" => {
            let e = check_environment_status();
            Ok(format!(
                "ffmpeg: {}\ncloudflared: {}\nyt-dlp: {}\nopenvpn: {}\nwg_quick: {}\nvpn_tunnel_supported: {}\nplatform: {}\nram_disk: {}",
                e.ffmpeg,
                e.cloudflared,
                e.ytdlp,
                e.openvpn,
                e.wg_quick,
                e.vpn_tunnel_supported,
                e.platform,
                e.ram_disk_path
            ))
        }
        "status" => {
            let guard = state.session.lock().await;
            if let Some(sess) = guard.as_ref() {
                let s = sess.metrics.sample_snapshot(&sess.hls_dir, true).await;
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
            on_stop().await;
            Ok("Broadcast stopped and RAM disk wiped.".into())
        }
        other => Ok(format!(
            "Unknown command '{other}'. Type 'help' for available commands."
        )),
    }
}

pub async fn run_terminal_command_impl(
    app: &AppHandle,
    state: &AppState,
    command: &str,
) -> Result<String, BroadcastError> {
    dispatch_terminal_command(state, command, || stop_broadcast_session(app, state)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{updater::UpdateCheckResult, vpn::ProxyProtocol};

    #[tokio::test]
    async fn startup_guard_cleans_up_origin_seeder_tasks_and_keyfile_on_failure() {
        let dir = std::env::temp_dir().join(format!(
            "streampeer-startup-guard-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let cancel = CancelToken::new();
        let mut guard = BroadcastStartupGuard::new(cancel.clone());
        guard.hls_dir = Some(dir.clone());
        guard.hls_dir_prepared = true;

        let key = [0xabu8; 16];
        let keyinfo = prepare_hls_dir(&dir, &key).unwrap();
        assert!(dir.join(".streampeer.key").exists());
        assert!(keyinfo.exists());

        let signing_key = generate_manifest_signer();
        let origin = start_origin_server(0, dir.clone(), signing_key.clone(), 60, 10)
            .await
            .unwrap();
        let metrics = Arc::clone(&origin.metrics);
        guard.origin = Some(origin);

        let (log_tx, mut log_rx) = mpsc::unbounded_channel();
        let cancel_logs = cancel.clone();
        guard.log_task = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel_logs.cancelled() => break,
                    ev = log_rx.recv() => if ev.is_none() { break; }
                }
            }
        }));

        let cancel_worker = cancel.clone();
        let worker_done = Arc::new(AtomicBool::new(false));
        let worker_done_flag = Arc::clone(&worker_done);
        guard.task_handles.push(tokio::spawn(async move {
            cancel_worker.cancelled().await;
            worker_done_flag.store(true, Ordering::SeqCst);
        }));

        let seeder = Arc::new(start_p2p_seeder(
            "0123456789abcdef0123456789abcdef01234567".to_string(),
            dir.clone(),
            signing_key,
            metrics,
            VpnRoutingContext::default(),
            log_tx,
        ));
        guard.p2p_seeder = Some(seeder);

        // Simulate mid-startup failure and verify full deterministic cleanup.
        tokio::time::timeout(std::time::Duration::from_secs(5), guard.cleanup())
            .await
            .expect("startup guard cleanup timed out");

        assert!(cancel.is_cancelled());
        assert!(worker_done.load(Ordering::SeqCst));
        assert!(!dir.join(".streampeer.key").exists());
        assert!(!keyinfo.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_and_egress_enums_reject_unknown_values() {
        assert!(serde_json::from_str::<SourceMode>("\"webrtc\"").is_err());
        assert!(serde_json::from_str::<EgressMode>("\"ngrok\"").is_err());
        assert_eq!(
            serde_json::from_str::<SourceMode>("\"ytdlp\"").unwrap(),
            SourceMode::Ytdlp
        );
        assert_eq!(
            serde_json::from_str::<EgressMode>("\"quicktunnel\"").unwrap(),
            EgressMode::Quicktunnel
        );
    }

    #[test]
    fn ipc_wire_contracts_match_typescript_types() {
        // 1. BroadcastStartConfig (TS -> Rust)
        let start_json = serde_json::json!({
            "passphrase": "secret",
            "sourceMode": "ytdlp",
            "egressMode": "p2p",
            "publicBaseUrl": null,
            "viewerBaseUrl": "https://viewer.example",
            "httpPort": 8080,
            "rtmpPort": 11935,
            "ytdlpUrl": "https://example.com/v",
            "ytdlpStartTime": null,
            "ytdlpQuality": "1080p",
            "ytdlpPipeMode": "dual-pipe",
            "ytdlpBitrate": "3500k",
            "hlsSegmentTime": 4,
            "hlsListSize": 10,
            "rateLimitPerMin": 120,
            "rateLimitBurst": 20,
            "requireVpn": true
        });
        let parsed_start: BroadcastStartConfig =
            serde_json::from_value(start_json).expect("valid BroadcastStartConfig JSON");
        assert_eq!(parsed_start.source_mode, SourceMode::Ytdlp);
        assert_eq!(parsed_start.egress_mode, EgressMode::P2p);
        assert_eq!(parsed_start.ytdlp_quality, Some(YtdlpQuality::Q1080p));
        assert_eq!(parsed_start.ytdlp_pipe_mode, Some(YtdlpPipeMode::DualPipe));
        assert_eq!(parsed_start.ytdlp_bitrate, Some(YtdlpBitrate::B3500k));

        // 2. SessionInfo (Rust -> TS)
        let session = SessionInfo {
            running: true,
            source_mode: SourceMode::Screencast,
            egress_mode: EgressMode::Quicktunnel,
            invite_url: "https://viewer/#abc".into(),
            public_base_url: "https://demo.trycloudflare.com".into(),
            local_origin_url: "http://127.0.0.1:8080".into(),
            swarm_id: "ab".repeat(32),
            swarm_id_short: "abababababab".into(),
            ed25519_fingerprint: "cdcdcdcdcdcd".into(),
            rtmp_ingest_url: "rtmp://127.0.0.1:11935/live/stream".into(),
            screencast_ws_url: "ws://127.0.0.1:8080/_screencast?token=tok".into(),
            hls_dir: "/dev/shm/streampeer-desktop".into(),
        };
        let session_val = serde_json::to_value(&session).unwrap();
        assert_eq!(session_val["sourceMode"], "screencast");
        assert_eq!(session_val["egressMode"], "quicktunnel");
        assert!(session_val.get("inviteUrl").is_some());
        assert!(session_val.get("ed25519Fingerprint").is_some());

        // 3. EnvStatus (Rust -> TS)
        let env_val = serde_json::to_value(check_environment_status()).unwrap();
        for key in [
            "ffmpeg",
            "cloudflared",
            "ytdlp",
            "openvpn",
            "wgQuick",
            "vpnTunnelSupported",
            "platform",
            "ramDiskPath",
        ] {
            assert!(env_val.get(key).is_some(), "missing EnvStatus key {key}");
        }

        // 4. VpnConnectConfig (TS -> Rust) & VpnStatus (Rust -> TS)
        let vpn_cfg_json = serde_json::json!({
            "mode": "proxy",
            "killswitch": true,
            "proxyProtocol": "socks5",
            "proxyHost": "127.0.0.1",
            "proxyPort": 1080
        });
        let vpn_cfg: VpnConnectConfig =
            serde_json::from_value(vpn_cfg_json).expect("valid VpnConnectConfig JSON");
        assert_eq!(vpn_cfg.mode, VpnMode::Proxy);
        assert_eq!(vpn_cfg.proxy_protocol, Some(ProxyProtocol::Socks5));

        let vpn_status = VpnStatus {
            mode: VpnMode::Wireguard,
            state: VpnState::KillswitchTripped,
            killswitch: true,
            exit_ip: None,
            interface_name: Some("spwg0".into()),
            endpoint: Some("198.51.100.1:51820".into()),
            detail: None,
        };
        let vpn_status_val = serde_json::to_value(&vpn_status).unwrap();
        assert_eq!(vpn_status_val["mode"], "wireguard");
        assert_eq!(vpn_status_val["state"], "killswitch_tripped");
        assert!(vpn_status_val.get("exitIp").is_some());
        assert!(vpn_status_val.get("interfaceName").is_some());

        // 5. UpdateCheckResult (Rust -> TS)
        let update_res = UpdateCheckResult {
            current_version: "0.1.0".into(),
            latest_version: "0.2.0".into(),
            update_available: true,
            notes: None,
            pub_date: None,
            download_url: None,
            release_url: "https://github.com/BiosPlus/streampeer/releases/tag/v0.2.0".into(),
            signature_present: false,
        };
        let update_val = serde_json::to_value(&update_res).unwrap();
        for key in [
            "currentVersion",
            "latestVersion",
            "updateAvailable",
            "notes",
            "pubDate",
            "downloadUrl",
            "releaseUrl",
            "signaturePresent",
        ] {
            assert!(
                update_val.get(key).is_some(),
                "missing UpdateCheckResult key {key}"
            );
        }

        // 6. Typed errors serialize cleanly as strings for Tauri frontend
        let err_json = serde_json::to_value(BroadcastError::EmptyPassphrase).unwrap();
        assert_eq!(err_json, serde_json::json!("Passphrase is required."));
        let vpn_err_json = serde_json::to_value(VpnError::BroadcastActive).unwrap();
        assert_eq!(
            vpn_err_json,
            serde_json::json!("Stop the active broadcast before changing VPN connections.")
        );
    }

    fn sample_broadcast_config() -> BroadcastStartConfig {
        BroadcastStartConfig {
            passphrase: "correct-horse-battery".to_string(),
            source_mode: SourceMode::Screencast,
            egress_mode: EgressMode::P2p,
            public_base_url: None,
            viewer_base_url: "https://streampeer.pages.dev".to_string(),
            http_port: 8080,
            rtmp_port: 11935,
            rtmp_username: None,
            rtmp_password: None,
            ytdlp_url: None,
            ytdlp_start_time: None,
            ytdlp_quality: None,
            ytdlp_custom_format: None,
            ytdlp_pipe_mode: None,
            ytdlp_bitrate: None,
            ytdlp_extra_args: None,
            hls_segment_time: 10,
            hls_list_size: 12,
            rate_limit_per_min: 24,
            rate_limit_burst: 6,
            require_vpn: false,
        }
    }

    fn make_dummy_active_session(hls_dir: PathBuf) -> ActiveSession {
        let cancel = CancelToken::new();
        let metrics = Arc::new(OriginMetrics::new(24, 6));
        ActiveSession {
            id: 42,
            info: SessionInfo {
                running: true,
                source_mode: SourceMode::Rtmp,
                egress_mode: EgressMode::P2p,
                invite_url: "https://streampeer.pages.dev/#testfragment".to_string(),
                public_base_url: "https://p2p.streampeer.invalid".to_string(),
                local_origin_url: "http://127.0.0.1:8080".to_string(),
                swarm_id: "ab".repeat(32),
                swarm_id_short: "abababababab".to_string(),
                ed25519_fingerprint: "cdcdcdcdcdcd".to_string(),
                rtmp_ingest_url: "rtmp://127.0.0.1:11935/live/stream".to_string(),
                screencast_ws_url: "ws://127.0.0.1:8080/_screencast?token=tok".to_string(),
                hls_dir: hls_dir.display().to_string(),
            },
            hls_dir,
            ram_disk_device: None,
            hls_media_key: [0x11u8; 16],
            cancel,
            origin: None,
            p2p_seeder: None,
            metrics,
            tunnel_child: None,
            ytdlp_children: Vec::new(),
            ffmpeg_child: None,
            task_handles: Vec::new(),
            stats_task: None,
            log_task: None,
        }
    }

    #[test]
    fn validate_broadcast_config_rejects_invalid_inputs_and_accepts_valid_configs() {
        // Valid baseline
        let base = sample_broadcast_config();
        assert!(validate_broadcast_config(&base, false).is_ok());

        // Empty / whitespace passphrase
        let mut cfg = base.clone();
        cfg.passphrase = "   ".to_string();
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::EmptyPassphrase)
        ));

        // Require VPN when disconnected
        let mut cfg = base.clone();
        cfg.require_vpn = true;
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::VpnRequired)
        ));
        assert!(validate_broadcast_config(&cfg, true).is_ok());

        // Invalid HTTP port
        let mut cfg = base.clone();
        cfg.http_port = 0;
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::InvalidConfig(_))
        ));

        // Invalid RTMP port when RTMP source is selected
        let mut cfg = base.clone();
        cfg.source_mode = SourceMode::Rtmp;
        cfg.rtmp_port = 0;
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::InvalidConfig(_))
        ));

        // Missing or invalid custom origin URL
        let mut cfg = base.clone();
        cfg.egress_mode = EgressMode::Custom;
        cfg.public_base_url = None;
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::MissingPublicBaseUrl)
        ));
        for bad_url in [
            "ftp://example.com",
            "https://",
            "http:///path",
            "https://a.com/ b",
        ] {
            cfg.public_base_url = Some(bad_url.to_string());
            assert!(
                matches!(
                    validate_broadcast_config(&cfg, false),
                    Err(BroadcastError::InvalidConfig(_))
                ),
                "expected `{bad_url}` to be rejected"
            );
        }
        cfg.public_base_url = Some("https://stream.example.org/".to_string());
        assert!(validate_broadcast_config(&cfg, false).is_ok());

        // Missing or invalid yt-dlp URL
        let mut cfg = base;
        cfg.source_mode = SourceMode::Ytdlp;
        cfg.ytdlp_url = Some("   ".to_string());
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::MissingYtdlpUrl)
        ));
        cfg.ytdlp_url = Some("file:///etc/passwd".to_string());
        assert!(matches!(
            validate_broadcast_config(&cfg, false),
            Err(BroadcastError::Pipeline(_))
        ));
        cfg.ytdlp_url = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string());
        assert!(validate_broadcast_config(&cfg, false).is_ok());
    }

    #[tokio::test]
    async fn terminal_command_dispatch_covers_help_env_status_invite_stop_and_unknown() {
        let state = AppState::new();

        // Empty / whitespace returns empty string
        assert_eq!(
            dispatch_terminal_command(&state, "   ", || async {})
                .await
                .unwrap(),
            ""
        );

        // help
        let help = dispatch_terminal_command(&state, "help", || async {})
            .await
            .unwrap();
        for cmd in ["status", "invite", "env", "stop", "help"] {
            assert!(help.contains(cmd), "help missing `{cmd}`");
        }

        // env
        let env_out = dispatch_terminal_command(&state, "env", || async {})
            .await
            .unwrap();
        assert!(env_out.contains("ffmpeg:"));
        assert!(env_out.contains("platform:"));
        assert!(env_out.contains("ram_disk:"));

        // status / invite when idle
        assert_eq!(
            dispatch_terminal_command(&state, "status", || async {})
                .await
                .unwrap(),
            "IDLE — no active broadcast."
        );
        assert_eq!(
            dispatch_terminal_command(&state, "invite", || async {})
                .await
                .unwrap(),
            "No active broadcast. Start a broadcast first."
        );

        // unknown command
        let unknown = dispatch_terminal_command(&state, "bogus arg1", || async {})
            .await
            .unwrap();
        assert_eq!(
            unknown,
            "Unknown command 'bogus'. Type 'help' for available commands."
        );

        // status / invite / stop with an active session
        let dir =
            std::env::temp_dir().join(format!("streampeer-term-cmd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        *state.session.lock().await = Some(make_dummy_active_session(dir.clone()));

        let status_live = dispatch_terminal_command(&state, "status", || async {})
            .await
            .unwrap();
        assert!(status_live.contains("RUNNING (rtmp)"), "{status_live}");
        assert!(status_live.contains("abababababab"), "{status_live}");

        let invite_live = dispatch_terminal_command(&state, "invite", || async {})
            .await
            .unwrap();
        assert_eq!(invite_live, "https://streampeer.pages.dev/#testfragment");

        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_flag = Arc::clone(&stopped);
        let stop_out = dispatch_terminal_command(&state, "stop", || async move {
            stopped_flag.store(true, Ordering::SeqCst);
        })
        .await
        .unwrap();
        assert!(stopped.load(Ordering::SeqCst));
        assert_eq!(stop_out, "Broadcast stopped and RAM disk wiped.");

        if let Some(sess) = state.session.lock().await.take() {
            sess.stop().await;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn killswitch_trip_and_disconnect_enforce_fail_closed_state_transitions() {
        let dir =
            std::env::temp_dir().join(format!("streampeer-killswitch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let keyinfo = prepare_hls_dir(&dir, &[0x22u8; 16]).unwrap();
        assert!(dir.join(".streampeer.key").exists());

        let state = AppState::new();
        *state.vpn_status.lock().await = VpnStatus {
            mode: VpnMode::Proxy,
            state: VpnState::Connected,
            killswitch: true,
            exit_ip: Some("198.51.100.7".into()),
            interface_name: None,
            endpoint: Some("socks5://127.0.0.1:1080".into()),
            detail: None,
        };
        *state.session.lock().await = Some(make_dummy_active_session(dir.clone()));

        let mut events = Vec::new();
        let tripped = handle_killswitch_trip(
            &state,
            VpnMode::Proxy,
            "proxy health check failed".to_string(),
            |ev| events.push(ev),
        )
        .await;

        assert_eq!(tripped.state, VpnState::KillswitchTripped);
        assert!(tripped.killswitch);
        assert_eq!(tripped.detail.as_deref(), Some("proxy health check failed"));
        assert!(state.session.lock().await.is_none());
        assert!(!dir.join(".streampeer.key").exists());
        assert!(!keyinfo.exists());
        assert!(events
            .iter()
            .any(|e| matches!(e, VpnSessionUiEvent::StatsReset)));
        assert!(events
            .iter()
            .any(|e| matches!(e, VpnSessionUiEvent::Log(l) if l.level == "error" && l.message.contains("KILLSWITCH"))));
        assert!(events
            .iter()
            .any(|e| matches!(e, VpnSessionUiEvent::VpnStatus(s) if s.state == VpnState::KillswitchTripped)));

        // Disconnect with active killswitch + live session stops session before resetting VPN state
        let keyinfo2 = prepare_hls_dir(&dir, &[0x33u8; 16]).unwrap();
        *state.vpn_status.lock().await = VpnStatus {
            mode: VpnMode::Wireguard,
            state: VpnState::Connected,
            killswitch: true,
            exit_ip: Some("198.51.100.8".into()),
            interface_name: Some("spwg0".into()),
            endpoint: Some("198.51.100.8:51820".into()),
            detail: None,
        };
        *state.session.lock().await = Some(make_dummy_active_session(dir.clone()));

        let mut disc_events = Vec::new();
        let disconnected = disconnect_vpn_with_emit(&state, |ev| disc_events.push(ev))
            .await
            .unwrap();
        assert_eq!(disconnected.mode, VpnMode::Disabled);
        assert_eq!(disconnected.state, VpnState::Disconnected);
        assert!(!disconnected.killswitch);
        assert!(state.session.lock().await.is_none());
        assert!(!keyinfo2.exists());
        assert!(disc_events
            .iter()
            .any(|e| matches!(e, VpnSessionUiEvent::StatsReset)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
