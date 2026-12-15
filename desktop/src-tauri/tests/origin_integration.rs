use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use axum::{
    body::{to_bytes, Body},
    extract::ConnectInfo,
    http::{header, Request, StatusCode},
};
use ed25519_dalek::SigningKey;
use futures_util::{SinkExt, StreamExt};
use streampeer_desktop_lib::{
    crypto::{generate_manifest_signer, verify_manifest},
    origin::{create_origin_router, start_origin_server, OriginRouterBundle, MANIFEST_SIG_HEADER},
};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, Message as WsMessage},
};
use tower::ServiceExt;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempHlsDir {
    path: PathBuf,
}

impl TempHlsDir {
    fn new(label: &str) -> Self {
        let id = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "streampeer-origin-int-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp hls dir");
        std::fs::write(
            path.join("stream.m3u8"),
            b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:10.0,\nseg_00001.ts\n",
        )
        .expect("write stream.m3u8");
        std::fs::write(path.join("seg_00001.ts"), b"0123456789abcdef").expect("write seg_00001.ts");
        std::fs::write(path.join(".streampeer.key"), b"SUPERSECRETKEY16")
            .expect("write .streampeer.key");
        std::fs::write(
            path.join(".streampeer.keyinfo"),
            b"streampeer://local\n/dev/shm/secret\n",
        )
        .expect("write .streampeer.keyinfo");
        Self { path }
    }
}

impl Drop for TempHlsDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn setup_router(
    dir: &TempHlsDir,
    seg_rate_per_min: u32,
    seg_burst: u32,
) -> (OriginRouterBundle, SigningKey) {
    let signing_key = generate_manifest_signer();
    let bundle = create_origin_router(
        dir.path.clone(),
        signing_key.clone(),
        seg_rate_per_min,
        seg_burst,
    );
    (bundle, signing_key)
}

fn build_request(
    method: &str,
    uri: &str,
    remote: SocketAddr,
    headers: &[(&str, &str)],
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let mut req = builder.body(Body::empty()).expect("build request");
    req.extensions_mut().insert(ConnectInfo(remote));
    req
}

#[tokio::test]
async fn get_and_head_manifest_return_valid_ed25519_sig_and_cors_pna_headers() {
    let dir = TempHlsDir::new("manifest-sig");
    let (bundle, signing_key) = setup_router(&dir, 60, 10);
    let pub_key = signing_key.verifying_key().to_bytes();
    let remote: SocketAddr = "203.0.113.10:40000".parse().unwrap();

    let resp = bundle
        .router
        .clone()
        .oneshot(build_request("GET", "/stream.m3u8", remote, &[]))
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let headers = resp.headers().clone();
    assert_eq!(
        headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(),
        "*"
    );
    assert_eq!(
        headers.get("access-control-allow-private-network").unwrap(),
        "true"
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL).unwrap(),
        "no-cache, no-store"
    );
    assert_eq!(
        headers.get(header::CONTENT_TYPE).unwrap(),
        "application/vnd.apple.mpegurl"
    );
    assert!(headers
        .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .unwrap()
        .to_str()
        .unwrap()
        .contains(MANIFEST_SIG_HEADER));

    let sig = headers
        .get(MANIFEST_SIG_HEADER)
        .expect("missing X-StreamPeer-Sig")
        .to_str()
        .unwrap()
        .to_string();
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert!(
        verify_manifest(&pub_key, &body, &sig),
        "X-StreamPeer-Sig failed Ed25519 verification"
    );

    // HEAD returns same signature header with empty body
    let head_resp = bundle
        .router
        .oneshot(build_request("HEAD", "/stream.m3u8", remote, &[]))
        .await
        .unwrap();
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert_eq!(
        head_resp
            .headers()
            .get(MANIFEST_SIG_HEADER)
            .unwrap()
            .to_str()
            .unwrap(),
        sig
    );
    let head_body = to_bytes(head_resp.into_body(), usize::MAX).await.unwrap();
    assert!(head_body.is_empty());
}

#[tokio::test]
async fn options_preflight_returns_204_with_cors_and_private_network_headers() {
    let dir = TempHlsDir::new("options");
    let (bundle, _) = setup_router(&dir, 60, 10);
    let remote: SocketAddr = "203.0.113.11:40001".parse().unwrap();

    for path in ["/stream.m3u8", "/seg_00001.ts"] {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request(
                "OPTIONS",
                path,
                remote,
                &[
                    ("origin", "https://streampeer.pages.dev"),
                    ("access-control-request-private-network", "true"),
                ],
            ))
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );
        assert_eq!(
            resp.headers()
                .get("access-control-allow-private-network")
                .unwrap(),
            "true"
        );
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_METHODS)
                .unwrap(),
            "GET, HEAD, OPTIONS"
        );
        assert!(resp
            .headers()
            .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
            .unwrap()
            .to_str()
            .unwrap()
            .contains(MANIFEST_SIG_HEADER));
    }
}

#[tokio::test]
async fn per_ip_rate_limiting_and_proxy_header_trust_boundaries() {
    let dir = TempHlsDir::new("rate-limit");
    let (bundle, _) = setup_router(&dir, 6, 2);
    let loopback: SocketAddr = "127.0.0.1:45000".parse().unwrap();
    let external: SocketAddr = "203.0.113.55:34567".parse().unwrap();

    // 1. Loopback peer honors CF-Connecting-IP: IP A exhausts burst of 2 -> 3rd gets 429.
    for i in 0..2 {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request(
                "GET",
                "/seg_00001.ts",
                loopback,
                &[("cf-connecting-ip", "198.51.100.1")],
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "IP A req {i}");
    }
    let resp_429 = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            "/seg_00001.ts",
            loopback,
            &[("cf-connecting-ip", "198.51.100.1")],
        ))
        .await
        .unwrap();
    assert_eq!(resp_429.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp_429.headers().get(header::RETRY_AFTER).unwrap(), "10");
    assert_eq!(
        resp_429
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "*"
    );

    // 2. IP A can still fetch manifest using its separate manifest bucket (burst 4 -> 5th gets 429).
    for i in 0..4 {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request(
                "GET",
                "/stream.m3u8",
                loopback,
                &[("cf-connecting-ip", "198.51.100.1")],
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "IP A manifest req {i}");
    }
    let manifest_429 = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            "/stream.m3u8",
            loopback,
            &[("cf-connecting-ip", "198.51.100.1")],
        ))
        .await
        .unwrap();
    assert_eq!(manifest_429.status(), StatusCode::TOO_MANY_REQUESTS);

    // 3. Independent IP B via X-Forwarded-For from loopback still has a full segment bucket.
    let resp_b = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            "/seg_00001.ts",
            loopback,
            &[("x-forwarded-for", "198.51.100.2, 10.0.0.1")],
        ))
        .await
        .unwrap();
    assert_eq!(resp_b.status(), StatusCode::OK);

    // 4. Non-loopback peer spoofing different CF-Connecting-IP & X-Forwarded-For per request
    //    is bucketed strictly by its TCP peer IP (203.0.113.55) and hits 429 after burst 2.
    for spoof in ["198.51.100.10", "198.51.100.11"] {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request(
                "GET",
                "/seg_00001.ts",
                external,
                &[
                    ("cf-connecting-ip", spoof),
                    ("x-forwarded-for", "198.51.100.99"),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let spoofed_429 = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            "/seg_00001.ts",
            external,
            &[
                ("cf-connecting-ip", "198.51.100.12"),
                ("x-forwarded-for", "198.51.100.100"),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(spoofed_429.status(), StatusCode::TOO_MANY_REQUESTS);

    // 5. Direct Tauri host preview from loopback bypasses rate limits without affecting metrics.
    for _ in 0..6 {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request(
                "GET",
                "/seg_00001.ts",
                loopback,
                &[("origin", "tauri://localhost")],
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn dotfiles_and_path_traversal_never_leak_secrets() {
    let dir = TempHlsDir::new("dotfiles-traversal");
    let (bundle, _) = setup_router(&dir, 60, 10);
    let remote: SocketAddr = "203.0.113.20:40002".parse().unwrap();

    for path in [
        "/.streampeer.key",
        "/.streampeer.keyinfo",
        "/.hidden.ts",
        "/..",
        "/../etc/passwd",
        "/%2e%2e",
        "/%2e%2e%2f.streampeer.key",
        "/%2e%2e%5c.streampeer.key",
        "/sub/seg_00001.ts",
        "/secret.txt",
        "/",
    ] {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request("GET", path, remote, &[]))
            .await
            .unwrap();
        assert!(
            matches!(resp.status(), StatusCode::NOT_FOUND | StatusCode::FORBIDDEN),
            "path `{path}` unexpectedly returned {}",
            resp.status()
        );
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body_str = String::from_utf8_lossy(&body);
        assert!(
            !body_str.contains("SUPERSECRETKEY16"),
            "secret leaked on `{path}`"
        );
        assert!(
            !body_str.contains("streampeer://local"),
            "keyinfo leaked on `{path}`"
        );
    }
}

#[tokio::test]
async fn segment_range_requests_return_206_and_invalid_ranges_return_416() {
    let dir = TempHlsDir::new("range");
    let (bundle, _) = setup_router(&dir, 60, 10);
    let remote: SocketAddr = "203.0.113.30:40003".parse().unwrap();

    // Valid partial range
    let resp = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            "/seg_00001.ts",
            remote,
            &[("range", "bytes=4-9")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resp.headers().get(header::CONTENT_RANGE).unwrap(),
        "bytes 4-9/16"
    );
    assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "6");
    assert_eq!(resp.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
    assert_eq!(
        resp.headers()
            .get("access-control-allow-private-network")
            .unwrap(),
        "true"
    );
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body.as_ref(), b"456789");

    // Open-ended range
    let resp_open = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            "/seg_00001.ts",
            remote,
            &[("range", "bytes=12-")],
        ))
        .await
        .unwrap();
    assert_eq!(resp_open.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        resp_open.headers().get(header::CONTENT_RANGE).unwrap(),
        "bytes 12-15/16"
    );
    let body_open = to_bytes(resp_open.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body_open.as_ref(), b"cdef");

    // Invalid range -> 416 Range Not Satisfiable
    for bad_range in ["bytes=99-120", "bytes=8-3", "bytes=-0"] {
        let resp_416 = bundle
            .router
            .clone()
            .oneshot(build_request(
                "GET",
                "/seg_00001.ts",
                remote,
                &[("range", bad_range)],
            ))
            .await
            .unwrap();
        assert_eq!(
            resp_416.status(),
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range `{bad_range}`"
        );
        assert_eq!(
            resp_416.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes */16"
        );
    }
}

#[tokio::test]
async fn screencast_ws_rejects_non_loopback_bad_origin_and_bad_token_via_oneshot() {
    let dir = TempHlsDir::new("ws-oneshot");
    let (bundle, _) = setup_router(&dir, 60, 10);
    let loopback: SocketAddr = "127.0.0.1:46000".parse().unwrap();
    let external: SocketAddr = "198.51.100.77:46000".parse().unwrap();
    let valid_uri = format!("/_screencast?token={}", bundle.screencast_token);

    let ws_headers = [
        ("connection", "upgrade"),
        ("upgrade", "websocket"),
        ("sec-websocket-version", "13"),
        ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ("origin", "tauri://localhost"),
    ];

    // 1. Non-loopback remote IP rejected even with allowed origin & valid token
    let resp_non_loopback = bundle
        .router
        .clone()
        .oneshot(build_request("GET", &valid_uri, external, &ws_headers))
        .await
        .unwrap();
    assert_eq!(resp_non_loopback.status(), StatusCode::FORBIDDEN);

    // 2. Unauthorized origin rejected from loopback even with valid token
    for bad_origin in [
        "https://evil.example",
        "http://localhost.evil.example",
        "null",
    ] {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request(
                "GET",
                &valid_uri,
                loopback,
                &[
                    ("connection", "upgrade"),
                    ("upgrade", "websocket"),
                    ("sec-websocket-version", "13"),
                    ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
                    ("origin", bad_origin),
                ],
            ))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "origin `{bad_origin}` should be rejected"
        );
    }

    // 3. Missing origin rejected from loopback
    let resp_no_origin = bundle
        .router
        .clone()
        .oneshot(build_request(
            "GET",
            &valid_uri,
            loopback,
            &[
                ("connection", "upgrade"),
                ("upgrade", "websocket"),
                ("sec-websocket-version", "13"),
                ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(resp_no_origin.status(), StatusCode::FORBIDDEN);

    // 4. Missing or invalid token rejected from loopback + allowed origin
    for bad_uri in ["/_screencast", "/_screencast?token=wrong-token"] {
        let resp = bundle
            .router
            .clone()
            .oneshot(build_request("GET", bad_uri, loopback, &ws_headers))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "uri `{bad_uri}` should be rejected"
        );
    }
}

#[tokio::test]
async fn screencast_ws_live_handshake_rejects_bad_origin_and_handles_missing_and_active_channel() {
    let dir = TempHlsDir::new("ws-live");
    let signing_key = generate_manifest_signer();
    let origin = start_origin_server(0, dir.path.clone(), signing_key, 60, 10)
        .await
        .expect("start origin server");
    let port = origin.local_addr.port();
    let token = origin.screencast_token.clone();

    // 1. Unauthorized origin fails WebSocket upgrade with 403
    let bad_url = format!("ws://127.0.0.1:{port}/_screencast?token={token}");
    let mut bad_req = bad_url.into_client_request().unwrap();
    bad_req
        .headers_mut()
        .insert("Origin", "https://evil.example".parse().unwrap());
    let tcp = tokio::net::TcpStream::connect(origin.local_addr)
        .await
        .unwrap();
    let err = client_async(bad_req, tcp)
        .await
        .expect_err("bad origin should fail WS upgrade");
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
        other => panic!("expected HTTP 403 error, got {other:?}"),
    }

    // 2. Valid loopback origin + valid token connects cleanly even when screencast_tx is None
    //    (drops/ignores binary frames without panicking). Close cleanly so the frame is
    //    guaranteed processed before wiring the active channel.
    let ok_url = format!("ws://127.0.0.1:{port}/_screencast?token={token}");
    let mut ok_req1 = ok_url.clone().into_client_request().unwrap();
    ok_req1
        .headers_mut()
        .insert("Origin", "tauri://localhost".parse().unwrap());
    let tcp1 = tokio::net::TcpStream::connect(origin.local_addr)
        .await
        .unwrap();
    let (mut ws1, upgrade_resp1) = client_async(ok_req1, tcp1)
        .await
        .expect("valid screencast WS should connect");
    assert_eq!(upgrade_resp1.status(), StatusCode::SWITCHING_PROTOCOLS);

    ws1.send(WsMessage::Binary(b"ignored-before-channel".to_vec()))
        .await
        .unwrap();
    ws1.close(None).await.unwrap();
    while ws1.next().await.is_some() {}

    // 3. Install active channel and verify frame delivery over a fresh WS connection
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(4);
    *origin.screencast_tx.lock().unwrap() = Some(tx);

    let mut ok_req2 = ok_url.into_client_request().unwrap();
    ok_req2
        .headers_mut()
        .insert("Origin", "tauri://localhost".parse().unwrap());
    let tcp2 = tokio::net::TcpStream::connect(origin.local_addr)
        .await
        .unwrap();
    let (mut ws2, upgrade_resp2) = client_async(ok_req2, tcp2)
        .await
        .expect("valid screencast WS should connect");
    assert_eq!(upgrade_resp2.status(), StatusCode::SWITCHING_PROTOCOLS);

    ws2.send(WsMessage::Binary(b"webm-chunk-1".to_vec()))
        .await
        .unwrap();
    let received = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for screencast chunk")
        .expect("screencast channel closed unexpectedly");
    assert_eq!(received, b"webm-chunk-1");

    // Dropping receiver causes server socket task to exit cleanly without panicking
    drop(rx);
    let _ = ws2.send(WsMessage::Binary(b"after-drop".to_vec())).await;
    let _ = ws2.close(None).await;

    origin.stop().await;
}
