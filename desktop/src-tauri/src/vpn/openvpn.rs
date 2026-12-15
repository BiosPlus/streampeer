use std::{path::PathBuf, time::Duration};

use rand::{rngs::OsRng, RngCore};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::{Child, Command},
    sync::{mpsc, oneshot},
};
use zeroize::Zeroize;

use crate::pipeline::LogEvent;

use super::{resolve_system_privileged_binary, ActiveVpn, VpnConnectConfig, VpnError};

pub(crate) struct OpenVpnHandle {
    pub(crate) child: Child,
    pub(crate) mgmt_port: u16,
    pub(crate) mgmt_password: String,
    pub(crate) pid_path: PathBuf,
    pub(crate) used_pkexec: bool,
}

impl Drop for OpenVpnHandle {
    fn drop(&mut self) {
        self.mgmt_password.zeroize();
    }
}

/// Validates an OpenVPN `.ovpn` profile and extracts the first `remote` endpoint.
pub fn validate_openvpn_conf(raw: &str) -> Result<String, VpnError> {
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
                return Err(VpnError::InvalidConfig(format!(
                    "OpenVPN config contains disallowed directive `{raw_directive}`."
                )));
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
        return Err(VpnError::InvalidConfig(
            "OpenVPN config appears invalid (missing client/dev/proto directives).".into(),
        ));
    }
    remote.ok_or_else(|| {
        VpnError::InvalidConfig("OpenVPN config missing `remote <host> [port]` directive.".into())
    })
}

#[allow(dead_code)]
fn generate_mgmt_password() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[allow(dead_code)]
fn reserve_ephemeral_loopback_port() -> Result<u16, VpnError> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| VpnError::Io(format!("reserve OpenVPN management port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| VpnError::Io(format!("read OpenVPN management port: {e}")))?
        .port();
    Ok(port)
}

#[allow(dead_code)]
fn parse_pid_file(raw: &str) -> Result<u32, VpnError> {
    let pid = raw
        .trim()
        .parse::<u32>()
        .map_err(|_| VpnError::InvalidConfig("Invalid OpenVPN PID file contents.".into()))?;
    if pid <= 1 {
        return Err(VpnError::InvalidConfig(
            "Refusing unsafe PID <= 1 from OpenVPN PID file.".into(),
        ));
    }
    Ok(pid)
}

async fn send_openvpn_mgmt_sigterm(port: u16, password: &str) -> Result<(), VpnError> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(2),
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| {
        VpnError::TunnelFailed("Timed out connecting to OpenVPN management interface".into())
    })?
    .map_err(|e| VpnError::TunnelFailed(format!("OpenVPN management connect failed: {e}")))?;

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
        return Err(VpnError::TunnelFailed(
            "OpenVPN management did not prompt for password.".into(),
        ));
    }

    let auth_line = format!("{password}\r\n");
    stream.write_all(auth_line.as_bytes()).await.map_err(|e| {
        VpnError::TunnelFailed(format!("OpenVPN management auth write failed: {e}"))
    })?;
    stream.flush().await.map_err(|e| {
        VpnError::TunnelFailed(format!("OpenVPN management auth flush failed: {e}"))
    })?;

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
        _ => {
            return Err(VpnError::TunnelFailed(
                "OpenVPN management authentication failed.".into(),
            ))
        }
    }

    stream.write_all(b"signal SIGTERM\r\n").await.map_err(|e| {
        VpnError::TunnelFailed(format!("OpenVPN management signal write failed: {e}"))
    })?;
    stream.flush().await.map_err(|e| {
        VpnError::TunnelFailed(format!("OpenVPN management signal flush failed: {e}"))
    })?;

    let _ = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut tmp)).await;
    Ok(())
}

pub(crate) async fn stop_openvpn_process(mut handle: OpenVpnHandle) {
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

pub(crate) async fn connect_openvpn(
    config: &VpnConnectConfig,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    killswitch_tx: oneshot::Sender<String>,
) -> Result<ActiveVpn, VpnError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, log_tx, killswitch_tx);
        Err(VpnError::UnsupportedPlatform(
            if cfg!(target_os = "macos") {
                "Built-in OpenVPN tunnel elevation is currently Linux-only (macOS does not provide pkexec). Connect using your OpenVPN macOS app, or switch to Manual Proxy (SOCKS5 / HTTP) which works cross-platform without root."
                .to_string()
            } else {
                "Built-in OpenVPN tunnel elevation is currently Linux-only. Use an external VPN client or switch to Manual Proxy (SOCKS5 / HTTP)."
                .to_string()
            },
        ))
    }

    #[cfg(target_os = "linux")]
    {
        use std::process::Stdio;
        use tokio::io::{AsyncBufReadExt, BufReader};

        use super::{
            probe_exit_ip, vpn_ram_dir, wipe_vpn_shm_dir, write_ephemeral_secret_file, VpnMode,
            VpnRoutingContext, VpnState, VpnStatus,
        };

        let raw = config
            .config_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| VpnError::InvalidConfig("OpenVPN .ovpn content is required.".into()))?;
        let remote = validate_openvpn_conf(raw)?;

        let ovpn_bin = resolve_system_privileged_binary("openvpn").map_err(|_| {
            VpnError::MissingBinary(
                "`openvpn` binary was not found in trusted root-owned system paths (/usr/bin, /usr/sbin, /bin, /sbin). Install it (e.g. `sudo pacman -S openvpn` or `sudo apt install openvpn`)."
                    .to_string(),
            )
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
            let auth_path = write_ephemeral_secret_file("auth.txt", &format!("{u}\n{p}\n"))?;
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
                VpnError::TunnelFailed(format!("Failed launching openvpn: {e}"))
            })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| VpnError::TunnelFailed("OpenVPN stdout unavailable".into()))?;
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), VpnError>>();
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
                        let _ = tx.send(Err(VpnError::TunnelFailed(
                            "OpenVPN authentication failed (AUTH_FAILED).".into(),
                        )));
                    }
                }
                let _ = log_out.send(LogEvent::now("host", "info", format!("[VPN] {line}")));
            }
            if let Some(tx) = ready_tx_opt.take() {
                let _ = tx.send(Err(VpnError::TunnelFailed(
                    "OpenVPN exited before completing handshake.".into(),
                )));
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
                return Err(VpnError::TunnelFailed(
                    "Timed out waiting 30s for OpenVPN handshake.".into(),
                ));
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
                mode: VpnMode::Openvpn,
                state: VpnState::Connected,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_openvpn_conf_and_extracts_remote() {
        let ovpn = "client\ndev tun\nproto udp\nremote vpn.example.net 1194\n";
        let remote = validate_openvpn_conf(ovpn).expect("valid ovpn");
        assert_eq!(remote, "vpn.example.net:1194");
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
                .expect_err(&format!("expected rejection for `{line}`"))
                .to_string();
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
}
