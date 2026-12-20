// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Metadata dos torrents pelo iTorrents (porte de `magnet/metadata.py` e `metadata_async.py`):
//! baixa só o começo do .torrent e lê tamanho, nome, data de criação e IMDb.
//!
//! Proteções: cache (Redis ou memória), cache de falhas, circuit breaker, trava por hash,
//! limite de requisições por segundo e de requisições simultâneas.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderValue, ACCEPT_ENCODING, RANGE, USER_AGENT};
use reqwest::StatusCode;
use tokio::sync::Semaphore;

use super::bencode;
use super::store::{Metadata, RemoteStore, METADATA_BREAKER};
use crate::config::Config;

const MAX_BYTES: usize = 512 * 1024;
const TIMEOUT_THRESHOLD: u32 = 3;
const ERROR_503_THRESHOLD: u32 = 5;
const FAILURE_TTL: u64 = 60;
const FAILURE_503_TTL: u64 = 300;
const NOT_FOUND_TTL: u64 = 120;
const MAX_HASH_LOCKS: usize = 500;

/// Limite de requisições: rajada de 10 e depois uma a cada 150 ms (igual ao Python).
struct RateLimiter {
    state: tokio::sync::Mutex<(Option<Instant>, i64)>,
}

const MIN_INTERVAL: f64 = 0.15;
const BURST: i64 = 10;

impl RateLimiter {
    async fn wait(&self) {
        let mut state = self.state.lock().await;
        let (last, tokens) = &mut *state;
        let mut now = Instant::now();
        let elapsed = |now: Instant, last: &Option<Instant>| last.map_or(f64::INFINITY, |l| (now - l).as_secs_f64());
        let mut since = elapsed(now, last);
        if since >= MIN_INTERVAL {
            let add = if since.is_finite() { (since / MIN_INTERVAL) as i64 } else { BURST };
            *tokens = (*tokens + add).min(BURST);
        }
        if *tokens <= 0 {
            let wait = MIN_INTERVAL - since;
            if wait > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                now = Instant::now();
                since = elapsed(now, last);
                if since >= MIN_INTERVAL {
                    *tokens = ((since / MIN_INTERVAL) as i64).min(BURST);
                }
            }
        }
        *tokens -= 1;
        *last = Some(now);
    }
}

/// Resultado de um download do cabeçalho do .torrent.
enum Download {
    Data(Vec<u8>),
    Missing,
    Timeout,
    Unavailable,
}

pub struct MetadataService {
    client: reqwest::Client,
    base_url: String,
    store: Arc<RemoteStore>,
    rate: RateLimiter,
    slots: Semaphore,
    hash_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl MetadataService {
    pub fn new(config: &Config, proxy: Option<&str>, store: Arc<RemoteStore>) -> anyhow::Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("TorrentMetadataService/1.0"));
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        let builder = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(7))
            .pool_max_idle_per_host(20);
        let builder = match proxy.map(reqwest::Proxy::all) {
            Some(Ok(p)) => builder.proxy(p),
            _ => builder,
        };
        Ok(Self {
            client: builder.build()?,
            base_url: config.itorrents_url.clone(),
            store,
            rate: RateLimiter { state: tokio::sync::Mutex::new((None, BURST)) },
            slots: Semaphore::new(config.metadata_max_concurrent.max(1)),
            hash_locks: Mutex::new(HashMap::new()),
        })
    }

    fn hash_lock(&self, hash: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.hash_locks.lock().unwrap_or_else(|e| e.into_inner());
        if locks.len() > MAX_HASH_LOCKS {
            locks.retain(|key, lock| key == hash || Arc::strong_count(lock) > 1);
        }
        Arc::clone(locks.entry(hash.to_string()).or_default())
    }

    /// Só o cache, sem rede (`MetadataCache().get`).
    pub async fn cached(&self, info_hash: &str) -> Option<Arc<Metadata>> {
        self.store.metadata_get(info_hash).await
    }

    /// `fetch_metadata_from_itorrents`: cache → circuit breaker → falha recente → download.
    /// `scraper_name`/`title` só servem para o log.
    pub async fn fetch(&self, info_hash: &str, scraper_name: Option<&str>, title: Option<&str>) -> Option<Arc<Metadata>> {
        let hash = info_hash.to_lowercase();
        if hash.len() != 40 {
            return None;
        }
        if let Some(cached) = self.store.metadata_get(&hash).await {
            return Some(cached);
        }
        if self.store.breaker_open(METADATA_BREAKER).await || self.store.metadata_failure_cached(&hash).await {
            return None;
        }

        let lock = self.hash_lock(&hash);
        let _guard = lock.lock().await;
        if let Some(cached) = self.store.metadata_get(&hash).await {
            return Some(cached);
        }

        let mut log_parts = Vec::new();
        if let Some(name) = scraper_name {
            log_parts.push(format!("[{name}]"));
        }
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            log_parts.push(title.chars().take(120).collect());
        }
        log_parts.push(format!("(hash: {hash})"));
        let log_id = log_parts.join(" ");

        let data = {
            let _slot = self.slots.acquire().await.ok()?;
            match self.download(&hash, &hash).await {
                Download::Missing => self.download(&hash, &hash.to_uppercase()).await,
                other => other,
            }
        };
        let Download::Data(data) = data else {
            self.store.metadata_set_failure(&hash, NOT_FOUND_TTL, false).await;
            tracing::debug!("[Metadata] Buscando: {log_id} → Não encontrado");
            return None;
        };
        let Some(size) = bencode::parse_size(&data) else {
            self.store.metadata_set_failure(&hash, NOT_FOUND_TTL, false).await;
            tracing::debug!("[Metadata] Buscando: {log_id} → Não encontrado (sem size)");
            return None;
        };

        let metadata = Arc::new(Metadata {
            size: Some(size),
            name: bencode::string_after(&data, b"4:name").filter(|n| !n.is_empty()),
            creation_date: bencode::search_number(&data, b"13:creation datei", b'e')
                .and_then(|(d, _)| d.parse::<i64>().ok())
                .filter(|ts| (946_684_800..=4_102_444_800).contains(ts)),
            imdb: extract_imdb(&data),
        });
        self.store.metadata_set(&hash, &metadata).await;
        tracing::debug!("[Metadata] Buscando: {log_id} → Salvo no cache");
        Some(metadata)
    }

    /// Baixa o começo do .torrent (`_fetch_torrent_header`).
    async fn download(&self, hash: &str, hash_in_url: &str) -> Download {
        self.rate.wait().await;
        let url = format!("{}/torrent/{hash_in_url}.torrent", self.base_url);
        let response = self.client.get(&url).header(RANGE, format!("bytes=0-{}", MAX_BYTES - 1)).send().await;
        let response = match response {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                self.record_failure("timeouts", TIMEOUT_THRESHOLD).await;
                return Download::Timeout;
            }
            Err(_) => return Download::Missing,
        };
        match response.status() {
            StatusCode::NOT_FOUND => {
                self.store.metadata_set_failure(hash, FAILURE_TTL, false).await;
                return Download::Missing;
            }
            StatusCode::SERVICE_UNAVAILABLE => {
                self.record_failure("503s", ERROR_503_THRESHOLD).await;
                self.store.metadata_set_failure(hash, FAILURE_503_TTL, true).await;
                return Download::Unavailable;
            }
            StatusCode::OK | StatusCode::PARTIAL_CONTENT => {}
            _ => {
                self.store.metadata_set_failure(hash, FAILURE_TTL, false).await;
                return Download::Missing;
            }
        }
        let data = match response.bytes().await {
            Ok(b) => b.to_vec(),
            Err(e) if e.is_timeout() => {
                self.record_failure("timeouts", TIMEOUT_THRESHOLD).await;
                return Download::Timeout;
            }
            Err(_) => return Download::Missing,
        };
        if data.is_empty() || contains(&data, b"<!DOCTYPE html") || contains(&data.to_ascii_lowercase(), b"<html") {
            return Download::Missing;
        }
        self.store.breaker_success(METADATA_BREAKER, &["timeouts", "503s"], true).await;
        match data.windows(6).position(|w| w == b"pieces") {
            Some(idx) => Download::Data(data[..(idx + 20).min(data.len())].to_vec()),
            None => Download::Data(data),
        }
    }

    async fn record_failure(&self, counter: &'static str, threshold: u32) {
        if self.store.breaker_record(METADATA_BREAKER, counter, threshold).await {
            let what = if counter == "timeouts" { "timeouts consecutivos" } else { "erros 503 consecutivos" };
            tracing::debug!(
                "Circuit breaker aberto: {threshold} {what}. Metadata desabilitado por {}s",
                METADATA_BREAKER.disable_secs
            );
        }
    }
}

fn contains(data: &[u8], needle: &[u8]) -> bool {
    data.windows(needle.len()).any(|w| w == needle)
}

/// IMDb gravado no .torrent (`imdb`, `imdb_id`, `imdb-id` ou `imdb.com`).
fn extract_imdb(data: &[u8]) -> Option<String> {
    const KEYS: [&[u8]; 4] = [b"4:imdb", b"7:imdb_id", b"8:imdb-id", b"9:imdb.com"];
    for key in KEYS {
        let Some(value) = bencode::string_after(data, key) else {
            // Padrão casou mas o valor passou do fim dos dados: o Python tenta a próxima chave.
            continue;
        };
        let value = value.trim();
        let digits = value.strip_prefix("tt").unwrap_or("");
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            return Some(value.to_string());
        }
        for (pos, _) in value.match_indices("imdb.com/title/tt") {
            let rest = &value[pos + "imdb.com/title/tt".len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                return Some(format!("tt{digits}"));
            }
        }
        // Valor encontrado mas inválido: o Python também segue para a próxima chave.
    }
    None
}
