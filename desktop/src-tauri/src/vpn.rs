use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, Command},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use zeroize::Zeroize;

use crate::pipeline::LogEvent;

const TRUSTED_SYSTEM_BIN_DIRS: &[&str] = &["/usr/bin", "/usr/sbin", "/bin", "/sbin"];

#[cfg(unix)]
fn is_root_owned_non_writable_exec(uid: u32, mode: u32, is_file: bool) -> bool {
    is_file && uid == 0 && (mode & 0o022) == 0 && (mode & 0o111) != 0
}

fn resolve_privileged_binary_in_dirs(name: &str, dirs: &[&Path]) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
    {
        return Err(format!("Invalid privileged binary name `{name}`."));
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

    Err(format!(
        "Trusted root-owned binary `{name}` not found in system paths ({}).",
        dirs.iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Resolves a privileged VPN or escalation binary (`pkexec`, `wg-quick`, `openvpn`, `wg`)
/// exclusively from trusted system directories (`/usr/bin`, `/usr/sbin`, `/bin`, `/sbin`).
/// Never searches `~/.local/bin`, `<exe_dir>`, or `$PATH`.
pub fn resolve_system_privileged_binary(name: &str) -> Result<PathBuf, String> {
    let dirs: Vec<&Path> = TRUSTED_SYSTEM_BIN_DIRS.iter().map(Path::new).collect();
    resolve_privileged_binary_in_dirs(name, &dirs)
}

const VPN_SHM_DIR: &str = "/dev/shm/streampeer-desktop-vpn";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VpnConnectConfig {
    pub mode: String, // "disabled" | "wireguard" | "openvpn" | "proxy"
    pub killswitch: bool,
    // WireGuard / OpenVPN raw config text (kept strictly in memory)
    pub config_text: Option<String>,
    // OpenVPN or Proxy auth credentials
    pub username: Option<String>,
    pub password: Option<String>,
    // Manual Proxy settings
    pub proxy_protocol: Option<String>, // "socks5" | "http"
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

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VpnStatus {
    pub mode: String,
    pub state: String, // "disconnected" | "connecting" | "connected" | "killswitch_tripped" | "error"
    pub killswitch: bool,
    pub exit_ip: Option<String>,
    pub interface_name: Option<String>,
    pub endpoint: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProxySettings {
    pub protocol: String, // "socks5" | "http"
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxySettings {
    /// Builds a proxy URL for child process env vars (`ALL_PROXY`, `HTTPS_PROXY`, `yt-dlp --proxy`).
    /// Never log the output of this method!
    pub fn to_secret_url(&self) -> String {
        let scheme = if self.protocol == "http" {
            "http"
        } else {
            "socks5h"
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWireGuardConfig {
    pub private_key_present: bool,
    pub address: String,
    pub dns: Option<String>,
    pub mtu: Option<u16>,
    pub peer_public_key_present: bool,
    pub endpoint: String,
    pub allowed_ips: String,
}

/// Validates and parses a standard WireGuard `.conf` payload without logging secrets.
pub fn parse_wireguard_conf(raw: &str) -> Result<ParsedWireGuardConfig, String> {
    let mut section = "";
    let mut has_priv = false;
    let mut address = None;
    let mut dns = None;
    let mut mtu = None;
    let mut has_pub = false;
    let mut endpoint = None;
    let mut allowed_ips = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let stripped = trimmed.split('#').next().unwrap_or("").trim();
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('[') && stripped.ends_with(']') {
            section = stripped[1..stripped.len() - 1].trim();
            continue;
        }
        let Some((k, v)) = stripped.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "preup" | "postup" | "predown" | "postdown" => {
                return Err(format!(
                    "WireGuard config contains disallowed shell hook directive `{}`.",
                    k.trim()
                ));
            }
            "table" => {
                let is_safe_table = !val.is_empty()
                    && val
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                if !is_safe_table {
                    return Err(
                        "WireGuard config contains an unsafe `Table` value (only `auto`, `off`, or alphanumeric table identifiers are allowed)."
                            .to_string(),
                    );
                }
            }
            _ => {}
        }
        match (section, key.as_str()) {
            ("Interface", "privatekey") => {
                let decoded = BASE64_STD
                    .decode(val)
                    .map_err(|_| "WireGuard PrivateKey is not valid base64.".to_string())?;
                if decoded.len() != 32 {
                    return Err("WireGuard PrivateKey must decode to 32 bytes.".to_string());
                }
                has_priv = true;
            }
            ("Interface", "address") => address = Some(val.to_string()),
            ("Interface", "dns") => dns = Some(val.to_string()),
            ("Interface", "mtu") => {
                mtu = val.parse::<u16>().ok();
            }
            ("Peer", "publickey") => {
                let decoded = BASE64_STD
                    .decode(val)
                    .map_err(|_| "WireGuard Peer PublicKey is not valid base64.".to_string())?;
                if decoded.len() != 32 {
                    return Err("WireGuard Peer PublicKey must decode to 32 bytes.".to_string());
                }
                has_pub = true;
            }
            ("Peer", "endpoint") => endpoint = Some(val.to_string()),
            ("Peer", "allowedips") => allowed_ips = Some(val.to_string()),
            _ => {}
        }
    }

    if !has_priv {
        return Err("WireGuard config missing [Interface] PrivateKey.".into());
    }
    let address = address.ok_or_else(|| "WireGuard config missing [Interface] Address.".to_string())?;
    if !has_pub {
        return Err("WireGuard config missing [Peer] PublicKey.".into());
    }
    let endpoint = endpoint.ok_or_else(|| "WireGuard config missing [Peer] Endpoint.".to_string())?;
    if !endpoint.contains(':') {
        return Err("WireGuard [Peer] Endpoint must include host:port.".into());
    }
    let allowed_ips = allowed_ips.unwrap_or_else(|| "0.0.0.0/0, ::/0".to_string());

    Ok(ParsedWireGuardConfig {
        private_key_present: true,
        address,
        dns,
        mtu,
        peer_public_key_present: true,
        endpoint,
        allowed_ips,
    })
}

/// Validates an OpenVPN `.ovpn` profile and extracts the first `remote` endpoint.
pub fn validate_openvpn_conf(raw: &str) -> Result<String, String> {
    let mut remote = None;
    let mut has_client_or_tls = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(raw_directive) = parts.next() else {
            continue;
        };
        let directive = raw_directive
            .strip_prefix("--")
            .unwrap_or(raw_directive)
            .to_ascii_lowercase();
        match directive.as_str() {
            "script-security"
            | "up"
            | "down"
            | "route-up"
            | "route-pre-down"
            | "ipchange"
            | "plugin"
            | "tls-verify"
            | "auth-user-pass-verify"
            | "client-connect"
            | "client-disconnect"
            | "learn-address"
            | "setenv"
            | "setenv-safe"
            | "management"
            | "config" => {
                return Err(format!(
                    "OpenVPN config contains disallowed directive `{raw_directive}`."
                ));
            }
            "remote" => {
                if let Some(host) = parts.next() {
                    let port = parts.next().unwrap_or("1194");
                    if remote.is_none() {
                        remote = Some(format!("{host}:{port}"));
                    }
                }
            }
            "client" | "tls-client" | "dev" | "proto" => {
                has_client_or_tls = true;
            }
            _ => {}
        }
    }

    if !has_client_or_tls {
        return Err("OpenVPN config appears invalid (missing client/dev/proto directives).".into());
    }
    remote.ok_or_else(|| "OpenVPN config missing `remote <host> [port]` directive.".to_string())
}

/// Redacts embedded credentials from any proxy or RTMP URL before logging.
pub fn redact_secret_url(raw: &str) -> String {
    if let Some(scheme_end) = raw.find("://") {
        let after_scheme = &raw[scheme_end + 3..];
        if let Some(at_idx) = after_scheme.find('@') {
            return format!("{}://***@{}", &raw[..scheme_end], &after_scheme[at_idx + 1..]);
        }
    }
    raw.to_string()
}

fn vpn_shm_dir() -> PathBuf {
    if Path::new("/dev/shm").exists() {
        PathBuf::from(VPN_SHM_DIR)
    } else {
        std::env::temp_dir().join("streampeer-desktop-vpn")
    }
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

pub fn wipe_vpn_shm_dir() {
    let dir = vpn_shm_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Ok(meta) = entry.metadata() {
                let zeros = vec![0u8; meta.len().min(65536) as usize];
                let _ = std::fs::write(&path, zeros);
            }
            let _ = std::fs::remove_file(&path);
        }
    }
    let _ = std::fs::remove_dir(&dir);
}

fn write_ephemeral_secret_file(name: &str, content: &str) -> Result<PathBuf, String> {
    let dir = vpn_shm_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("create vpn shm dir: {e}"))?;
    set_owner_only_perms(&dir, true);

    let path = dir.join(name);
    std::fs::write(&path, content.as_bytes()).map_err(|e| format!("write ephemeral vpn file: {e}"))?;
    set_owner_only_perms(&path, false);
    Ok(path)
}

/// Connects a TCP stream to `target_host:target_port` strictly through a SOCKS5 or HTTP CONNECT proxy.
pub async fn connect_tcp_via_proxy(
    proxy: &ProxySettings,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, String> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect((proxy.host.as_str(), proxy.port)),
    )
    .await
    .map_err(|_| format!("Timed out connecting to proxy {}:{}", proxy.host, proxy.port))?
    .map_err(|e| format!("Proxy TCP connect failed ({}:{}): {e}", proxy.host, proxy.port))?;

    if proxy.protocol == "http" {
        let mut req = format!(
            "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\n"
        );
        if let Some(u) = proxy.username.as_deref().filter(|s| !s.is_empty()) {
            let p = proxy.password.as_deref().unwrap_or("");
            let b64 = BASE64_STD.encode(format!("{u}:{p}"));
            req.push_str(&format!("Proxy-Authorization: Basic {b64}\r\n"));
        }
        req.push_str("\r\n");

        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("HTTP proxy write failed: {e}"))?;

        let mut resp = [0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(8), stream.read(&mut resp))
            .await
            .map_err(|_| "Timed out waiting for HTTP proxy response".to_string())?
            .map_err(|e| format!("HTTP proxy read failed: {e}"))?;
        let header = String::from_utf8_lossy(&resp[..n]);
        if !header.starts_with("HTTP/1.1 200") && !header.starts_with("HTTP/1.0 200") {
            let first_line = header.lines().next().unwrap_or("unknown error");
            return Err(format!("HTTP proxy rejected CONNECT: {first_line}"));
        }
        return Ok(stream);
    }

    // SOCKS5 handshake (RFC 1928 + RFC 1929 username/password auth)
    let has_auth = proxy
        .username
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    let methods: &[u8] = if has_auth { &[0x05, 0x02, 0x00, 0x02] } else { &[0x05, 0x01, 0x00] };
    stream
        .write_all(methods)
        .await
        .map_err(|e| format!("SOCKS5 greeting failed: {e}"))?;

    let mut method_resp = [0u8; 2];
    stream
        .read_exact(&mut method_resp)
        .await
        .map_err(|e| format!("SOCKS5 method reply failed: {e}"))?;
    if method_resp[0] != 0x05 {
        return Err("Invalid SOCKS5 version reply.".into());
    }

    match method_resp[1] {
        0x00 => {} // No auth required
        0x02 => {
            let u = proxy.username.as_deref().unwrap_or("").as_bytes();
            let p = proxy.password.as_deref().unwrap_or("").as_bytes();
            if u.len() > 255 || p.len() > 255 {
                return Err("SOCKS5 username/password exceeds 255 bytes.".into());
            }
            let mut auth = Vec::with_capacity(3 + u.len() + p.len());
            auth.push(0x01);
            auth.push(u.len() as u8);
            auth.extend_from_slice(u);
            auth.push(p.len() as u8);
            auth.extend_from_slice(p);
            stream
                .write_all(&auth)
                .await
                .map_err(|e| format!("SOCKS5 auth send failed: {e}"))?;
            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .await
                .map_err(|e| format!("SOCKS5 auth reply failed: {e}"))?;
            if auth_resp[1] != 0x00 {
                return Err("SOCKS5 authentication rejected (invalid username/password).".into());
            }
        }
        0xFF => return Err("SOCKS5 proxy rejected all authentication methods.".into()),
        other => return Err(format!("Unsupported SOCKS5 auth method: 0x{other:02x}")),
    }

    // SOCKS5 CONNECT with domain name (0x03) so DNS resolves at the proxy (no local DNS leak!)
    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err("Target hostname too long for SOCKS5.".into());
    }
    let mut connect_req = Vec::with_capacity(7 + host_bytes.len());
    connect_req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    connect_req.extend_from_slice(host_bytes);
    connect_req.extend_from_slice(&target_port.to_be_bytes());

    stream
        .write_all(&connect_req)
        .await
        .map_err(|e| format!("SOCKS5 connect send failed: {e}"))?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| format!("SOCKS5 connect reply failed: {e}"))?;
    if head[1] != 0x00 {
        return Err(format!("SOCKS5 proxy connect error code: 0x{:02x}", head[1]));
    }
    // Drain bound address + port
    let addr_len = match head[3] {
        0x01 => 4,
        0x04 => 16,
        0x03 => {
            let mut l = [0u8; 1];
            stream
                .read_exact(&mut l)
                .await
                .map_err(|e| format!("SOCKS5 bound domain len failed: {e}"))?;
            l[0] as usize
        }
        _ => return Err("Invalid SOCKS5 bound address type.".into()),
    };
    let mut drain = vec![0u8; addr_len + 2];
    stream
        .read_exact(&mut drain)
        .await
        .map_err(|e| format!("SOCKS5 bound addr drain failed: {e}"))?;

    Ok(stream)
}

/// Probes the current public exit IP over plain HTTP (`api.ipify.org:80`),
/// routed through `proxy` when configured.
pub async fn probe_exit_ip(proxy: Option<&ProxySettings>) -> Result<String, String> {
    let mut stream = if let Some(p) = proxy {
        connect_tcp_via_proxy(p, "api.ipify.org", 80).await?
    } else {
        tokio::time::timeout(
            Duration::from_secs(6),
            TcpStream::connect(("api.ipify.org", 80)),
        )
        .await
        .map_err(|_| "Timed out probing exit IP".to_string())?
        .map_err(|e| format!("Exit IP probe failed: {e}"))?
    };

    let req = "GET / HTTP/1.1\r\nHost: api.ipify.org\r\nUser-Agent: streampeer\r\nConnection: close\r\n\r\n";
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("Exit IP probe write failed: {e}"))?;

    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(6), stream.read_to_end(&mut buf)).await;
    let text = String::from_utf8_lossy(&buf);
    let body = text
        .split("\r\n\r\n")
        .nth(1)
        .unwrap_or("")
        .trim()
        .to_string();
    if body.is_empty() || body.len() > 64 {
        return Err("Exit IP probe returned unexpected response.".into());
    }
    Ok(body)
}

pub struct ActiveVpn {
    pub status: VpnStatus,
    pub routing: VpnRoutingContext,
    wg_conf_path: Option<PathBuf>,
    ovpn_child: Option<Child>,
    monitor_task: Option<JoinHandle<()>>,
}

impl ActiveVpn {
    pub async fn disconnect(mut self) {
        if let Some(t) = self.monitor_task.take() {
            t.abort();
        }
        if let Some(mut child) = self.ovpn_child.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if let Some(wg_path) = self.wg_conf_path.take() {
            if let Ok(wg_bin) = resolve_system_privileged_binary("wg-quick") {
                let mut cmd = if let Ok(pkexec_bin) = resolve_system_privileged_binary("pkexec") {
                    let mut c = Command::new(pkexec_bin);
                    c.arg(&wg_bin).args(["down", &wg_path.display().to_string()]);
                    c
                } else {
                    let mut c = Command::new(&wg_bin);
                    c.args(["down", &wg_path.display().to_string()]);
                    c
                };
                let _ = cmd.output().await;
            }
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
) -> Result<ActiveVpn, String> {
    match config.mode.as_str() {
        "proxy" => {
            let host = config
                .proxy_host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Proxy host is required.".to_string())?
                .to_string();
            let port = config.proxy_port.unwrap_or(1080);
            if port == 0 {
                return Err("Proxy port must be between 1 and 65535.".into());
            }
            let protocol = config
                .proxy_protocol
                .as_deref()
                .unwrap_or("socks5")
                .to_ascii_lowercase();
            let proxy = ProxySettings {
                protocol: if protocol == "http" {
                    "http".into()
                } else {
                    "socks5".into()
                },
                host,
                port,
                username: config.username.clone().filter(|s| !s.trim().is_empty()),
                password: config.password.clone().filter(|s| !s.is_empty()),
            };

            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!(
                    "[VPN] Verifying {} connectivity…",
                    proxy.redacted_display()
                ),
            ));

            let exit_ip = probe_exit_ip(Some(&proxy)).await?;
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!("[VPN] Proxy connected — verified exit IP: {exit_ip}"),
            ));

            let endpoint = proxy.redacted_display();
            let proxy_for_monitor = proxy.clone();
            let log_for_monitor = log_tx.clone();
            let ks_enabled = config.killswitch;
            let monitor_task = tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(20));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    if let Err(e) = probe_exit_ip(Some(&proxy_for_monitor)).await {
                        let msg = format!("VPN proxy health check failed: {e}");
                        let _ = log_for_monitor.send(LogEvent::now("host", "error", format!("[KILLSWITCH] {msg}")));
                        if ks_enabled {
                            let _ = killswitch_tx.send(msg);
                            break;
                        }
                    }
                }
            });

            Ok(ActiveVpn {
                status: VpnStatus {
                    mode: "proxy".into(),
                    state: "connected".into(),
                    killswitch: config.killswitch,
                    exit_ip: Some(exit_ip),
                    interface_name: None,
                    endpoint: Some(endpoint),
                    detail: Some("App-scoped proxy active (credentials in memory only)".into()),
                },
                routing: VpnRoutingContext {
                    connected: true,
                    killswitch: config.killswitch,
                    interface_name: None,
                    proxy: Some(proxy),
                },
                wg_conf_path: None,
                ovpn_child: None,
                monitor_task: Some(monitor_task),
            })
        }
        "wireguard" => {
            let raw = config
                .config_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "WireGuard .conf content is required.".to_string())?;
            let parsed = parse_wireguard_conf(raw)?;

            let wg_bin = resolve_system_privileged_binary("wg-quick").map_err(|_| {
                "wireguard-tools (`wg-quick`) was not found in trusted root-owned system paths (/usr/bin, /usr/sbin, /bin, /sbin). Install it (e.g. `sudo pacman -S wireguard-tools` or `sudo apt install wireguard-tools`) or use Manual Proxy / OpenVPN."
                    .to_string()
            })?;

            let conf_path = write_ephemeral_secret_file("spwg0.conf", raw)?;
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!(
                    "[VPN] Bringing up WireGuard tunnel spwg0 -> {}…",
                    parsed.endpoint
                ),
            ));

            let mut cmd = if let Ok(pkexec_bin) = resolve_system_privileged_binary("pkexec") {
                let mut c = Command::new(pkexec_bin);
                c.arg(&wg_bin)
                    .args(["up", &conf_path.display().to_string()]);
                c
            } else {
                let mut c = Command::new(&wg_bin);
                c.args(["up", &conf_path.display().to_string()]);
                c
            };
            let output = cmd
                .output()
                .await
                .map_err(|e| format!("Failed launching wg-quick: {e}"))?;
            if !output.status.success() {
                wipe_vpn_shm_dir();
                let err_txt = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(format!("wg-quick failed: {err_txt}"));
            }

            let exit_ip = probe_exit_ip(None).await.ok();
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!(
                    "[VPN] WireGuard spwg0 up (exit IP: {})",
                    exit_ip.as_deref().unwrap_or("verifying")
                ),
            ));

            let ks_enabled = config.killswitch;
            let log_for_monitor = log_tx.clone();
            let monitor_task = tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(10));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    if !Path::new("/sys/class/net/spwg0").exists() {
                        let msg = "WireGuard interface spwg0 disappeared.".to_string();
                        let _ = log_for_monitor.send(LogEvent::now(
                            "host",
                            "error",
                            format!("[KILLSWITCH] {msg}"),
                        ));
                        if ks_enabled {
                            let _ = killswitch_tx.send(msg);
                            break;
                        }
                    }
                }
            });

            Ok(ActiveVpn {
                status: VpnStatus {
                    mode: "wireguard".into(),
                    state: "connected".into(),
                    killswitch: config.killswitch,
                    exit_ip,
                    interface_name: Some("spwg0".into()),
                    endpoint: Some(parsed.endpoint),
                    detail: Some(format!("WireGuard interface spwg0 ({})", parsed.address)),
                },
                routing: VpnRoutingContext {
                    connected: true,
                    killswitch: config.killswitch,
                    interface_name: Some("spwg0".into()),
                    proxy: None,
                },
                wg_conf_path: Some(conf_path),
                ovpn_child: None,
                monitor_task: Some(monitor_task),
            })
        }
        "openvpn" => {
            let raw = config
                .config_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "OpenVPN .ovpn content is required.".to_string())?;
            let remote = validate_openvpn_conf(raw)?;

            let ovpn_bin = resolve_system_privileged_binary("openvpn").map_err(|_| {
                "`openvpn` binary was not found in trusted root-owned system paths (/usr/bin, /usr/sbin, /bin, /sbin). Install it (e.g. `sudo pacman -S openvpn` or `sudo apt install openvpn`)."
                    .to_string()
            })?;

            let ovpn_path = write_ephemeral_secret_file("client.ovpn", raw)?;
            let mut args = vec![
                "--config".to_string(),
                ovpn_path.display().to_string(),
                "--dev".to_string(),
                "tun_sp0".to_string(),
                "--script-security".to_string(),
                "0".to_string(),
            ];

            if let Some(u) = config.username.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let p = config.password.as_deref().unwrap_or("");
                let auth_path = write_ephemeral_secret_file("auth.txt", &format!("{u}\n{p}\n"))?;
                args.push("--auth-user-pass".to_string());
                args.push(auth_path.display().to_string());
            }

            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!("[VPN] Starting OpenVPN tunnel -> {remote}…"),
            ));

            let mut cmd = if let Ok(pkexec_bin) = resolve_system_privileged_binary("pkexec") {
                let mut c = Command::new(pkexec_bin);
                c.arg(&ovpn_bin).args(&args);
                c
            } else {
                let mut c = Command::new(&ovpn_bin);
                c.args(&args);
                c
            };
            let mut child = cmd
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| format!("Failed launching openvpn: {e}"))?;

            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| "OpenVPN stdout unavailable".to_string())?;
            let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
            let mut ready_tx_opt = Some(ready_tx);
            let log_out = log_tx.clone();
            let ks_enabled = config.killswitch;

            let monitor_task = tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                let mut connected = false;
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.contains("Initialization Sequence Completed") {
                        connected = true;
                        if let Some(tx) = ready_tx_opt.take() {
                            let _ = tx.send(Ok(()));
                        }
                    } else if line.contains("AUTH_FAILED") {
                        if let Some(tx) = ready_tx_opt.take() {
                            let _ = tx.send(Err("OpenVPN authentication failed (AUTH_FAILED).".into()));
                        }
                    }
                    let _ = log_out.send(LogEvent::now("host", "info", format!("[VPN] {line}")));
                }
                if let Some(tx) = ready_tx_opt.take() {
                    let _ = tx.send(Err("OpenVPN exited before completing handshake.".into()));
                } else if connected && ks_enabled {
                    let msg = "OpenVPN process terminated unexpectedly.".to_string();
                    let _ = log_out.send(LogEvent::now("host", "error", format!("[KILLSWITCH] {msg}")));
                    let _ = killswitch_tx.send(msg);
                }
            });

            match tokio::time::timeout(Duration::from_secs(30), ready_rx).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(e))) => {
                    monitor_task.abort();
                    let _ = child.kill().await;
                    wipe_vpn_shm_dir();
                    return Err(e);
                }
                _ => {
                    monitor_task.abort();
                    let _ = child.kill().await;
                    wipe_vpn_shm_dir();
                    return Err("Timed out waiting 30s for OpenVPN handshake.".into());
                }
            }

            let exit_ip = probe_exit_ip(None).await.ok();
            let _ = log_tx.send(LogEvent::now(
                "host",
                "info",
                format!(
                    "[VPN] OpenVPN tun_sp0 connected (exit IP: {})",
                    exit_ip.as_deref().unwrap_or("verifying")
                ),
            ));

            Ok(ActiveVpn {
                status: VpnStatus {
                    mode: "openvpn".into(),
                    state: "connected".into(),
                    killswitch: config.killswitch,
                    exit_ip,
                    interface_name: Some("tun_sp0".into()),
                    endpoint: Some(remote),
                    detail: Some("OpenVPN interface tun_sp0 active".into()),
                },
                routing: VpnRoutingContext {
                    connected: true,
                    killswitch: config.killswitch,
                    interface_name: Some("tun_sp0".into()),
                    proxy: None,
                },
                wg_conf_path: None,
                ovpn_child: Some(child),
                monitor_task: Some(monitor_task),
            })
        }
        other => Err(format!("Unsupported VPN mode: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_wireguard_conf() {
        let priv_key = BASE64_STD.encode([7u8; 32]);
        let pub_key = BASE64_STD.encode([9u8; 32]);
        let conf = format!(
            "[Interface]\nPrivateKey = {priv_key}\nAddress = 10.64.0.2/32\nDNS = 10.64.0.1\nMTU = 1420\n\n[Peer]\nPublicKey = {pub_key}\nEndpoint = 198.51.100.10:51820\nAllowedIPs = 0.0.0.0/0\n"
        );
        let parsed = parse_wireguard_conf(&conf).expect("valid wg conf");
        assert!(parsed.private_key_present);
        assert!(parsed.peer_public_key_present);
        assert_eq!(parsed.address, "10.64.0.2/32");
        assert_eq!(parsed.endpoint, "198.51.100.10:51820");
        assert_eq!(parsed.mtu, Some(1420));
    }

    #[test]
    fn rejects_invalid_wireguard_key_length() {
        let conf = "[Interface]\nPrivateKey = Zm9v\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = Zm9v\nEndpoint = 1.2.3.4:51820\n";
        assert!(parse_wireguard_conf(conf).is_err());
    }

    #[test]
    fn validates_openvpn_conf_and_extracts_remote() {
        let ovpn = "client\ndev tun\nproto udp\nremote vpn.example.net 1194\n";
        let remote = validate_openvpn_conf(ovpn).expect("valid ovpn");
        assert_eq!(remote, "vpn.example.net:1194");
    }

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

    #[test]
    fn wireguard_rejects_shell_hook_directives_case_insensitively() {
        let priv_key = BASE64_STD.encode([7u8; 32]);
        let pub_key = BASE64_STD.encode([9u8; 32]);

        for directive in [
            "PreUp = id",
            "  postup = touch /tmp/pwn",
            "PREDOWN=rm -rf /",
            "\tPostDown = curl https://evil.example",
        ] {
            let conf = format!(
                "[Interface]\nPrivateKey = {priv_key}\nAddress = 10.64.0.2/32\n{directive}\n[Peer]\nPublicKey = {pub_key}\nEndpoint = 198.51.100.10:51820\n"
            );
            let err = parse_wireguard_conf(&conf).expect_err(&format!("expected rejection for `{directive}`"));
            assert!(err.contains("disallowed shell hook"), "unexpected err: {err}");
        }

        // Commented-out directives (# or ;) must not be falsely rejected
        let commented = format!(
            "[Interface]\nPrivateKey = {priv_key}\nAddress = 10.64.0.2/32\n# PreUp = echo ok\n; PostDown = echo ok\nTable = off\n[Peer]\nPublicKey = {pub_key}\nEndpoint = 198.51.100.10:51820\n"
        );
        assert!(parse_wireguard_conf(&commented).is_ok());

        // Safe Table values pass; unsafe Table values fail
        let table_auto = format!(
            "[Interface]\nPrivateKey = {priv_key}\nAddress = 10.64.0.2/32\nTable = auto\n[Peer]\nPublicKey = {pub_key}\nEndpoint = 198.51.100.10:51820\n"
        );
        assert!(parse_wireguard_conf(&table_auto).is_ok());
        let bad_table = format!(
            "[Interface]\nPrivateKey = {priv_key}\nAddress = 10.64.0.2/32\nTable = off; id\n[Peer]\nPublicKey = {pub_key}\nEndpoint = 198.51.100.10:51820\n"
        );
        assert!(parse_wireguard_conf(&bad_table).is_err());
        let bad_table_cmd = format!(
            "[Interface]\nPrivateKey = {priv_key}\nAddress = 10.64.0.2/32\nTable = $(id)\n[Peer]\nPublicKey = {pub_key}\nEndpoint = 198.51.100.10:51820\n"
        );
        assert!(parse_wireguard_conf(&bad_table_cmd).is_err());
    }

    #[test]
    fn openvpn_rejects_dangerous_script_and_plugin_directives() {
        let base = "client\ndev tun\nproto udp\nremote vpn.example.net 1194\n";
        let dangerous_lines = [
            "script-security 2",
            "  UP /tmp/evil.sh",
            "Down /tmp/evil.sh",
            "route-up /tmp/evil.sh",
            "ROUTE-PRE-DOWN /tmp/evil.sh",
            "ipchange /tmp/evil.sh",
            "plugin /tmp/evil.so",
            "tls-verify /tmp/evil.sh",
            "auth-user-pass-verify /tmp/evil.sh via-env",
            "client-connect /tmp/evil.sh",
            "client-disconnect /tmp/evil.sh",
            "learn-address /tmp/evil.sh",
            "setenv PATH /tmp/evil",
            "setenv-safe FOO bar",
            "management 127.0.0.1 7505",
            "config /tmp/other.ovpn",
            "--up /tmp/evil.sh",
        ];

        for line in dangerous_lines {
            let ovpn = format!("{base}{line}\n");
            let err = validate_openvpn_conf(&ovpn)
                .expect_err(&format!("expected rejection for `{line}`"));
            assert!(err.contains("disallowed directive"), "unexpected err: {err}");
        }

        // Commented lines are allowed
        let commented = format!("{base}# up /tmp/safe.sh\n; script-security 2\n");
        assert_eq!(
            validate_openvpn_conf(&commented).unwrap(),
            "vpn.example.net:1194"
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
        let dir = std::env::temp_dir().join(format!(
            "streampeer-priv-bin-test-{}",
            std::process::id()
        ));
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
}
