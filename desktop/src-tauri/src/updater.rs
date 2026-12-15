use std::{collections::HashMap, sync::Arc, time::Duration};

use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

#[derive(Debug, Error)]
#[error("{0}")]
pub struct UpdateError(pub String);

impl Serialize for UpdateError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<String> for UpdateError {
    fn from(value: String) -> Self {
        Self(value)
    }
}

pub const DEFAULT_UPDATER_ENDPOINT: &str =
    "https://github.com/BiosPlus/streampeer/releases/latest/download/latest.json";
pub const RELEASES_LATEST_URL: &str = "https://github.com/BiosPlus/streampeer/releases/latest";
pub const RELEASES_TAG_BASE_URL: &str = "https://github.com/BiosPlus/streampeer/releases/tag";

const MAX_REDIRECTS: usize = 5;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Deserialize)]
pub struct LatestManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: HashMap<String, PlatformAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlatformAsset {
    pub url: String,
    #[serde(default)]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub download_url: Option<String>,
    pub release_url: String,
    pub signature_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpsUrl {
    host: String,
    port: u16,
    path_and_query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<String>,
}

fn parse_semver(raw: &str) -> Result<SemVer, String> {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };

    let mut parts = core.split('.');
    let major = parts
        .next()
        .ok_or_else(|| format!("Invalid version '{raw}': missing major"))?
        .parse::<u64>()
        .map_err(|_| format!("Invalid version '{raw}': bad major"))?;
    let minor = parts
        .next()
        .ok_or_else(|| format!("Invalid version '{raw}': missing minor"))?
        .parse::<u64>()
        .map_err(|_| format!("Invalid version '{raw}': bad minor"))?;
    let patch = parts
        .next()
        .ok_or_else(|| format!("Invalid version '{raw}': missing patch"))?
        .parse::<u64>()
        .map_err(|_| format!("Invalid version '{raw}': bad patch"))?;
    if parts.next().is_some() {
        return Err(format!("Invalid version '{raw}': too many components"));
    }

    let pre = match pre_str {
        Some(p) if !p.is_empty() => p.split('.').map(str::to_string).collect(),
        _ => Vec::new(),
    };

    Ok(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_pre_identifiers(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        // SemVer 2.0.0: numeric identifiers always have lower precedence than non-numeric.
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let core_cmp =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core_cmp != std::cmp::Ordering::Equal {
            return core_cmp;
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(other.pre.iter()) {
                    let c = compare_pre_identifiers(a, b);
                    if c != std::cmp::Ordering::Equal {
                        return c;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns `true` when `candidate` is strictly newer than `current` under SemVer 2.0.0.
pub fn is_newer_version(current: &str, candidate: &str) -> Result<bool, String> {
    let cur = parse_semver(current)?;
    let cand = parse_semver(candidate)?;
    Ok(cand > cur)
}

fn normalize_version_str(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .to_string()
}

pub fn current_platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", "x86_64") => "darwin-x86_64",
        ("windows", "x86_64") => "windows-x86_64",
        _ => "unknown",
    }
}

fn parse_https_url(raw: &str) -> Result<HttpsUrl, String> {
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Update URL contains invalid control or whitespace characters.".into());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .ok_or_else(|| "Update URL must use https://.".to_string())?;
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("Invalid HTTPS authority in update URL.".into());
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let end = bracketed
            .find(']')
            .ok_or_else(|| "Invalid IPv6 host in update URL.".to_string())?;
        let host_part = &bracketed[..end];
        let after = &bracketed[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>()
                .map_err(|_| "Invalid port in update URL.".to_string())?
        } else if after.is_empty() {
            443
        } else {
            return Err("Invalid authority in update URL.".into());
        };
        (host_part.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| "Invalid port in update URL.".to_string())?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), 443)
    };

    if host.is_empty() {
        return Err("Empty host in update URL.".into());
    }

    Ok(HttpsUrl {
        host,
        port,
        path_and_query: path_and_query.to_string(),
    })
}

fn resolve_redirect(current: &HttpsUrl, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.starts_with("https://") {
        return Ok(loc.to_string());
    }
    if loc.starts_with("http://") || loc.contains("://") {
        return Err("Refused insecure non-HTTPS redirect during update check.".into());
    }
    if loc.starts_with('/') {
        let authority = if current.port == 443 {
            current.host.clone()
        } else {
            format!("{}:{}", current.host, current.port)
        };
        return Ok(format!("https://{authority}{loc}"));
    }
    Err(format!("Unsupported redirect location '{loc}'."))
}

fn build_tls_connector() -> Result<TlsConnector, String> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol config failed: {e}"))?
        .with_root_certificates(root_store)
        .with_no_client_auth();

    Ok(TlsConnector::from(Arc::new(tls_config)))
}

fn decode_chunked_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let line_end_rel = raw[pos..].windows(2).position(|w| w == b"\r\n")?;
        let size_line = std::str::from_utf8(&raw[pos..pos + line_end_rel]).ok()?;
        let size_hex = size_line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        pos += line_end_rel + 2;
        if size == 0 {
            return Some(out);
        }
        if raw.len() < pos + size + 2 || &raw[pos + size..pos + size + 2] != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos += size + 2;
    }
}

enum HttpOutcome {
    Ok(Vec<u8>),
    Redirect(String),
}

fn parse_http_response(raw: &[u8]) -> Result<HttpOutcome, String> {
    let hdr_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "Update server returned malformed HTTP response.".to_string())?;
    let header_text = std::str::from_utf8(&raw[..hdr_end])
        .map_err(|_| "Update server returned non-UTF-8 HTTP headers.".to_string())?;
    let body_bytes = &raw[hdr_end + 4..];

    let status_line = header_text.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("Invalid HTTP status line: {status_line}"))?;

    if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
        let location = header_text
            .lines()
            .skip(1)
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.trim().eq_ignore_ascii_case("location").then(|| v.trim())
            })
            .ok_or_else(|| "Redirect response missing Location header.".to_string())?;
        return Ok(HttpOutcome::Redirect(location.to_string()));
    }

    if status_code == 404 {
        return Err(
            "No update manifest (latest.json) is published on the latest GitHub release yet."
                .into(),
        );
    }

    if status_code != 200 {
        return Err(format!(
            "Update check failed with HTTP {status_code} ({status_line})."
        ));
    }

    let is_chunked = header_text.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });

    if is_chunked {
        let decoded = decode_chunked_bytes(body_bytes)
            .ok_or_else(|| "Update server returned invalid chunked response.".to_string())?;
        Ok(HttpOutcome::Ok(decoded))
    } else {
        Ok(HttpOutcome::Ok(body_bytes.to_vec()))
    }
}

async fn fetch_https_json(initial_url: &str, current_version: &str) -> Result<Vec<u8>, String> {
    let connector = build_tls_connector()?;
    let mut current_url = initial_url.to_string();

    for _ in 0..=MAX_REDIRECTS {
        let parsed = parse_https_url(&current_url)?;
        let tcp_stream = tokio::time::timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect((parsed.host.as_str(), parsed.port)),
        )
        .await
        .map_err(|_| "Timed out connecting to GitHub update server.".to_string())?
        .map_err(|e| format!("Failed to connect to update server: {e}"))?;

        let server_name = ServerName::try_from(parsed.host.clone())
            .map_err(|_| "Invalid TLS server name for update server.".to_string())?;
        let mut tls_stream =
            tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(server_name, tcp_stream))
                .await
                .map_err(|_| "Timed out during TLS handshake with update server.".to_string())?
                .map_err(|e| format!("Update server TLS verification failed: {e}"))?;

        let host_header = if parsed.port == 443 {
            parsed.host.clone()
        } else {
            format!("{}:{}", parsed.host, parsed.port)
        };
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: streampeer-desktop/{}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
            parsed.path_and_query, host_header, current_version
        );
        tls_stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("Failed to send update check request: {e}"))?;
        tls_stream
            .flush()
            .await
            .map_err(|e| format!("Failed to flush update check request: {e}"))?;

        let mut buf = Vec::new();
        let mut limited = (&mut tls_stream).take((MAX_RESPONSE_BYTES + 1) as u64);
        let read_res = tokio::time::timeout(IO_TIMEOUT, limited.read_to_end(&mut buf))
            .await
            .map_err(|_| "Timed out reading update manifest response.".to_string())?;
        if let Err(e) = read_res {
            let has_headers = buf.windows(4).any(|w| w == b"\r\n\r\n");
            if e.kind() != std::io::ErrorKind::UnexpectedEof || !has_headers {
                return Err(format!("Failed reading update manifest: {e}"));
            }
        }
        if buf.len() > MAX_RESPONSE_BYTES {
            return Err("Update manifest exceeded maximum allowed size (256 KiB).".into());
        }

        match parse_http_response(&buf)? {
            HttpOutcome::Ok(body) => return Ok(body),
            HttpOutcome::Redirect(loc) => {
                current_url = resolve_redirect(&parsed, &loc)?;
            }
        }
    }

    Err("Exceeded maximum HTTP redirects while checking for updates.".into())
}

pub fn evaluate_manifest(
    current_version: &str,
    manifest: LatestManifest,
    platform_key: &str,
) -> Result<UpdateCheckResult, String> {
    let cur = normalize_version_str(current_version);
    let latest = normalize_version_str(&manifest.version);
    let update_available = is_newer_version(&cur, &latest)?;

    let asset = manifest.platforms.get(platform_key);
    let download_url = asset
        .map(|a| a.url.trim().to_string())
        .filter(|u| u.starts_with("https://"));
    let signature_present = asset
        .and_then(|a| a.signature.as_deref())
        .is_some_and(|s| !s.trim().is_empty());

    let release_url = if latest.is_empty() {
        RELEASES_LATEST_URL.to_string()
    } else {
        format!("{RELEASES_TAG_BASE_URL}/v{latest}")
    };

    Ok(UpdateCheckResult {
        current_version: cur,
        latest_version: latest,
        update_available,
        notes: manifest.notes.filter(|n| !n.trim().is_empty()),
        pub_date: manifest.pub_date.filter(|d| !d.trim().is_empty()),
        download_url,
        release_url,
        signature_present,
    })
}

/// Opt-in update check triggered explicitly by the user (zero background network calls).
#[tauri::command]
pub async fn check_for_updates() -> Result<UpdateCheckResult, UpdateError> {
    let current_version = env!("CARGO_PKG_VERSION");
    let body = fetch_https_json(DEFAULT_UPDATER_ENDPOINT, current_version).await?;
    let manifest: LatestManifest = serde_json::from_slice(&body)
        .map_err(|e| UpdateError(format!("Failed to parse latest.json manifest: {e}")))?;
    evaluate_manifest(current_version, manifest, current_platform_key()).map_err(UpdateError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_upgrades_downgrades_and_prereleases() {
        assert!(is_newer_version("0.1.0", "0.2.0").unwrap());
        assert!(is_newer_version("0.1.0", "v0.1.1").unwrap());
        assert!(is_newer_version("0.1.0", "1.0.0").unwrap());
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0").unwrap());
        assert!(is_newer_version("1.0.0-alpha.1", "1.0.0-alpha.2").unwrap());
        assert!(is_newer_version("1.0.0-1", "1.0.0-alpha").unwrap());

        assert!(!is_newer_version("0.2.0", "0.2.0").unwrap());
        assert!(!is_newer_version("0.2.0", "v0.2.0").unwrap());
        assert!(!is_newer_version("0.2.0", "0.1.9").unwrap());
        assert!(!is_newer_version("1.0.0", "1.0.0-rc.1").unwrap());

        assert!(is_newer_version("0.1.0", "not-a-version").is_err());
    }

    #[test]
    fn https_url_parser_and_redirect_reject_insecure_schemes() {
        let parsed = parse_https_url(DEFAULT_UPDATER_ENDPOINT).unwrap();
        assert_eq!(parsed.host, "github.com");
        assert_eq!(parsed.port, 443);
        assert_eq!(
            parsed.path_and_query,
            "/BiosPlus/streampeer/releases/latest/download/latest.json"
        );

        assert!(parse_https_url("http://github.com/test").is_err());
        assert!(parse_https_url("https://github.com/foo\r\nX-Injected: 1").is_err());
        assert!(parse_https_url("https://github.com/foo bar").is_err());
        assert!(resolve_redirect(&parsed, "http://github.com/downgrade").is_err());
        assert_eq!(
            resolve_redirect(
                &parsed,
                "/BiosPlus/streampeer/releases/download/v0.2.0/latest.json"
            )
            .unwrap(),
            "https://github.com/BiosPlus/streampeer/releases/download/v0.2.0/latest.json"
        );
    }

    #[test]
    fn parse_http_response_handles_200_chunked_redirect_and_404() {
        let ok =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"version\":\"0.2.0\"}";
        match parse_http_response(ok).unwrap() {
            HttpOutcome::Ok(b) => assert_eq!(b, b"{\"version\":\"0.2.0\"}"),
            HttpOutcome::Redirect(_) => panic!("expected Ok"),
        }

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n13\r\n{\"version\":\"0.2.0\"}\r\n0\r\n\r\n";
        match parse_http_response(chunked).unwrap() {
            HttpOutcome::Ok(b) => assert_eq!(b, b"{\"version\":\"0.2.0\"}"),
            HttpOutcome::Redirect(_) => panic!("expected Ok"),
        }

        let redir = b"HTTP/1.1 302 Found\r\nLocation: https://objects.githubusercontent.com/latest.json\r\n\r\n";
        match parse_http_response(redir).unwrap() {
            HttpOutcome::Redirect(loc) => {
                assert_eq!(loc, "https://objects.githubusercontent.com/latest.json");
            }
            HttpOutcome::Ok(_) => panic!("expected Redirect"),
        }

        let not_found = b"HTTP/1.1 404 Not Found\r\n\r\nNot Found";
        assert!(parse_http_response(not_found).is_err());
    }

    #[test]
    fn evaluate_manifest_extracts_platform_and_signature() {
        let json = r#"{
          "version": "v0.2.0",
          "notes": "Security hotfix",
          "pub_date": "2026-01-15T12:00:00Z",
          "platforms": {
            "linux-x86_64": {
              "signature": "dW50cnVzdGVkIGNvbW1lbnQ=",
              "url": "https://github.com/BiosPlus/streampeer/releases/download/v0.2.0/StreamPeer-Broadcaster_0.2.0_amd64.AppImage"
            }
          }
        }"#;
        let manifest: LatestManifest = serde_json::from_str(json).unwrap();
        let res = evaluate_manifest("0.1.0", manifest, "linux-x86_64").unwrap();
        assert_eq!(res.current_version, "0.1.0");
        assert_eq!(res.latest_version, "0.2.0");
        assert!(res.update_available);
        assert!(res.signature_present);
        assert_eq!(
            res.release_url,
            "https://github.com/BiosPlus/streampeer/releases/tag/v0.2.0"
        );
        assert!(res.download_url.unwrap().ends_with(".AppImage"));
    }
}
