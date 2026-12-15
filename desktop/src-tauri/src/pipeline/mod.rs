pub mod binaries;
pub mod ffmpeg;
pub mod ramdisk;
pub mod tunnel;
pub mod ytdlp;

use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

use regex::Regex;
use serde::Serialize;
use tokio::sync::watch;

pub use binaries::{binary_exists, resolve_binary};
pub use ffmpeg::{
    spawn_rtmp_ffmpeg, spawn_rtmp_rearm_loop, spawn_screencast_ffmpeg, ScreencastSpawn,
};
pub use ramdisk::{
    cleanup_hls_dir, default_ram_disk_dir, is_ram_backed_dir, mount_macos_ram_disk,
    parse_hdiutil_device, prepare_hls_dir, unmount_macos_ram_disk, LOCAL_KEY_URI,
    MACOS_RAM_MOUNT_ROOT, MACOS_RAM_VOLUME_NAME,
};
pub use tunnel::start_cloudflared_tunnel;
pub use ytdlp::{
    parse_and_validate_ytdlp_extra_args, spawn_ytdlp_pipeline, validate_ytdlp_url, YtdlpBitrate,
    YtdlpOptions, YtdlpPipeMode, YtdlpQuality,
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

pub(crate) fn set_owner_only_perms(path: &Path, is_dir: bool) -> Result<(), String> {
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

pub(crate) fn create_owner_only_dir(dir: &Path) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn redact_log_urls_scrubs_credentials_and_query_tokens() {
        let line = "Opening https://cdn.example.com/video.mp4?token=secret123&sig=abc and rtmp://admin:hunter2@127.0.0.1:1935/live/stream";
        let redacted = redact_log_urls(line);
        assert!(!redacted.contains("secret123"));
        assert!(!redacted.contains("hunter2"));
        assert!(redacted.contains("https://cdn.example.com/video.mp4?<redacted>"));
        assert!(redacted.contains("rtmp://***@127.0.0.1:1935/live/stream"));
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
}
