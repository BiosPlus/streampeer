use std::{process::Stdio, sync::OnceLock, time::Duration};

use regex::Regex;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
};

use super::{binaries::resolve_binary, CancelToken, LogEvent};

/// Starts `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:<port>`
/// and resolves the assigned `https://*.trycloudflare.com` URL.
pub async fn start_cloudflared_tunnel(
    http_port: u16,
    proxy_url: Option<&str>,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
) -> Result<(String, Child, JoinHandle<()>), String> {
    static CF_URL_REGEX: OnceLock<Regex> = OnceLock::new();
    let re = CF_URL_REGEX
        .get_or_init(|| Regex::new(r"https://[a-zA-Z0-9-]+\.trycloudflare\.com").unwrap());

    let mut cmd = Command::new(resolve_binary("cloudflared"));
    cmd.args([
        "tunnel",
        "--no-autoupdate",
        "--url",
        &format!("http://127.0.0.1:{http_port}"),
    ])
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    if let Some(p) = proxy_url {
        cmd.env("HTTPS_PROXY", p).env("ALL_PROXY", p);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn cloudflared: {e}"))?;

    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "cloudflared stderr unavailable".to_string())?;
    let mut lines = BufReader::new(stderr).lines();

    let (url_tx, url_rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let mut url_tx_opt = Some(url_tx);
    let cancel_err = cancel.clone();

    let stderr_task = tokio::spawn(async move {
        loop {
            let line = tokio::select! {
                _ = cancel_err.cancelled() => break,
                res = lines.next_line() => match res {
                    Ok(Some(l)) => l,
                    _ => break,
                }
            };
            if url_tx_opt.is_some() {
                if let Some(m) = re.find(&line) {
                    let found = m.as_str().to_string();
                    if let Some(tx) = url_tx_opt.take() {
                        let _ = tx.send(Ok(found));
                    }
                } else if line.contains("status 429") || line.contains("Tunnelstore request failed")
                {
                    if let Some(tx) = url_tx_opt.take() {
                        let _ = tx.send(Err(
                            "Cloudflare Quick Tunnel rate-limited (HTTP 429). Wait 2–5 minutes or switch Egress to Custom URL / Named Tunnel.".to_string(),
                        ));
                    }
                }
            }
            let level = if line.contains("ERR") || line.contains("failed") {
                "error"
            } else if line.contains("WRN") {
                "warn"
            } else {
                "info"
            };
            let _ = log_tx.send(LogEvent::now("cloudflared", level, line));
        }
    });

    let wait_res = tokio::select! {
        _ = cancel.cancelled() => Err("cancelled while starting cloudflared".to_string()),
        res = tokio::time::timeout(Duration::from_secs(30), url_rx) => match res {
            Ok(Ok(inner)) => inner,
            Ok(Err(_)) => Err("cloudflared exited before producing a tunnel URL".to_string()),
            Err(_) => Err("timed out waiting 30s for cloudflared URL".to_string()),
        }
    };

    match wait_res {
        Ok(public_url) => Ok((public_url, child, stderr_task)),
        Err(err) => {
            stderr_task.abort();
            let _ = stderr_task.await;
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err(err)
        }
    }
}
