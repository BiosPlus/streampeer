use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot},
};

use crate::pipeline::LogEvent;

use super::{
    probe_exit_ip, ActiveVpn, ProxyProtocol, ProxySettings, VpnConnectConfig, VpnError, VpnMode,
    VpnRoutingContext, VpnState, VpnStatus,
};

/// Connects a TCP stream to `target_host:target_port` strictly through a SOCKS5 or HTTP CONNECT proxy.
pub async fn connect_tcp_via_proxy(
    proxy: &ProxySettings,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, VpnError> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect((proxy.host.as_str(), proxy.port)),
    )
    .await
    .map_err(|_| {
        VpnError::ProxyFailed(format!(
            "Timed out connecting to proxy {}:{}",
            proxy.host, proxy.port
        ))
    })?
    .map_err(|e| {
        VpnError::ProxyFailed(format!(
            "Proxy TCP connect failed ({}:{}): {e}",
            proxy.host, proxy.port
        ))
    })?;

    if proxy.protocol == ProxyProtocol::Http {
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
            .map_err(|e| VpnError::ProxyFailed(format!("HTTP proxy write failed: {e}")))?;

        let mut resp = [0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(8), stream.read(&mut resp))
            .await
            .map_err(|_| VpnError::ProxyFailed("Timed out waiting for HTTP proxy response".into()))?
            .map_err(|e| VpnError::ProxyFailed(format!("HTTP proxy read failed: {e}")))?;
        let header = String::from_utf8_lossy(&resp[..n]);
        if !header.starts_with("HTTP/1.1 200") && !header.starts_with("HTTP/1.0 200") {
            let first_line = header.lines().next().unwrap_or("unknown error");
            return Err(VpnError::ProxyFailed(format!(
                "HTTP proxy rejected CONNECT: {first_line}"
            )));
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
        .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 greeting failed: {e}")))?;

    let mut method_resp = [0u8; 2];
    stream
        .read_exact(&mut method_resp)
        .await
        .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 method reply failed: {e}")))?;
    if method_resp[0] != 0x05 {
        return Err(VpnError::ProxyFailed(
            "Invalid SOCKS5 version reply.".into(),
        ));
    }

    match method_resp[1] {
        0x00 => {} // No auth required
        0x02 => {
            let u = proxy.username.as_deref().unwrap_or("").as_bytes();
            let p = proxy.password.as_deref().unwrap_or("").as_bytes();
            if u.len() > 255 || p.len() > 255 {
                return Err(VpnError::ProxyFailed(
                    "SOCKS5 username/password exceeds 255 bytes.".into(),
                ));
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
                .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 auth send failed: {e}")))?;
            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .await
                .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 auth reply failed: {e}")))?;
            if auth_resp[1] != 0x00 {
                return Err(VpnError::ProxyFailed(
                    "SOCKS5 authentication rejected (invalid username/password).".into(),
                ));
            }
        }
        0xFF => {
            return Err(VpnError::ProxyFailed(
                "SOCKS5 proxy rejected all authentication methods.".into(),
            ))
        }
        other => {
            return Err(VpnError::ProxyFailed(format!(
                "Unsupported SOCKS5 auth method: 0x{other:02x}"
            )))
        }
    }

    // SOCKS5 CONNECT with domain name (0x03) so DNS resolves at the proxy (no local DNS leak!)
    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(VpnError::ProxyFailed(
            "Target hostname too long for SOCKS5.".into(),
        ));
    }
    let mut connect_req = Vec::with_capacity(7 + host_bytes.len());
    connect_req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    connect_req.extend_from_slice(host_bytes);
    connect_req.extend_from_slice(&target_port.to_be_bytes());

    stream
        .write_all(&connect_req)
        .await
        .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 connect send failed: {e}")))?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 connect reply failed: {e}")))?;
    if head[1] != 0x00 {
        return Err(VpnError::ProxyFailed(format!(
            "SOCKS5 proxy connect error code: 0x{:02x}",
            head[1]
        )));
    }
    // Drain bound address + port
    let addr_len = match head[3] {
        0x01 => 4,
        0x04 => 16,
        0x03 => {
            let mut l = [0u8; 1];
            stream.read_exact(&mut l).await.map_err(|e| {
                VpnError::ProxyFailed(format!("SOCKS5 bound domain len failed: {e}"))
            })?;
            l[0] as usize
        }
        _ => {
            return Err(VpnError::ProxyFailed(
                "Invalid SOCKS5 bound address type.".into(),
            ))
        }
    };
    let mut drain = vec![0u8; addr_len + 2];
    stream
        .read_exact(&mut drain)
        .await
        .map_err(|e| VpnError::ProxyFailed(format!("SOCKS5 bound addr drain failed: {e}")))?;

    Ok(stream)
}

pub(crate) async fn connect_proxy(
    config: &VpnConnectConfig,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    killswitch_tx: oneshot::Sender<String>,
) -> Result<ActiveVpn, VpnError> {
    let host = config
        .proxy_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VpnError::InvalidConfig("Proxy host is required.".into()))?
        .to_string();
    let port = config.proxy_port.unwrap_or(1080);
    if port == 0 {
        return Err(VpnError::InvalidConfig(
            "Proxy port must be between 1 and 65535.".into(),
        ));
    }
    let protocol = config.proxy_protocol.unwrap_or(ProxyProtocol::Socks5);
    let proxy = ProxySettings {
        protocol,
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
            mode: VpnMode::Proxy,
            state: VpnState::Connected,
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
