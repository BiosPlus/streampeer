use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use ed25519_dalek::SigningKey;
use futures_util::{SinkExt, StreamExt};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    sync::{mpsc, Mutex, RwLock},
    task::JoinHandle,
};
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};
use webrtc::{
    api::{setting_engine::SettingEngine, APIBuilder, API},
    data_channel::{data_channel_message::DataChannelMessage, RTCDataChannel},
    ice_transport::ice_server::RTCIceServer,
    peer_connection::{
        configuration::RTCConfiguration, peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription, RTCPeerConnection,
    },
};

use crate::{
    crypto::sign_manifest,
    origin::OriginMetrics,
    pipeline::{CancelToken, LogEvent},
    vpn::{connect_tcp_via_proxy, ProxySettings, VpnRoutingContext},
};

pub const P2P_DATA_CHANNEL_LABEL: &str = "streampeer-p2p-v1";
pub const DIRECT_P2P_ORIGIN_URL: &str = "https://p2p.streampeer.invalid/stream.m3u8";

pub const TRACKERS: &[&str] = &[
    "wss://tracker.webtorrent.dev",
    "wss://tracker.openwebtorrent.com",
    "wss://tracker.novage.com.ua",
];

pub const STUN_SERVERS: &[&str] = &[
    "stun:stun.cloudflare.com:3478",
    "stun:stun.l.google.com:19302",
    "stun:global.stun.twilio.com:3478",
    "stun:stun.nextcloud.com:443",
];

pub const CHUNK_SIZE: usize = 16_384;
pub const MAX_BUFFERED_AMOUNT: usize = 262_144;
const OFFER_BATCH_SIZE: usize = 2;
const MAX_PENDING_OFFERS: usize = 6;
const PENDING_OFFER_TTL: Duration = Duration::from_secs(35);
const ICE_GATHER_TIMEOUT: Duration = Duration::from_millis(2500);
const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeerRole {
    Seeder,
    Viewer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum P2pControlMessage {
    #[serde(rename = "hello")]
    Hello { role: PeerRole, have: Vec<String> },
    #[serde(rename = "manifest")]
    Manifest { seq: u64, text: String, sig: String },
    #[serde(rename = "have")]
    Have { file: String },
    #[serde(rename = "get")]
    Get {
        #[serde(rename = "reqId")]
        req_id: u32,
        file: String,
    },
    #[serde(rename = "start")]
    Start {
        #[serde(rename = "reqId")]
        req_id: u32,
        file: String,
        size: usize,
    },
    #[serde(rename = "end")]
    End {
        #[serde(rename = "reqId")]
        req_id: u32,
    },
    #[serde(rename = "err")]
    Err {
        #[serde(rename = "reqId")]
        req_id: u32,
        msg: String,
    },
}

pub fn encode_binary_chunk_frame(req_id: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&req_id.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub fn decode_binary_chunk_frame(frame: &[u8]) -> Option<(u32, &[u8])> {
    if frame.len() < 4 {
        return None;
    }
    let req_id = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    Some((req_id, &frame[4..]))
}

#[derive(Debug, Clone, Serialize)]
struct ManifestSnapshot {
    seq: u64,
    text: String,
    sig: String,
}

struct PendingOffer {
    pc: Arc<RTCPeerConnection>,
    dc: Arc<RTCDataChannel>,
    created_at: Instant,
}

struct SeederShared {
    api: API,
    proxy: Option<ProxySettings>,
    filter_lan_host: bool,
    peer_id: String,
    info_hash: String,
    hls_dir: PathBuf,
    signing_key: Arc<SigningKey>,
    metrics: Arc<OriginMetrics>,
    log_tx: mpsc::UnboundedSender<LogEvent>,
    cancel: CancelToken,
    latest_manifest: RwLock<Option<ManifestSnapshot>>,
    open_channels: Mutex<HashMap<String, Arc<RTCDataChannel>>>,
    peer_connections: Mutex<HashMap<String, Arc<RTCPeerConnection>>>,
    pending_offers: Mutex<HashMap<String, PendingOffer>>,
    connected_count: AtomicUsize,
}

pub struct RunningP2PSeeder {
    tasks: Mutex<Vec<JoinHandle<()>>>,
    shared: Arc<SeederShared>,
}

impl RunningP2PSeeder {
    pub fn connected_peers(&self) -> usize {
        self.shared.connected_count.load(Ordering::Relaxed)
    }

    pub async fn stop(&self) {
        self.shared.cancel.cancel();

        let tasks: Vec<JoinHandle<()>> = {
            let mut guard = self.tasks.lock().await;
            guard.drain(..).collect()
        };
        for t in &tasks {
            t.abort();
        }
        for t in tasks {
            let _ = t.await;
        }

        let pcs: Vec<Arc<RTCPeerConnection>> = {
            let mut map = self.shared.peer_connections.lock().await;
            map.drain().map(|(_, v)| v).collect()
        };
        for pc in pcs {
            let _ = pc.close().await;
        }
        let offers: Vec<PendingOffer> = {
            let mut map = self.shared.pending_offers.lock().await;
            map.drain().map(|(_, v)| v).collect()
        };
        for o in offers {
            let _ = o.dc.close().await;
            let _ = o.pc.close().await;
        }
        self.shared.open_channels.lock().await.clear();
        self.shared.connected_count.store(0, Ordering::Relaxed);
    }
}

fn swarm_id_to_info_hash(swarm_id_hex: &str) -> String {
    let bytes = hex::decode(swarm_id_hex.trim()).unwrap_or_default();
    let mut out = String::with_capacity(20);
    for i in 0..20 {
        let b = bytes.get(i).copied().unwrap_or(0);
        out.push(b as char);
    }
    out
}

/// Generates a fully random 20-character anonymous WebTorrent `peer_id`
/// with no broadcaster-identifying prefix (prevents trackers/observers from
/// singling out Peer #0).
fn generate_seeder_peer_id() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = OsRng;
    let mut out = String::with_capacity(20);
    let mut buf = [0u8; 20];
    rng.fill_bytes(&mut buf);
    for b in buf {
        out.push(ALPHABET[(b as usize) % ALPHABET.len()] as char);
    }
    out
}

/// Strips mDNS (`.local`) candidates and, when `filter_lan_host` is enabled (VPN/proxy active),
/// strips private RFC1918 / link-local `typ host` ICE candidates from local SDP so host LAN
/// metadata cannot leak to public WebTorrent trackers or remote peers.
fn sanitize_local_sdp(sdp: &str, filter_lan_host: bool) -> String {
    let mut out = String::with_capacity(sdp.len());
    for line in sdp.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("a=candidate:") {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            // RFC 5245: a=candidate:<foundation> <component> <protocol> <priority> <ip> <port> typ <type> ...
            if parts.len() >= 8 {
                let addr = parts[4];
                let cand_type = parts[7];
                if addr.ends_with(".local") {
                    continue;
                }
                if filter_lan_host && cand_type == "host" {
                    if let Ok(ip) = addr.parse::<std::net::IpAddr>() {
                        let is_private_lan = match ip {
                            std::net::IpAddr::V4(v4) => {
                                v4.is_private() || v4.is_link_local() || v4.is_loopback()
                            }
                            std::net::IpAddr::V6(v6) => {
                                v6.is_loopback()
                                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                            }
                        };
                        if is_private_lan {
                            continue;
                        }
                    }
                }
            }
        }
        out.push_str(line);
    }
    out
}

fn random_offer_id() -> String {
    let mut buf = [0u8; 10];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

fn parse_media_sequence(manifest: &str) -> u64 {
    for line in manifest.lines() {
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if let Ok(n) = rest.trim().parse::<u64>() {
                return n;
            }
        }
    }
    0
}

fn rtc_config() -> RTCConfiguration {
    RTCConfiguration {
        ice_servers: vec![RTCIceServer {
            urls: STUN_SERVERS.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

pub fn start_p2p_seeder(
    swarm_id: String,
    hls_dir: PathBuf,
    signing_key: SigningKey,
    metrics: Arc<OriginMetrics>,
    vpn: VpnRoutingContext,
    log_tx: mpsc::UnboundedSender<LogEvent>,
) -> RunningP2PSeeder {
    let peer_id = generate_seeder_peer_id();
    let info_hash = swarm_id_to_info_hash(&swarm_id);

    let mut setting_engine = SettingEngine::default();
    if let Some(ref iface) = vpn.interface_name {
        let allowed = iface.clone();
        setting_engine.set_interface_filter(Box::new(move |name: &str| name == allowed));
        let _ = log_tx.send(LogEvent::now(
            "host",
            "info",
            format!("[P2P Peer #0] WebRTC ICE pinned strictly to VPN interface '{iface}'."),
        ));
    }
    let api = APIBuilder::new()
        .with_setting_engine(setting_engine)
        .build();

    let _ = log_tx.send(LogEvent::now(
        "host",
        "info",
        format!(
            "[P2P Peer #0] Starting native Rust WebRTC seeder (peer {})…",
            &peer_id[peer_id.len().saturating_sub(6)..]
        ),
    ));

    let filter_lan_host = vpn.connected || vpn.interface_name.is_some() || vpn.proxy.is_some();
    if !vpn.connected {
        let _ = log_tx.send(LogEvent::now(
            "host",
            "warn",
            "[P2P Peer #0] No VPN active — Direct P2P WebRTC will expose your public IP to connected viewers and trackers. Connect a VPN in the VPN & Killswitch tab for anonymity.",
        ));
    }

    let cancel = CancelToken::new();
    let shared = Arc::new(SeederShared {
        api,
        proxy: vpn.proxy,
        filter_lan_host,
        peer_id,
        info_hash,
        hls_dir,
        signing_key: Arc::new(signing_key),
        metrics,
        log_tx,
        cancel,
        latest_manifest: RwLock::new(None),
        open_channels: Mutex::new(HashMap::new()),
        peer_connections: Mutex::new(HashMap::new()),
        pending_offers: Mutex::new(HashMap::new()),
        connected_count: AtomicUsize::new(0),
    });

    let mut tasks = Vec::new();

    // Task 1: Watch /dev/shm/.../stream.m3u8, sign with Ed25519, and push to all WebRTC peers
    let shared_manifest = Arc::clone(&shared);
    tasks.push(tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(1500));
        let mut last_seq: Option<u64> = None;
        let mut last_text = String::new();
        loop {
            tokio::select! {
                _ = shared_manifest.cancel.cancelled() => break,
                _ = interval.tick() => {}
            }
            let manifest_path = shared_manifest.hls_dir.join("stream.m3u8");
            let Ok(bytes) = tokio::fs::read(&manifest_path).await else {
                continue;
            };
            let Ok(text) = String::from_utf8(bytes.clone()) else {
                continue;
            };
            let seq = parse_media_sequence(&text);
            if last_seq == Some(seq) && text == last_text {
                continue;
            }
            let sig = sign_manifest(&shared_manifest.signing_key, &bytes);
            let snap = ManifestSnapshot {
                seq,
                text: text.clone(),
                sig,
            };
            *shared_manifest.latest_manifest.write().await = Some(snap.clone());
            last_seq = Some(seq);
            last_text = text;

            let msg = serde_json::to_string(&P2pControlMessage::Manifest {
                seq: snap.seq,
                text: snap.text,
                sig: snap.sig,
            })
            .unwrap_or_default();

            let channels: Vec<Arc<RTCDataChannel>> = shared_manifest
                .open_channels
                .lock()
                .await
                .values()
                .cloned()
                .collect();
            for dc in channels {
                if shared_manifest.cancel.is_cancelled() {
                    break;
                }
                let _ = dc.send_text(msg.clone()).await;
            }
        }
    }));

    // Tasks 2..N: Connect to each WebTorrent WebSocket tracker
    for &tracker_url in TRACKERS {
        let shared_t = Arc::clone(&shared);
        tasks.push(tokio::spawn(async move {
            tracker_loop(tracker_url, shared_t).await;
        }));
    }

    RunningP2PSeeder {
        tasks: Mutex::new(tasks),
        shared,
    }
}

async fn connect_tracker_ws(
    tracker_url: &str,
    proxy: Option<&ProxySettings>,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    String,
> {
    if let Some(p) = proxy {
        let host = tracker_url
            .trim_start_matches("wss://")
            .trim_start_matches("ws://")
            .split('/')
            .next()
            .unwrap_or("")
            .to_string();
        let (domain, port) = if let Some((h, pt)) = host.split_once(':') {
            (h.to_string(), pt.parse::<u16>().unwrap_or(443))
        } else {
            (
                host,
                if tracker_url.starts_with("wss://") {
                    443
                } else {
                    80
                },
            )
        };
        let tcp = connect_tcp_via_proxy(p, &domain, port)
            .await
            .map_err(|e| e.to_string())?;
        let (ws, _) = tokio_tungstenite::client_async_tls(tracker_url, tcp)
            .await
            .map_err(|e| format!("proxied ws tls handshake: {e}"))?;
        Ok(ws)
    } else {
        let (ws, _) = connect_async(tracker_url)
            .await
            .map_err(|e| format!("{e}"))?;
        Ok(ws)
    }
}

async fn tracker_loop(tracker_url: &'static str, shared: Arc<SeederShared>) {
    loop {
        if shared.cancel.is_cancelled() {
            return;
        }
        let ws_res = tokio::select! {
            _ = shared.cancel.cancelled() => return,
            res = connect_tracker_ws(tracker_url, shared.proxy.as_ref()) => res,
        };
        match ws_res {
            Ok(ws_stream) => {
                let _ = shared.log_tx.send(LogEvent::now(
                    "host",
                    "info",
                    format!("[P2P Peer #0] Connected to tracker {tracker_url}"),
                ));
                let (ws_write, mut ws_read) = ws_stream.split();
                let ws_write = Arc::new(Mutex::new(ws_write));

                // Initial announce with WebRTC offers
                if let Err(e) = send_announce(tracker_url, &ws_write, &shared).await {
                    let _ = shared.log_tx.send(LogEvent::now(
                        "host",
                        "warn",
                        format!("[P2P Peer #0] Announce failed on {tracker_url}: {e}"),
                    ));
                }

                let mut announce_tick = tokio::time::interval(ANNOUNCE_INTERVAL);
                announce_tick.tick().await; // skip immediate tick

                loop {
                    tokio::select! {
                        _ = shared.cancel.cancelled() => return,
                        _ = announce_tick.tick() => {
                            if send_announce(tracker_url, &ws_write, &shared).await.is_err() {
                                break;
                            }
                        }
                        msg = ws_read.next() => {
                            match msg {
                                Some(Ok(WsMessage::Text(txt))) => {
                                    let ws_w = Arc::clone(&ws_write);
                                    let sh = Arc::clone(&shared);
                                    tokio::spawn(async move {
                                        let cancel = sh.cancel.clone();
                                        tokio::select! {
                                            _ = cancel.cancelled() => {}
                                            _ = handle_tracker_message(&txt, ws_w, sh) => {}
                                        }
                                    });
                                }
                                Some(Ok(WsMessage::Ping(p))) => {
                                    let _ = ws_write.lock().await.send(WsMessage::Pong(p)).await;
                                }
                                Some(Ok(WsMessage::Close(_))) | None => break,
                                Some(Err(_)) => break,
                                _ => {}
                            }
                        }
                    }
                }
            }
            Err(e) => {
                let _ = shared.log_tx.send(LogEvent::now(
                    "host",
                    "warn",
                    format!("[P2P Peer #0] Tracker {tracker_url} error: {e}"),
                ));
            }
        }
        tokio::select! {
            _ = shared.cancel.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
    }
}

async fn create_peer_connection(shared: &SeederShared) -> Result<Arc<RTCPeerConnection>, String> {
    let pc = shared
        .api
        .new_peer_connection(rtc_config())
        .await
        .map_err(|e| format!("new_peer_connection: {e}"))?;
    Ok(Arc::new(pc))
}

async fn prune_stale_offers(shared: &SeederShared) {
    let now = Instant::now();
    let expired: Vec<PendingOffer> = {
        let mut map = shared.pending_offers.lock().await;
        let stale_keys: Vec<String> = map
            .iter()
            .filter(|(_, v)| now.duration_since(v.created_at) >= PENDING_OFFER_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        stale_keys
            .into_iter()
            .filter_map(|k| map.remove(&k))
            .collect()
    };
    for offer in expired {
        let _ = offer.dc.close().await;
        let _ = offer.pc.close().await;
    }
}

async fn wait_ice_gather(pc: &Arc<RTCPeerConnection>) {
    let mut gather_complete = pc.gathering_complete_promise().await;
    let _ = tokio::time::timeout(ICE_GATHER_TIMEOUT, gather_complete.recv()).await;
}

async fn send_announce<S>(
    tracker_url: &str,
    ws_write: &Arc<Mutex<S>>,
    shared: &Arc<SeederShared>,
) -> Result<(), String>
where
    S: futures_util::Sink<WsMessage> + Unpin,
    S::Error: std::fmt::Display,
{
    prune_stale_offers(shared).await;

    let mut offers_json = Vec::new();
    let current_pending = shared.pending_offers.lock().await.len();
    let slots = MAX_PENDING_OFFERS.saturating_sub(current_pending);
    let count = OFFER_BATCH_SIZE.min(slots);

    for _ in 0..count {
        if shared.cancel.is_cancelled() {
            break;
        }
        let Ok(pc) = create_peer_connection(shared).await else {
            continue;
        };
        let Ok(dc) = pc.create_data_channel(P2P_DATA_CHANNEL_LABEL, None).await else {
            let _ = pc.close().await;
            continue;
        };
        let Ok(offer) = pc.create_offer(None).await else {
            let _ = pc.close().await;
            continue;
        };
        if pc.set_local_description(offer).await.is_err() {
            let _ = pc.close().await;
            continue;
        }
        wait_ice_gather(&pc).await;

        let Some(local_desc) = pc.local_description().await else {
            let _ = pc.close().await;
            continue;
        };
        if shared.cancel.is_cancelled() {
            let _ = dc.close().await;
            let _ = pc.close().await;
            break;
        }

        let offer_id = random_offer_id();
        shared.pending_offers.lock().await.insert(
            offer_id.clone(),
            PendingOffer {
                pc,
                dc,
                created_at: Instant::now(),
            },
        );

        let sanitized_sdp = sanitize_local_sdp(&local_desc.sdp, shared.filter_lan_host);
        offers_json.push(json!({
            "offer_id": offer_id,
            "offer": {
                "type": "offer",
                "sdp": sanitized_sdp,
            }
        }));
    }

    let payload = json!({
        "action": "announce",
        "info_hash": shared.info_hash,
        "peer_id": shared.peer_id,
        "numwant": 10,
        "uploaded": shared.metrics.bytes_sent_total.load(Ordering::Relaxed),
        "downloaded": 0,
        "offers": offers_json,
    })
    .to_string();

    ws_write
        .lock()
        .await
        .send(WsMessage::Text(payload))
        .await
        .map_err(|e| format!("ws send: {e}"))?;

    if !offers_json.is_empty() {
        let _ = shared.log_tx.send(LogEvent::now(
            "host",
            "info",
            format!(
                "[P2P Peer #0] Announced {} WebRTC offer(s) to {tracker_url}",
                offers_json.len()
            ),
        ));
    }

    Ok(())
}

async fn handle_tracker_message<S>(raw: &str, ws_write: Arc<Mutex<S>>, shared: Arc<SeederShared>)
where
    S: futures_util::Sink<WsMessage> + Unpin,
    S::Error: std::fmt::Display,
{
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    if let Some(reason) = val.get("failure reason").and_then(Value::as_str) {
        let _ = shared.log_tx.send(LogEvent::now(
            "host",
            "warn",
            format!("[P2P Peer #0] Tracker rejected announce: {reason}"),
        ));
        return;
    }

    if let Some(ih) = val.get("info_hash").and_then(Value::as_str) {
        if ih != shared.info_hash {
            return;
        }
    }

    let Some(remote_peer_id) = val.get("peer_id").and_then(Value::as_str) else {
        return;
    };
    if remote_peer_id == shared.peer_id {
        return;
    }

    // Incoming WebRTC offer from a viewer
    if let (Some(offer_obj), Some(offer_id)) = (
        val.get("offer"),
        val.get("offer_id").and_then(Value::as_str),
    ) {
        if shared
            .peer_connections
            .lock()
            .await
            .contains_key(remote_peer_id)
        {
            return;
        }
        let Some(sdp) = offer_obj.get("sdp").and_then(Value::as_str) else {
            return;
        };
        let Ok(remote_desc) = RTCSessionDescription::offer(sdp.to_string()) else {
            return;
        };
        let Ok(pc) = create_peer_connection(&shared).await else {
            return;
        };
        if shared.cancel.is_cancelled() {
            let _ = pc.close().await;
            return;
        }

        let remote_id = remote_peer_id.to_string();
        shared
            .peer_connections
            .lock()
            .await
            .insert(remote_id.clone(), Arc::clone(&pc));

        wire_peer_lifecycle(Arc::clone(&pc), remote_id.clone(), Arc::clone(&shared));

        let sh_dc = Arc::clone(&shared);
        let rid_dc = remote_id.clone();
        pc.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
            let sh = Arc::clone(&sh_dc);
            let rid = rid_dc.clone();
            Box::pin(async move {
                attach_data_channel(dc, rid, sh);
            })
        }));

        if pc.set_remote_description(remote_desc).await.is_err() {
            cleanup_peer(&remote_id, &shared).await;
            return;
        }
        let Ok(answer) = pc.create_answer(None).await else {
            cleanup_peer(&remote_id, &shared).await;
            return;
        };
        if pc.set_local_description(answer).await.is_err() {
            cleanup_peer(&remote_id, &shared).await;
            return;
        }
        wait_ice_gather(&pc).await;

        let Some(local_desc) = pc.local_description().await else {
            cleanup_peer(&remote_id, &shared).await;
            return;
        };

        let sanitized_sdp = sanitize_local_sdp(&local_desc.sdp, shared.filter_lan_host);
        let reply = json!({
            "action": "announce",
            "info_hash": shared.info_hash,
            "peer_id": shared.peer_id,
            "to_peer_id": remote_id,
            "offer_id": offer_id,
            "answer": {
                "type": "answer",
                "sdp": sanitized_sdp,
            }
        })
        .to_string();

        let _ = ws_write.lock().await.send(WsMessage::Text(reply)).await;
        return;
    }

    // Incoming WebRTC answer to one of our offers
    if let (Some(answer_obj), Some(offer_id)) = (
        val.get("answer"),
        val.get("offer_id").and_then(Value::as_str),
    ) {
        let Some(pending) = shared.pending_offers.lock().await.remove(offer_id) else {
            return;
        };
        if shared
            .peer_connections
            .lock()
            .await
            .contains_key(remote_peer_id)
        {
            let _ = pending.pc.close().await;
            return;
        }
        let Some(sdp) = answer_obj.get("sdp").and_then(Value::as_str) else {
            let _ = pending.pc.close().await;
            return;
        };
        let Ok(remote_desc) = RTCSessionDescription::answer(sdp.to_string()) else {
            let _ = pending.pc.close().await;
            return;
        };

        let remote_id = remote_peer_id.to_string();
        shared
            .peer_connections
            .lock()
            .await
            .insert(remote_id.clone(), Arc::clone(&pending.pc));

        wire_peer_lifecycle(
            Arc::clone(&pending.pc),
            remote_id.clone(),
            Arc::clone(&shared),
        );
        attach_data_channel(pending.dc, remote_id.clone(), Arc::clone(&shared));

        if pending
            .pc
            .set_remote_description(remote_desc)
            .await
            .is_err()
        {
            cleanup_peer(&remote_id, &shared).await;
        }
    }
}

fn wire_peer_lifecycle(pc: Arc<RTCPeerConnection>, remote_id: String, shared: Arc<SeederShared>) {
    pc.on_peer_connection_state_change(Box::new(move |state: RTCPeerConnectionState| {
        let rid = remote_id.clone();
        let sh = Arc::clone(&shared);
        Box::pin(async move {
            if matches!(
                state,
                RTCPeerConnectionState::Failed
                    | RTCPeerConnectionState::Closed
                    | RTCPeerConnectionState::Disconnected
            ) {
                cleanup_peer(&rid, &sh).await;
            }
        })
    }));
}

async fn cleanup_peer(remote_id: &str, shared: &Arc<SeederShared>) {
    let removed_dc = shared
        .open_channels
        .lock()
        .await
        .remove(remote_id)
        .is_some();
    if removed_dc {
        let count = shared.open_channels.lock().await.len();
        shared.connected_count.store(count, Ordering::Relaxed);
        let short = &remote_id[remote_id.len().saturating_sub(6)..];
        let _ = shared.log_tx.send(LogEvent::now(
            "host",
            "info",
            format!("[P2P Peer #0] Viewer {short} disconnected ({count} active)"),
        ));
    }
    if let Some(pc) = shared.peer_connections.lock().await.remove(remote_id) {
        let _ = pc.close().await;
    }
}

fn attach_data_channel(dc: Arc<RTCDataChannel>, remote_id: String, shared: Arc<SeederShared>) {
    let dc_open = Arc::clone(&dc);
    let rid_open = remote_id.clone();
    let sh_open = Arc::clone(&shared);
    dc.on_open(Box::new(move || {
        let dc = Arc::clone(&dc_open);
        let rid = rid_open.clone();
        let sh = Arc::clone(&sh_open);
        Box::pin(async move {
            let count = {
                let mut map = sh.open_channels.lock().await;
                map.insert(rid.clone(), Arc::clone(&dc));
                map.len()
            };
            sh.connected_count.store(count, Ordering::Relaxed);
            let short = &rid[rid.len().saturating_sub(6)..];
            let _ = sh.log_tx.send(LogEvent::now(
                "host",
                "info",
                format!("[P2P Peer #0] Viewer {short} connected over WebRTC ({count} active)"),
            ));

            let hello = serde_json::to_string(&P2pControlMessage::Hello {
                role: PeerRole::Seeder,
                have: Vec::new(),
            })
            .unwrap_or_default();
            let _ = dc.send_text(hello).await;

            if let Some(snap) = sh.latest_manifest.read().await.clone() {
                let msg = serde_json::to_string(&P2pControlMessage::Manifest {
                    seq: snap.seq,
                    text: snap.text,
                    sig: snap.sig,
                })
                .unwrap_or_default();
                let _ = dc.send_text(msg).await;
            }
        })
    }));

    let dc_msg = Arc::clone(&dc);
    let sh_msg = Arc::clone(&shared);
    dc.on_message(Box::new(move |msg: DataChannelMessage| {
        let dc = Arc::clone(&dc_msg);
        let sh = Arc::clone(&sh_msg);
        Box::pin(async move {
            if !msg.is_string {
                return;
            }
            let Ok(text) = std::str::from_utf8(&msg.data) else {
                return;
            };
            let Ok(P2pControlMessage::Get { req_id, file }) =
                serde_json::from_str::<P2pControlMessage>(text)
            else {
                return;
            };

            tokio::spawn(async move {
                let cancel = sh.cancel.clone();
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = serve_file_over_dc(dc, sh, req_id, file) => {}
                }
            });
        })
    }));

    let rid_close = remote_id;
    let sh_close = shared;
    dc.on_close(Box::new(move || {
        let rid = rid_close.clone();
        let sh = Arc::clone(&sh_close);
        Box::pin(async move {
            cleanup_peer(&rid, &sh).await;
        })
    }));
}

async fn serve_file_over_dc(
    dc: Arc<RTCDataChannel>,
    shared: Arc<SeederShared>,
    req_id: u32,
    file: String,
) {
    if file.starts_with('.') || file.contains('/') || file.contains('\\') {
        let err = serde_json::to_string(&P2pControlMessage::Err {
            req_id,
            msg: "Invalid filename".into(),
        })
        .unwrap_or_default();
        let _ = dc.send_text(err).await;
        return;
    }

    let full_path = shared.hls_dir.join(&file);
    let Ok(data) = tokio::fs::read(&full_path).await else {
        let err = serde_json::to_string(&P2pControlMessage::Err {
            req_id,
            msg: format!("Not found: {file}"),
        })
        .unwrap_or_default();
        let _ = dc.send_text(err).await;
        return;
    };

    shared
        .metrics
        .total_requests
        .fetch_add(1, Ordering::Relaxed);
    shared
        .metrics
        .segment_requests
        .fetch_add(1, Ordering::Relaxed);

    let start = serde_json::to_string(&P2pControlMessage::Start {
        req_id,
        file,
        size: data.len(),
    })
    .unwrap_or_default();
    if dc.send_text(start).await.is_err() {
        return;
    }

    for chunk in data.chunks(CHUNK_SIZE) {
        while dc.buffered_amount().await > MAX_BUFFERED_AMOUNT {
            tokio::select! {
                _ = shared.cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
        }
        if shared.cancel.is_cancelled() {
            return;
        }
        let frame = encode_binary_chunk_frame(req_id, chunk);
        if dc.send(&Bytes::from(frame)).await.is_err() {
            return;
        }
        shared
            .metrics
            .bytes_sent_total
            .fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }

    let end = serde_json::to_string(&P2pControlMessage::End { req_id }).unwrap_or_default();
    let _ = dc.send_text(end).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeder_peer_id_is_anonymous_and_random() {
        let id1 = generate_seeder_peer_id();
        let id2 = generate_seeder_peer_id();
        assert_eq!(id1.len(), 20);
        assert_eq!(id2.len(), 20);
        assert_ne!(id1, id2);
        assert!(!id1.starts_with("-SP0S01-"));
        assert!(id1.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn sanitize_local_sdp_strips_mdns_and_private_lan_host_when_vpn_active() {
        let sdp = concat!(
            "v=0\r\n",
            "a=candidate:1 1 udp 2122260223 192.168.1.42 54321 typ host\r\n",
            "a=candidate:2 1 udp 2122260222 abcdef.local 54322 typ host\r\n",
            "a=candidate:3 1 udp 1686052607 203.0.113.10 54323 typ srflx raddr 0.0.0.0 rport 0\r\n"
        );

        let filtered = sanitize_local_sdp(sdp, true);
        assert!(!filtered.contains("192.168.1.42"));
        assert!(!filtered.contains("abcdef.local"));
        assert!(filtered.contains("203.0.113.10"));

        let unfiltered_lan = sanitize_local_sdp(sdp, false);
        assert!(unfiltered_lan.contains("192.168.1.42"));
        assert!(!unfiltered_lan.contains("abcdef.local"));
        assert!(unfiltered_lan.contains("203.0.113.10"));
    }

    #[tokio::test]
    async fn stop_works_while_another_arc_clone_is_alive() {
        let dir =
            std::env::temp_dir().join(format!("streampeer-p2p-stop-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        let signing_key = crate::crypto::generate_manifest_signer();
        let metrics = Arc::new(OriginMetrics::new(60, 10));
        let (log_tx, _log_rx) = mpsc::unbounded_channel();

        let seeder = Arc::new(start_p2p_seeder(
            "0123456789abcdef0123456789abcdef01234567".to_string(),
            dir.clone(),
            signing_key,
            metrics,
            VpnRoutingContext::default(),
            log_tx,
        ));

        // Simulate stats_task holding a cloned Arc while stop() is called.
        let stats_clone = Arc::clone(&seeder);
        tokio::time::timeout(Duration::from_secs(5), seeder.stop())
            .await
            .expect("P2PSeeder::stop(&self) timed out");

        assert!(seeder.shared.cancel.is_cancelled());
        assert!(seeder.tasks.lock().await.is_empty());
        assert_eq!(seeder.connected_peers(), 0);

        // Calling stop() on the surviving Arc clone is also safe and idempotent.
        stats_clone.stop().await;
        assert_eq!(stats_clone.connected_peers(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct P2pProtocolVectors {
        data_channel_label: String,
        origin_url: String,
        chunk_size_bytes: usize,
        max_buffered_amount_bytes: usize,
        trackers: Vec<String>,
        stun_servers: Vec<String>,
        info_hash_vectors: Vec<InfoHashVector>,
        control_messages: Vec<ControlMessageVector>,
        binary_chunk_frames: Vec<BinaryFrameVector>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct InfoHashVector {
        name: String,
        swarm_id: String,
        expected_ascii: String,
    }

    #[derive(Deserialize)]
    struct ControlMessageVector {
        name: String,
        #[serde(rename = "type")]
        msg_type: String,
        json: Value,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BinaryFrameVector {
        name: String,
        req_id: u32,
        payload_hex: String,
        payload_base64: String,
        frame_hex: String,
        frame_base64: String,
    }

    #[test]
    fn matches_canonical_p2p_protocol_vectors() {
        use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine};

        let vecs: P2pProtocolVectors =
            serde_json::from_str(include_str!("../../../docs/p2p-protocol-vectors.json"))
                .expect("parse docs/p2p-protocol-vectors.json");

        assert_eq!(vecs.data_channel_label, P2P_DATA_CHANNEL_LABEL);
        assert_eq!(vecs.origin_url, DIRECT_P2P_ORIGIN_URL);
        assert_eq!(vecs.chunk_size_bytes, CHUNK_SIZE);
        assert_eq!(vecs.max_buffered_amount_bytes, MAX_BUFFERED_AMOUNT);
        assert_eq!(
            vecs.trackers,
            TRACKERS
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            vecs.stun_servers,
            STUN_SERVERS
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );

        for ih in &vecs.info_hash_vectors {
            let computed = swarm_id_to_info_hash(&ih.swarm_id);
            assert_eq!(computed, ih.expected_ascii, "info_hash vector {}", ih.name);
        }

        for cm in &vecs.control_messages {
            let parsed: P2pControlMessage = serde_json::from_value(cm.json.clone())
                .unwrap_or_else(|e| panic!("failed parsing control vector {}: {e}", cm.name));
            let reserialized = serde_json::to_value(&parsed).unwrap();
            assert_eq!(
                reserialized, cm.json,
                "control vector {} round-trip mismatch",
                cm.name
            );
            assert_eq!(reserialized["t"], cm.msg_type);
        }

        for bf in &vecs.binary_chunk_frames {
            let payload = hex::decode(&bf.payload_hex).expect("valid payloadHex");
            assert_eq!(
                BASE64_STD.encode(&payload),
                bf.payload_base64,
                "payload base64 mismatch for {}",
                bf.name
            );
            let encoded = encode_binary_chunk_frame(bf.req_id, &payload);
            assert_eq!(
                hex::encode(&encoded),
                bf.frame_hex,
                "frameHex mismatch for {}",
                bf.name
            );
            assert_eq!(
                BASE64_STD.encode(&encoded),
                bf.frame_base64,
                "frameBase64 mismatch for {}",
                bf.name
            );
            let (dec_req_id, dec_payload) =
                decode_binary_chunk_frame(&encoded).expect("decode valid frame");
            assert_eq!(dec_req_id, bf.req_id, "decoded reqId for {}", bf.name);
            assert_eq!(
                dec_payload,
                payload.as_slice(),
                "decoded payload for {}",
                bf.name
            );
        }
        assert!(decode_binary_chunk_frame(&[0u8; 3]).is_none());
    }

    #[test]
    fn swarm_id_to_info_hash_is_deterministic_and_20_bytes() {
        let swarm_id = "0102030405060708090a0b0c0d0e0f1011121314aaaaaaaaaaaaaaaaaaaaaaaa";
        let h1 = swarm_id_to_info_hash(swarm_id);
        let h2 = swarm_id_to_info_hash(&format!("  {swarm_id}  "));
        assert_eq!(h1, h2);
        assert_eq!(h1.chars().count(), 20);
        let expected: String = (1u8..=20).map(|b| b as char).collect();
        assert_eq!(h1, expected);

        // Short or invalid hex zero-pads up to 20 bytes
        let short = swarm_id_to_info_hash("4142");
        assert_eq!(short.chars().count(), 20);
        assert!(short.starts_with("AB\0"));

        let invalid = swarm_id_to_info_hash("not-hex!");
        assert_eq!(invalid, "\0".repeat(20));
    }

    #[test]
    fn parse_media_sequence_handles_valid_missing_and_malformed_tags() {
        let valid = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:42\n#EXTINF:10.0,\nseg_00042.ts\n";
        assert_eq!(parse_media_sequence(valid), 42);

        let crlf_and_spaces = "#EXTM3U\r\n#EXT-X-MEDIA-SEQUENCE:  1337 \r\n";
        assert_eq!(parse_media_sequence(crlf_and_spaces), 1337);

        let missing = "#EXTM3U\n#EXT-X-TARGETDURATION:10\n";
        assert_eq!(parse_media_sequence(missing), 0);

        for malformed in [
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:abc\n",
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:-5\n",
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:\n",
        ] {
            assert_eq!(
                parse_media_sequence(malformed),
                0,
                "malformed playlist `{malformed}` should default to 0"
            );
        }
    }

    #[test]
    fn binary_chunk_frame_roundtrips_empty_multi_chunk_and_rejects_truncated() {
        // 1. Empty payload roundtrip + exact 4-byte LE reqId header
        let req_id = 0x0403_0201u32;
        let empty_frame = encode_binary_chunk_frame(req_id, &[]);
        assert_eq!(empty_frame, vec![0x01, 0x02, 0x03, 0x04]);
        let (dec_id, dec_empty) = decode_binary_chunk_frame(&empty_frame).unwrap();
        assert_eq!(dec_id, req_id);
        assert!(dec_empty.is_empty());

        // 2. Multi-chunk payload spanning > 2 * CHUNK_SIZE bytes
        let total_len = CHUNK_SIZE * 2 + 321;
        let original: Vec<u8> = (0..total_len).map(|i| (i % 251) as u8).collect();
        let mut reassembled = Vec::with_capacity(total_len);
        let mut chunk_count = 0usize;
        for chunk in original.chunks(CHUNK_SIZE) {
            let frame = encode_binary_chunk_frame(99, chunk);
            let (id, payload) = decode_binary_chunk_frame(&frame).unwrap();
            assert_eq!(id, 99);
            reassembled.extend_from_slice(payload);
            chunk_count += 1;
        }
        assert_eq!(chunk_count, 3);
        assert_eq!(reassembled, original);

        // 3. Truncated frames (< 4 bytes) must return None
        for len in 0..4 {
            assert!(decode_binary_chunk_frame(&vec![0xaa; len]).is_none());
        }
    }

    #[test]
    fn p2p_control_message_json_parsing_and_error_handling() {
        let samples = [
            r#"{"t":"hello","role":"seeder","have":["seg_00001.ts"]}"#,
            r#"{"t":"manifest","seq":7,"text":"EXTM3U","sig":"sig_b64"}"#,
            r#"{"t":"have","file":"seg_00002.ts"}"#,
            r#"{"t":"get","reqId":12,"file":"seg_00002.ts"}"#,
            r#"{"t":"start","reqId":12,"file":"seg_00002.ts","size":4096}"#,
            r#"{"t":"end","reqId":12}"#,
            r#"{"t":"err","reqId":12,"msg":"Not found"}"#,
        ];
        for raw in samples {
            let msg: P2pControlMessage = serde_json::from_str(raw).unwrap();
            let roundtrip: Value =
                serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
            let orig: Value = serde_json::from_str(raw).unwrap();
            assert_eq!(roundtrip, orig);
        }

        for bad in [
            "",
            "not-json",
            r#"{"t":"unknown","reqId":1}"#,
            r#"{"t":"get","reqId":1}"#,
            r#"{"t":"get","reqId":"bad","file":"seg_00001.ts"}"#,
            r#"{"t":"hello","role":"admin","have":[]}"#,
        ] {
            assert!(
                serde_json::from_str::<P2pControlMessage>(bad).is_err(),
                "expected `{bad}` to fail parsing"
            );
        }
    }

    #[tokio::test]
    async fn handle_tracker_message_handles_errors_mismatches_and_malformed_payloads() {
        let (log_tx, mut log_rx) = mpsc::unbounded_channel();
        let api = APIBuilder::new().build();
        let shared = Arc::new(SeederShared {
            api,
            proxy: None,
            filter_lan_host: false,
            peer_id: "selfPeerId0000000001".to_string(),
            info_hash: "01234567890123456789".to_string(),
            hls_dir: std::env::temp_dir(),
            signing_key: Arc::new(crate::crypto::generate_manifest_signer()),
            metrics: Arc::new(OriginMetrics::new(60, 10)),
            log_tx,
            cancel: CancelToken::new(),
            latest_manifest: RwLock::new(None),
            open_channels: Mutex::new(HashMap::new()),
            peer_connections: Mutex::new(HashMap::new()),
            pending_offers: Mutex::new(HashMap::new()),
            connected_count: AtomicUsize::new(0),
        });

        let ws_write = Arc::new(Mutex::new(futures_util::sink::drain::<WsMessage>()));

        // Malformed JSON is ignored cleanly
        handle_tracker_message("{not json", Arc::clone(&ws_write), Arc::clone(&shared)).await;

        // Failure reason logs a warning without panicking
        handle_tracker_message(
            r#"{"failure reason":"info_hash rejected"}"#,
            Arc::clone(&ws_write),
            Arc::clone(&shared),
        )
        .await;
        let warn_log = log_rx.try_recv().expect("expected tracker failure warning");
        assert_eq!(warn_log.level, "warn");
        assert!(warn_log.message.contains("info_hash rejected"));

        // Mismatched info_hash, own peer_id, missing peer_id, unknown offer_id, invalid SDP
        for payload in [
            r#"{"info_hash":"wrong_hash_000000000","peer_id":"viewer01"}"#,
            r#"{"info_hash":"01234567890123456789","peer_id":"selfPeerId0000000001"}"#,
            r#"{"info_hash":"01234567890123456789"}"#,
            r#"{"info_hash":"01234567890123456789","peer_id":"viewer01","offer_id":"unknown","answer":{"type":"answer","sdp":"v=0"}}"#,
            r#"{"info_hash":"01234567890123456789","peer_id":"viewer01","offer_id":"off1","offer":{"type":"offer"}}"#,
        ] {
            handle_tracker_message(payload, Arc::clone(&ws_write), Arc::clone(&shared)).await;
        }
        assert!(shared.peer_connections.lock().await.is_empty());
        assert!(shared.pending_offers.lock().await.is_empty());
    }
}
