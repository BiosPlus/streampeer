use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
};

use super::{
    binaries::resolve_binary, redact_log_urls, ytdlp::YtdlpBitrate, CancelToken, LogEvent,
};

pub type ScreencastSpawn = (Child, mpsc::Sender<Vec<u8>>, Vec<JoinHandle<()>>);

pub(crate) fn append_ffmpeg_encode_args(
    args: &mut Vec<String>,
    bitrate: YtdlpBitrate,
    segment_time: u32,
) {
    let Some((rate, bufsize)) = bitrate.ffmpeg_rate_and_bufsize() else {
        args.extend(["-c".into(), "copy".into()]);
        return;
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

pub(crate) fn common_hls_output_args(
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

pub(crate) fn spawn_stderr_logger(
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
    use std::sync::Arc;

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
        assert!(args.windows(2).any(|w| w == ["-f", "hls"]));
        assert!(args.windows(2).any(|w| w == ["-hls_time", "4"]));
        assert!(args.windows(2).any(|w| w == ["-hls_list_size", "12"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["-hls_flags", "delete_segments+independent_segments"]));
        assert!(args.windows(2).any(|w| w
            == [
                "-hls_key_info_file",
                "/dev/shm/test-hls/.streampeer.keyinfo"
            ]));
        assert!(args
            .windows(2)
            .any(|w| w == ["-hls_segment_filename", "/dev/shm/test-hls/seg_%05d.ts"]));
        assert_eq!(args.last().unwrap(), "/dev/shm/test-hls/stream.m3u8");
    }

    #[test]
    fn ffmpeg_encode_args_emit_copy_or_low_latency_h264_aac() {
        let mut copy_args = Vec::new();
        append_ffmpeg_encode_args(&mut copy_args, YtdlpBitrate::Copy, 10);
        assert_eq!(copy_args, vec!["-c", "copy"]);

        let mut enc_10s = Vec::new();
        append_ffmpeg_encode_args(&mut enc_10s, YtdlpBitrate::B5000k, 10);
        assert!(enc_10s.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-preset", "veryfast"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-tune", "zerolatency"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-b:v", "5000k"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-maxrate", "5000k"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-bufsize", "10000k"]));
        assert!(enc_10s
            .windows(2)
            .any(|w| w == ["-force_key_frames", "expr:gte(t,n_forced*5)"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-c:a", "aac"]));
        assert!(enc_10s.windows(2).any(|w| w == ["-b:a", "128k"]));

        // Minimum keyframe interval clamps to 2s for short segment_time
        let mut enc_2s = Vec::new();
        append_ffmpeg_encode_args(&mut enc_2s, YtdlpBitrate::B1000k, 2);
        assert!(enc_2s
            .windows(2)
            .any(|w| w == ["-force_key_frames", "expr:gte(t,n_forced*2)"]));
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
}
