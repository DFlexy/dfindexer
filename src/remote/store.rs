// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Dados remotos guardados entre buscas (porte de `cache/store.py` e `utils/text/redis_store.py`).
//!
//! Com Redis, usa as mesmas chaves e formatos do Python. Sem Redis, metadata, falhas,
//! peers e circuit breakers ficam em memória (com o mesmo TTL); cross-data, release title
//! e IMDb ficam desligados, como no Python.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::cache::keys;
use crate::cache::store::RedisStore;
use crate::config::Config;

const MEMORY_MAX_ENTRIES: usize = 20_000;

/// Metadata de um torrent lida do iTorrents (`{"size","name","creation_date","imdb"}`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_date: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imdb: Option<String>,
}

impl Metadata {
    /// Nome não vazio (`metadata.get('name')` verdadeiro).
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref().filter(|n| !n.is_empty())
    }
}

/// Seeds/leechers guardados no cache de trackers.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Peers {
    pub leech: u64,
    pub seed: u64,
}

/// Campos do hash `cross:torrent:<info_hash>`.
#[derive(Debug, Clone, Default)]
pub struct CrossData {
    fields: HashMap<String, String>,
}

impl CrossData {
    /// Valor de texto (`None` se vazio ou `N/A`, como `parse_cross_data`).
    pub fn get(&self, field: &str) -> Option<&str> {
        self.fields.get(field).map(String::as_str).filter(|v| !v.is_empty() && *v != "N/A")
    }

    /// `tracker_seed`/`tracker_leech`: presente → número (inválido vira 0).
    pub fn tracker(&self, field: &str) -> Option<u64> {
        self.fields.get(field).map(|v| v.trim().parse::<u64>().unwrap_or(0))
    }
}

/// Valor a gravar no cross-data (equivale aos tipos aceitos por `save_cross_data_to_redis`).
#[derive(Debug, Clone)]
pub enum CrossValue {
    Text(Option<String>),
    Bool(bool),
    Int(i64),
}

impl CrossValue {
    pub fn text(value: &str) -> Self {
        Self::Text((!value.is_empty()).then(|| value.to_string()))
    }

    pub fn opt(value: Option<&str>) -> Self {
        Self::Text(value.filter(|v| !v.is_empty()).map(str::to_string))
    }
}

/// Circuit breaker de um serviço remoto (metadata ou trackers).
#[derive(Debug, Clone, Copy)]
pub struct Breaker {
    pub key: &'static str,
    /// Duração do bloqueio e TTL dos contadores.
    pub disable_secs: u64,
    pub counter_ttl: u64,
}

pub const METADATA_BREAKER: Breaker = Breaker { key: keys::CIRCUIT_METADATA, disable_secs: 60, counter_ttl: 60 };
pub const TRACKER_BREAKER: Breaker = Breaker { key: keys::CIRCUIT_TRACKER, disable_secs: 60, counter_ttl: 60 };

#[derive(Default)]
struct BreakerState {
    counters: HashMap<&'static str, u32>,
    disabled_until: Option<Instant>,
}

/// Entradas em memória com validade (substituto do Redis).
struct MemoryMap<V> {
    entries: Mutex<HashMap<String, (Instant, V)>>,
}

impl<V: Clone> MemoryMap<V> {
    fn new() -> Self {
        Self { entries: Mutex::new(HashMap::new()) }
    }

    fn get(&self, key: &str) -> Option<V> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get(key) {
            Some((until, value)) if Instant::now() < *until => Some(value.clone()),
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    fn set(&self, key: &str, ttl_secs: u64, value: V) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= MEMORY_MAX_ENTRIES {
            let now = Instant::now();
            entries.retain(|_, (until, _)| now < *until);
            if entries.len() >= MEMORY_MAX_ENTRIES {
                entries.clear();
            }
        }
        entries.insert(key.to_string(), (Instant::now() + Duration::from_secs(ttl_secs.max(1)), value));
    }
}

fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub struct RemoteStore {
    pub redis: RedisStore,
    config: Config,
    metadata: MemoryMap<Arc<Metadata>>,
    metadata_failures: MemoryMap<()>,
    peers: MemoryMap<Peers>,
    breakers: Mutex<HashMap<&'static str, BreakerState>>,
}

impl RemoteStore {
    pub fn new(config: &Config, redis: RedisStore) -> Self {
        Self {
            redis,
            config: config.clone(),
            metadata: MemoryMap::new(),
            metadata_failures: MemoryMap::new(),
            peers: MemoryMap::new(),
            breakers: Mutex::new(HashMap::new()),
        }
    }

    /// Redis configurado e respondendo agora.
    async fn redis_up(&self) -> bool {
        self.redis.connection().await.is_some()
    }

    // ---------- metadata (MetadataCache) ----------

    pub async fn metadata_get(&self, info_hash: &str) -> Option<Arc<Metadata>> {
        let hash = info_hash.to_lowercase();
        if !self.redis_up().await {
            return self.metadata.get(&hash);
        }
        let raw = self.redis.get_bytes(&keys::metadata(&hash)).await?;
        match serde_json::from_slice::<Metadata>(&raw) {
            Ok(m) => Some(Arc::new(m)),
            Err(e) => {
                let preview: String = hash.chars().take(16).collect();
                tracing::warn!(
                    "[MetadataCache] Erro ao decodificar JSON: {preview}... (chave: {}) - {e}",
                    keys::metadata(&hash)
                );
                None
            }
        }
    }

    pub async fn metadata_set(&self, info_hash: &str, metadata: &Arc<Metadata>) {
        let hash = info_hash.to_lowercase();
        if !self.redis_up().await {
            self.metadata.set(&hash, self.config.metadata_cache_ttl, Arc::clone(metadata));
            return;
        }
        if let Ok(json) = serde_json::to_vec(metadata.as_ref()) {
            self.redis.set_ex(&keys::metadata(&hash), self.config.metadata_cache_ttl, json).await;
        }
    }

    pub async fn metadata_set_failure(&self, info_hash: &str, ttl_secs: u64, is_503: bool) {
        let hash = info_hash.to_lowercase();
        if !self.redis_up().await {
            self.metadata_failures.set(&hash, ttl_secs, ());
            return;
        }
        let key = if is_503 { keys::metadata_failure_503(&hash) } else { keys::metadata_failure(&hash) };
        self.redis.set_ex(&key, ttl_secs, (unix_now() as i64).to_string()).await;
    }

    pub async fn metadata_failure_cached(&self, info_hash: &str) -> bool {
        let hash = info_hash.to_lowercase();
        if !self.redis_up().await {
            return self.metadata_failures.get(&hash).is_some();
        }
        let mut cmd = redis::cmd("EXISTS");
        cmd.arg(keys::metadata_failure_503(&hash)).arg(keys::metadata_failure(&hash));
        self.redis.query::<i64>(&cmd).await.unwrap_or(0) > 0
    }

    // ---------- circuit breakers ----------

    pub async fn breaker_open(&self, breaker: Breaker) -> bool {
        if self.redis_up().await {
            let mut cmd = redis::cmd("HGET");
            cmd.arg(breaker.key).arg("disabled");
            if let Some(until) = self.redis.query::<Option<String>>(&cmd).await.flatten() {
                if let Ok(until) = until.trim().parse::<f64>() {
                    if unix_now() < until {
                        return true;
                    }
                }
                let mut del = redis::cmd("HDEL");
                del.arg(breaker.key).arg("disabled");
                self.redis.query::<i64>(&del).await;
            }
            return false;
        }
        let mut states = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let state = states.entry(breaker.key).or_default();
        match state.disabled_until {
            Some(until) if Instant::now() < until => true,
            Some(_) => {
                state.disabled_until = None;
                false
            }
            None => false,
        }
    }

    /// Conta uma falha (`timeouts` ou `503s`). Ao chegar em `threshold`, bloqueia o serviço.
    /// Devolve `true` se o bloqueio foi ativado agora.
    pub async fn breaker_record(&self, breaker: Breaker, counter: &'static str, threshold: u32) -> bool {
        if self.redis_up().await {
            let mut incr = redis::cmd("HINCRBY");
            incr.arg(breaker.key).arg(counter).arg(1);
            let Some(count) = self.redis.query::<i64>(&incr).await else {
                return false;
            };
            let mut expire = redis::cmd("EXPIRE");
            expire.arg(breaker.key).arg(breaker.counter_ttl.max(breaker.disable_secs));
            self.redis.query::<i64>(&expire).await;
            if count >= threshold as i64 {
                let until = unix_now() + breaker.disable_secs as f64;
                let mut set = redis::cmd("HSET");
                set.arg(breaker.key).arg("disabled").arg(until.to_string());
                self.redis.query::<i64>(&set).await;
                let mut expire = redis::cmd("EXPIRE");
                expire.arg(breaker.key).arg(breaker.disable_secs);
                self.redis.query::<i64>(&expire).await;
                let mut del = redis::cmd("HDEL");
                del.arg(breaker.key).arg(counter);
                self.redis.query::<i64>(&del).await;
                return true;
            }
            return false;
        }
        let mut states = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let state = states.entry(breaker.key).or_default();
        let count = state.counters.entry(counter).or_default();
        *count += 1;
        if *count >= threshold {
            *count = 0;
            state.disabled_until = Some(Instant::now() + Duration::from_secs(breaker.disable_secs));
            return true;
        }
        false
    }

    /// Sucesso: zera os contadores (e, se `clear_disabled`, o bloqueio).
    pub async fn breaker_success(&self, breaker: Breaker, counters: &[&'static str], clear_disabled: bool) {
        if self.redis_up().await {
            let mut del = redis::cmd("HDEL");
            del.arg(breaker.key);
            for c in counters {
                del.arg(*c);
            }
            self.redis.query::<i64>(&del).await;
            if clear_disabled {
                let mut del = redis::cmd("HDEL");
                del.arg(breaker.key).arg("disabled");
                self.redis.query::<i64>(&del).await;
            }
            return;
        }
        let mut states = self.breakers.lock().unwrap_or_else(|e| e.into_inner());
        let state = states.entry(breaker.key).or_default();
        for c in counters {
            state.counters.remove(c);
        }
        if clear_disabled {
            state.disabled_until = None;
        }
    }

    // ---------- trackers (TrackerCache) ----------

    pub async fn peers_get(&self, info_hash: &str) -> Option<Peers> {
        let hash = info_hash.to_lowercase();
        if !self.redis_up().await {
            return self.peers.get(&hash);
        }
        let mut cmd = redis::cmd("HGET");
        cmd.arg(keys::tracker(&hash)).arg("peers");
        let raw = self.redis.query::<Option<Vec<u8>>>(&cmd).await.flatten()?;
        let value: serde_json::Value = serde_json::from_slice(&raw).ok()?;
        let num = |k: &str| value.get(k).and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f as u64))).unwrap_or(0);
        Some(Peers { leech: num("leech"), seed: num("seed") })
    }

    pub async fn peers_set(&self, info_hash: &str, peers: Peers) {
        let hash = info_hash.to_lowercase();
        if !self.redis_up().await {
            self.peers.set(&hash, self.config.tracker_cache_ttl, peers);
            return;
        }
        let key = keys::tracker(&hash);
        let now = (unix_now() as i64).to_string();
        let json = format!("{{\"leech\":{},\"seed\":{}}}", peers.leech, peers.seed);
        let mut pipe = redis::pipe();
        pipe.cmd("HSET")
            .arg(&key)
            .arg("peers")
            .arg(json)
            .arg("last_scrape")
            .arg(&now)
            .arg("created")
            .arg(&now)
            .ignore()
            .cmd("EXPIRE")
            .arg(&key)
            .arg(self.config.tracker_cache_ttl)
            .ignore();
        self.redis.query_pipeline::<()>(&pipe).await;
    }

    pub async fn tracker_list_get(&self) -> Option<Vec<String>> {
        let raw = self.redis.get_bytes(keys::TRACKER_LIST).await?;
        let list: Vec<String> = serde_json::from_slice(&raw).ok()?;
        (!list.is_empty()).then_some(list)
    }

    pub async fn tracker_list_set(&self, trackers: &[String]) {
        if let Ok(json) = serde_json::to_vec(trackers) {
            self.redis.set_ex(keys::TRACKER_LIST, 24 * 3600, json).await;
        }
    }

    // ---------- cross-data ----------

    pub async fn cross_get(&self, info_hash: &str) -> Option<CrossData> {
        if info_hash.len() != 40 {
            return None;
        }
        let mut cmd = redis::cmd("HGETALL");
        cmd.arg(keys::cross_data(info_hash));
        let fields: HashMap<String, String> = self.redis.query(&cmd).await?;
        (!fields.is_empty()).then_some(CrossData { fields })
    }

    /// Lê o cross-data de vários hashes de uma vez (`bulk_get_cross_data`).
    pub async fn cross_bulk(&self, info_hashes: &[String]) -> HashMap<String, CrossData> {
        let normalized: Vec<String> = info_hashes
            .iter()
            .map(|h| h.trim().to_lowercase())
            .filter(|h| h.len() == 40)
            .collect();
        if normalized.is_empty() || !self.redis_up().await {
            return HashMap::new();
        }
        let mut pipe = redis::pipe();
        for hash in &normalized {
            pipe.cmd("HGETALL").arg(keys::cross_data(hash));
        }
        let Some(rows) = self.redis.query_pipeline::<Vec<HashMap<String, String>>>(&pipe).await else {
            return HashMap::new();
        };
        normalized
            .into_iter()
            .zip(rows)
            .filter(|(_, fields)| !fields.is_empty())
            .map(|(hash, fields)| (hash, CrossData { fields }))
            .collect()
    }

    /// Grava campos no cross-data seguindo as regras de `save_cross_data_to_redis`.
    pub async fn cross_save(&self, info_hash: &str, data: &[(&str, CrossValue)]) {
        if info_hash.len() != 40 || data.is_empty() {
            return;
        }
        let mut to_save: Vec<(&str, String)> = Vec::new();
        for (field, value) in data {
            let is_tracker = matches!(*field, "tracker_seed" | "tracker_leech");
            let text = match value {
                CrossValue::Text(None) => continue,
                CrossValue::Bool(b) => {
                    if is_tracker {
                        continue;
                    }
                    (if *b { "true" } else { "false" }).to_string()
                }
                CrossValue::Int(n) => n.to_string(),
                CrossValue::Text(Some(s)) => {
                    if is_tracker {
                        let t = s.trim();
                        if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
                            continue;
                        }
                        t.to_string()
                    } else {
                        let t = s.trim();
                        if t.is_empty() || t == "N/A" {
                            continue;
                        }
                        t.to_string()
                    }
                }
            };
            to_save.push((field, text));
        }
        if to_save.is_empty() {
            return;
        }
        let key = keys::cross_data(&info_hash.to_lowercase());
        let mut hset = redis::cmd("HSET");
        hset.arg(&key);
        for (field, value) in &to_save {
            hset.arg(*field).arg(value);
        }
        if self.redis.query::<i64>(&hset).await.is_none() {
            return;
        }
        let has_tracker = to_save.iter().any(|(f, _)| matches!(*f, "tracker_seed" | "tracker_leech"));
        let mut ttl_cmd = redis::cmd("TTL");
        ttl_cmd.arg(&key);
        let ttl = self.redis.query::<i64>(&ttl_cmd).await.unwrap_or(-1);
        let with_tracker = self.config.cross_data_ttl_with_tracker as i64;
        let default = self.config.cross_data_ttl_default as i64;
        let new_ttl = if has_tracker {
            (ttl == -1 || ttl > with_tracker).then_some(with_tracker)
        } else {
            (ttl == -1 || ttl < default).then_some(default)
        };
        if let Some(new_ttl) = new_ttl {
            let mut expire = redis::cmd("EXPIRE");
            expire.arg(&key).arg(new_ttl);
            self.redis.query::<i64>(&expire).await;
        }
    }

    // ---------- release title ----------

    pub async fn release_title_get(&self, info_hash: &str) -> Option<String> {
        if info_hash.len() != self.config.info_hash_length {
            return None;
        }
        let value = self.redis.get_string(&keys::release_title(info_hash)).await?;
        let value = value.trim();
        (value.chars().count() >= 3).then(|| value.to_string())
    }

    pub async fn release_title_save(&self, info_hash: &str, release_title: &str) {
        let title = release_title.trim();
        if info_hash.len() != 40 || title.chars().count() < 3 {
            return;
        }
        self.redis.set_ex(&keys::release_title(info_hash), self.config.release_title_cache_ttl, title).await;
    }

    // ---------- IMDb ----------

    pub async fn imdb_get(&self, key: &str) -> Option<String> {
        self.redis.get_string(key).await
    }

    pub async fn imdb_set(&self, key: &str, imdb: &str) {
        self.redis.set_ex(key, self.config.imdb_cache_ttl, imdb).await;
    }
}
