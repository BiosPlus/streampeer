use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Stdio;

use super::{create_owner_only_dir, wipe_secret_file, write_secret_file};

pub const LOCAL_KEY_URI: &str = "streampeer://local";
const KEY_FILE_NAME: &str = ".streampeer.key";
const KEYINFO_FILE_NAME: &str = ".streampeer.keyinfo";

pub const MACOS_RAM_VOLUME_NAME: &str = "StreamPeerRAM";
pub const MACOS_RAM_MOUNT_ROOT: &str = "/Volumes/StreamPeerRAM";
#[cfg(target_os = "macos")]
const MACOS_RAM_SECTORS: &str = "ram://524288"; // 256 MiB (524288 * 512 bytes)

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
