use std::{
    net::IpAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine};
use rand::{rngs::OsRng, RngCore};
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, Command},
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
use tokio_rustls::TlsConnector;
use zeroize::Zeroize;

use crate::pipeline::{wipe_secret_file, write_secret_file, LogEvent, MACOS_RAM_MOUNT_ROOT};

pub const EXIT_IP_PROBE_URL: &str = "https://api.ipify.org";
pub const EXIT_IP_PROBE_HOST: &str = "api.ipify.org";
pub const EXIT_IP_PROBE_PORT: u16 = 443;

const TRUSTED_SYSTEM_BIN_DIRS: &[&str] = &["/usr/bin", "/usr/sbin", "/bin", "/sbin"];

#[cfg(unix)]
fn is_root_owned_non_writable_exec(uid: u32, mode: u32, is_file: bool) -> bool {
    is_file && uid == 0 && (mode & 0o022) == 0 && (mode & 0o111) != 0
}

fn resolve_privileged_binary_in_dirs(name: &str, dirs: &[&Path]) -> Result<PathBuf, String> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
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

const VPN_SHM_DIR_NAME: &str = "streampeer-desktop-vpn";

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
    let address =
        address.ok_or_else(|| "WireGuard config missing [Interface] Address.".to_string())?;
    if !has_pub {
        return Err("WireGuard config missing [Peer] PublicKey.".into());
    }
    let endpoint =
        endpoint.ok_or_else(|| "WireGuard config missing [Peer] Endpoint.".to_string())?;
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
) -> Result<PathBuf, String> {
    if is_macos {
        if macos_ram_root.is_dir() {
            Ok(macos_ram_root.join(VPN_SHM_DIR_NAME))
        } else {
            Err(format!(
                "macOS RAM disk ({}) is not mounted — refusing to write VPN secrets to persistent disk. Mount the RAM disk or use Manual Proxy (SOCKS5 / HTTP) mode.",
                macos_ram_root.display()
            ))
        }
    } else if linux_shm_root.is_dir() {
        Ok(linux_shm_root.join(VPN_SHM_DIR_NAME))
    } else {
        Err(
            "RAM-backed tmpfs (/dev/shm) is unavailable — refusing to write VPN secrets to persistent disk. Use Manual Proxy (SOCKS5 / HTTP) mode (credentials stay in memory)."
                .to_string(),
        )
    }
}

/// Resolves the RAM-backed directory for ephemeral VPN secrets, failing closed
/// instead of silently falling back to disk-backed `std::env::temp_dir()`.
#[allow(dead_code)]
fn vpn_ram_dir() -> Result<PathBuf, String> {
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

fn create_owner_only_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("create vpn ram dir: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("create vpn ram dir: {e}"))?;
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
) -> Result<PathBuf, String> {
    create_owner_only_dir(dir)?;
    let path = dir.join(name);
    write_secret_file(&path, content).map_err(|e| format!("write ephemeral vpn file: {e}"))?;
    Ok(path)
}

fn write_ephemeral_secret_file(name: &str, content: &str) -> Result<PathBuf, String> {
    let dir = vpn_ram_dir()?;
    write_ephemeral_secret_file_in_dir(&dir, name, content.as_bytes())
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
    .map_err(|_| {
        format!(
            "Timed out connecting to proxy {}:{}",
            proxy.host, proxy.port
        )
    })?
    .map_err(|e| {
        format!(
            "Proxy TCP connect failed ({}:{}): {e}",
            proxy.host, proxy.port
        )
    })?;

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
    let methods: &[u8] = if has_auth {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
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
        return Err(format!(
            "SOCKS5 proxy connect error code: 0x{:02x}",
            head[1]
        ));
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

fn build_exit_ip_tls_connector() -> Result<TlsConnector, String> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol config failed: {e}"))?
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

fn parse_exit_ip_http_response(raw: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(raw);
    let (headers, raw_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "Exit IP probe returned malformed HTTP response.".to_string())?;
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.starts_with("HTTP/1.1 200") && !status_line.starts_with("HTTP/1.0 200") {
        return Err(format!(
            "Exit IP probe returned non-200 status: {status_line}"
        ));
    }

    let is_chunked = headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let decoded = if is_chunked {
        decode_chunked_body(raw_body)
            .ok_or_else(|| "Exit IP probe returned invalid chunked body.".to_string())?
    } else {
        raw_body.to_string()
    };

    let body = decoded.trim();
    if body.is_empty() || body.len() > 64 || body.parse::<IpAddr>().is_err() {
        return Err("Exit IP probe returned unexpected non-IP response.".into());
    }
    Ok(body.to_string())
}

/// Probes the current public exit IP over HTTPS (`https://api.ipify.org:443`)
/// with strict TLS certificate verification, routed through `proxy` when configured.
pub async fn probe_exit_ip(proxy: Option<&ProxySettings>) -> Result<String, String> {
    let tcp_stream = if let Some(p) = proxy {
        connect_tcp_via_proxy(p, EXIT_IP_PROBE_HOST, EXIT_IP_PROBE_PORT).await?
    } else {
        tokio::time::timeout(
            Duration::from_secs(6),
            TcpStream::connect((EXIT_IP_PROBE_HOST, EXIT_IP_PROBE_PORT)),
        )
        .await
        .map_err(|_| "Timed out probing exit IP".to_string())?
        .map_err(|e| format!("Exit IP probe failed: {e}"))?
    };

    let connector = build_exit_ip_tls_connector()?;
    let server_name = ServerName::try_from(EXIT_IP_PROBE_HOST)
        .map_err(|_| "Invalid TLS server name for exit IP probe.".to_string())?
        .to_owned();
    let mut tls_stream = tokio::time::timeout(
        Duration::from_secs(8),
        connector.connect(server_name, tcp_stream),
    )
    .await
    .map_err(|_| "Timed out during TLS handshake for exit IP probe".to_string())?
    .map_err(|e| format!("Exit IP probe TLS verification failed: {e}"))?;

    let req = format!(
        "GET / HTTP/1.1\r\nHost: {EXIT_IP_PROBE_HOST}\r\nUser-Agent: streampeer\r\nAccept: text/plain\r\nConnection: close\r\n\r\n"
    );
    tls_stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("Exit IP probe write failed: {e}"))?;
    tls_stream
        .flush()
        .await
        .map_err(|e| format!("Exit IP probe flush failed: {e}"))?;

    let mut buf = Vec::new();
    let read_res = tokio::time::timeout(Duration::from_secs(6), tls_stream.read_to_end(&mut buf))
        .await
        .map_err(|_| "Timed out reading exit IP probe response".to_string())?;
    if let Err(e) = read_res {
        // Some servers close TCP after Connection: close without sending TLS close_notify.
        let has_headers = buf.windows(4).any(|w| w == b"\r\n\r\n");
        if e.kind() != std::io::ErrorKind::UnexpectedEof || !has_headers {
            return Err(format!("Exit IP probe read failed: {e}"));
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
async fn is_interface_up(iface: &str) -> bool {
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
        if let Ok(out) = Command::new(ifconfig_bin).arg(iface).output().await {
            if out.status.success() && parse_ifconfig_is_up(&String::from_utf8_lossy(&out.stdout)) {
                return true;
            }
        }
        if let Ok(wg_bin) = resolve_system_privileged_binary("wg") {
            if let Ok(out) = Command::new(wg_bin).args(["show", iface]).output().await {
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

#[allow(dead_code)]
fn generate_mgmt_password() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[allow(dead_code)]
fn reserve_ephemeral_loopback_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("reserve OpenVPN management port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("read OpenVPN management port: {e}"))?
        .port();
    Ok(port)
}

#[allow(dead_code)]
fn parse_pid_file(raw: &str) -> Result<u32, String> {
    let pid = raw
        .trim()
        .parse::<u32>()
        .map_err(|_| "Invalid OpenVPN PID file contents.".to_string())?;
    if pid <= 1 {
        return Err("Refusing unsafe PID <= 1 from OpenVPN PID file.".into());
    }
    Ok(pid)
}

async fn send_openvpn_mgmt_sigterm(port: u16, password: &str) -> Result<(), String> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(2),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| "Timed out connecting to OpenVPN management interface".to_string())?
    .map_err(|e| format!("OpenVPN management connect failed: {e}"))?;

    // Wait for `ENTER PASSWORD:` prompt (sent without trailing newline).
    let mut prompt_buf = Vec::with_capacity(256);
    let mut tmp = [0u8; 256];
    let prompt_res = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "management socket closed before password prompt",
                ));
            }
            prompt_buf.extend_from_slice(&tmp[..n]);
            if String::from_utf8_lossy(&prompt_buf).contains("ENTER PASSWORD:") {
                return Ok(());
            }
            if prompt_buf.len() > 2048 {
                return Ok(());
            }
        }
    })
    .await;
    if let Err(_) | Ok(Err(_)) = prompt_res {
        return Err("OpenVPN management did not prompt for password.".into());
    }

    let auth_line = format!("{password}\r\n");
    stream
        .write_all(auth_line.as_bytes())
        .await
        .map_err(|e| format!("OpenVPN management auth write failed: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("OpenVPN management auth flush failed: {e}"))?;

    let mut auth_buf = Vec::with_capacity(512);
    let auth_ok = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok::<bool, std::io::Error>(false);
            }
            auth_buf.extend_from_slice(&tmp[..n]);
            let text = String::from_utf8_lossy(&auth_buf);
            if text.contains("SUCCESS:") {
                return Ok(true);
            }
            if text.contains("ERROR:") {
                return Ok(false);
            }
            if auth_buf.len() > 4096 {
                return Ok(false);
            }
        }
    })
    .await;
    match auth_ok {
        Ok(Ok(true)) => {}
        _ => return Err("OpenVPN management authentication failed.".into()),
    }

    stream
        .write_all(b"signal SIGTERM\r\n")
        .await
        .map_err(|e| format!("OpenVPN management signal write failed: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("OpenVPN management signal flush failed: {e}"))?;

    let _ = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut tmp)).await;
    Ok(())
}

struct OpenVpnHandle {
    child: Child,
    mgmt_port: u16,
    mgmt_password: String,
    pid_path: PathBuf,
    used_pkexec: bool,
}

impl Drop for OpenVpnHandle {
    fn drop(&mut self) {
        self.mgmt_password.zeroize();
    }
}

async fn stop_openvpn_process(mut handle: OpenVpnHandle) {
    let mgmt_ok = if handle.mgmt_port != 0 && !handle.mgmt_password.is_empty() {
        send_openvpn_mgmt_sigterm(handle.mgmt_port, &handle.mgmt_password)
            .await
            .is_ok()
    } else {
        false
    };
    handle.mgmt_password.zeroize();

    if mgmt_ok
        && tokio::time::timeout(Duration::from_secs(3), handle.child.wait())
            .await
            .is_ok()
    {
        return;
    }

    if let Ok(Some(_)) = handle.child.try_wait() {
        return;
    }

    if handle.used_pkexec {
        if let Ok(raw_pid) = std::fs::read_to_string(&handle.pid_path) {
            if let Ok(pid) = parse_pid_file(&raw_pid) {
                if let (Ok(pkexec_bin), Ok(kill_bin)) = (
                    resolve_system_privileged_binary("pkexec"),
                    resolve_system_privileged_binary("kill"),
                ) {
                    let _ = Command::new(pkexec_bin)
                        .arg(kill_bin)
                        .args(["-TERM", &pid.to_string()])
                        .output()
                        .await;
                    let _ = tokio::time::timeout(Duration::from_secs(3), handle.child.wait()).await;
                    return;
                }
            }
        }
    }

    let _ = handle.child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), handle.child.wait()).await;
}

pub struct ActiveVpn {
    pub status: VpnStatus,
    pub routing: VpnRoutingContext,
    wg_conf_path: Option<PathBuf>,
    ovpn_handle: Option<OpenVpnHandle>,
    monitor_task: Option<JoinHandle<()>>,
}

impl ActiveVpn {
    pub async fn disconnect(mut self) {
        if let Some(t) = self.monitor_task.take() {
            t.abort();
        }
        if let Some(ovpn) = self.ovpn_handle.take() {
            stop_openvpn_process(ovpn).await;
        }
        if let Some(wg_path) = self.wg_conf_path.take() {
            if let Ok(wg_bin) = resolve_system_privileged_binary("wg-quick") {
                let mut cmd = if let Ok(pkexec_bin) = resolve_system_privileged_binary("pkexec") {
                    let mut c = Command::new(pkexec_bin);
                    c.arg(&wg_bin)
                        .args(["down", &wg_path.display().to_string()]);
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
                format!("[VPN] Verifying {} connectivity…", proxy.redacted_display()),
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
                ovpn_handle: None,
                monitor_task: Some(monitor_task),
            })
        }
        "wireguard" => {
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (config, log_tx, killswitch_tx);
                return Err(if cfg!(target_os = "macos") {
                    "Built-in WireGuard tunnel elevation is currently Linux-only (macOS does not provide pkexec). Connect using your WireGuard macOS app, or switch to Manual Proxy (SOCKS5 / HTTP) which works cross-platform without root."
                        .to_string()
                } else {
                    "Built-in WireGuard tunnel elevation is currently Linux-only. Use an external VPN client or switch to Manual Proxy (SOCKS5 / HTTP)."
                        .to_string()
                });
            }

            #[cfg(target_os = "linux")]
            {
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
                        if !is_interface_up("spwg0").await {
                            let msg =
                                "WireGuard interface spwg0 disappeared or went down.".to_string();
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
                    ovpn_handle: None,
                    monitor_task: Some(monitor_task),
                })
            }
        }
        "openvpn" => {
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (config, log_tx, killswitch_tx);
                return Err(if cfg!(target_os = "macos") {
                    "Built-in OpenVPN tunnel elevation is currently Linux-only (macOS does not provide pkexec). Connect using your OpenVPN macOS app, or switch to Manual Proxy (SOCKS5 / HTTP) which works cross-platform without root."
                        .to_string()
                } else {
                    "Built-in OpenVPN tunnel elevation is currently Linux-only. Use an external VPN client or switch to Manual Proxy (SOCKS5 / HTTP)."
                        .to_string()
                });
            }

            #[cfg(target_os = "linux")]
            {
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
                let pid_path = vpn_ram_dir()?.join("openvpn.pid");
                let _ = std::fs::remove_file(&pid_path);

                let mgmt_port = reserve_ephemeral_loopback_port()?;
                let mut mgmt_password = generate_mgmt_password();
                let mgmt_pw_path =
                    write_ephemeral_secret_file("ovpn-mgmt.pw", &format!("{mgmt_password}\n"))?;

                let mut args = vec![
                    "--config".to_string(),
                    ovpn_path.display().to_string(),
                    "--dev".to_string(),
                    "tun_sp0".to_string(),
                    "--script-security".to_string(),
                    "0".to_string(),
                    "--writepid".to_string(),
                    pid_path.display().to_string(),
                    "--management".to_string(),
                    "127.0.0.1".to_string(),
                    mgmt_port.to_string(),
                    mgmt_pw_path.display().to_string(),
                ];

                if let Some(u) = config
                    .username
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let p = config.password.as_deref().unwrap_or("");
                    let auth_path =
                        write_ephemeral_secret_file("auth.txt", &format!("{u}\n{p}\n"))?;
                    args.push("--auth-user-pass".to_string());
                    args.push(auth_path.display().to_string());
                }

                let _ = log_tx.send(LogEvent::now(
                    "host",
                    "info",
                    format!("[VPN] Starting OpenVPN tunnel -> {remote}…"),
                ));

                let pkexec_bin = resolve_system_privileged_binary("pkexec").ok();
                let used_pkexec = pkexec_bin.is_some();
                let mut cmd = if let Some(pkexec) = pkexec_bin {
                    let mut c = Command::new(pkexec);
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
                    .kill_on_drop(!used_pkexec)
                    .spawn()
                    .map_err(|e| {
                        mgmt_password.zeroize();
                        wipe_vpn_shm_dir();
                        format!("Failed launching openvpn: {e}")
                    })?;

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
                                let _ = tx.send(Err(
                                    "OpenVPN authentication failed (AUTH_FAILED).".into(),
                                ));
                            }
                        }
                        let _ =
                            log_out.send(LogEvent::now("host", "info", format!("[VPN] {line}")));
                    }
                    if let Some(tx) = ready_tx_opt.take() {
                        let _ = tx.send(Err("OpenVPN exited before completing handshake.".into()));
                    } else if connected && ks_enabled {
                        let msg = "OpenVPN process terminated unexpectedly.".to_string();
                        let _ = log_out.send(LogEvent::now(
                            "host",
                            "error",
                            format!("[KILLSWITCH] {msg}"),
                        ));
                        let _ = killswitch_tx.send(msg);
                    }
                });

                let ovpn_handle = OpenVpnHandle {
                    child,
                    mgmt_port,
                    mgmt_password,
                    pid_path,
                    used_pkexec,
                };

                match tokio::time::timeout(Duration::from_secs(30), ready_rx).await {
                    Ok(Ok(Ok(()))) => {}
                    Ok(Ok(Err(e))) => {
                        monitor_task.abort();
                        stop_openvpn_process(ovpn_handle).await;
                        wipe_vpn_shm_dir();
                        return Err(e);
                    }
                    _ => {
                        monitor_task.abort();
                        stop_openvpn_process(ovpn_handle).await;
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
                    ovpn_handle: Some(ovpn_handle),
                    monitor_task: Some(monitor_task),
                })
            }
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
            let err = parse_wireguard_conf(&conf)
                .expect_err(&format!("expected rejection for `{directive}`"));
            assert!(
                err.contains("disallowed shell hook"),
                "unexpected err: {err}"
            );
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
            assert!(
                err.contains("disallowed directive"),
                "unexpected err: {err}"
            );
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

    #[tokio::test]
    async fn openvpn_mgmt_sigterm_authenticates_and_sends_signal() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let secret = generate_mgmt_password();
        assert_eq!(secret.len(), 48);

        let expected_pw = secret.clone();
        let mock_ovpn = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // OpenVPN sends `ENTER PASSWORD:` without trailing newline
            sock.write_all(b"ENTER PASSWORD:").await.unwrap();
            let mut buf = [0u8; 256];
            let n = sock.read(&mut buf).await.unwrap();
            let got_pw = String::from_utf8_lossy(&buf[..n]).trim().to_string();
            assert_eq!(got_pw, expected_pw);
            sock.write_all(
                b"SUCCESS: password is correct\r\n>INFO:OpenVPN Management Interface\r\n",
            )
            .await
            .unwrap();

            let n2 = sock.read(&mut buf).await.unwrap();
            let cmd = String::from_utf8_lossy(&buf[..n2]);
            assert!(cmd.contains("signal SIGTERM"), "unexpected mgmt cmd: {cmd}");
            sock.write_all(b"SUCCESS: signal SIGTERM thrown\r\n")
                .await
                .unwrap();
        });

        send_openvpn_mgmt_sigterm(port, &secret)
            .await
            .expect("mgmt sigterm should succeed");
        mock_ovpn.await.unwrap();
    }

    #[test]
    fn pid_file_parser_validates_positive_pids() {
        assert_eq!(parse_pid_file("12345\n").unwrap(), 12345);
        assert!(parse_pid_file("0").is_err());
        assert!(parse_pid_file("1").is_err());
        assert!(parse_pid_file("-9").is_err());
        assert!(parse_pid_file("123; id").is_err());
        assert!(parse_pid_file("").is_err());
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
        assert!(mac_err.contains("refusing to write VPN secrets"));

        // Present RAM disk on macOS resolves inside StreamPeerRAM
        std::fs::create_dir_all(&mac_ram).unwrap();
        assert_eq!(
            vpn_ram_dir_for(true, &mac_ram, &missing).unwrap(),
            mac_ram.join(VPN_SHM_DIR_NAME)
        );

        // Missing /dev/shm on Linux fails closed
        let linux_err = vpn_ram_dir_for(false, &mac_ram, &missing).unwrap_err();
        assert!(linux_err.contains("refusing to write VPN secrets"));

        // Present /dev/shm on Linux resolves inside /dev/shm
        std::fs::create_dir_all(&linux_shm).unwrap();
        assert_eq!(
            vpn_ram_dir_for(false, &missing, &linux_shm).unwrap(),
            linux_shm.join(VPN_SHM_DIR_NAME)
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
