pub mod openvpn;
pub mod proxy;
pub mod wireguard;

use std::{
    fmt,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tokio_rustls::TlsConnector;
use zeroize::Zeroize;

use crate::pipeline::{wipe_secret_file, write_secret_file, LogEvent, MACOS_RAM_MOUNT_ROOT};

pub use openvpn::validate_openvpn_conf;
pub use proxy::connect_tcp_via_proxy;
pub use wireguard::{parse_wireguard_conf, ParsedWireGuardConfig};

pub const EXIT_IP_PROBE_URL: &str = "https://api.ipify.org";
pub const EXIT_IP_PROBE_HOST: &str = "api.ipify.org";
pub const EXIT_IP_PROBE_PORT: u16 = 443;

const TRUSTED_SYSTEM_BIN_DIRS: &[&str] = &["/usr/bin", "/usr/sbin", "/bin", "/sbin"];
const VPN_SHM_DIR_NAME: &str = "streampeer-desktop-vpn";

#[derive(Debug, Error)]
pub enum VpnError {
    #[error("Stop the active broadcast before changing VPN connections.")]
    BroadcastActive,
    #[error("VPN mode is disabled.")]
    DisabledMode,
    #[error("{0}")]
    InvalidConfig(String),
    #[error("{0}")]
    UnsupportedPlatform(String),
    #[error("{0}")]
    MissingBinary(String),
    #[error("{0}")]
    RamDiskUnavailable(String),
    #[error("{0}")]
    ProxyFailed(String),
    #[error("{0}")]
    ExitIpProbeFailed(String),
    #[error("{0}")]
    TunnelFailed(String),
    #[error("{0}")]
    Io(String),
}

impl Serialize for VpnError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VpnMode {
    #[default]
    Disabled,
    Wireguard,
    Openvpn,
    Proxy,
}

impl VpnMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Wireguard => "wireguard",
            Self::Openvpn => "openvpn",
            Self::Proxy => "proxy",
        }
    }
}

impl fmt::Display for VpnMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VpnState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    KillswitchTripped,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ProxyProtocol {
    #[default]
    Socks5,
    Http,
}

impl ProxyProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Socks5 => "socks5",
            Self::Http => "http",
        }
    }
}

impl fmt::Display for ProxyProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VpnConnectConfig {
    pub mode: VpnMode,
    pub killswitch: bool,
    // WireGuard / OpenVPN raw config text (kept strictly in memory)
    pub config_text: Option<String>,
    // OpenVPN or Proxy auth credentials
    pub username: Option<String>,
    pub password: Option<String>,
    // Manual Proxy settings
    pub proxy_protocol: Option<ProxyProtocol>,
    pub proxy_host: Option<String>,
    pub proxy_port: Option<u16>,
}

impl Drop for VpnConnectConfig {
    fn drop(&mut self) {
        if let Some(ref mut s) = self.config_text {
            s.zeroize();
        }
        if let Some(ref mut s) = self.username {
            s.zeroize();
        }
        if let Some(ref mut s) = self.password {
            s.zeroize();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VpnStatus {
    pub mode: VpnMode,
    pub state: VpnState,
    pub killswitch: bool,
    pub exit_ip: Option<String>,
    pub interface_name: Option<String>,
    pub endpoint: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProxySettings {
    pub protocol: ProxyProtocol,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxySettings {
    /// Builds a proxy URL for child process env vars (`ALL_PROXY`, `HTTPS_PROXY`, `yt-dlp --proxy`).
    /// Never log the output of this method!
    pub fn to_secret_url(&self) -> String {
        let scheme = match self.protocol {
            ProxyProtocol::Http => "http",
            ProxyProtocol::Socks5 => "socks5h",
        };
        match (
            self.username.as_deref().filter(|s| !s.is_empty()),
            self.password.as_deref().filter(|s| !s.is_empty()),
        ) {
            (Some(u), Some(p)) => format!("{scheme}://{u}:{p}@{}:{}", self.host, self.port),
            (Some(u), None) => format!("{scheme}://{u}@{}:{}", self.host, self.port),
            _ => format!("{scheme}://{}:{}", self.host, self.port),
        }
    }

    /// Safe redacted endpoint string suitable for UI and logs.
    pub fn redacted_display(&self) -> String {
        format!("{}://{}:{}", self.protocol, self.host, self.port)
    }
}

impl Drop for ProxySettings {
    fn drop(&mut self) {
        if let Some(ref mut u) = self.username {
            u.zeroize();
        }
        if let Some(ref mut p) = self.password {
            p.zeroize();
        }
    }
}

/// Active VPN routing context passed to `p2p_seeder`, `yt-dlp`, and `cloudflared`.
#[derive(Debug, Clone, Default)]
pub struct VpnRoutingContext {
    pub connected: bool,
    pub killswitch: bool,
    pub interface_name: Option<String>,
    pub proxy: Option<ProxySettings>,
}

pub struct ActiveVpn {
    pub status: VpnStatus,
    pub routing: VpnRoutingContext,
    pub(crate) wg_conf_path: Option<PathBuf>,
    pub(crate) ovpn_handle: Option<openvpn::OpenVpnHandle>,
    pub(crate) monitor_task: Option<JoinHandle<()>>,
}

impl ActiveVpn {
    pub async fn disconnect(mut self) {
        if let Some(t) = self.monitor_task.take() {
            t.abort();
        }
        if let Some(ovpn) = self.ovpn_handle.take() {
            openvpn::stop_openvpn_process(ovpn).await;
        }
        if let Some(wg_path) = self.wg_conf_path.take() {
            wireguard::disconnect_wireguard(&wg_path).await;
        }
        wipe_vpn_shm_dir();
    }
}

/// Connects the configured VPN / Proxy mode and returns an `ActiveVpn` handle.
/// If the tunnel drops unexpectedly while active, `killswitch_tx` is triggered.
pub async fn connect_vpn(
    config: &VpnConnectConfig,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    killswitch_tx: oneshot::Sender<String>,
) -> Result<ActiveVpn, VpnError> {
    match config.mode {
        VpnMode::Proxy => proxy::connect_proxy(config, log_tx, killswitch_tx).await,
        VpnMode::Wireguard => wireguard::connect_wireguard(config, log_tx, killswitch_tx).await,
        VpnMode::Openvpn => openvpn::connect_openvpn(config, log_tx, killswitch_tx).await,
        VpnMode::Disabled => Err(VpnError::DisabledMode),
    }
}

#[cfg(unix)]
fn is_root_owned_non_writable_exec(uid: u32, mode: u32, is_file: bool) -> bool {
    is_file && uid == 0 && (mode & 0o022) == 0 && (mode & 0o111) != 0
}

fn resolve_privileged_binary_in_dirs(name: &str, dirs: &[&Path]) -> Result<PathBuf, VpnError> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(VpnError::InvalidConfig(format!(
            "Invalid privileged binary name `{name}`."
        )));
    }

    for dir in dirs {
        let candidate = dir.join(name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let Ok(canonical) = std::fs::canonicalize(&candidate) else {
                continue;
            };
            let Ok(meta) = std::fs::metadata(&canonical) else {
                continue;
            };
            if is_root_owned_non_writable_exec(meta.uid(), meta.mode(), meta.is_file()) {
                return Ok(canonical);
            }
        }
        #[cfg(not(unix))]
        {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(VpnError::MissingBinary(format!(
        "Trusted root-owned binary `{name}` not found in system paths ({}).",
        dirs.iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

/// Resolves a privileged VPN or escalation binary (`pkexec`, `wg-quick`, `openvpn`, `wg`)
/// exclusively from trusted system directories (`/usr/bin`, `/usr/sbin`, `/bin`, `/sbin`).
/// Never searches `~/.local/bin`, `<exe_dir>`, or `$PATH`.
pub fn resolve_system_privileged_binary(name: &str) -> Result<PathBuf, VpnError> {
    let dirs: Vec<&Path> = TRUSTED_SYSTEM_BIN_DIRS.iter().map(Path::new).collect();
    resolve_privileged_binary_in_dirs(name, &dirs)
}

/// Redacts embedded credentials from any proxy or RTMP URL before logging.
pub fn redact_secret_url(raw: &str) -> String {
    if let Some(scheme_end) = raw.find("://") {
        let after_scheme = &raw[scheme_end + 3..];
        if let Some(at_idx) = after_scheme.find('@') {
            return format!(
                "{}://***@{}",
                &raw[..scheme_end],
                &after_scheme[at_idx + 1..]
            );
        }
    }
    raw.to_string()
}

fn vpn_ram_dir_for(
    is_macos: bool,
    macos_ram_root: &Path,
    linux_shm_root: &Path,
) -> Result<PathBuf, VpnError> {
    if is_macos {
        if macos_ram_root.is_dir() {
            Ok(macos_ram_root.join(VPN_SHM_DIR_NAME))
        } else {
            Err(VpnError::RamDiskUnavailable(format!(
                "macOS RAM disk ({}) is not mounted — refusing to write VPN secrets to persistent disk. Mount the RAM disk or use Manual Proxy (SOCKS5 / HTTP) mode.",
                macos_ram_root.display()
            )))
        }
    } else if linux_shm_root.is_dir() {
        Ok(linux_shm_root.join(VPN_SHM_DIR_NAME))
    } else {
        Err(VpnError::RamDiskUnavailable(
            "RAM-backed tmpfs (/dev/shm) is unavailable — refusing to write VPN secrets to persistent disk. Use Manual Proxy (SOCKS5 / HTTP) mode (credentials stay in memory)."
                .to_string(),
        ))
    }
}

/// Resolves the RAM-backed directory for ephemeral VPN secrets, failing closed
/// instead of silently falling back to disk-backed `std::env::temp_dir()`.
#[allow(dead_code)]
pub(crate) fn vpn_ram_dir() -> Result<PathBuf, VpnError> {
    vpn_ram_dir_for(
        cfg!(target_os = "macos"),
        Path::new(MACOS_RAM_MOUNT_ROOT),
        Path::new("/dev/shm"),
    )
}

fn existing_vpn_ram_dir() -> Option<PathBuf> {
    vpn_ram_dir().ok()
}

fn set_owner_only_perms(path: &Path, is_dir: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if is_dir { 0o700 } else { 0o600 };
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, is_dir);
    }
}

fn create_owner_only_dir(dir: &Path) -> Result<(), VpnError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| VpnError::Io(format!("create vpn ram dir: {e}")))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
            .map_err(|e| VpnError::Io(format!("create vpn ram dir: {e}")))?;
    }
    set_owner_only_perms(dir, true);
    Ok(())
}

pub fn wipe_vpn_shm_dir() {
    let Some(dir) = existing_vpn_ram_dir() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            wipe_secret_file(&path);
        }
    }
    let _ = std::fs::remove_dir(&dir);
}

fn write_ephemeral_secret_file_in_dir(
    dir: &Path,
    name: &str,
    content: &[u8],
) -> Result<PathBuf, VpnError> {
    create_owner_only_dir(dir)?;
    let path = dir.join(name);
    write_secret_file(&path, content)
        .map_err(|e| VpnError::Io(format!("write ephemeral vpn file: {e}")))?;
    Ok(path)
}

#[allow(dead_code)]
pub(crate) fn write_ephemeral_secret_file(name: &str, content: &str) -> Result<PathBuf, VpnError> {
    let dir = vpn_ram_dir()?;
    write_ephemeral_secret_file_in_dir(&dir, name, content.as_bytes())
}

fn build_exit_ip_tls_connector() -> Result<TlsConnector, VpnError> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| VpnError::ExitIpProbeFailed(format!("TLS protocol config failed: {e}")))?
        .with_root_certificates(root_store)
        .with_no_client_auth();

    Ok(TlsConnector::from(Arc::new(tls_config)))
}

fn decode_chunked_body(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = raw;
    loop {
        let line_end = rest.find("\r\n")?;
        let size_hex = rest[..line_end].split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if rest.len() < size + 2 {
            return None;
        }
        out.push_str(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

fn parse_exit_ip_http_response(raw: &[u8]) -> Result<String, VpnError> {
    let text = String::from_utf8_lossy(raw);
    let (headers, raw_body) = text.split_once("\r\n\r\n").ok_or_else(|| {
        VpnError::ExitIpProbeFailed("Exit IP probe returned malformed HTTP response.".into())
    })?;
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.starts_with("HTTP/1.1 200") && !status_line.starts_with("HTTP/1.0 200") {
        return Err(VpnError::ExitIpProbeFailed(format!(
            "Exit IP probe returned non-200 status: {status_line}"
        )));
    }

    let is_chunked = headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let decoded = if is_chunked {
        decode_chunked_body(raw_body).ok_or_else(|| {
            VpnError::ExitIpProbeFailed("Exit IP probe returned invalid chunked body.".into())
        })?
    } else {
        raw_body.to_string()
    };

    let body = decoded.trim();
    if body.is_empty() || body.len() > 64 || body.parse::<IpAddr>().is_err() {
        return Err(VpnError::ExitIpProbeFailed(
            "Exit IP probe returned unexpected non-IP response.".into(),
        ));
    }
    Ok(body.to_string())
}

/// Probes the current public exit IP over HTTPS (`https://api.ipify.org:443`)
/// with strict TLS certificate verification, routed through `proxy` when configured.
pub async fn probe_exit_ip(proxy: Option<&ProxySettings>) -> Result<String, VpnError> {
    let tcp_stream = if let Some(p) = proxy {
        connect_tcp_via_proxy(p, EXIT_IP_PROBE_HOST, EXIT_IP_PROBE_PORT).await?
    } else {
        tokio::time::timeout(
            Duration::from_secs(6),
            TcpStream::connect((EXIT_IP_PROBE_HOST, EXIT_IP_PROBE_PORT)),
        )
        .await
        .map_err(|_| VpnError::ExitIpProbeFailed("Timed out probing exit IP".into()))?
        .map_err(|e| VpnError::ExitIpProbeFailed(format!("Exit IP probe failed: {e}")))?
    };

    let connector = build_exit_ip_tls_connector()?;
    let server_name = rustls_pki_types::ServerName::try_from(EXIT_IP_PROBE_HOST)
        .map_err(|_| {
            VpnError::ExitIpProbeFailed("Invalid TLS server name for exit IP probe.".into())
        })?
        .to_owned();
    let mut tls_stream = tokio::time::timeout(
        Duration::from_secs(8),
        connector.connect(server_name, tcp_stream),
    )
    .await
    .map_err(|_| {
        VpnError::ExitIpProbeFailed("Timed out during TLS handshake for exit IP probe".into())
    })?
    .map_err(|e| {
        VpnError::ExitIpProbeFailed(format!("Exit IP probe TLS verification failed: {e}"))
    })?;

    let req = format!(
        "GET / HTTP/1.1\r\nHost: {EXIT_IP_PROBE_HOST}\r\nUser-Agent: streampeer\r\nAccept: text/plain\r\nConnection: close\r\n\r\n"
    );
    tls_stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| VpnError::ExitIpProbeFailed(format!("Exit IP probe write failed: {e}")))?;
    tls_stream
        .flush()
        .await
        .map_err(|e| VpnError::ExitIpProbeFailed(format!("Exit IP probe flush failed: {e}")))?;

    let mut buf = Vec::new();
    let read_res = tokio::time::timeout(Duration::from_secs(6), tls_stream.read_to_end(&mut buf))
        .await
        .map_err(|_| {
            VpnError::ExitIpProbeFailed("Timed out reading exit IP probe response".into())
        })?;
    if let Err(e) = read_res {
        // Some servers close TCP after Connection: close without sending TLS close_notify.
        let has_headers = buf.windows(4).any(|w| w == b"\r\n\r\n");
        if e.kind() != std::io::ErrorKind::UnexpectedEof || !has_headers {
            return Err(VpnError::ExitIpProbeFailed(format!(
                "Exit IP probe read failed: {e}"
            )));
        }
    }

    parse_exit_ip_http_response(&buf)
}

fn is_valid_iface_name(iface: &str) -> bool {
    !iface.is_empty()
        && !iface.contains('/')
        && !iface.contains('\\')
        && iface != "."
        && iface != ".."
}

#[allow(dead_code)]
fn check_linux_sysfs_iface(sys_net_root: &Path, iface: &str) -> bool {
    if !is_valid_iface_name(iface) {
        return false;
    }
    let iface_dir = sys_net_root.join(iface);
    if !iface_dir.exists() {
        return false;
    }
    if let Ok(state) = std::fs::read_to_string(iface_dir.join("operstate")) {
        if state.trim().eq_ignore_ascii_case("down") {
            return false;
        }
    }
    if let Ok(flags_raw) = std::fs::read_to_string(iface_dir.join("flags")) {
        let trimmed = flags_raw.trim();
        let hex_str = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .unwrap_or(trimmed);
        if let Ok(flags) = u32::from_str_radix(hex_str, 16) {
            // IFF_UP == 0x1
            if (flags & 0x1) == 0 {
                return false;
            }
        }
    }
    true
}

#[allow(dead_code)]
fn parse_ifconfig_is_up(stdout: &str) -> bool {
    for line in stdout.lines() {
        if let (Some(start), Some(end)) = (line.find('<'), line.find('>')) {
            if start < end {
                let flags = &line[start + 1..end];
                if flags
                    .split(',')
                    .any(|f| f.trim().eq_ignore_ascii_case("UP"))
                {
                    return true;
                }
            }
        }
    }
    false
}

#[allow(dead_code)]
pub(crate) async fn is_interface_up(iface: &str) -> bool {
    if !is_valid_iface_name(iface) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        check_linux_sysfs_iface(Path::new("/sys/class/net"), iface)
    }
    #[cfg(target_os = "macos")]
    {
        let ifconfig_bin = if Path::new("/sbin/ifconfig").is_file() {
            "/sbin/ifconfig"
        } else {
            "ifconfig"
        };
        if let Ok(out) = tokio::process::Command::new(ifconfig_bin)
            .arg(iface)
            .output()
            .await
        {
            if out.status.success() && parse_ifconfig_is_up(&String::from_utf8_lossy(&out.stdout)) {
                return true;
            }
        }
        if let Ok(wg_bin) = resolve_system_privileged_binary("wg") {
            if let Ok(out) = tokio::process::Command::new(wg_bin)
                .args(["show", iface])
                .output()
                .await
            {
                return out.status.success();
            }
        }
        false
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use rustls_pki_types::ServerName;

    use super::*;

    #[test]
    fn redacts_credentials_from_proxy_urls() {
        assert_eq!(
            redact_secret_url("socks5h://alice:supersecret@198.51.100.5:1080"),
            "socks5h://***@198.51.100.5:1080"
        );
        assert_eq!(
            redact_secret_url("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
    }

    #[cfg(unix)]
    #[test]
    fn privileged_binary_helper_rejects_user_writable_and_non_root_paths() {
        use std::os::unix::fs::PermissionsExt;

        // Metadata predicate checks
        assert!(is_root_owned_non_writable_exec(0, 0o100755, true));
        assert!(is_root_owned_non_writable_exec(0, 0o104755, true)); // setuid pkexec
        assert!(!is_root_owned_non_writable_exec(1000, 0o100755, true)); // non-root uid
        assert!(!is_root_owned_non_writable_exec(0, 0o100775, true)); // group-writable
        assert!(!is_root_owned_non_writable_exec(0, 0o100757, true)); // world-writable
        assert!(!is_root_owned_non_writable_exec(0, 0o100644, true)); // non-executable
        assert!(!is_root_owned_non_writable_exec(0, 0o040755, false)); // not regular file

        // Create a temporary binary in a user temp dir and ensure both
        // resolve_privileged_binary_in_dirs and resolve_system_privileged_binary reject it
        let dir =
            std::env::temp_dir().join(format!("streampeer-priv-bin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake_bin = dir.join("streampeer-test-wg-quick");
        std::fs::write(&fake_bin, b"#!/bin/sh\n").unwrap();
        // World-writable (0o777) guarantees rejection even if tests run as uid 0
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o777)).unwrap();

        assert!(resolve_privileged_binary_in_dirs("streampeer-test-wg-quick", &[&dir]).is_err());
        assert!(resolve_system_privileged_binary("streampeer-test-wg-quick").is_err());
        assert!(resolve_system_privileged_binary("../bin/sh").is_err());
        assert!(resolve_system_privileged_binary("").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn ephemeral_vpn_secret_files_created_with_0600_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("streampeer-vpn-perm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let wg_path = write_ephemeral_secret_file_in_dir(&dir, "spwg0.conf", b"secret-wg").unwrap();
        let auth_path = write_ephemeral_secret_file_in_dir(&dir, "auth.txt", b"u\np\n").unwrap();

        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&wg_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&auth_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_ip_probe_uses_https_and_parses_validated_responses() {
        assert!(EXIT_IP_PROBE_URL.starts_with("https://"));
        assert_eq!(EXIT_IP_PROBE_PORT, 443);

        let ok_v4 = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n203.0.113.42\n";
        assert_eq!(parse_exit_ip_http_response(ok_v4).unwrap(), "203.0.113.42");

        let ok_v6 = b"HTTP/1.0 200 OK\r\n\r\n2001:db8::1";
        assert_eq!(parse_exit_ip_http_response(ok_v6).unwrap(), "2001:db8::1");

        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nc\r\n198.51.100.7\r\n0\r\n\r\n";
        assert_eq!(
            parse_exit_ip_http_response(chunked).unwrap(),
            "198.51.100.7"
        );

        let html = b"HTTP/1.1 200 OK\r\n\r\n<html>captive portal</html>";
        assert!(parse_exit_ip_http_response(html).is_err());

        let err_502 = b"HTTP/1.1 502 Bad Gateway\r\n\r\n203.0.113.42";
        assert!(parse_exit_ip_http_response(err_502).is_err());

        // TLS connector with webpki-roots builds cleanly
        assert!(build_exit_ip_tls_connector().is_ok());
    }

    #[tokio::test]
    async fn exit_ip_probe_tls_rejects_plaintext_or_untrusted_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\n\r\n1.2.3.4").await;
            }
        });

        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let connector = build_exit_ip_tls_connector().unwrap();
        let server_name = ServerName::try_from(EXIT_IP_PROBE_HOST).unwrap().to_owned();
        assert!(
            connector.connect(server_name, tcp).await.is_err(),
            "plaintext or untrusted TLS server must be rejected"
        );
        let _ = server.await;
    }

    #[test]
    fn cross_platform_interface_up_checks_work() {
        // macOS ifconfig output parsing
        assert!(parse_ifconfig_is_up(
            "utun4: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1420\n\tinet 10.64.0.2 --> 10.64.0.2 netmask 0xffffffff"
        ));
        assert!(!parse_ifconfig_is_up(
            "utun4: flags=8050<POINTOPOINT,RUNNING,MULTICAST> mtu 1420"
        ));

        // Linux sysfs mock
        let root =
            std::env::temp_dir().join(format!("streampeer-sysfs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let iface = root.join("spwg0");
        std::fs::create_dir_all(&iface).unwrap();

        // WireGuard on Linux reports operstate = unknown with IFF_UP (0x91)
        std::fs::write(iface.join("operstate"), "unknown\n").unwrap();
        std::fs::write(iface.join("flags"), "0x91\n").unwrap();
        assert!(check_linux_sysfs_iface(&root, "spwg0"));

        // Down operstate
        std::fs::write(iface.join("operstate"), "down\n").unwrap();
        assert!(!check_linux_sysfs_iface(&root, "spwg0"));

        // Missing IFF_UP bit in flags
        std::fs::write(iface.join("operstate"), "unknown\n").unwrap();
        std::fs::write(iface.join("flags"), "0x90\n").unwrap();
        assert!(!check_linux_sysfs_iface(&root, "spwg0"));

        // Non-existent interface
        assert!(!check_linux_sysfs_iface(&root, "spwg99"));
        assert!(!check_linux_sysfs_iface(&root, "../eth0"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn vpn_ram_dir_never_falls_back_to_disk_on_macos_or_linux() {
        let root =
            std::env::temp_dir().join(format!("streampeer-ramdir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mac_ram = root.join("StreamPeerRAM");
        let linux_shm = root.join("shm");
        let missing = root.join("does-not-exist");

        // Missing RAM disk on macOS fails closed (never falls back to temp_dir)
        let mac_err = vpn_ram_dir_for(true, &missing, &linux_shm).unwrap_err();
        assert!(mac_err
            .to_string()
            .contains("refusing to write VPN secrets"));

        // Present RAM disk on macOS resolves inside StreamPeerRAM
        std::fs::create_dir_all(&mac_ram).unwrap();
        assert_eq!(
            vpn_ram_dir_for(true, &mac_ram, &missing).unwrap(),
            mac_ram.join(VPN_SHM_DIR_NAME)
        );

        // Missing /dev/shm on Linux fails closed
        let linux_err = vpn_ram_dir_for(false, &mac_ram, &missing).unwrap_err();
        assert!(linux_err
            .to_string()
            .contains("refusing to write VPN secrets"));

        // Present /dev/shm on Linux resolves inside /dev/shm
        std::fs::create_dir_all(&linux_shm).unwrap();
        assert_eq!(
            vpn_ram_dir_for(false, &missing, &linux_shm).unwrap(),
            linux_shm.join(VPN_SHM_DIR_NAME)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn vpn_enums_reject_unknown_values() {
        assert!(serde_json::from_str::<VpnMode>("\"tor\"").is_err());
        assert!(serde_json::from_str::<VpnState>("\"pending\"").is_err());
        assert!(serde_json::from_str::<ProxyProtocol>("\"socks4\"").is_err());
    }

    #[tokio::test]
    async fn connect_vpn_disabled_mode_returns_disabled_error() {
        let (log_tx, _log_rx) = mpsc::unbounded_channel();
        let (ks_tx, _ks_rx) = oneshot::channel();
        let cfg = VpnConnectConfig {
            mode: VpnMode::Disabled,
            killswitch: true,
            config_text: None,
            username: None,
            password: None,
            proxy_protocol: None,
            proxy_host: None,
            proxy_port: None,
        };
        let res = connect_vpn(&cfg, log_tx, ks_tx).await;
        assert!(matches!(res, Err(VpnError::DisabledMode)));
    }

    #[test]
    fn proxy_settings_url_formatting_and_redaction() {
        let socks_auth = ProxySettings {
            protocol: ProxyProtocol::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            username: Some("alice".into()),
            password: Some("s3cr3t".into()),
        };
        assert_eq!(
            socks_auth.to_secret_url(),
            "socks5h://alice:s3cr3t@127.0.0.1:1080"
        );
        assert_eq!(socks_auth.redacted_display(), "socks5://127.0.0.1:1080");

        let http_no_auth = ProxySettings {
            protocol: ProxyProtocol::Http,
            host: "proxy.local".into(),
            port: 8080,
            username: None,
            password: None,
        };
        assert_eq!(http_no_auth.to_secret_url(), "http://proxy.local:8080");
        assert_eq!(http_no_auth.redacted_display(), "http://proxy.local:8080");
    }
}
