use std::{
    fmt,
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
};

use super::{
    binaries::resolve_binary,
    ffmpeg::{append_ffmpeg_encode_args, common_hls_output_args, spawn_stderr_logger},
    redact_log_urls, write_secret_file, CancelToken, LogEvent,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum YtdlpQuality {
    #[serde(rename = "360p")]
    Q360p,
    #[serde(rename = "480p")]
    Q480p,
    #[serde(rename = "720p")]
    Q720p,
    #[serde(rename = "1080p")]
    Q1080p,
    #[serde(rename = "1440p")]
    Q1440p,
    #[serde(rename = "best")]
    Best,
    #[serde(rename = "custom")]
    Custom,
}

impl YtdlpQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Q360p => "360p",
            Self::Q480p => "480p",
            Self::Q720p => "720p",
            Self::Q1080p => "1080p",
            Self::Q1440p => "1440p",
            Self::Best => "best",
            Self::Custom => "custom",
        }
    }

    pub fn max_height(self) -> Option<u32> {
        match self {
            Self::Q360p => Some(360),
            Self::Q480p => Some(480),
            Self::Q720p => Some(720),
            Self::Q1080p => Some(1080),
            Self::Q1440p => Some(1440),
            Self::Best | Self::Custom => None,
        }
    }
}

impl fmt::Display for YtdlpQuality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum YtdlpPipeMode {
    DualPipe,
    SinglePipe,
    DirectUrl,
}

impl YtdlpPipeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DualPipe => "dual-pipe",
            Self::SinglePipe => "single-pipe",
            Self::DirectUrl => "direct-url",
        }
    }
}

impl fmt::Display for YtdlpPipeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum YtdlpBitrate {
    #[serde(rename = "copy")]
    Copy,
    #[serde(rename = "1000k")]
    B1000k,
    #[serde(rename = "2000k")]
    B2000k,
    #[serde(rename = "3500k")]
    B3500k,
    #[serde(rename = "5000k")]
    B5000k,
    #[serde(rename = "8000k")]
    B8000k,
}

impl YtdlpBitrate {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::B1000k => "1000k",
            Self::B2000k => "2000k",
            Self::B3500k => "3500k",
            Self::B5000k => "5000k",
            Self::B8000k => "8000k",
        }
    }

    pub fn ffmpeg_rate_and_bufsize(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Copy => None,
            Self::B1000k => Some(("1000k", "2000k")),
            Self::B2000k => Some(("2000k", "4000k")),
            Self::B3500k => Some(("3500k", "7000k")),
            Self::B5000k => Some(("5000k", "10000k")),
            Self::B8000k => Some(("8000k", "16000k")),
        }
    }
}

impl fmt::Display for YtdlpBitrate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct YtdlpOptions {
    pub url: String,
    pub start_time: Option<String>,
    pub quality: YtdlpQuality,
    pub custom_format: Option<String>,
    pub pipe_mode: YtdlpPipeMode,
    pub bitrate: YtdlpBitrate,
    pub extra_args: Option<String>,
    pub proxy_url: Option<String>,
}

fn split_shell_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

fn build_single_format(opts: &YtdlpOptions) -> String {
    if opts.quality == YtdlpQuality::Custom {
        if let Some(f) = opts
            .custom_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return f.to_string();
        }
    }
    if let Some(h) = opts.quality.max_height() {
        format!("b[height<={h}][ext=mp4]/b[height<={h}]/b")
    } else {
        "b[ext=mp4]/b".to_string()
    }
}

fn build_dual_video_format(opts: &YtdlpOptions) -> String {
    if opts.quality == YtdlpQuality::Custom {
        if let Some(f) = opts
            .custom_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return f.to_string();
        }
    }
    let is_copy = opts.bitrate == YtdlpBitrate::Copy;
    if let Some(h) = opts.quality.max_height() {
        if is_copy {
            // MPEG-TS HLS + hls.js requires H.264 (avc1) when stream-copying (-c copy)
            format!(
                "bv*[vcodec^=avc1][height<={h}][protocol^=m3u8]/bv*[vcodec^=avc1][height<={h}]/b[vcodec^=avc1][height<={h}]/b[height<={h}]/b"
            )
        } else {
            // Transcoding to libx264: prefer WebM/Matroska (byte-0 EBML header, zero seek stall)
            format!(
                "bv*[height<={h}][ext=webm]/bv*[height<={h}][ext=mp4]/bv*[height<={h}]/b[height<={h}]/b"
            )
        }
    } else if is_copy {
        "bv*[vcodec^=avc1][protocol^=m3u8]/bv*[vcodec^=avc1]/b[vcodec^=avc1]/b".to_string()
    } else {
        "bv*[ext=webm]/bv*[ext=mp4]/bv*/b".to_string()
    }
}

fn build_dual_audio_format(opts: &YtdlpOptions) -> String {
    if opts.bitrate == YtdlpBitrate::Copy {
        // MPEG-TS HLS + hls.js requires AAC (mp4a) when stream-copying (-c copy)
        "ba[acodec^=mp4a][protocol^=m3u8]/ba[acodec^=mp4a]/ba[ext=m4a]/ba".to_string()
    } else {
        "ba[ext=webm]/ba[ext=m4a]/ba".to_string()
    }
}

pub fn validate_ytdlp_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("yt-dlp URL is required.".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("yt-dlp URL must not contain whitespace or control characters.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err("yt-dlp URL must start with http:// or https://.".to_string());
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err("yt-dlp URL must include a valid host after http(s)://.".to_string());
    }
    Ok(trimmed.to_string())
}

fn is_blocked_ytdlp_long_flag(flag: &str) -> bool {
    if matches!(flag, "--exec" | "--cookies" | "--alias") {
        return true;
    }
    const BLOCKED_LONG_PREFIXES: &[(&str, &str)] = &[
        ("--exec-before-download", "--exec-"),
        ("--config-locations", "--config-loc"),
        ("--config-location", "--config-loc"),
        ("--batch-file", "--batch-"),
        ("--plugin-dirs", "--plugin-dir"),
        ("--paths", "--path"),
        ("--output", "--output"),
        ("--output-na-placeholder", "--output"),
        ("--write-info-json", "--write-info"),
        ("--write-annotations", "--write-ann"),
        ("--write-description", "--write-desc"),
        ("--write-thumbnail", "--write-thumb"),
        ("--write-pages", "--write-page"),
        ("--print-to-file", "--print-to-f"),
        ("--dump-pages", "--dump-page"),
        ("--load-info-json", "--load-info"),
    ];
    BLOCKED_LONG_PREFIXES.iter().any(|(full, min_prefix)| {
        flag.starts_with(min_prefix) && full.starts_with(flag)
            || flag == *full
            || (*min_prefix == "--output" && flag.starts_with("--output"))
            || (*min_prefix == "--config-loc" && flag.starts_with("--config-location"))
            || (*min_prefix == "--plugin-dir" && flag.starts_with("--plugin-dir"))
            || (*min_prefix == "--exec-" && flag.starts_with("--exec-"))
    })
}

pub fn parse_and_validate_ytdlp_extra_args(raw: &str) -> Result<Vec<String>, String> {
    let tokens = split_shell_args(raw);
    for token in &tokens {
        if token == "--" {
            return Err(
                "Extra yt-dlp flags cannot contain `--` (end-of-options separator is managed automatically)."
                    .to_string(),
            );
        }
        if token.starts_with("--") {
            let flag = token
                .split('=')
                .next()
                .unwrap_or(token)
                .to_ascii_lowercase();
            if is_blocked_ytdlp_long_flag(&flag) {
                return Err(format!(
                    "Extra yt-dlp flag `{flag}` is blocked for security reasons (exec, config, file-write, and cookie-file flags are disallowed; use `--cookies-from-browser` for browser cookies)."
                ));
            }
        } else if token.starts_with('-') && token.len() > 1 {
            let chars: Vec<char> = token[1..].chars().collect();
            let first = chars[0];
            const VALUE_TAKING_SHORT_FLAGS: &[char] = &['f', 'r', 'R', 'N', 'S', 'u', 'p', 't'];
            let has_blocked_short = matches!(first, 'a' | 'P' | 'o')
                || (!VALUE_TAKING_SHORT_FLAGS.contains(&first)
                    && chars.iter().any(|c| matches!(c, 'a' | 'P' | 'o')));
            if has_blocked_short {
                return Err(format!(
                    "Extra yt-dlp flag `{token}` is blocked for security reasons (file, path, and batch flags `-a`/`-P`/`-o` are disallowed)."
                ));
            }
        }
    }
    Ok(tokens)
}

fn append_ytdlp_proxy_and_extra(args: &mut Vec<String>, opts: &YtdlpOptions) -> Result<(), String> {
    if let Some(p) = opts.proxy_url.as_deref().filter(|s| !s.is_empty()) {
        args.push("--proxy".into());
        args.push(p.to_string());
    }
    if let Some(extra) = opts
        .extra_args
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.extend(parse_and_validate_ytdlp_extra_args(extra)?);
    }
    Ok(())
}

fn append_ytdlp_common_args(args: &mut Vec<String>, opts: &YtdlpOptions) -> Result<(), String> {
    args.extend([
        "--no-playlist".into(),
        "--no-part".into(),
        "--no-progress".into(),
        "--no-warnings".into(),
    ]);
    if let Some(ss) = opts
        .start_time
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--download-sections".into());
        args.push(format!("*{ss}-inf"));
    }
    append_ytdlp_proxy_and_extra(args, opts)
}

fn build_ytdlp_info_args(opts: &YtdlpOptions) -> Result<Vec<String>, String> {
    let url = validate_ytdlp_url(&opts.url)?;
    let mut args: Vec<String> = vec!["-J".into(), "--no-playlist".into(), "--no-warnings".into()];
    append_ytdlp_proxy_and_extra(&mut args, opts)?;
    args.push("--".into());
    args.push(url);
    Ok(args)
}

fn build_ytdlp_direct_url_args(opts: &YtdlpOptions, fmt: &str) -> Result<Vec<String>, String> {
    let url = validate_ytdlp_url(&opts.url)?;
    let mut args = vec![
        "--no-playlist".into(),
        "--no-warnings".into(),
        "-f".into(),
        fmt.to_string(),
        "-g".into(),
    ];
    append_ytdlp_proxy_and_extra(&mut args, opts)?;
    args.push("--".into());
    args.push(url);
    Ok(args)
}

fn build_ytdlp_single_pipe_args(opts: &YtdlpOptions, fmt: &str) -> Result<Vec<String>, String> {
    let url = validate_ytdlp_url(&opts.url)?;
    let mut args = vec!["-f".into(), fmt.to_string()];
    append_ytdlp_common_args(&mut args, opts)?;
    args.extend(["-o".into(), "-".into(), "--".into(), url]);
    Ok(args)
}

fn build_ytdlp_loaded_info_pipe_args(
    opts: &YtdlpOptions,
    info_path: &str,
    fmt: &str,
) -> Result<Vec<String>, String> {
    let mut args = vec![
        "--load-info-json".into(),
        info_path.to_string(),
        "-f".into(),
        fmt.to_string(),
    ];
    append_ytdlp_common_args(&mut args, opts)?;
    args.extend(["-o".into(), "-".into()]);
    Ok(args)
}

/// Checks whether a `yt-dlp -J` JSON payload contains both video-only and audio-only
/// DASH formats (meaning dual-pipe can stream separate `bv*` + `ba` tracks).
fn info_json_has_separate_streams(info: &serde_json::Value) -> bool {
    info.get("formats")
        .and_then(|f| f.as_array())
        .map(|formats| {
            let has_video_only = formats.iter().any(|fmt| {
                let vc = fmt.get("vcodec").and_then(|v| v.as_str()).unwrap_or("none");
                let ac = fmt.get("acodec").and_then(|v| v.as_str()).unwrap_or("none");
                vc != "none" && ac == "none"
            });
            let has_audio_only = formats.iter().any(|fmt| {
                let vc = fmt.get("vcodec").and_then(|v| v.as_str()).unwrap_or("none");
                let ac = fmt.get("acodec").and_then(|v| v.as_str()).unwrap_or("none");
                vc == "none" && ac != "none"
            });
            has_video_only && has_audio_only
        })
        .unwrap_or(false)
}

/// Runs a single `yt-dlp -J` metadata extraction and writes the resulting JSON to the
/// RAM-disk `hls_dir` so dual-pipe video & audio workers can reuse it via `--load-info-json`
/// without hitting YouTube twice or triggering anti-bot rate limits.
async fn extract_ytdlp_info_json(
    opts: &YtdlpOptions,
    hls_dir: &Path,
    log_tx: &mpsc::UnboundedSender<LogEvent>,
    cancel: &CancelToken,
) -> Result<(PathBuf, bool), String> {
    let args = build_ytdlp_info_args(opts)?;

    let mut child = Command::new(resolve_binary("yt-dlp"))
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to run yt-dlp: {e}"))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "yt-dlp metadata stdout unavailable".to_string())?;
    let stderr = child.stderr.take();

    let log_tx_err = log_tx.clone();
    let cancel_err = cancel.clone();
    let stderr_task = tokio::spawn(async move {
        let mut last_error: Option<String> = None;
        let mut all_lines = Vec::new();
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            loop {
                let line = tokio::select! {
                    _ = cancel_err.cancelled() => break,
                    res = lines.next_line() => match res {
                        Ok(Some(l)) => l,
                        _ => break,
                    }
                };
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let redacted = redact_log_urls(trimmed);
                    let level = if trimmed.contains("ERROR") {
                        last_error = Some(redacted.clone());
                        "error"
                    } else if trimmed.contains("WARNING") {
                        "warn"
                    } else {
                        "info"
                    };
                    all_lines.push(redacted.clone());
                    let _ = log_tx_err.send(LogEvent::now("yt-dlp", level, redacted));
                }
            }
        }
        last_error.unwrap_or_else(|| all_lines.join(" | "))
    });

    let mut stdout_buf = Vec::new();
    let read_res = tokio::select! {
        _ = cancel.cancelled() => Err("cancelled during yt-dlp metadata extraction".to_string()),
        res = stdout.read_to_end(&mut stdout_buf) => res.map(|_| ()).map_err(|e| format!("failed reading yt-dlp metadata: {e}")),
    };
    if let Err(err) = read_res {
        stderr_task.abort();
        let _ = stderr_task.await;
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(err);
    }

    let status = tokio::select! {
        _ = cancel.cancelled() => {
            stderr_task.abort();
            let _ = stderr_task.await;
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err("cancelled during yt-dlp metadata extraction".to_string());
        }
        res = child.wait() => match res {
            Ok(s) => s,
            Err(e) => {
                stderr_task.abort();
                let _ = stderr_task.await;
                return Err(format!("failed waiting on yt-dlp metadata extraction: {e}"));
            }
        }
    };
    let err_summary = stderr_task.await.unwrap_or_default();

    if !status.success() {
        let detail = if err_summary.is_empty() {
            format!("exited with {status}")
        } else {
            err_summary
        };
        return Err(format!("yt-dlp extraction failed: {detail}"));
    }

    let info_val: serde_json::Value = serde_json::from_slice(&stdout_buf)
        .map_err(|e| format!("yt-dlp returned invalid metadata JSON: {e}"))?;
    let has_separate = info_json_has_separate_streams(&info_val);

    let info_path = hls_dir.join(".ytdlp-info.json");
    write_secret_file(&info_path, &stdout_buf)
        .map_err(|e| format!("write yt-dlp metadata to RAM disk: {e}"))?;

    Ok((info_path, has_separate))
}

fn spawn_ytdlp_stderr_logger(
    child: &mut Child,
    label: &'static str,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
) -> Option<JoinHandle<()>> {
    child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            loop {
                let line = tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = lines.next_line() => match res {
                        Ok(Some(l)) => l,
                        _ => break,
                    }
                };
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let level = if trimmed.contains("ERROR") {
                        "error"
                    } else if trimmed.contains("WARNING") {
                        "warn"
                    } else {
                        "info"
                    };
                    let _ = log_tx.send(LogEvent::now(label, level, redact_log_urls(trimmed)));
                }
            }
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DirectUrlProxyPlan {
    NoProxy,
    HttpProxy(String),
    FallbackToSinglePipe(String),
}

fn plan_direct_url_proxy(proxy_url: Option<&str>) -> DirectUrlProxyPlan {
    let Some(raw) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return DirectUrlProxyPlan::NoProxy;
    };
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        DirectUrlProxyPlan::HttpProxy(raw.to_string())
    } else {
        DirectUrlProxyPlan::FallbackToSinglePipe(format!(
            "Direct-URL mode cannot enforce `{}` proxy in FFmpeg; automatically routing through Single-Pipe so yt-dlp handles all proxy traffic.",
            crate::vpn::redact_secret_url(raw)
        ))
    }
}

fn build_ffmpeg_direct_url_args_and_env(
    opts: &YtdlpOptions,
    resolved_url: &str,
    http_proxy: Option<&str>,
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
) -> (Vec<String>, Vec<(&'static str, String)>) {
    let mut ff_args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-re".into(),
    ];
    let mut ff_envs: Vec<(&'static str, String)> = Vec::new();
    if let Some(proxy) = http_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        ff_args.push("-http_proxy".into());
        ff_args.push(proxy.to_string());
        ff_envs.push(("http_proxy", proxy.to_string()));
        ff_envs.push(("https_proxy", proxy.to_string()));
        ff_envs.push(("HTTP_PROXY", proxy.to_string()));
        ff_envs.push(("HTTPS_PROXY", proxy.to_string()));
        ff_envs.push(("ALL_PROXY", proxy.to_string()));
    }
    if let Some(ss) = opts
        .start_time
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ff_args.push("-ss".into());
        ff_args.push(ss.to_string());
    }
    ff_args.extend(["-i".into(), resolved_url.to_string()]);
    append_ffmpeg_encode_args(&mut ff_args, opts.bitrate, segment_time);
    ff_args.extend(common_hls_output_args(
        hls_dir,
        keyinfo_path,
        segment_time,
        list_size,
    ));
    (ff_args, ff_envs)
}

struct YtdlpPipelineCtx<'a> {
    hls_dir: &'a Path,
    keyinfo_path: &'a Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
}

async fn spawn_ytdlp_direct_url(
    opts: &YtdlpOptions,
    sanitized_url: &str,
    http_proxy: Option<&str>,
    ctx: YtdlpPipelineCtx<'_>,
) -> Result<(Vec<Child>, Child, Vec<JoinHandle<()>>), String> {
    let mut tasks = Vec::new();
    let fmt = build_single_format(opts);
    let ytdlp_args = build_ytdlp_direct_url_args(opts, &fmt)?;
    let _ = ctx.log_tx.send(LogEvent::now(
        "yt-dlp",
        "info",
        format!(
            "Resolving direct URL (-f {fmt}) for {}…",
            redact_log_urls(sanitized_url)
        ),
    ));

    let output = tokio::select! {
        _ = ctx.cancel.cancelled() => return Err("cancelled while resolving direct URL".to_string()),
        res = Command::new(resolve_binary("yt-dlp")).args(&ytdlp_args).output() => {
            res.map_err(|e| format!("failed to run yt-dlp: {e}"))?
        }
    };

    if !output.status.success() {
        let err_msg = redact_log_urls(String::from_utf8_lossy(&output.stderr).trim());
        return Err(format!("yt-dlp failed: {err_msg}"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let resolved_url = stdout
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("http://") || l.starts_with("https://"))
        .ok_or_else(|| "yt-dlp returned no playable HTTP(S) URL".to_string())?;

    let _ = ctx.log_tx.send(LogEvent::now(
        "yt-dlp",
        "info",
        "Resolved direct URL — starting FFmpeg.",
    ));

    let (ff_args, ff_envs) = build_ffmpeg_direct_url_args_and_env(
        opts,
        resolved_url,
        http_proxy,
        ctx.hls_dir,
        ctx.keyinfo_path,
        ctx.segment_time,
        ctx.list_size,
    );

    let mut ff_cmd = Command::new(resolve_binary("ffmpeg"));
    ff_cmd
        .args(&ff_args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in ff_envs {
        ff_cmd.env(k, v);
    }
    let mut ffmpeg_child = ff_cmd
        .spawn()
        .map_err(|e| format!("spawn ffmpeg yt-dlp direct-url: {e}"))?;

    if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, ctx.log_tx, ctx.cancel) {
        tasks.push(h);
    }
    Ok((Vec::new(), ffmpeg_child, tasks))
}

async fn spawn_single_ytdlp_to_ffmpeg(
    ytdlp_args: &[String],
    bitrate: YtdlpBitrate,
    ctx: YtdlpPipelineCtx<'_>,
) -> Result<(Vec<Child>, Child, Vec<JoinHandle<()>>), String> {
    let mut tasks = Vec::new();
    let mut ytdlp_child = Command::new(resolve_binary("yt-dlp"))
        .args(ytdlp_args)
        .current_dir(ctx.hls_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn yt-dlp: {e}"))?;

    let Some(mut ytdlp_stdout) = ytdlp_child.stdout.take() else {
        let _ = ytdlp_child.kill().await;
        let _ = ytdlp_child.wait().await;
        return Err("yt-dlp stdout unavailable".to_string());
    };
    if let Some(h) = spawn_ytdlp_stderr_logger(
        &mut ytdlp_child,
        "yt-dlp",
        ctx.log_tx.clone(),
        ctx.cancel.clone(),
    ) {
        tasks.push(h);
    }

    let mut ff_args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-re".into(),
        "-i".into(),
        "pipe:0".into(),
    ];
    append_ffmpeg_encode_args(&mut ff_args, bitrate, ctx.segment_time);
    ff_args.extend(common_hls_output_args(
        ctx.hls_dir,
        ctx.keyinfo_path,
        ctx.segment_time,
        ctx.list_size,
    ));

    let mut ffmpeg_child = match Command::new(resolve_binary("ffmpeg"))
        .args(&ff_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            abort_and_join_tasks(tasks).await;
            let _ = ytdlp_child.kill().await;
            let _ = ytdlp_child.wait().await;
            return Err(format!("spawn ffmpeg yt-dlp pipeline: {e}"));
        }
    };

    let Some(mut ffmpeg_stdin) = ffmpeg_child.stdin.take() else {
        abort_and_join_tasks(tasks).await;
        let _ = ffmpeg_child.kill().await;
        let _ = ffmpeg_child.wait().await;
        let _ = ytdlp_child.kill().await;
        let _ = ytdlp_child.wait().await;
        return Err("ffmpeg stdin unavailable".to_string());
    };
    if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, ctx.log_tx, ctx.cancel.clone()) {
        tasks.push(h);
    }

    let cancel_copy = ctx.cancel;
    tasks.push(tokio::spawn(async move {
        tokio::select! {
            _ = cancel_copy.cancelled() => {}
            _ = tokio::io::copy(&mut ytdlp_stdout, &mut ffmpeg_stdin) => {}
        }
        let _ = ffmpeg_stdin.shutdown().await;
    }));

    Ok((vec![ytdlp_child], ffmpeg_child, tasks))
}

async fn spawn_ytdlp_dual_pipe(
    opts: &YtdlpOptions,
    ctx: YtdlpPipelineCtx<'_>,
) -> Result<(Vec<Child>, Child, Vec<JoinHandle<()>>), String> {
    let _ = ctx.log_tx.send(LogEvent::now(
        "yt-dlp",
        "info",
        format!(
            "Extracting metadata once for Dual-Pipe HD ({}, bitrate: {}) — {}…",
            opts.quality,
            opts.bitrate,
            redact_log_urls(&opts.url)
        ),
    ));

    let (info_path, has_separate_streams) =
        extract_ytdlp_info_json(opts, ctx.hls_dir, &ctx.log_tx, &ctx.cancel).await?;
    let info_path_str = info_path.display().to_string();

    if !has_separate_streams {
        let fmt = build_single_format(opts);
        let _ = ctx.log_tx.send(LogEvent::now(
            "yt-dlp",
            "info",
            format!(
                "Source has no separate DASH audio/video tracks — using Single-Pipe (-f {fmt})."
            ),
        ));
        let ytdlp_args = build_ytdlp_loaded_info_pipe_args(opts, &info_path_str, &fmt)?;
        return spawn_single_ytdlp_to_ffmpeg(&ytdlp_args, opts.bitrate, ctx).await;
    }

    let vid_fmt = build_dual_video_format(opts);
    let aud_fmt = build_dual_audio_format(opts);

    let _ = ctx.log_tx.send(LogEvent::now(
        "yt-dlp",
        "info",
        format!(
            "Metadata ready — starting Dual-Pipe HD ({}, bitrate: {}) from cached info JSON.",
            opts.quality, opts.bitrate
        ),
    ));

    let vid_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("bind video pipe socket: {e}"))?;
    let vid_addr = vid_listener
        .local_addr()
        .map_err(|e| format!("video pipe local_addr: {e}"))?;

    let aud_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("bind audio pipe socket: {e}"))?;
    let aud_addr = aud_listener
        .local_addr()
        .map_err(|e| format!("audio pipe local_addr: {e}"))?;

    let vid_args = build_ytdlp_loaded_info_pipe_args(opts, &info_path_str, &vid_fmt)?;
    let aud_args = build_ytdlp_loaded_info_pipe_args(opts, &info_path_str, &aud_fmt)?;

    let mut tasks = Vec::new();
    let mut vid_child = Command::new(resolve_binary("yt-dlp"))
        .args(&vid_args)
        .current_dir(ctx.hls_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn yt-dlp video: {e}"))?;
    let Some(vid_stdout) = vid_child.stdout.take() else {
        let _ = vid_child.kill().await;
        let _ = vid_child.wait().await;
        return Err("yt-dlp video stdout unavailable".to_string());
    };
    if let Some(h) = spawn_ytdlp_stderr_logger(
        &mut vid_child,
        "yt-dlp",
        ctx.log_tx.clone(),
        ctx.cancel.clone(),
    ) {
        tasks.push(h);
    }

    let mut aud_child = match Command::new(resolve_binary("yt-dlp"))
        .args(&aud_args)
        .current_dir(ctx.hls_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            abort_and_join_tasks(tasks).await;
            let _ = vid_child.kill().await;
            let _ = vid_child.wait().await;
            return Err(format!("spawn yt-dlp audio: {e}"));
        }
    };
    let Some(aud_stdout) = aud_child.stdout.take() else {
        abort_and_join_tasks(tasks).await;
        let _ = vid_child.kill().await;
        let _ = vid_child.wait().await;
        let _ = aud_child.kill().await;
        let _ = aud_child.wait().await;
        return Err("yt-dlp audio stdout unavailable".to_string());
    };
    if let Some(h) = spawn_ytdlp_stderr_logger(
        &mut aud_child,
        "yt-dlp",
        ctx.log_tx.clone(),
        ctx.cancel.clone(),
    ) {
        tasks.push(h);
    }

    tasks.push(spawn_tcp_pipe_bridge(
        vid_listener,
        vid_stdout,
        ctx.cancel.clone(),
    ));
    tasks.push(spawn_tcp_pipe_bridge(
        aud_listener,
        aud_stdout,
        ctx.cancel.clone(),
    ));

    let mut ff_args = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-re".into(),
        "-i".into(),
        format!("tcp://127.0.0.1:{}", vid_addr.port()),
        "-re".into(),
        "-i".into(),
        format!("tcp://127.0.0.1:{}", aud_addr.port()),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "1:a:0?".into(),
    ];
    append_ffmpeg_encode_args(&mut ff_args, opts.bitrate, ctx.segment_time);
    ff_args.extend(common_hls_output_args(
        ctx.hls_dir,
        ctx.keyinfo_path,
        ctx.segment_time,
        ctx.list_size,
    ));

    let mut ffmpeg_child = match Command::new(resolve_binary("ffmpeg"))
        .args(&ff_args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            abort_and_join_tasks(tasks).await;
            let _ = vid_child.kill().await;
            let _ = vid_child.wait().await;
            let _ = aud_child.kill().await;
            let _ = aud_child.wait().await;
            return Err(format!("spawn ffmpeg dual-pipe pipeline: {e}"));
        }
    };

    if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, ctx.log_tx, ctx.cancel) {
        tasks.push(h);
    }
    Ok((vec![vid_child, aud_child], ffmpeg_child, tasks))
}

async fn spawn_ytdlp_single_pipe(
    opts: &YtdlpOptions,
    sanitized_url: &str,
    ctx: YtdlpPipelineCtx<'_>,
) -> Result<(Vec<Child>, Child, Vec<JoinHandle<()>>), String> {
    let fmt = build_single_format(opts);
    let ytdlp_args = build_ytdlp_single_pipe_args(opts, &fmt)?;

    let _ = ctx.log_tx.send(LogEvent::now(
        "yt-dlp",
        "info",
        format!(
            "Starting Single-Pipe ({}, -f {fmt}, bitrate: {}) for {}…",
            opts.quality,
            opts.bitrate,
            redact_log_urls(sanitized_url)
        ),
    ));

    spawn_single_ytdlp_to_ffmpeg(&ytdlp_args, opts.bitrate, ctx).await
}

/// Spawns a `yt-dlp` -> `ffmpeg` pipeline according to `opts.pipe_mode`:
/// - `YtdlpPipeMode::DualPipe`: two parallel `yt-dlp -o -` streams (video + audio) bridged over
///   ephemeral loopback TCP sockets into `ffmpeg` for true 720p/1080p/1440p/4K DASH playback.
/// - `YtdlpPipeMode::SinglePipe`: single `yt-dlp -o -` piped directly to `ffmpeg -re -i pipe:0`.
/// - `YtdlpPipeMode::DirectUrl`: resolves URL via `yt-dlp -g` and passes it straight to
///   `ffmpeg -i <url>` (forwarding HTTP/HTTPS proxies to FFmpeg, or falling back to `SinglePipe`
///   for SOCKS5 so FFmpeg never bypasses the proxy).
pub async fn spawn_ytdlp_pipeline(
    opts: &YtdlpOptions,
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
) -> Result<(Vec<Child>, Child, Vec<JoinHandle<()>>), String> {
    let sanitized_url = validate_ytdlp_url(&opts.url)?;
    let direct_proxy_plan = if opts.pipe_mode == YtdlpPipeMode::DirectUrl {
        Some(plan_direct_url_proxy(opts.proxy_url.as_deref()))
    } else {
        None
    };
    let effective_mode = match &direct_proxy_plan {
        Some(DirectUrlProxyPlan::FallbackToSinglePipe(reason)) => {
            let _ = log_tx.send(LogEvent::now("yt-dlp", "warn", reason.clone()));
            YtdlpPipeMode::SinglePipe
        }
        _ => opts.pipe_mode,
    };

    let ctx = YtdlpPipelineCtx {
        hls_dir,
        keyinfo_path,
        segment_time,
        list_size,
        log_tx,
        cancel,
    };

    match effective_mode {
        YtdlpPipeMode::DirectUrl => {
            let http_proxy = match &direct_proxy_plan {
                Some(DirectUrlProxyPlan::HttpProxy(p)) => Some(p.as_str()),
                _ => None,
            };
            spawn_ytdlp_direct_url(opts, &sanitized_url, http_proxy, ctx).await
        }
        YtdlpPipeMode::DualPipe => spawn_ytdlp_dual_pipe(opts, ctx).await,
        YtdlpPipeMode::SinglePipe => spawn_ytdlp_single_pipe(opts, &sanitized_url, ctx).await,
    }
}

fn spawn_tcp_pipe_bridge<R>(
    listener: TcpListener,
    mut reader: R,
    cancel: CancelToken,
) -> JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        tokio::select! {
            _ = cancel.cancelled() => {}
            res = listener.accept() => {
                if let Ok((mut stream, _)) = res {
                    tokio::select! {
                        _ = cancel.cancelled() => {}
                        _ = tokio::io::copy(&mut reader, &mut stream) => {}
                    }
                    let _ = stream.shutdown().await;
                }
            }
        }
    })
}

async fn abort_and_join_tasks(tasks: Vec<JoinHandle<()>>) {
    for h in &tasks {
        h.abort();
    }
    for h in tasks {
        let _ = h.await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn sample_ytdlp_opts(url: &str, extra_args: Option<&str>) -> YtdlpOptions {
        YtdlpOptions {
            url: url.to_string(),
            start_time: None,
            quality: YtdlpQuality::Q720p,
            custom_format: None,
            pipe_mode: YtdlpPipeMode::SinglePipe,
            bitrate: YtdlpBitrate::B2000k,
            extra_args: extra_args.map(str::to_string),
            proxy_url: None,
        }
    }

    #[test]
    fn info_json_detects_separate_dash_vs_muxed_streams() {
        let dash = serde_json::json!({
            "formats": [
                { "format_id": "247", "vcodec": "vp9", "acodec": "none" },
                { "format_id": "251", "vcodec": "none", "acodec": "opus" }
            ]
        });
        assert!(info_json_has_separate_streams(&dash));

        let muxed_only = serde_json::json!({
            "formats": [
                { "format_id": "720p", "vcodec": "avc1", "acodec": "mp4a" }
            ]
        });
        assert!(!info_json_has_separate_streams(&muxed_only));

        let video_only = serde_json::json!({
            "formats": [
                { "format_id": "247", "vcodec": "vp9", "acodec": "none" }
            ]
        });
        assert!(!info_json_has_separate_streams(&video_only));
    }

    #[test]
    fn ytdlp_url_validation_allows_http_https_and_rejects_others() {
        assert_eq!(
            validate_ytdlp_url("  https://www.youtube.com/watch?v=dQw4w9WgXcQ  ").unwrap(),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
        assert_eq!(
            validate_ytdlp_url("HTTP://example.com/live.m3u8").unwrap(),
            "HTTP://example.com/live.m3u8"
        );

        for bad in [
            "",
            "   ",
            "--exec=id",
            "-J",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/video.mp4",
            "ytsearch:cats",
            "https://",
            "http:///path",
            "https://example.com/video\n--exec=id",
        ] {
            assert!(
                validate_ytdlp_url(bad).is_err(),
                "expected URL `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn ytdlp_extra_args_blocks_dangerous_flags_and_allows_safe_flags() {
        let safe = parse_and_validate_ytdlp_extra_args(
            "--cookies-from-browser firefox --live-from-start --user-agent \"Mozilla/5.0\" -4 -f best",
        )
        .expect("safe flags should pass");
        assert_eq!(
            safe,
            vec![
                "--cookies-from-browser",
                "firefox",
                "--live-from-start",
                "--user-agent",
                "Mozilla/5.0",
                "-4",
                "-f",
                "best",
            ]
        );
        assert!(parse_and_validate_ytdlp_extra_args("--cookies-from-browser=chrome").is_ok());

        for dangerous in [
            "--exec id",
            "--exec=touch /tmp/pwn",
            "--EXEC=id",
            "--exec-before-download id",
            "--exec-before-download=id",
            "--config-locations /tmp/yt.conf",
            "--config-location=/tmp/yt.conf",
            "--batch-file /tmp/urls.txt",
            "-a /tmp/urls.txt",
            "-a/tmp/urls.txt",
            "--plugin-dirs /tmp/plugins",
            "--paths /tmp",
            "-P /tmp",
            "--output /tmp/out.mp4",
            "-o /tmp/out.mp4",
            "-o/tmp/out.mp4",
            "--output-na-placeholder x",
            "--write-info-json",
            "--write-annotations",
            "--write-description",
            "--write-thumbnail",
            "--print-to-file title /tmp/t.txt",
            "--dump-pages",
            "--write-pages",
            "--load-info-json /tmp/info.json",
            "--cookies /tmp/cookies.txt",
            "--cookies=/tmp/cookies.txt",
            "-4o /tmp/out",
            "--",
        ] {
            assert!(
                parse_and_validate_ytdlp_extra_args(dangerous).is_err(),
                "expected `{dangerous}` to be blocked"
            );
        }
    }

    #[test]
    fn ytdlp_arg_builders_place_double_dash_before_url() {
        let opts = sample_ytdlp_opts(
            "https://www.youtube.com/watch?v=abc",
            Some("--cookies-from-browser firefox"),
        );

        let info_args = build_ytdlp_info_args(&opts).unwrap();
        let len = info_args.len();
        assert_eq!(
            &info_args[len - 2..],
            &["--", "https://www.youtube.com/watch?v=abc"]
        );

        let direct_args = build_ytdlp_direct_url_args(&opts, "best").unwrap();
        let len = direct_args.len();
        assert_eq!(
            &direct_args[len - 2..],
            &["--", "https://www.youtube.com/watch?v=abc"]
        );

        let single_args = build_ytdlp_single_pipe_args(&opts, "best").unwrap();
        let len = single_args.len();
        assert_eq!(
            &single_args[len - 2..],
            &["--", "https://www.youtube.com/watch?v=abc"]
        );
    }

    #[test]
    fn direct_url_proxy_plan_enforces_http_and_falls_back_for_socks5() {
        assert_eq!(plan_direct_url_proxy(None), DirectUrlProxyPlan::NoProxy);
        assert_eq!(
            plan_direct_url_proxy(Some("   ")),
            DirectUrlProxyPlan::NoProxy
        );
        assert_eq!(
            plan_direct_url_proxy(Some("http://alice:pw@127.0.0.1:8080")),
            DirectUrlProxyPlan::HttpProxy("http://alice:pw@127.0.0.1:8080".into())
        );
        assert_eq!(
            plan_direct_url_proxy(Some("HTTPS://127.0.0.1:8443")),
            DirectUrlProxyPlan::HttpProxy("HTTPS://127.0.0.1:8443".into())
        );

        for socks in [
            "socks5h://alice:pw@127.0.0.1:1080",
            "socks5://127.0.0.1:1080",
            "socks4://127.0.0.1:1080",
        ] {
            match plan_direct_url_proxy(Some(socks)) {
                DirectUrlProxyPlan::FallbackToSinglePipe(msg) => {
                    assert!(
                        !msg.contains("pw"),
                        "redacted fallback msg leaked secret: {msg}"
                    );
                }
                other => panic!("expected FallbackToSinglePipe for `{socks}`, got {other:?}"),
            }
        }
    }

    #[test]
    fn direct_url_forwards_proxy_to_ytdlp_and_ffmpeg() {
        let mut opts = sample_ytdlp_opts("https://www.youtube.com/watch?v=abc", Some("-4"));
        opts.pipe_mode = YtdlpPipeMode::DirectUrl;
        opts.proxy_url = Some("http://alice:pw@127.0.0.1:8080".to_string());

        let yt_args = build_ytdlp_direct_url_args(&opts, "best").unwrap();
        assert!(yt_args
            .windows(2)
            .any(|w| w == ["--proxy", "http://alice:pw@127.0.0.1:8080"]));
        assert!(yt_args.iter().any(|a| a == "-4"));

        let (ff_args, ff_envs) = build_ffmpeg_direct_url_args_and_env(
            &opts,
            "https://cdn.example.com/media.mp4",
            Some("http://alice:pw@127.0.0.1:8080"),
            Path::new("/dev/shm/test-hls"),
            Path::new("/dev/shm/test-hls/.streampeer.keyinfo"),
            4,
            12,
        );
        let proxy_flag_idx = ff_args
            .iter()
            .position(|a| a == "-http_proxy")
            .expect("-http_proxy flag missing");
        let input_flag_idx = ff_args
            .iter()
            .position(|a| a == "-i")
            .expect("-i flag missing");
        assert!(
            proxy_flag_idx < input_flag_idx,
            "-http_proxy must appear before -i"
        );
        assert_eq!(
            ff_args[proxy_flag_idx + 1],
            "http://alice:pw@127.0.0.1:8080"
        );
        for env_name in [
            "http_proxy",
            "https_proxy",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
        ] {
            assert!(
                ff_envs
                    .iter()
                    .any(|(k, v)| *k == env_name && v == "http://alice:pw@127.0.0.1:8080"),
                "missing env var {env_name}"
            );
        }

        // When no proxy is set, neither -http_proxy nor proxy envs are emitted
        let (no_proxy_args, no_proxy_envs) = build_ffmpeg_direct_url_args_and_env(
            &opts,
            "https://cdn.example.com/media.mp4",
            None,
            Path::new("/dev/shm/test-hls"),
            Path::new("/dev/shm/test-hls/.streampeer.keyinfo"),
            4,
            12,
        );
        assert!(!no_proxy_args.iter().any(|a| a == "-http_proxy"));
        assert!(no_proxy_envs.is_empty());
    }

    #[tokio::test]
    async fn tcp_pipe_bridge_exits_immediately_on_cancel_without_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cancel = CancelToken::new();
        let (_tx, rx) = tokio::io::duplex(64);

        let bridge = spawn_tcp_pipe_bridge(listener, rx, cancel.clone());
        tokio::task::yield_now().await;
        cancel.cancel();

        tokio::time::timeout(Duration::from_secs(1), bridge)
            .await
            .expect("TCP pipe bridge hung waiting on accept() after cancel")
            .unwrap();
    }

    #[test]
    fn ytdlp_enums_reject_unknown_values() {
        assert!(serde_json::from_str::<YtdlpQuality>("\"4k\"").is_err());
        assert!(serde_json::from_str::<YtdlpPipeMode>("\"triple-pipe\"").is_err());
        assert!(serde_json::from_str::<YtdlpBitrate>("\"9999k\"").is_err());
    }

    #[test]
    fn split_shell_args_handles_quotes_escapes_unclosed_and_empty() {
        assert!(split_shell_args("").is_empty());
        assert!(split_shell_args("   \t\n  ").is_empty());

        // Single quotes preserve spaces and backslashes literally
        assert_eq!(
            split_shell_args("'hello world' --fmt='a\\b'"),
            vec!["hello world", "--fmt=a\\b"]
        );

        // Double quotes allow escaping and preserve spaces
        assert_eq!(
            split_shell_args("--ua=\"Mozilla/5.0 (X11)\" \"escaped \\\"quote\\\"\""),
            vec!["--ua=Mozilla/5.0 (X11)", "escaped \"quote\""]
        );

        // Escaped whitespace outside quotes and trailing backslash
        assert_eq!(
            split_shell_args("foo\\ bar baz\\\\qux tail\\"),
            vec!["foo bar", "baz\\qux", "tail"]
        );

        // Adjacent quoted segments merge into one argument
        assert_eq!(split_shell_args("foo'bar'\"baz\""), vec!["foobarbaz"]);

        // Unclosed quotes still emit accumulated token without panicking
        assert_eq!(
            split_shell_args("'unclosed single"),
            vec!["unclosed single"]
        );
        assert_eq!(
            split_shell_args("--flag \"unclosed double"),
            vec!["--flag", "unclosed double"]
        );
    }

    #[test]
    fn ytdlp_format_builders_cover_single_dual_presets_and_copy_mode() {
        let mut opts = sample_ytdlp_opts("https://example.com/v", None);

        for (quality, expected_h) in [
            (YtdlpQuality::Q360p, "360"),
            (YtdlpQuality::Q480p, "480"),
            (YtdlpQuality::Q720p, "720"),
            (YtdlpQuality::Q1080p, "1080"),
            (YtdlpQuality::Q1440p, "1440"),
        ] {
            opts.quality = quality;
            opts.bitrate = YtdlpBitrate::B2000k;
            assert!(build_single_format(&opts).contains(&format!("height<={expected_h}")));
            let dual_transcode = build_dual_video_format(&opts);
            assert!(dual_transcode.contains(&format!("height<={expected_h}")));
            assert!(dual_transcode.contains("[ext=webm]"));

            opts.bitrate = YtdlpBitrate::Copy;
            let dual_copy = build_dual_video_format(&opts);
            assert!(dual_copy.contains(&format!("height<={expected_h}")));
            assert!(dual_copy.contains("[vcodec^=avc1]"));
        }

        // Best preset
        opts.quality = YtdlpQuality::Best;
        opts.bitrate = YtdlpBitrate::B2000k;
        assert_eq!(build_single_format(&opts), "b[ext=mp4]/b");
        assert_eq!(
            build_dual_video_format(&opts),
            "bv*[ext=webm]/bv*[ext=mp4]/bv*/b"
        );
        assert_eq!(
            build_dual_audio_format(&opts),
            "ba[ext=webm]/ba[ext=m4a]/ba"
        );

        opts.bitrate = YtdlpBitrate::Copy;
        assert_eq!(
            build_dual_video_format(&opts),
            "bv*[vcodec^=avc1][protocol^=m3u8]/bv*[vcodec^=avc1]/b[vcodec^=avc1]/b"
        );
        assert_eq!(
            build_dual_audio_format(&opts),
            "ba[acodec^=mp4a][protocol^=m3u8]/ba[acodec^=mp4a]/ba[ext=m4a]/ba"
        );

        // Custom format overrides presets when non-empty, falls back when blank
        opts.quality = YtdlpQuality::Custom;
        opts.custom_format = Some("  248+251/best  ".to_string());
        assert_eq!(build_single_format(&opts), "248+251/best");
        assert_eq!(build_dual_video_format(&opts), "248+251/best");

        opts.custom_format = Some("   ".to_string());
        assert_eq!(build_single_format(&opts), "b[ext=mp4]/b");
    }

    #[test]
    fn ytdlp_pipe_mode_arg_builders_include_proxy_start_time_and_double_dash() {
        let mut opts = sample_ytdlp_opts("https://example.com/live", Some("-4 --geo-bypass"));
        opts.start_time = Some("01:23".to_string());
        opts.proxy_url = Some("socks5h://127.0.0.1:1080".to_string());

        // Single-pipe
        let sp_args = build_ytdlp_single_pipe_args(&opts, "b[height<=720]/b").unwrap();
        assert!(sp_args.windows(2).any(|w| w == ["-f", "b[height<=720]/b"]));
        assert!(sp_args
            .windows(2)
            .any(|w| w == ["--download-sections", "*01:23-inf"]));
        assert!(sp_args
            .windows(2)
            .any(|w| w == ["--proxy", "socks5h://127.0.0.1:1080"]));
        assert!(sp_args.iter().any(|a| a == "--geo-bypass"));
        assert_eq!(
            &sp_args[sp_args.len() - 4..],
            &["-o", "-", "--", "https://example.com/live"]
        );

        // Dual-pipe loaded-info args
        let dp_args =
            build_ytdlp_loaded_info_pipe_args(&opts, "/dev/shm/.ytdlp-info.json", "bv*").unwrap();
        assert!(dp_args
            .windows(2)
            .any(|w| w == ["--load-info-json", "/dev/shm/.ytdlp-info.json"]));
        assert!(dp_args.windows(2).any(|w| w == ["-f", "bv*"]));
        assert!(dp_args
            .windows(2)
            .any(|w| w == ["--download-sections", "*01:23-inf"]));
        assert!(dp_args
            .windows(2)
            .any(|w| w == ["--proxy", "socks5h://127.0.0.1:1080"]));
        assert_eq!(&dp_args[dp_args.len() - 2..], &["-o", "-"]);

        // Direct-URL FFmpeg args with start_time + transcode bitrate
        opts.bitrate = YtdlpBitrate::B3500k;
        let (ff_args, _) = build_ffmpeg_direct_url_args_and_env(
            &opts,
            "https://cdn.example.com/video.mp4",
            None,
            Path::new("/dev/shm/test-hls"),
            Path::new("/dev/shm/test-hls/.streampeer.keyinfo"),
            10,
            12,
        );
        assert!(ff_args.windows(2).any(|w| w == ["-ss", "01:23"]));
        assert!(ff_args.windows(2).any(|w| w == ["-b:v", "3500k"]));
        assert!(ff_args.windows(2).any(|w| w == ["-bufsize", "7000k"]));
        assert!(ff_args.windows(2).any(|w| w == ["-map_metadata", "-1"]));
    }

    #[test]
    fn ytdlp_bitrate_rate_and_bufsize_mappings() {
        assert_eq!(YtdlpBitrate::Copy.ffmpeg_rate_and_bufsize(), None);
        assert_eq!(
            YtdlpBitrate::B1000k.ffmpeg_rate_and_bufsize(),
            Some(("1000k", "2000k"))
        );
        assert_eq!(
            YtdlpBitrate::B2000k.ffmpeg_rate_and_bufsize(),
            Some(("2000k", "4000k"))
        );
        assert_eq!(
            YtdlpBitrate::B3500k.ffmpeg_rate_and_bufsize(),
            Some(("3500k", "7000k"))
        );
        assert_eq!(
            YtdlpBitrate::B5000k.ffmpeg_rate_and_bufsize(),
            Some(("5000k", "10000k"))
        );
        assert_eq!(
            YtdlpBitrate::B8000k.ffmpeg_rate_and_bufsize(),
            Some(("8000k", "16000k"))
        );
    }
}
