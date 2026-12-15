use std::path::{Path, PathBuf};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
