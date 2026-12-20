//! Cache de resultados de busca, coalescência de buscas iguais e modo `wait=poll`
//! (porte de `_search_result_cache`, `_search_inflight` e `poll_search` do `api/indexer_service.py`).
//!
//! Tudo fica na memória do processo: com várias réplicas cada uma tem o seu cache, como no Python.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::{BoxFuture, FutureExt, Shared};

use super::{SearchError, SearchRequest};
use crate::models::Torrent;
use crate::scrapers::ScraperInfo;
use crate::state::SharedState;

const MAX_ENTRIES: usize = 500;
/// Busca em modo poll já terminada e não buscada pelo cliente: descartada depois disso.
const POLL_ABANDON_AFTER: Duration = Duration::from_secs(600);

pub type Outcome = Result<Arc<Vec<Torrent>>, Arc<SearchError>>;
type Inflight = Shared<BoxFuture<'static, Outcome>>;

/// (site, query normalizada, FlareSolverr, filtro, limite).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    site: &'static str,
    query: String,
    use_flaresolverr: bool,
    filter_results: bool,
    max_results: Option<usize>,
}

impl Key {
    fn new(info: &'static ScraperInfo, request: &SearchRequest) -> Self {
        Self {
            site: info.id,
            query: request.query.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" "),
            use_flaresolverr: request.use_flaresolverr,
            filter_results: request.filter_results,
            max_results: request.max_results.filter(|n| *n > 0),
        }
    }
}

#[derive(Default)]
pub struct SearchCache {
    results: Mutex<HashMap<Key, (Instant, Arc<Vec<Torrent>>)>>,
    inflight: Mutex<HashMap<Key, Inflight>>,
    polls: Mutex<HashMap<Key, (Instant, Inflight)>>,
}

/// Resposta de uma chamada em modo poll.
pub enum Poll {
    /// Ainda buscando; `true` quando esta chamada iniciou a busca.
    Pending(bool),
    Done(Outcome),
}

impl SearchCache {
    fn cached(&self, key: &Key) -> Option<Arc<Vec<Torrent>>> {
        let mut results = self.results.lock().ok()?;
        match results.get(key) {
            Some((expires, torrents)) if *expires > Instant::now() => Some(Arc::clone(torrents)),
            Some(_) => {
                results.remove(key);
                None
            }
            None => None,
        }
    }

    fn store(&self, key: Key, torrents: Arc<Vec<Torrent>>, ttl: u64) {
        if ttl == 0 {
            return;
        }
        let Ok(mut results) = self.results.lock() else { return };
        let now = Instant::now();
        results.retain(|_, (expires, _)| *expires > now);
        let overflow = (results.len() + 1).saturating_sub(MAX_ENTRIES);
        if overflow > 0 {
            let mut by_age: Vec<(Key, Instant)> = results.iter().map(|(k, (e, _))| (k.clone(), *e)).collect();
            by_age.sort_by_key(|(_, e)| *e);
            for (k, _) in by_age.into_iter().take(overflow) {
                results.remove(&k);
            }
        }
        results.insert(key, (now + Duration::from_secs(ttl), torrents));
    }
}

/// Busca com cache e coalescência: buscas iguais ao mesmo tempo esperam a mesma execução.
/// Sem query, ou com `SEARCH_RESULT_CACHE_TTL=0`, vai direto ao site.
pub async fn search(state: &SharedState, info: &'static ScraperInfo, request: &SearchRequest) -> Outcome {
    let ttl = state.config.search_result_cache_ttl;
    if ttl == 0 || !request.has_query() {
        return super::search_site(state, info, request).await.map(Arc::new).map_err(Arc::new);
    }
    let key = Key::new(info, request);
    if let Some(torrents) = state.search_cache.cached(&key) {
        tracing::info!("[SearchCache] HIT scraper={} query={:?} results={}", info.id, request.query, torrents.len());
        return Ok(torrents);
    }
    let (inflight, leader) = start_or_join(state, info, request, &key);
    if !leader {
        tracing::info!("[SearchCache] COALESCE scraper={} query={:?}", info.id, request.query);
    }
    inflight.await
}

/// Busca em andamento para a chave, ou uma nova (`true`). A execução roda numa tarefa própria:
/// quem desiste de esperar não cancela a busca dos outros.
fn start_or_join(state: &SharedState, info: &'static ScraperInfo, request: &SearchRequest, key: &Key) -> (Inflight, bool) {
    let cache = &state.search_cache;
    let mut inflight = cache.inflight.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = inflight.get(key) {
        if existing.peek().is_none() {
            return (existing.clone(), false);
        }
    }
    let task_state = Arc::clone(state);
    let task_request = request.clone();
    let task_key = key.clone();
    let handle = tokio::spawn(async move {
        let outcome: Outcome =
            super::search_site(&task_state, info, &task_request).await.map(Arc::new).map_err(Arc::new);
        if let Ok(torrents) = &outcome {
            task_state.search_cache.store(task_key.clone(), Arc::clone(torrents), task_state.config.search_result_cache_ttl);
        }
        if let Ok(mut inflight) = task_state.search_cache.inflight.lock() {
            inflight.remove(&task_key);
        }
        outcome
    });
    let shared = async move {
        handle.await.unwrap_or_else(|e| Err(Arc::new(SearchError::Failed(anyhow::anyhow!("tarefa de busca interrompida: {e}")))))
    }
    .boxed()
    .shared();
    inflight.insert(key.clone(), shared.clone());
    (shared, true)
}

/// Modo `wait=poll`: responde na hora; o cliente repete a chamada até a busca terminar.
pub fn poll(state: &SharedState, info: &'static ScraperInfo, request: &SearchRequest) -> Poll {
    let cache = &state.search_cache;
    let key = Key::new(info, request);
    if state.config.search_result_cache_ttl > 0 {
        if let Some(torrents) = cache.cached(&key) {
            if let Ok(mut polls) = cache.polls.lock() {
                polls.remove(&key);
            }
            return Poll::Done(Ok(torrents));
        }
    }

    let mut polls = cache.polls.lock().unwrap_or_else(|e| e.into_inner());
    let max_running = POLL_ABANDON_AFTER.max(Duration::from_secs_f64(state.config.run_async_timeout * 2.0));
    polls.retain(|_, (started, future)| {
        let age = started.elapsed();
        if future.clone().now_or_never().is_some() { age <= POLL_ABANDON_AFTER } else { age <= max_running }
    });

    let mut just_started = false;
    if !polls.contains_key(&key) {
        let state = Arc::clone(state);
        let request = request.clone();
        let future = async move { search(&state, info, &request).await }.boxed();
        // Roda sozinha, sem esperar a próxima chamada do cliente
        let handle = tokio::spawn(future);
        let shared = async move {
            handle.await.unwrap_or_else(|e| Err(Arc::new(SearchError::Failed(anyhow::anyhow!("tarefa de busca interrompida: {e}")))))
        }
        .boxed()
        .shared();
        polls.insert(key.clone(), (Instant::now(), shared));
        just_started = true;
    }

    let (_, future) = &polls[&key];
    // `peek` só enxerga o resultado depois que alguém fez o poll do Shared
    let done = future.clone().now_or_never();
    match done {
        None => Poll::Pending(just_started),
        Some(outcome) => {
            polls.remove(&key);
            Poll::Done(outcome)
        }
    }
}
