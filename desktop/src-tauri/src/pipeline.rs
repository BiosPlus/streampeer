use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use regex::Regex;
use serde::Serialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};

pub const LOCAL_KEY_URI: &str = "streampeer://local";
const KEY_FILE_NAME: &str = ".streampeer.key";
const KEYINFO_FILE_NAME: &str = ".streampeer.keyinfo";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEvent {
    pub time: String,
    pub source: String,
    pub level: String,
    pub message: String,
}

impl LogEvent {
    pub fn now(source: &str, level: &str, message: impl Into<String>) -> Self {
        Self {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            source: source.to_string(),
            level: level.to_string(),
            message: message.into(),
        }
    }
}

pub fn default_ram_disk_dir() -> PathBuf {
    if Path::new("/dev/shm").exists() {
        PathBuf::from("/dev/shm/streampeer-desktop")
    } else {
        std::env::temp_dir().join("streampeer-desktop")
    }
}

pub fn prepare_hls_dir(hls_dir: &Path, hls_media_key: &[u8; 16]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(hls_dir).map_err(|e| format!("create hls dir: {e}"))?;
    clean_dir_contents(hls_dir)?;

    let key_path = hls_dir.join(KEY_FILE_NAME);
    std::fs::write(&key_path, hls_media_key).map_err(|e| format!("write aes-128 key: {e}"))?;

    let keyinfo_path = hls_dir.join(KEYINFO_FILE_NAME);
    let content = format!("{LOCAL_KEY_URI}\n{}\n", key_path.display());
    std::fs::write(&keyinfo_path, content).map_err(|e| format!("write key_info: {e}"))?;

    Ok(keyinfo_path)
}

pub fn cleanup_hls_dir(hls_dir: &Path) {
    let key_path = hls_dir.join(KEY_FILE_NAME);
    if key_path.exists() {
        let _ = std::fs::write(&key_path, [0u8; 16]);
    }
    let _ = clean_dir_contents(hls_dir);
}

fn clean_dir_contents(dir: &Path) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

pub fn binary_exists(name: &str) -> bool {
    std::process::Command::new("which")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Starts `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:<port>`
/// and resolves the assigned `https://*.trycloudflare.com` URL.
pub async fn start_cloudflared_tunnel(
    http_port: u16,
    log_tx: mpsc::UnboundedSender<LogEvent>,
) -> Result<(String, Child), String> {
    let mut child = Command::new("cloudflared")
        .args([
            "tunnel",
            "--no-autoupdate",
            "--url",
            &format!("http://127.0.0.1:{http_port}"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to spawn cloudflared: {e}"))?;

    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "cloudflared stderr unavailable".to_string())?;
    let mut lines = BufReader::new(stderr).lines();
    let re = Regex::new(r"https://[a-zA-Z0-9-]+\.trycloudflare\.com").unwrap();

    let (url_tx, url_rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let mut url_tx_opt = Some(url_tx);

    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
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

    let public_url = tokio::time::timeout(Duration::from_secs(30), url_rx)
        .await
        .map_err(|_| "timed out waiting 30s for cloudflared URL".to_string())?
        .map_err(|_| "cloudflared exited before producing a tunnel URL".to_string())??;

    Ok((public_url, child))
}

/// Spawns `yt-dlp` streaming media directly to stdout (`-o -`) piped into `ffmpeg -re -i pipe:0`.
///
/// Piping directly avoids HTTP 403 Forbidden errors from YouTube / CDNs that bind signed
/// `googlevideo.com` URLs to `yt-dlp`'s session headers and JS-solved tokens, while keeping
/// zero temporary files on disk.
pub fn spawn_ytdlp_pipeline(
    input_url: &str,
    start_time: Option<&str>,
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
) -> Result<(Child, Child), String> {
    let mut ytdlp_args = vec![
        "-f".into(),
        "b[height<=720][ext=mp4]/b[height<=720]/b".into(),
        "--no-part".into(),
        "--no-progress".into(),
        "--no-warnings".into(),
    ];
    if let Some(ss) = start_time.map(str::trim).filter(|s| !s.is_empty()) {
        ytdlp_args.push("--download-sections".into());
        ytdlp_args.push(format!("*{ss}-inf"));
    }
    ytdlp_args.extend(["-o".into(), "-".into(), input_url.to_string()]);

    let _ = log_tx.send(LogEvent::now(
        "yt-dlp",
        "info",
        format!("Starting yt-dlp stream pipe for {input_url}…"),
    ));

    let mut ytdlp_child = Command::new("yt-dlp")
        .args(&ytdlp_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn yt-dlp: {e}"))?;

    let mut ytdlp_stdout = ytdlp_child
        .stdout
        .take()
        .ok_or_else(|| "yt-dlp stdout unavailable".to_string())?;

    if let Some(stderr) = ytdlp_child.stderr.take() {
        let log_tx_yt = log_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let level = if trimmed.contains("ERROR") {
                        "error"
                    } else if trimmed.contains("WARNING") {
                        "warn"
                    } else {
                        "info"
                    };
                    let _ = log_tx_yt.send(LogEvent::now("yt-dlp", level, trimmed.to_string()));
                }
            }
        });
    }

    let keyframe_sec = (segment_time / 2).max(2);
    let mut ff_args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-re".into(),
        "-i".into(),
        "pipe:0".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-tune".into(),
        "zerolatency".into(),
        "-profile:v".into(),
        "main".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_range".into(),
        "tv".into(),
        "-b:v".into(),
        "2000k".into(),
        "-maxrate".into(),
        "2000k".into(),
        "-bufsize".into(),
        "4000k".into(),
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{keyframe_sec})"),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
    ];
    ff_args.extend(common_hls_output_args(
        hls_dir,
        keyinfo_path,
        segment_time,
        list_size,
    ));

    let mut ffmpeg_child = Command::new("ffmpeg")
        .args(&ff_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn ffmpeg yt-dlp pipeline: {e}"))?;

    let mut ffmpeg_stdin = ffmpeg_child
        .stdin
        .take()
        .ok_or_else(|| "ffmpeg stdin unavailable".to_string())?;

    spawn_stderr_logger(&mut ffmpeg_child, log_tx.clone());

    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut ytdlp_stdout, &mut ffmpeg_stdin).await;
        let _ = ffmpeg_stdin.shutdown().await;
    });

    Ok((ytdlp_child, ffmpeg_child))
}

fn common_hls_output_args(
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
) -> Vec<String> {
    vec![
        "-f".into(),
        "hls".into(),
        "-hls_time".into(),
        segment_time.to_string(),
        "-hls_list_size".into(),
        list_size.to_string(),
        "-hls_flags".into(),
        "delete_segments+independent_segments".into(),
        "-hls_key_info_file".into(),
        keyinfo_path.display().to_string(),
        "-hls_segment_filename".into(),
        hls_dir.join("seg_%05d.ts").display().to_string(),
        hls_dir.join("stream.m3u8").display().to_string(),
    ]
}

fn spawn_stderr_logger(child: &mut Child, log_tx: mpsc::UnboundedSender<LogEvent>) {
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    let _ = log_tx.send(LogEvent::now("ffmpeg", "warn", line));
                }
            }
        });
    }
}

/// Spawns FFmpeg in local RTMP listen mode (`-c copy`) with optional path auth token.
pub fn spawn_rtmp_ffmpeg(
    rtmp_listen_url: &str,
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
) -> Result<Child, String> {
    let mut args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-listen".into(),
        "1".into(),
        "-i".into(),
        rtmp_listen_url.to_string(),
        "-c".into(),
        "copy".into(),
    ];
    args.extend(common_hls_output_args(
        hls_dir,
        keyinfo_path,
        segment_time,
        list_size,
    ));

    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn ffmpeg rtmp listener: {e}"))?;

    spawn_stderr_logger(&mut child, log_tx);
    Ok(child)
}

/// Spawns FFmpeg reading MediaRecorder WebM/H.264 bytes from stdin (`pipe:0`)
/// fed by the WebView's `getDisplayMedia` screencast WebSocket.
pub fn spawn_screencast_ffmpeg(
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
) -> Result<(Child, mpsc::Sender<Vec<u8>>), String> {
    let keyframe_sec = (segment_time / 2).max(2);
    let mut args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-fflags".into(),
        "+genpts".into(),
        "-i".into(),
        "pipe:0".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-tune".into(),
        "zerolatency".into(),
        "-profile:v".into(),
        "main".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-color_primaries".into(),
        "bt709".into(),
        "-color_trc".into(),
        "bt709".into(),
        "-colorspace".into(),
        "bt709".into(),
        "-color_range".into(),
        "tv".into(),
        "-b:v".into(),
        "2500k".into(),
        "-maxrate".into(),
        "2500k".into(),
        "-bufsize".into(),
        "5000k".into(),
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{keyframe_sec})"),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
    ];
    args.extend(common_hls_output_args(
        hls_dir,
        keyinfo_path,
        segment_time,
        list_size,
    ));

    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn ffmpeg screencast pipeline: {e}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "ffmpeg stdin unavailable".to_string())?;
    spawn_stderr_logger(&mut child, log_tx.clone());

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    tokio::spawn(async move {
        while let Some(chunk) = rx.recv().await {
            if stdin.write_all(&chunk).await.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    });

    Ok((child, tx))
}
