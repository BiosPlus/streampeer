use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
    time::Duration,
};

use regex::Regex;
use serde::Serialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    sync::{mpsc, watch},
    task::JoinHandle,
};

/// Lightweight cooperative cancellation token backed by `tokio::sync::watch`.
#[derive(Clone)]
pub struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        let _ = rx.wait_for(|&v| v).await;
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

pub const LOCAL_KEY_URI: &str = "streampeer://local";
const KEY_FILE_NAME: &str = ".streampeer.key";
const KEYINFO_FILE_NAME: &str = ".streampeer.keyinfo";

pub const MACOS_RAM_VOLUME_NAME: &str = "StreamPeerRAM";
pub const MACOS_RAM_MOUNT_ROOT: &str = "/Volumes/StreamPeerRAM";
#[cfg(target_os = "macos")]
const MACOS_RAM_SECTORS: &str = "ram://524288"; // 256 MiB (524288 * 512 bytes)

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
    #[cfg(target_os = "macos")]
    {
        PathBuf::from(MACOS_RAM_MOUNT_ROOT).join("streampeer-desktop")
    }
    #[cfg(not(target_os = "macos"))]
    {
        if Path::new("/dev/shm").exists() {
            PathBuf::from("/dev/shm/streampeer-desktop")
        } else {
            std::env::temp_dir().join("streampeer-desktop")
        }
    }
}

/// Returns true when `dir` is located on Linux tmpfs `/dev/shm` or the mounted
/// macOS RAM disk volume (`/Volumes/StreamPeerRAM`).
pub fn is_ram_backed_dir(dir: &Path) -> bool {
    dir.starts_with("/dev/shm") || dir.starts_with(MACOS_RAM_MOUNT_ROOT)
}

/// Extracts the `/dev/diskN` device identifier from `hdiutil attach -nomount` output.
pub fn parse_hdiutil_device(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("/dev/disk"))
        .and_then(|line| line.split_whitespace().next())
        .map(str::to_string)
}

/// Mounts a 256 MiB RAM disk on macOS at `/Volumes/StreamPeerRAM` via `hdiutil`
/// and `diskutil`, returning `(hls_dir, Some(device_path))`.
///
/// On non-macOS platforms this is a no-op returning `(default_ram_disk_dir(), None)`.
#[cfg(target_os = "macos")]
pub fn mount_macos_ram_disk() -> Result<(PathBuf, Option<String>), String> {
    let mount_root = Path::new(MACOS_RAM_MOUNT_ROOT);
    let hls_dir = mount_root.join("streampeer-desktop");
    if mount_root.exists() {
        return Ok((hls_dir, Some(MACOS_RAM_MOUNT_ROOT.to_string())));
    }

    let attach = std::process::Command::new("hdiutil")
        .args(["attach", "-nomount", MACOS_RAM_SECTORS])
        .output()
        .map_err(|e| format!("hdiutil attach failed: {e}"))?;

    if !attach.status.success() {
        let stderr = String::from_utf8_lossy(&attach.stderr);
        return Err(format!(
            "hdiutil attach exited {}: {}",
            attach.status,
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8_lossy(&attach.stdout);
    let device = parse_hdiutil_device(&stdout)
        .ok_or_else(|| format!("unexpected hdiutil output: {}", stdout.trim()))?;

    let erase_apfs = std::process::Command::new("diskutil")
        .args(["erasevolume", "APFS", MACOS_RAM_VOLUME_NAME, &device])
        .output();

    let formatted = match erase_apfs {
        Ok(out) if out.status.success() => true,
        _ => {
            // Fallback to HFS+ if APFS erasevolume is unavailable on the host
            match std::process::Command::new("diskutil")
                .args(["erasevolume", "HFS+", MACOS_RAM_VOLUME_NAME, &device])
                .output()
            {
                Ok(out) if out.status.success() => true,
                Ok(out) => {
                    let _ = std::process::Command::new("hdiutil")
                        .args(["detach", "-force", &device])
                        .status();
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    return Err(format!(
                        "diskutil erasevolume failed ({}): {}",
                        out.status,
                        stderr.trim()
                    ));
                }
                Err(e) => {
                    let _ = std::process::Command::new("hdiutil")
                        .args(["detach", "-force", &device])
                        .status();
                    return Err(format!("diskutil erasevolume failed: {e}"));
                }
            }
        }
    };

    if !formatted || !mount_root.exists() {
        let _ = std::process::Command::new("hdiutil")
            .args(["detach", "-force", &device])
            .status();
        return Err(format!(
            "RAM disk formatted on {device} but {MACOS_RAM_MOUNT_ROOT} was not mounted"
        ));
    }

    Ok((hls_dir, Some(device)))
}

#[cfg(not(target_os = "macos"))]
pub fn mount_macos_ram_disk() -> Result<(PathBuf, Option<String>), String> {
    Ok((default_ram_disk_dir(), None))
}

/// Detaches the macOS RAM disk device or `/Volumes/StreamPeerRAM` mount point.
/// No-op on non-macOS platforms.
#[cfg(target_os = "macos")]
pub fn unmount_macos_ram_disk(device_or_mount: Option<&str>) {
    let target = match device_or_mount {
        Some(t) if !t.trim().is_empty() => t,
        _ => {
            if !Path::new(MACOS_RAM_MOUNT_ROOT).exists() {
                return;
            }
            MACOS_RAM_MOUNT_ROOT
        }
    };
    let _ = std::process::Command::new("hdiutil")
        .args(["detach", "-force", target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(target_os = "macos"))]
pub fn unmount_macos_ram_disk(_device_or_mount: Option<&str>) {}

fn set_owner_only_perms(path: &Path, is_dir: bool) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if is_dir { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("set permissions {:o} on {}: {e}", mode, path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, is_dir);
    }
    Ok(())
}

fn create_owner_only_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    }
    set_owner_only_perms(dir, true)
}

/// Atomically creates a secret file with `0o600` permissions on Unix (`O_CREAT | O_EXCL`)
/// so the file is never readable with default `0o644` umask permissions (no TOCTOU window).
pub fn write_secret_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;

        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(content)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

/// Overwrites an existing secret file with zeros (without recreating missing files) and deletes it.
pub fn wipe_secret_file(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.is_file() {
            if let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(path) {
                use std::io::Write;
                let zeros = vec![0u8; meta.len().min(65536) as usize];
                let _ = file.write_all(&zeros);
                let _ = file.flush();
            }
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Redacts credentials and query/token parameters from any URLs in log strings
/// so raw `yt-dlp` resolved CDN URLs or RTMP auth secrets never leak into logs.
pub fn redact_log_urls(input: &str) -> String {
    static URL_REGEX: OnceLock<Regex> = OnceLock::new();
    let re = URL_REGEX
        .get_or_init(|| Regex::new(r#"(?i)\b(https?|rtmps?|socks5h?)://[^\s'"<>]+"#).unwrap());
    re.replace_all(input, |caps: &regex::Captures<'_>| {
        let raw = &caps[0];
        let no_creds = crate::vpn::redact_secret_url(raw);
        if let Some(q_idx) = no_creds.find('?') {
            format!("{}?<redacted>", &no_creds[..q_idx])
        } else {
            no_creds
        }
    })
    .into_owned()
}

pub fn prepare_hls_dir(hls_dir: &Path, hls_media_key: &[u8; 16]) -> Result<PathBuf, String> {
    create_owner_only_dir(hls_dir)?;
    clean_dir_contents(hls_dir)?;

    let key_path = hls_dir.join(KEY_FILE_NAME);
    write_secret_file(&key_path, hls_media_key).map_err(|e| format!("write aes-128 key: {e}"))?;

    let keyinfo_path = hls_dir.join(KEYINFO_FILE_NAME);
    let content = format!("{LOCAL_KEY_URI}\n{}\n", key_path.display());
    write_secret_file(&keyinfo_path, content.as_bytes())
        .map_err(|e| format!("write key_info: {e}"))?;

    Ok(keyinfo_path)
}

pub fn cleanup_hls_dir(hls_dir: &Path) {
    let key_path = hls_dir.join(KEY_FILE_NAME);
    wipe_secret_file(&key_path);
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

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn target_triple_suffixes() -> &'static [&'static str] {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "linux") => &["x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl"],
        ("aarch64", "linux") => &["aarch64-unknown-linux-gnu", "aarch64-unknown-linux-musl"],
        ("x86_64", "macos") => &["x86_64-apple-darwin"],
        ("aarch64", "macos") => &["aarch64-apple-darwin"],
        ("x86_64", "windows") => &["x86_64-pc-windows-msvc"],
        _ => &[],
    }
}

fn find_binary_in_dirs(
    name: &str,
    exe_dir: Option<&Path>,
    home_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    extra_dirs: &[&Path],
) -> Option<PathBuf> {
    // 1. Bundled sidecar next to the executable (including .app/Contents/MacOS/):
    //    - <exe_dir>/bin/<name>
    //    - <exe_dir>/<name>-<target-triple>
    //    - <exe_dir>/<name>
    if let Some(dir) = exe_dir {
        let bin_sub = dir.join("bin").join(name);
        if is_executable_file(&bin_sub) {
            return Some(bin_sub);
        }
        for triple in target_triple_suffixes() {
            let suffixed = dir.join(format!("{name}-{triple}"));
            if is_executable_file(&suffixed) {
                return Some(suffixed);
            }
        }
        let sibling = dir.join(name);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }

    // 2. User-local ~/.local/bin/<name>
    if let Some(home) = home_dir {
        let local_bin = home.join(".local").join("bin").join(name);
        if is_executable_file(&local_bin) {
            return Some(local_bin);
        }
    }

    // 3. System PATH
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    // 4. Platform-specific fallback directories (e.g. macOS Homebrew paths
    //    when launched from Finder/Dock with a minimal default PATH).
    for dir in extra_dirs {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

fn platform_extra_bin_dirs() -> &'static [&'static Path] {
    #[cfg(target_os = "macos")]
    {
        &[
            // Apple Silicon Homebrew
            Path::new("/opt/homebrew/bin"),
            // Intel Homebrew / local installs
            Path::new("/usr/local/bin"),
        ]
    }
    #[cfg(not(target_os = "macos"))]
    {
        &[]
    }
}

/// Resolves an external runtime binary (`ffmpeg`, `cloudflared`, `yt-dlp`,
/// `openvpn`, `wg-quick`) by checking:
/// 1. Bundled sidecar next to the executable (`exe_dir/bin/<name>`,
///    `exe_dir/<name>-<triple>`, or `exe_dir/<name>`, including `.app/Contents/MacOS/`)
/// 2. User-local `~/.local/bin/<name>`
/// 3. System `PATH`
/// 4. On macOS: Homebrew paths (`/opt/homebrew/bin`, `/usr/local/bin`)
///
/// Falls back to `PathBuf::from(name)` when not found so callers still receive
/// standard OS spawn diagnostics.
pub fn resolve_binary(name: &str) -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let path_env = std::env::var_os("PATH");

    find_binary_in_dirs(
        name,
        exe_dir.as_deref(),
        home_dir.as_deref(),
        path_env.as_deref(),
        platform_extra_bin_dirs(),
    )
    .unwrap_or_else(|| PathBuf::from(name))
}

pub fn binary_exists(name: &str) -> bool {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let path_env = std::env::var_os("PATH");

    find_binary_in_dirs(
        name,
        exe_dir.as_deref(),
        home_dir.as_deref(),
        path_env.as_deref(),
        platform_extra_bin_dirs(),
    )
    .is_some()
}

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

#[derive(Debug, Clone)]
pub struct YtdlpOptions {
    pub url: String,
    pub start_time: Option<String>,
    pub quality: String, // "360p" | "480p" | "720p" | "1080p" | "1440p" | "best" | "custom"
    pub custom_format: Option<String>,
    pub pipe_mode: String, // "dual-pipe" | "single-pipe" | "direct-url"
    pub bitrate: String,   // "copy" | "1000k" | "2000k" | "3500k" | "5000k" | "8000k"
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

fn quality_max_height(quality: &str) -> Option<u32> {
    match quality {
        "360p" => Some(360),
        "480p" => Some(480),
        "720p" => Some(720),
        "1080p" => Some(1080),
        "1440p" => Some(1440),
        _ => None,
    }
}

fn build_single_format(opts: &YtdlpOptions) -> String {
    if opts.quality == "custom" {
        if let Some(f) = opts
            .custom_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return f.to_string();
        }
    }
    if let Some(h) = quality_max_height(&opts.quality) {
        format!("b[height<={h}][ext=mp4]/b[height<={h}]/b")
    } else {
        "b[ext=mp4]/b".to_string()
    }
}

fn build_dual_video_format(opts: &YtdlpOptions) -> String {
    if opts.quality == "custom" {
        if let Some(f) = opts
            .custom_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return f.to_string();
        }
    }
    let is_copy = opts.bitrate == "copy";
    if let Some(h) = quality_max_height(&opts.quality) {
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
    if opts.bitrate == "copy" {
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

fn build_ytdlp_info_args(opts: &YtdlpOptions) -> Result<Vec<String>, String> {
    let url = validate_ytdlp_url(&opts.url)?;
    let mut args: Vec<String> = vec!["-J".into(), "--no-playlist".into(), "--no-warnings".into()];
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

fn append_ffmpeg_encode_args(args: &mut Vec<String>, bitrate: &str, segment_time: u32) {
    if bitrate == "copy" {
        args.extend(["-c".into(), "copy".into()]);
        return;
    }

    let rate = match bitrate {
        "1000k" | "2000k" | "3500k" | "5000k" | "8000k" => bitrate,
        _ => "2000k",
    };
    let bufsize = match rate {
        "1000k" => "2000k",
        "2000k" => "4000k",
        "3500k" => "7000k",
        "5000k" => "10000k",
        "8000k" => "16000k",
        _ => "4000k",
    };
    let keyframe_sec = (segment_time / 2).max(2);

    args.extend([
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
        rate.into(),
        "-maxrate".into(),
        rate.into(),
        "-bufsize".into(),
        bufsize.into(),
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{keyframe_sec})"),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
    ]);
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
    append_ffmpeg_encode_args(&mut ff_args, &opts.bitrate, segment_time);
    ff_args.extend(common_hls_output_args(
        hls_dir,
        keyinfo_path,
        segment_time,
        list_size,
    ));
    (ff_args, ff_envs)
}

/// Spawns a `yt-dlp` -> `ffmpeg` pipeline according to `opts.pipe_mode`:
/// - `"dual-pipe"`: two parallel `yt-dlp -o -` streams (video + audio) bridged over ephemeral
///   loopback TCP sockets into `ffmpeg` for true 720p/1080p/1440p/4K DASH playback with zero 403s.
/// - `"single-pipe"`: single `yt-dlp -o -` piped directly to `ffmpeg -re -i pipe:0`.
/// - `"direct-url"`: resolves URL via `yt-dlp -g` and passes it straight to `ffmpeg -i <url>`
///   (forwarding HTTP/HTTPS proxies to FFmpeg, or falling back to `single-pipe` for SOCKS5 so
///   FFmpeg never bypasses the proxy).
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
    let direct_proxy_plan = if opts.pipe_mode == "direct-url" {
        Some(plan_direct_url_proxy(opts.proxy_url.as_deref()))
    } else {
        None
    };
    let effective_mode = match &direct_proxy_plan {
        Some(DirectUrlProxyPlan::FallbackToSinglePipe(reason)) => {
            let _ = log_tx.send(LogEvent::now("yt-dlp", "warn", reason.clone()));
            "single-pipe"
        }
        _ => opts.pipe_mode.as_str(),
    };

    let mut tasks: Vec<JoinHandle<()>> = Vec::new();

    match effective_mode {
        "direct-url" => {
            let fmt = build_single_format(opts);
            let ytdlp_args = build_ytdlp_direct_url_args(opts, &fmt)?;
            let _ = log_tx.send(LogEvent::now(
                "yt-dlp",
                "info",
                format!(
                    "Resolving direct URL (-f {fmt}) for {}…",
                    redact_log_urls(&sanitized_url)
                ),
            ));

            let output = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled while resolving direct URL".to_string()),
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

            let _ = log_tx.send(LogEvent::now(
                "yt-dlp",
                "info",
                "Resolved direct URL — starting FFmpeg.",
            ));

            let http_proxy = match &direct_proxy_plan {
                Some(DirectUrlProxyPlan::HttpProxy(p)) => Some(p.as_str()),
                _ => None,
            };
            let (ff_args, ff_envs) = build_ffmpeg_direct_url_args_and_env(
                opts,
                resolved_url,
                http_proxy,
                hls_dir,
                keyinfo_path,
                segment_time,
                list_size,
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

            if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, log_tx, cancel) {
                tasks.push(h);
            }
            Ok((Vec::new(), ffmpeg_child, tasks))
        }
        "dual-pipe" => {
            let _ = log_tx.send(LogEvent::now(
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
                extract_ytdlp_info_json(opts, hls_dir, &log_tx, &cancel).await?;
            let info_path_str = info_path.display().to_string();

            if !has_separate_streams {
                let fmt = build_single_format(opts);
                let _ = log_tx.send(LogEvent::now(
                    "yt-dlp",
                    "info",
                    format!(
                        "Source has no separate DASH audio/video tracks — using Single-Pipe (-f {fmt})."
                    ),
                ));
                let mut ytdlp_args =
                    vec!["--load-info-json".into(), info_path_str, "-f".into(), fmt];
                append_ytdlp_common_args(&mut ytdlp_args, opts)?;
                ytdlp_args.extend(["-o".into(), "-".into()]);

                let mut ytdlp_child = Command::new(resolve_binary("yt-dlp"))
                    .args(&ytdlp_args)
                    .current_dir(hls_dir)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("spawn yt-dlp: {e}"))?;

                let mut ytdlp_stdout = ytdlp_child
                    .stdout
                    .take()
                    .ok_or_else(|| "yt-dlp stdout unavailable".to_string())?;
                if let Some(h) = spawn_ytdlp_stderr_logger(
                    &mut ytdlp_child,
                    "yt-dlp",
                    log_tx.clone(),
                    cancel.clone(),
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
                append_ffmpeg_encode_args(&mut ff_args, &opts.bitrate, segment_time);
                ff_args.extend(common_hls_output_args(
                    hls_dir,
                    keyinfo_path,
                    segment_time,
                    list_size,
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
                if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, log_tx, cancel.clone()) {
                    tasks.push(h);
                }

                tasks.push(tokio::spawn(async move {
                    tokio::select! {
                        _ = cancel.cancelled() => {}
                        _ = tokio::io::copy(&mut ytdlp_stdout, &mut ffmpeg_stdin) => {}
                    }
                    let _ = ffmpeg_stdin.shutdown().await;
                }));

                return Ok((vec![ytdlp_child], ffmpeg_child, tasks));
            }

            let vid_fmt = build_dual_video_format(opts);
            let aud_fmt = build_dual_audio_format(opts);

            let _ = log_tx.send(LogEvent::now(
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

            let mut vid_args = vec![
                "--load-info-json".into(),
                info_path_str.clone(),
                "-f".into(),
                vid_fmt,
            ];
            append_ytdlp_common_args(&mut vid_args, opts)?;
            vid_args.extend(["-o".into(), "-".into()]);

            let mut aud_args = vec![
                "--load-info-json".into(),
                info_path_str,
                "-f".into(),
                aud_fmt,
            ];
            append_ytdlp_common_args(&mut aud_args, opts)?;
            aud_args.extend(["-o".into(), "-".into()]);

            let mut vid_child = Command::new(resolve_binary("yt-dlp"))
                .args(&vid_args)
                .current_dir(hls_dir)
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
            if let Some(h) =
                spawn_ytdlp_stderr_logger(&mut vid_child, "yt-dlp", log_tx.clone(), cancel.clone())
            {
                tasks.push(h);
            }

            let mut aud_child = match Command::new(resolve_binary("yt-dlp"))
                .args(&aud_args)
                .current_dir(hls_dir)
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
            if let Some(h) =
                spawn_ytdlp_stderr_logger(&mut aud_child, "yt-dlp", log_tx.clone(), cancel.clone())
            {
                tasks.push(h);
            }

            tasks.push(spawn_tcp_pipe_bridge(
                vid_listener,
                vid_stdout,
                cancel.clone(),
            ));
            tasks.push(spawn_tcp_pipe_bridge(
                aud_listener,
                aud_stdout,
                cancel.clone(),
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
            append_ffmpeg_encode_args(&mut ff_args, &opts.bitrate, segment_time);
            ff_args.extend(common_hls_output_args(
                hls_dir,
                keyinfo_path,
                segment_time,
                list_size,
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

            if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, log_tx, cancel) {
                tasks.push(h);
            }
            Ok((vec![vid_child, aud_child], ffmpeg_child, tasks))
        }
        _ => {
            // "single-pipe" (default fallback)
            let fmt = build_single_format(opts);
            let ytdlp_args = build_ytdlp_single_pipe_args(opts, &fmt)?;

            let _ = log_tx.send(LogEvent::now(
                "yt-dlp",
                "info",
                format!(
                    "Starting Single-Pipe ({}, -f {fmt}, bitrate: {}) for {}…",
                    opts.quality,
                    opts.bitrate,
                    redact_log_urls(&sanitized_url)
                ),
            ));

            let mut ytdlp_child = Command::new(resolve_binary("yt-dlp"))
                .args(&ytdlp_args)
                .current_dir(hls_dir)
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
                log_tx.clone(),
                cancel.clone(),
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
            append_ffmpeg_encode_args(&mut ff_args, &opts.bitrate, segment_time);
            ff_args.extend(common_hls_output_args(
                hls_dir,
                keyinfo_path,
                segment_time,
                list_size,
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
            if let Some(h) = spawn_stderr_logger(&mut ffmpeg_child, log_tx, cancel.clone()) {
                tasks.push(h);
            }

            tasks.push(tokio::spawn(async move {
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = tokio::io::copy(&mut ytdlp_stdout, &mut ffmpeg_stdin) => {}
                }
                let _ = ffmpeg_stdin.shutdown().await;
            }));

            Ok((vec![ytdlp_child], ffmpeg_child, tasks))
        }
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

fn common_hls_output_args(
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
) -> Vec<String> {
    vec![
        "-map_metadata".into(),
        "-1".into(),
        "-fflags".into(),
        "+bitexact".into(),
        "-metadata".into(),
        "service_provider=".into(),
        "-metadata".into(),
        "service_name=".into(),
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

fn spawn_stderr_logger(
    child: &mut Child,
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
                if !line.trim().is_empty() {
                    let _ = log_tx.send(LogEvent::now("ffmpeg", "warn", redact_log_urls(&line)));
                }
            }
        })
    })
}

/// Spawns FFmpeg in local RTMP listen mode (`-c copy`).
pub fn spawn_rtmp_ffmpeg(
    rtmp_listen_url: &str,
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
) -> Result<(Child, Option<JoinHandle<()>>), String> {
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

    let mut child = Command::new(resolve_binary("ffmpeg"))
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn ffmpeg rtmp listener: {e}"))?;

    let stderr_task = spawn_stderr_logger(&mut child, log_tx, cancel);
    Ok((child, stderr_task))
}

/// Supervises the FFmpeg RTMP listener (`-listen 1`) in a cancellable auto-rearm loop,
/// matching `host/internal/rtmp/remuxer.go`: when OBS disconnects and FFmpeg exits before
/// `cancel` is signalled, waits briefly (500 ms) and re-arms FFmpeg so OBS can reconnect
/// without restarting the broadcast session.
#[allow(clippy::too_many_arguments)]
pub fn spawn_rtmp_rearm_loop(
    initial_child: Child,
    initial_stderr: Option<JoinHandle<()>>,
    rtmp_listen_url: String,
    hls_dir: PathBuf,
    keyinfo_path: PathBuf,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        run_rtmp_rearm_loop_with(
            Some((initial_child, initial_stderr)),
            Duration::from_millis(500),
            log_tx,
            cancel,
            move |ltx, tok| {
                spawn_rtmp_ffmpeg(
                    &rtmp_listen_url,
                    &hls_dir,
                    &keyinfo_path,
                    segment_time,
                    list_size,
                    ltx.clone(),
                    tok.clone(),
                )
            },
        )
        .await;
    })
}

async fn run_rtmp_rearm_loop_with<F>(
    mut current: Option<(Child, Option<JoinHandle<()>>)>,
    rearm_delay: Duration,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
    mut spawn_fn: F,
) where
    F: FnMut(
        &mpsc::UnboundedSender<LogEvent>,
        &CancelToken,
    ) -> Result<(Child, Option<JoinHandle<()>>), String>,
{
    loop {
        if cancel.is_cancelled() {
            if let Some((mut child, stderr_handle)) = current.take() {
                let _ = child.kill().await;
                let _ = child.wait().await;
                if let Some(h) = stderr_handle {
                    h.abort();
                    let _ = h.await;
                }
            }
            return;
        }

        if let Some((mut child, mut stderr_handle)) = current.take() {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    if let Some(h) = stderr_handle.take() {
                        h.abort();
                        let _ = h.await;
                    }
                    return;
                }
                res = child.wait() => {
                    if let Some(h) = stderr_handle.take() {
                        let _ = h.await;
                    }
                    if cancel.is_cancelled() {
                        return;
                    }
                    match res {
                        Ok(status) if status.success() => {
                            let _ = log_tx.send(LogEvent::now(
                                "ffmpeg",
                                "info",
                                format!(
                                    "RTMP stream ended cleanly — re-arming listener in {}ms…",
                                    rearm_delay.as_millis()
                                ),
                            ));
                        }
                        Ok(status) => {
                            let _ = log_tx.send(LogEvent::now(
                                "ffmpeg",
                                "warn",
                                format!(
                                    "RTMP ffmpeg exited ({status}) — re-arming listener in {}ms…",
                                    rearm_delay.as_millis()
                                ),
                            ));
                        }
                        Err(e) => {
                            let _ = log_tx.send(LogEvent::now(
                                "ffmpeg",
                                "warn",
                                format!(
                                    "RTMP ffmpeg wait failed ({e}) — re-arming listener in {}ms…",
                                    rearm_delay.as_millis()
                                ),
                            ));
                        }
                    }
                }
            }

            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(rearm_delay) => {}
            }
        }

        match spawn_fn(&log_tx, &cancel) {
            Ok((next_child, next_stderr)) => {
                current = Some((next_child, next_stderr));
                let _ = log_tx.send(LogEvent::now(
                    "host",
                    "info",
                    "RTMP listener re-armed — ready for OBS reconnect.",
                ));
            }
            Err(e) => {
                let _ = log_tx.send(LogEvent::now(
                    "ffmpeg",
                    "error",
                    format!("Failed to re-arm RTMP ffmpeg ({e}); retrying in 1s…"),
                ));
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            }
        }
    }
}

pub type ScreencastSpawn = (Child, mpsc::Sender<Vec<u8>>, Vec<JoinHandle<()>>);

/// Spawns FFmpeg reading MediaRecorder WebM/H.264 bytes from stdin (`pipe:0`)
/// fed by the WebView's `getDisplayMedia` screencast WebSocket.
pub fn spawn_screencast_ffmpeg(
    hls_dir: &Path,
    keyinfo_path: &Path,
    segment_time: u32,
    list_size: u32,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
) -> Result<ScreencastSpawn, String> {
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

    let mut child = Command::new(resolve_binary("ffmpeg"))
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("spawn ffmpeg screencast pipeline: {e}"))?;

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.start_kill();
        return Err("ffmpeg stdin unavailable".to_string());
    };
    let mut tasks = Vec::new();
    if let Some(h) = spawn_stderr_logger(&mut child, log_tx, cancel.clone()) {
        tasks.push(h);
    }

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let cancel_writer = cancel;
    tasks.push(tokio::spawn(async move {
        loop {
            let chunk = tokio::select! {
                _ = cancel_writer.cancelled() => break,
                maybe = rx.recv() => match maybe {
                    Some(c) => c,
                    None => break,
                }
            };
            let write_res = tokio::select! {
                _ = cancel_writer.cancelled() => break,
                res = stdin.write_all(&chunk) => res,
            };
            if write_res.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    }));

    Ok((child, tx, tasks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_output_args_strip_metadata_and_set_bitexact() {
        let args = common_hls_output_args(
            Path::new("/dev/shm/test-hls"),
            Path::new("/dev/shm/test-hls/.streampeer.keyinfo"),
            4,
            12,
        );
        assert!(args.windows(2).any(|w| w == ["-map_metadata", "-1"]));
        assert!(args.windows(2).any(|w| w == ["-fflags", "+bitexact"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["-metadata", "service_provider="]));
        assert!(args.windows(2).any(|w| w == ["-metadata", "service_name="]));
    }

    #[test]
    fn redact_log_urls_scrubs_credentials_and_query_tokens() {
        let line = "Opening https://cdn.example.com/video.mp4?token=secret123&sig=abc and rtmp://admin:hunter2@127.0.0.1:1935/live/stream";
        let redacted = redact_log_urls(line);
        assert!(!redacted.contains("secret123"));
        assert!(!redacted.contains("hunter2"));
        assert!(redacted.contains("https://cdn.example.com/video.mp4?<redacted>"));
        assert!(redacted.contains("rtmp://***@127.0.0.1:1935/live/stream"));
    }

    #[cfg(unix)]
    #[test]
    fn prepare_hls_dir_sets_strict_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("streampeer-perm-test-{}", std::process::id()));
        let key = [0x42u8; 16];
        let keyinfo = prepare_hls_dir(&dir, &key).unwrap();
        let key_path = dir.join(KEY_FILE_NAME);

        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let key_mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        let info_mode = std::fs::metadata(&keyinfo).unwrap().permissions().mode() & 0o777;

        assert_eq!(dir_mode, 0o700);
        assert_eq!(key_mode, 0o600);
        assert_eq!(info_mode, 0o600);

        cleanup_hls_dir(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_binary_prefers_bundled_then_local_then_path() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "streampeer-bin-resolve-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let exe_dir = root.join("app");
        let bundled_bin = exe_dir.join("bin").join("ffmpeg");
        let home_dir = root.join("home");
        let local_bin = home_dir.join(".local").join("bin").join("ffmpeg");
        let sys_dir = root.join("sysbin");
        let sys_bin = sys_dir.join("ffmpeg");
        let brew_arm_dir = root.join("opt/homebrew/bin");
        let brew_arm_bin = brew_arm_dir.join("ffmpeg");
        let brew_intel_dir = root.join("usr/local/bin");
        let brew_intel_bin = brew_intel_dir.join("ffmpeg");

        for p in [
            &bundled_bin,
            &local_bin,
            &sys_bin,
            &brew_arm_bin,
            &brew_intel_bin,
        ] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let extra_dirs = [brew_arm_dir.as_path(), brew_intel_dir.as_path()];

        // 1. Bundled exe_dir/bin/<name> wins over ~/.local/bin, PATH, and Homebrew
        let found = find_binary_in_dirs(
            "ffmpeg",
            Some(&exe_dir),
            Some(&home_dir),
            Some(sys_dir.as_os_str()),
            &extra_dirs,
        );
        assert_eq!(found, Some(bundled_bin.clone()));

        // 2. Removing bundled falls back to ~/.local/bin/<name>
        std::fs::remove_file(&bundled_bin).unwrap();
        let found = find_binary_in_dirs(
            "ffmpeg",
            Some(&exe_dir),
            Some(&home_dir),
            Some(sys_dir.as_os_str()),
            &extra_dirs,
        );
        assert_eq!(found, Some(local_bin.clone()));

        // 3. Removing ~/.local/bin falls back to PATH
        std::fs::remove_file(&local_bin).unwrap();
        let found = find_binary_in_dirs(
            "ffmpeg",
            Some(&exe_dir),
            Some(&home_dir),
            Some(sys_dir.as_os_str()),
            &extra_dirs,
        );
        assert_eq!(found, Some(sys_bin.clone()));

        // 4. Non-executable PATH file is ignored and falls back to Apple Silicon Homebrew
        std::fs::set_permissions(&sys_bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        let found = find_binary_in_dirs(
            "ffmpeg",
            Some(&exe_dir),
            Some(&home_dir),
            Some(sys_dir.as_os_str()),
            &extra_dirs,
        );
        assert_eq!(found, Some(brew_arm_bin.clone()));

        // 5. Removing Apple Silicon Homebrew falls back to Intel Homebrew
        std::fs::remove_file(&brew_arm_bin).unwrap();
        let found = find_binary_in_dirs(
            "ffmpeg",
            Some(&exe_dir),
            Some(&home_dir),
            Some(sys_dir.as_os_str()),
            &extra_dirs,
        );
        assert_eq!(found, Some(brew_intel_bin.clone()));

        // 6. Removing Intel Homebrew yields None
        std::fs::remove_file(&brew_intel_bin).unwrap();
        let found = find_binary_in_dirs(
            "ffmpeg",
            Some(&exe_dir),
            Some(&home_dir),
            Some(sys_dir.as_os_str()),
            &extra_dirs,
        );
        assert_eq!(found, None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_hdiutil_device_extracts_disk_path() {
        assert_eq!(
            parse_hdiutil_device("/dev/disk4          \t\n"),
            Some("/dev/disk4".to_string())
        );
        assert_eq!(
            parse_hdiutil_device("  /dev/disk7   FDisk_partition_scheme\n"),
            Some("/dev/disk7".to_string())
        );
        assert_eq!(parse_hdiutil_device("hdiutil: attach failed\n"), None);
    }

    #[test]
    fn is_ram_backed_dir_recognizes_linux_shm_and_macos_ram_volume() {
        assert!(is_ram_backed_dir(Path::new("/dev/shm/streampeer-desktop")));
        assert!(is_ram_backed_dir(Path::new(
            "/Volumes/StreamPeerRAM/streampeer-desktop"
        )));
        assert!(!is_ram_backed_dir(Path::new("/tmp/streampeer-desktop")));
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

    fn sample_ytdlp_opts(url: &str, extra_args: Option<&str>) -> YtdlpOptions {
        YtdlpOptions {
            url: url.to_string(),
            start_time: None,
            quality: "720p".to_string(),
            custom_format: None,
            pipe_mode: "single-pipe".to_string(),
            bitrate: "2000k".to_string(),
            extra_args: extra_args.map(str::to_string),
            proxy_url: None,
        }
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

    #[cfg(unix)]
    #[test]
    fn write_secret_file_creates_0600_atomically_and_overwrites() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "streampeer-secret-file-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        create_owner_only_dir(&dir).unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let secret_path = dir.join("secret.key");
        write_secret_file(&secret_path, b"first-secret").unwrap();
        let meta1 = std::fs::metadata(&secret_path).unwrap();
        assert_eq!(meta1.permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&secret_path).unwrap(), b"first-secret");

        // Even if a pre-existing 0o644 file was left behind, write_secret_file replaces it with 0o600
        std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_secret_file(&secret_path, b"rotated-secret").unwrap();
        let meta2 = std::fs::metadata(&secret_path).unwrap();
        assert_eq!(meta2.permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&secret_path).unwrap(), b"rotated-secret");

        wipe_secret_file(&secret_path);
        assert!(!secret_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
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
        opts.pipe_mode = "direct-url".to_string();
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

    #[test]
    fn redact_log_urls_reuses_compiled_regex_across_calls() {
        let first = redact_log_urls("GET https://user:pw@cdn.example.com/a.ts?exp=999&sig=xyz");
        let second = redact_log_urls(
            "Push rtmps://obs:secret@127.0.0.1:1935/live/key and socks5h://u:p@127.0.0.1:1080",
        );
        assert_eq!(first, "GET https://***@cdn.example.com/a.ts?<redacted>");
        assert_eq!(
            second,
            "Push rtmps://***@127.0.0.1:1935/live/key and socks5h://***@127.0.0.1:1080"
        );
    }

    #[tokio::test]
    async fn cancel_token_wakes_waiters_and_handles_pre_cancelled_calls() {
        let token = CancelToken::new();
        assert!(!token.is_cancelled());

        let t1 = token.clone();
        let t2 = token.clone();
        let h1 = tokio::spawn(async move {
            t1.cancelled().await;
        });
        let h2 = tokio::spawn(async move {
            t2.cancelled().await;
        });

        tokio::task::yield_now().await;
        token.cancel();
        assert!(token.is_cancelled());

        tokio::time::timeout(Duration::from_secs(2), h1)
            .await
            .expect("waiter 1 timed out")
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), h2)
            .await
            .expect("waiter 2 timed out")
            .unwrap();

        // Calling cancelled() after cancel() returns immediately
        tokio::time::timeout(Duration::from_millis(200), token.cancelled())
            .await
            .expect("post-cancel call should resolve immediately");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rtmp_rearm_loop_rearms_on_exit_and_stops_on_cancel() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let spawn_count = Arc::new(AtomicUsize::new(0));
        let rearmed_notify = Arc::new(tokio::sync::Notify::new());
        let (log_tx, _log_rx) = mpsc::unbounded_channel();
        let cancel = CancelToken::new();

        let initial = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        spawn_count.fetch_add(1, Ordering::SeqCst);

        let count_for_loop = Arc::clone(&spawn_count);
        let notify_for_loop = Arc::clone(&rearmed_notify);
        let cancel_for_loop = cancel.clone();
        let handle = tokio::spawn(async move {
            run_rtmp_rearm_loop_with(
                Some((initial, None)),
                Duration::from_millis(20),
                log_tx,
                cancel_for_loop,
                move |_ltx, _tok| {
                    let n = count_for_loop.fetch_add(1, Ordering::SeqCst) + 1;
                    let script = if n >= 3 {
                        notify_for_loop.notify_one();
                        "sleep 30"
                    } else {
                        "exit 0"
                    };
                    let child = Command::new("/bin/sh")
                        .args(["-c", script])
                        .kill_on_drop(true)
                        .spawn()
                        .map_err(|e| e.to_string())?;
                    Ok((child, None))
                },
            )
            .await;
        });

        tokio::time::timeout(Duration::from_secs(3), rearmed_notify.notified())
            .await
            .expect("RTMP loop did not re-arm 3 times");
        cancel.cancel();

        tokio::time::timeout(Duration::from_secs(3), handle)
            .await
            .expect("RTMP re-arm loop did not stop after cancel")
            .unwrap();
        assert!(spawn_count.load(Ordering::SeqCst) >= 3);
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
}
