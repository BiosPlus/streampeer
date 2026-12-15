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

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    fn socks5_proxy(port: u16, username: Option<&str>, password: Option<&str>) -> ProxySettings {
        ProxySettings {
            protocol: ProxyProtocol::Socks5,
            host: "127.0.0.1".to_string(),
            port,
            username: username.map(str::to_string),
            password: password.map(str::to_string),
        }
    }

    fn http_proxy(port: u16, username: Option<&str>, password: Option<&str>) -> ProxySettings {
        ProxySettings {
            protocol: ProxyProtocol::Http,
            host: "127.0.0.1".to_string(),
            port,
            username: username.map(str::to_string),
            password: password.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn socks5_no_auth_handshake_and_relay() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();

            // Greeting: ver=5, nmethods=1, method=0x00
            let mut greeting = [0u8; 3];
            sock.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [0x05, 0x01, 0x00]);
            sock.write_all(&[0x05, 0x00]).await.unwrap();

            // CONNECT with domain (0x03)
            let mut req_head = [0u8; 5];
            sock.read_exact(&mut req_head).await.unwrap();
            assert_eq!(&req_head[..4], &[0x05, 0x01, 0x00, 0x03]);
            let domain_len = req_head[4] as usize;
            let mut rest = vec![0u8; domain_len + 2];
            sock.read_exact(&mut rest).await.unwrap();
            assert_eq!(&rest[..domain_len], b"tracker.example.org");
            assert_eq!(&rest[domain_len..], &443u16.to_be_bytes());

            // Reply success with IPv4 bound addr (0x01)
            sock.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x10, 0x00])
                .await
                .unwrap();

            // Relay check
            let mut ping = [0u8; 4];
            sock.read_exact(&mut ping).await.unwrap();
            assert_eq!(&ping, b"ping");
            sock.write_all(b"pong").await.unwrap();
        });

        let proxy = socks5_proxy(port, None, None);
        let mut stream = connect_tcp_via_proxy(&proxy, "tracker.example.org", 443)
            .await
            .expect("SOCKS5 no-auth connect should succeed");
        stream.write_all(b"ping").await.unwrap();
        let mut pong = [0u8; 4];
        stream.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"pong");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn socks5_user_pass_auth_and_domain_bound_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();

            // Greeting: ver=5, nmethods=2, methods=[0x00, 0x02]
            let mut greeting = [0u8; 4];
            sock.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [0x05, 0x02, 0x00, 0x02]);
            sock.write_all(&[0x05, 0x02]).await.unwrap();

            // RFC 1929 auth: 0x01 | ulen | user | plen | pass
            let mut auth_head = [0u8; 2];
            sock.read_exact(&mut auth_head).await.unwrap();
            assert_eq!(auth_head[0], 0x01);
            let mut user = vec![0u8; auth_head[1] as usize];
            sock.read_exact(&mut user).await.unwrap();
            assert_eq!(user, b"alice");
            let mut plen = [0u8; 1];
            sock.read_exact(&mut plen).await.unwrap();
            let mut pass = vec![0u8; plen[0] as usize];
            sock.read_exact(&mut pass).await.unwrap();
            assert_eq!(pass, b"s3cr3t");
            sock.write_all(&[0x01, 0x00]).await.unwrap();

            // CONNECT
            let mut req_head = [0u8; 5];
            sock.read_exact(&mut req_head).await.unwrap();
            assert_eq!(&req_head[..4], &[0x05, 0x01, 0x00, 0x03]);
            let mut rest = vec![0u8; req_head[4] as usize + 2];
            sock.read_exact(&mut rest).await.unwrap();

            // Reply success with domain bound addr (0x03)
            let bound_domain = b"exit.proxy";
            let mut reply = vec![0x05, 0x00, 0x00, 0x03, bound_domain.len() as u8];
            reply.extend_from_slice(bound_domain);
            reply.extend_from_slice(&1080u16.to_be_bytes());
            sock.write_all(&reply).await.unwrap();

            let mut buf = [0u8; 2];
            sock.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ok");
        });

        let proxy = socks5_proxy(port, Some("alice"), Some("s3cr3t"));
        let mut stream = connect_tcp_via_proxy(&proxy, "api.ipify.org", 443)
            .await
            .expect("SOCKS5 user/pass connect should succeed");
        stream.write_all(b"ok").await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn socks5_rejects_error_replies_and_auth_failures() {
        // 1. Invalid SOCKS version reply
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut g = [0u8; 3];
            let _ = sock.read_exact(&mut g).await;
            let _ = sock.write_all(&[0x04, 0x00]).await;
        });
        let err = connect_tcp_via_proxy(&socks5_proxy(port, None, None), "example.com", 443)
            .await
            .unwrap_err();
        srv.await.unwrap();
        assert!(err.to_string().contains("version"), "{err}");

        // 2. 0xFF no acceptable auth methods
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut g = [0u8; 3];
            let _ = sock.read_exact(&mut g).await;
            let _ = sock.write_all(&[0x05, 0xFF]).await;
        });
        let err = connect_tcp_via_proxy(&socks5_proxy(port, None, None), "example.com", 443)
            .await
            .unwrap_err();
        srv.await.unwrap();
        assert!(
            err.to_string().contains("rejected all authentication"),
            "{err}"
        );

        // 3. RFC 1929 auth failure (0x01 0x01)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut g = [0u8; 4];
            let _ = sock.read_exact(&mut g).await;
            let _ = sock.write_all(&[0x05, 0x02]).await;
            // [0x01, ulen=1, b'u', plen=1, b'p'] = 5 bytes
            let mut auth = [0u8; 5];
            let _ = sock.read_exact(&mut auth).await;
            let _ = sock.write_all(&[0x01, 0x01]).await;
        });
        let err = connect_tcp_via_proxy(
            &socks5_proxy(port, Some("u"), Some("p")),
            "example.com",
            443,
        )
        .await
        .unwrap_err();
        srv.await.unwrap();
        assert!(err.to_string().contains("authentication rejected"), "{err}");

        // 4. Connect reply non-zero error code (0x05 = connection refused)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut g = [0u8; 3];
            let _ = sock.read_exact(&mut g).await;
            let _ = sock.write_all(&[0x05, 0x00]).await;
            let mut head = [0u8; 5];
            let _ = sock.read_exact(&mut head).await;
            let mut rest = vec![0u8; head[4] as usize + 2];
            let _ = sock.read_exact(&mut rest).await;
            let _ = sock
                .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
        });
        let err = connect_tcp_via_proxy(&socks5_proxy(port, None, None), "example.com", 443)
            .await
            .unwrap_err();
        srv.await.unwrap();
        assert!(err.to_string().contains("0x05"), "{err}");
    }

    #[tokio::test]
    async fn http_connect_handshake_with_and_without_auth_and_rejections() {
        // 1. 200 OK without Proxy-Authorization
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("CONNECT tracker.example.org:443 HTTP/1.1\r\n"));
            assert!(req.contains("Host: tracker.example.org:443\r\n"));
            assert!(!req.contains("Proxy-Authorization:"));
            sock.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
            let mut data = [0u8; 5];
            sock.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"hello");
        });

        let mut stream =
            connect_tcp_via_proxy(&http_proxy(port, None, None), "tracker.example.org", 443)
                .await
                .expect("HTTP CONNECT without auth should succeed");
        stream.write_all(b"hello").await.unwrap();
        srv.await.unwrap();

        // 2. 200 OK with Proxy-Authorization Basic header (HTTP/1.0 200)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_auth = format!(
            "Proxy-Authorization: Basic {}\r\n",
            BASE64_STD.encode("alice:s3cr3t")
        );
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains(&expected_auth), "missing auth in:\n{req}");
            sock.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await.unwrap();
        });
        connect_tcp_via_proxy(
            &http_proxy(port, Some("alice"), Some("s3cr3t")),
            "tracker.example.org",
            443,
        )
        .await
        .expect("HTTP CONNECT with Basic auth should succeed");
        srv.await.unwrap();

        // 3. 407 / 403 rejections
        for status_resp in [
            b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n".as_slice(),
            b"HTTP/1.1 403 Forbidden\r\n\r\n".as_slice(),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let srv = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(status_resp).await;
            });
            let err =
                connect_tcp_via_proxy(&http_proxy(port, None, None), "tracker.example.org", 443)
                    .await
                    .expect_err("non-200 HTTP CONNECT must fail");
            srv.await.unwrap();
            assert!(err.to_string().contains("rejected CONNECT"), "{err}");
        }
    }

    #[tokio::test]
    async fn connect_proxy_rejects_missing_host_or_zero_port() {
        let (log_tx, _log_rx) = mpsc::unbounded_channel();

        let (ks_tx, _ks_rx) = oneshot::channel();
        let no_host = VpnConnectConfig {
            mode: VpnMode::Proxy,
            killswitch: true,
            config_text: None,
            username: None,
            password: None,
            proxy_protocol: Some(ProxyProtocol::Socks5),
            proxy_host: Some("   ".into()),
            proxy_port: Some(1080),
        };
        assert!(matches!(
            connect_proxy(&no_host, log_tx.clone(), ks_tx).await,
            Err(VpnError::InvalidConfig(_))
        ));

        let (ks_tx2, _ks_rx2) = oneshot::channel();
        let zero_port = VpnConnectConfig {
            mode: VpnMode::Proxy,
            killswitch: true,
            config_text: None,
            username: None,
            password: None,
            proxy_protocol: Some(ProxyProtocol::Http),
            proxy_host: Some("127.0.0.1".into()),
            proxy_port: Some(0),
        };
        assert!(matches!(
            connect_proxy(&zero_port, log_tx, ks_tx2).await,
            Err(VpnError::InvalidConfig(_))
        ));
    }
}
