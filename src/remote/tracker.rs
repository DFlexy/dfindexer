// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Seeds/leechers pelos trackers (porte de `tracker/service.py`): scrape HTTP e UDP, lista
//! dinâmica de trackers públicos, cache por hash e circuit breaker.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::stream::{FuturesUnordered, StreamExt};
use reqwest::header::{HeaderValue, ACCEPT, USER_AGENT};
use tokio::net::UdpSocket;
use tokio::sync::Semaphore;

use super::bencode::{self, Value};
use super::socks_udp::{SocksProxy, SocksUdp};
use super::store::{Peers, RemoteStore, TRACKER_BREAKER};
use crate::config::Config;
use crate::http::proxy_url;

const PROTOCOL_ID: u64 = 0x41727101980;
const ACTION_CONNECT: u32 = 0;
const ACTION_SCRAPE: u32 = 2;
const UDP_TIMEOUT: Duration = Duration::from_millis(500);
const UDP_RETRIES: u32 = 2;
const HTTP_TIMEOUT: Duration = Duration::from_secs(4);
const BATCH_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ZERO_RESPONSES: u32 = 2;
const TIMEOUT_THRESHOLD: u32 = 3;
const LIST_CACHE_SECS: u64 = 24 * 3600;
const TRACKER_SOURCES: [&str; 2] = [
    "https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all_http.txt",
    "https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all_https.txt",
];

fn transaction_id() -> u32 {
    uuid::Uuid::new_v4().as_u128() as u32
}

/// `_announce_to_scrape_url` (com as mesmas regras, inclusive a troca de `/announce` no fim).
fn announce_to_scrape_url(announce: &str) -> Option<String> {
    let url = announce.trim();
    let lower = url.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let (rest, fragment) = match url.split_once('#') {
        Some((r, f)) => (r, Some(f)),
        None => (url, None),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((r, q)) => (r, Some(q)),
        None => (rest, None),
    };
    let (scheme, after) = rest.split_once("://")?;
    let (netloc, path) = match after.find('/') {
        Some(i) => (&after[..i], &after[i..]),
        None => (after, ""),
    };
    let trimmed = path.trim_end_matches('/');
    let path = if trimmed.is_empty() { "/announce" } else { trimmed };
    let new_path = if let Some(base) = path.strip_suffix("/announce") {
        format!("{base}scrape")
    } else if path.contains("/announce") {
        path.replace("/announce", "/scrape")
    } else {
        format!("{path}/scrape")
    };
    let new_path = if !netloc.is_empty() && !new_path.starts_with('/') { format!("/{new_path}") } else { new_path };
    let mut out = format!("{scheme}://{netloc}{new_path}");
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = fragment.filter(|f| !f.is_empty()) {
        out.push('#');
        out.push_str(f);
    }
    Some(out)
}

fn sanitize_tracker(url: &str) -> Option<String> {
    let mut normalized = url.trim().to_string();
    if normalized.is_empty() {
        return None;
    }
    for token in ["/anunciar", "/Anunciar", "/ANUNCIAR", "/anunc", "/Anunc", "/ANUNC"] {
        if normalized.contains(token) {
            normalized = normalized.replace(token, "/announce");
        }
    }
    Some(normalized)
}

fn is_tracker_url(url: &str) -> bool {
    let lower = url.trim().to_lowercase();
    !lower.is_empty() && (lower.starts_with("udp://") || lower.starts_with("http://") || lower.starts_with("https://"))
}

fn percent_encode_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect()
}

/// Canal UDP: direto ou pelo proxy SOCKS5.
enum Channel {
    Direct(UdpSocket, SocketAddr),
    Socks(SocksUdp, String, u16),
}

impl Channel {
    async fn send(&self, data: &[u8]) -> std::io::Result<()> {
        match self {
            Channel::Direct(sock, addr) => sock.send_to(data, *addr).await.map(|_| ()),
            Channel::Socks(socks, host, port) => socks.send_to(data, host, *port).await,
        }
    }

    /// Recebe até `max` bytes (o resto do datagrama é descartado, como no `recvfrom(n)`).
    async fn recv(&self, max: usize) -> Option<std::io::Result<Vec<u8>>> {
        let result = tokio::time::timeout(UDP_TIMEOUT, async {
            match self {
                Channel::Direct(sock, _) => {
                    let mut buf = vec![0u8; 2048];
                    let n = sock.recv(&mut buf).await?;
                    buf.truncate(n.min(max));
                    Ok(buf)
                }
                Channel::Socks(socks, _, _) => {
                    let mut buf = Vec::new();
                    socks.recv(&mut buf).await?;
                    buf.truncate(max);
                    Ok(buf)
                }
            }
        })
        .await;
        result.ok()
    }
}

#[derive(Debug)]
enum UdpError {
    Timeout,
    Other(String),
}

pub struct TrackerService {
    store: Arc<RemoteStore>,
    http: reqwest::Client,
    list_client: reqwest::Client,
    socks: Option<SocksProxy>,
    workers: usize,
    list_memory: Mutex<(Vec<String>, Option<Instant>)>,
}

impl TrackerService {
    pub fn new(config: &Config, store: Arc<RemoteStore>) -> anyhow::Result<Self> {
        let proxy = proxy_url(config);
        let with_proxy = |builder: reqwest::ClientBuilder| match proxy.as_deref().map(reqwest::Proxy::all) {
            Some(Ok(p)) => builder.proxy(p),
            _ => builder,
        };
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("DFIndexer/1.0 (Tracker Scrape)"));
        headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
        let http = with_proxy(
            reqwest::Client::builder()
                .default_headers(headers)
                .connect_timeout(HTTP_TIMEOUT)
                .timeout(HTTP_TIMEOUT * 2),
        )
        .build()?;
        let list_client = with_proxy(
            reqwest::Client::builder()
                .user_agent("DFIndexer/1.0")
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(20)),
        )
        .build()?;

        let socks = proxy.as_deref().filter(|p| p.starts_with("socks5://") || p.starts_with("socks5h://")).and_then(|_| {
            let host = config.proxy_host.as_deref()?.trim().to_string();
            let port = config.proxy_port.as_deref()?.trim().parse::<u16>().ok()?;
            let clean = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            Some(SocksProxy { host, port, user: clean(&config.proxy_user), pass: clean(&config.proxy_pass) })
        });

        Ok(Self {
            store,
            http,
            list_client,
            socks,
            workers: config.tracker_max_workers.max(1),
            list_memory: Mutex::new((Vec::new(), None)),
        })
    }

    // ---------- lista dinâmica ----------

    async fn dynamic_trackers(&self) -> Vec<String> {
        let redis = self.store.redis.connection().await.is_some();
        if redis {
            if let Some(list) = self.store.tracker_list_get().await {
                return list;
            }
        } else {
            let memory = self.list_memory.lock().unwrap_or_else(|e| e.into_inner());
            if memory.1.is_some_and(|until| Instant::now() < until) && !memory.0.is_empty() {
                return memory.0.clone();
            }
        }

        let memory_fallback = || {
            let memory = self.list_memory.lock().unwrap_or_else(|e| e.into_inner());
            memory.0.clone()
        };
        if self.store.breaker_open(TRACKER_BREAKER).await {
            tracing::debug!("Circuit breaker: pulando trackers remotos");
            return if redis { Vec::new() } else { memory_fallback() };
        }
        if let Some(list) = self.fetch_remote_list().await {
            if redis {
                self.store.tracker_list_set(&list).await;
            } else {
                let mut memory = self.list_memory.lock().unwrap_or_else(|e| e.into_inner());
                *memory = (list.clone(), Some(Instant::now() + Duration::from_secs(LIST_CACHE_SECS)));
            }
            return list;
        }
        if !redis {
            let fallback = memory_fallback();
            if !fallback.is_empty() {
                tracing::debug!("Falha ao buscar trackers remotos - usando cache em memória como fallback (Redis desativado)");
                return fallback;
            }
        }
        tracing::error!("Falha ao obter lista dinâmica de trackers.");
        Vec::new()
    }

    async fn fetch_remote_list(&self) -> Option<Vec<String>> {
        for source in TRACKER_SOURCES {
            let mut attempt = 0;
            let response = loop {
                attempt += 1;
                match self.list_client.get(source).send().await {
                    Ok(r) if attempt == 1 && matches!(r.status().as_u16(), 429 | 500 | 502 | 503 | 504) => continue,
                    other => break other,
                }
            };
            match response {
                Ok(r) if r.status().is_success() => {
                    let Ok(text) = r.text().await else { continue };
                    let trackers: Vec<String> = text
                        .lines()
                        .map(str::trim)
                        .filter(|t| !t.is_empty() && is_tracker_url(t))
                        .map(str::to_string)
                        .collect();
                    if !trackers.is_empty() {
                        self.store.breaker_success(TRACKER_BREAKER, &["timeouts"], false).await;
                        return Some(trackers);
                    }
                }
                Ok(r) => tracing::debug!("HTTP {}: {source}", r.status().as_u16()),
                Err(e) if e.is_timeout() => {
                    if self.store.breaker_record(TRACKER_BREAKER, "timeouts", TIMEOUT_THRESHOLD).await {
                        tracing::warn!(
                            "Circuit breaker aberto: {TIMEOUT_THRESHOLD} timeouts consecutivos. Tracker desabilitado por {}s",
                            TRACKER_BREAKER.disable_secs
                        );
                    }
                    tracing::debug!("Timeout: {source}");
                }
                Err(e) => tracing::debug!("Connection error: {source} - {}", e.to_string().chars().take(50).collect::<String>()),
            }
        }
        None
    }

    // ---------- scrape ----------

    /// `get_peers_bulk`: (leechers, seeders) por hash. Hash sem resposta recebe (0, 0).
    pub async fn peers_bulk(&self, wanted: Vec<(String, Vec<String>)>) -> HashMap<String, Peers> {
        let mut results = HashMap::new();
        let mut todo = Vec::new();
        for (hash, trackers) in wanted {
            if hash.is_empty() {
                continue;
            }
            match self.store.peers_get(&hash).await {
                Some(peers) => {
                    results.insert(hash, peers);
                }
                None => todo.push((hash, trackers)),
            }
        }
        if todo.is_empty() {
            return results;
        }

        let dynamic = Arc::new(self.dynamic_trackers().await);
        let slots = Semaphore::new(self.workers);
        let mut pending: HashSet<String> = todo.iter().map(|(h, _)| h.clone()).collect();
        let mut tasks: FuturesUnordered<_> = todo
            .into_iter()
            .map(|(hash, trackers)| {
                let dynamic = Arc::clone(&dynamic);
                let slots = &slots;
                async move {
                    let _slot = slots.acquire().await;
                    let peers = self.scrape_info_hash(&hash, &trackers, &dynamic).await;
                    (hash, peers)
                }
            })
            .collect();

        let deadline = tokio::time::Instant::now() + BATCH_TIMEOUT;
        loop {
            match tokio::time::timeout_at(deadline, tasks.next()).await {
                Ok(Some((hash, peers))) => {
                    pending.remove(&hash);
                    match peers {
                        Some(peers) => {
                            self.store.peers_set(&hash, peers).await;
                            results.insert(hash, peers);
                        }
                        None => {
                            results.insert(hash, Peers { leech: 0, seed: 0 });
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    tracing::debug!(
                        "Tracker batch: timeout/erro após {}s, {} pendentes recebem (0,0)",
                        BATCH_TIMEOUT.as_secs(),
                        pending.len()
                    );
                    break;
                }
            }
        }
        for hash in pending {
            results.insert(hash, Peers { leech: 0, seed: 0 });
        }
        results
    }

    async fn scrape_info_hash(&self, info_hash: &str, trackers: &[String], dynamic: &[String]) -> Option<Peers> {
        let hash = info_hash.to_lowercase();
        let Some(hash_bytes) = hex_to_bytes(&hash) else {
            tracing::debug!("Invalid info_hash: {}", hash.chars().take(16).collect::<String>());
            return None;
        };
        let mut seen = HashSet::new();
        let combined: Vec<String> = trackers
            .iter()
            .filter_map(|t| sanitize_tracker(t))
            .chain(dynamic.iter().cloned())
            .filter(|t| !t.is_empty() && seen.insert(t.clone()))
            .collect();
        let http: Vec<&String> = combined
            .iter()
            .filter(|t| {
                let l = t.to_lowercase();
                l.starts_with("http://") || l.starts_with("https://")
            })
            .collect();
        let udp: Vec<&String> = combined.iter().filter(|t| t.to_lowercase().starts_with("udp://")).collect();

        let mut best: Option<Peers> = None;
        let mut zero_count = 0;
        for tracker in http {
            if let Some(peers) = self.scrape_http(tracker, &hash_bytes).await {
                if peers.seed > 0 || peers.leech > 0 {
                    return Some(peers);
                }
                best.get_or_insert(peers);
                zero_count += 1;
                if zero_count >= MAX_ZERO_RESPONSES {
                    break;
                }
            }
        }
        if zero_count >= MAX_ZERO_RESPONSES && best.is_some() {
            return best;
        }
        for tracker in udp {
            match self.scrape_udp(tracker, &hash_bytes).await {
                Ok(peers) => {
                    if peers.seed > 0 || peers.leech > 0 {
                        return Some(peers);
                    }
                    best.get_or_insert(peers);
                    zero_count += 1;
                    if zero_count >= MAX_ZERO_RESPONSES {
                        break;
                    }
                }
                Err(UdpError::Timeout) => tracing::debug!("Tracker {tracker}: timeout"),
                Err(UdpError::Other(msg)) => tracing::debug!("Tracker {tracker}: {msg}"),
            }
        }
        best
    }

    async fn scrape_http(&self, tracker: &str, hash: &[u8]) -> Option<Peers> {
        if hash.len() != 20 {
            return None;
        }
        let url = format!("{}?info_hash={}", announce_to_scrape_url(tracker)?, percent_encode_bytes(hash));
        let response = self.http.get(&url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let data = response.bytes().await.ok()?;
        let decoded = bencode::decode_scrape(&data)?;
        if decoded.contains_key(b"failure reason".as_slice()) {
            return None;
        }
        let files = decoded.get(b"files".as_slice())?.as_dict()?;
        let info = files.get(hash)?.as_dict()?;
        let number = |key: &[u8]| match info.get(key) {
            Some(Value::Int(n)) => (*n).max(0) as u64,
            Some(Value::Bytes(b)) => std::str::from_utf8(b).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0),
            _ => 0,
        };
        Some(Peers { leech: number(b"incomplete"), seed: number(b"complete") })
    }

    async fn scrape_udp(&self, tracker: &str, hash: &[u8]) -> Result<Peers, UdpError> {
        let (host, port) = parse_udp_tracker(tracker).ok_or_else(|| UdpError::Other("tracker inválido".into()))?;
        let channel = self.open_channel(&host, port).await?;

        let tid = transaction_id();
        let mut packet = PROTOCOL_ID.to_be_bytes().to_vec();
        packet.extend_from_slice(&ACTION_CONNECT.to_be_bytes());
        packet.extend_from_slice(&tid.to_be_bytes());
        let mut connection_id = None;
        for attempt in 0..=UDP_RETRIES {
            channel.send(&packet).await.map_err(|e| UdpError::Other(e.to_string()))?;
            match channel.recv(16).await {
                None if attempt >= UDP_RETRIES => return Err(UdpError::Timeout),
                None => continue,
                Some(Err(e)) => return Err(UdpError::Other(e.to_string())),
                Some(Ok(data)) => {
                    if data.len() != 16 {
                        return Err(UdpError::Other("Resposta CONNECT inválida.".into()));
                    }
                    let action = u32::from_be_bytes(data[0..4].try_into().unwrap_or_default());
                    let resp_tid = u32::from_be_bytes(data[4..8].try_into().unwrap_or_default());
                    if action != ACTION_CONNECT || resp_tid != tid {
                        return Err(UdpError::Other("Resposta CONNECT divergente.".into()));
                    }
                    connection_id = Some(u64::from_be_bytes(data[8..16].try_into().unwrap_or_default()));
                    break;
                }
            }
        }
        let connection_id = connection_id.ok_or(UdpError::Timeout)?;

        let tid = transaction_id();
        let mut packet = connection_id.to_be_bytes().to_vec();
        packet.extend_from_slice(&ACTION_SCRAPE.to_be_bytes());
        packet.extend_from_slice(&tid.to_be_bytes());
        packet.extend_from_slice(hash);
        for attempt in 0..=UDP_RETRIES {
            channel.send(&packet).await.map_err(|e| UdpError::Other(e.to_string()))?;
            match channel.recv(20).await {
                None if attempt >= UDP_RETRIES => return Err(UdpError::Timeout),
                None => continue,
                Some(Err(e)) => return Err(UdpError::Other(e.to_string())),
                Some(Ok(data)) => {
                    if data.len() < 20 {
                        if attempt >= UDP_RETRIES {
                            return Err(UdpError::Other("Resposta SCRAPE incompleta.".into()));
                        }
                        continue;
                    }
                    let word = |i: usize| u32::from_be_bytes(data[i..i + 4].try_into().unwrap_or_default());
                    if word(4) != tid || word(0) != ACTION_SCRAPE {
                        return Err(UdpError::Other("Resposta SCRAPE divergente.".into()));
                    }
                    return Ok(Peers { seed: word(8) as u64, leech: word(16) as u64 });
                }
            }
        }
        Err(UdpError::Timeout)
    }

    async fn open_channel(&self, host: &str, port: u16) -> Result<Channel, UdpError> {
        if let Some(proxy) = &self.socks {
            match SocksUdp::open(proxy).await {
                Ok(socks) => return Ok(Channel::Socks(socks, host.to_string(), port)),
                Err(e) => tracing::debug!("Erro ao configurar proxy SOCKS5 para UDP: {e}"),
            }
        }
        let addr = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| UdpError::Other("DNS error".into()))?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| UdpError::Other("DNS error".into()))?;
        let socket =
            UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.map_err(|e| UdpError::Other(e.to_string()))?;
        Ok(Channel::Direct(socket, addr))
    }
}

/// `udp://host:porta/...` → (host, porta). Sem porta usa 80.
fn parse_udp_tracker(url: &str) -> Option<(String, u16)> {
    let stripped = url.trim();
    if !stripped.to_lowercase().starts_with("udp://") {
        return None;
    }
    let without = &stripped[6..];
    let without = without.split('/').next().unwrap_or("");
    let (host, port) = match without.split_once(':') {
        Some((h, p)) => (h, p.trim().parse::<u16>().ok()?),
        None => (without, 80),
    };
    (!host.is_empty()).then(|| (host.to_string(), port))
}
