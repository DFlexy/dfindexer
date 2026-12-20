//! Orquestra a busca em um site ou em todos (porte de `api/indexer_service.py`).
//! Cache de resultados, coalescência e modo `wait=poll` ficam em [`cache`].

pub mod cache;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;

use crate::models::Torrent;
use crate::processing::enrich::{self, EnrichOptions};
use crate::processing;
use crate::scrapers::{self, ScraperInfo, ScraperOptions};
use crate::state::AppState;

/// Parâmetros de busca já interpretados (equivale a `parse_request_params`).
#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    pub page: String,
    /// Filtra os resultados pela similaridade com a query.
    pub filter_results: bool,
    pub use_flaresolverr: bool,
    pub max_results: Option<usize>,
    /// Sem query: é o "teste" do Prowlarr / listagem de recentes.
    pub is_prowlarr_test: bool,
}

impl SearchRequest {
    pub fn has_query(&self) -> bool {
        !self.query.trim().is_empty()
    }
}

#[derive(Debug)]
pub enum SearchError {
    Timeout(f64),
    Failed(anyhow::Error),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout(secs) => write!(f, "A busca excedeu o tempo limite de {secs}s"),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// Busca em um site, com o limite de tempo `RUN_ASYNC_TIMEOUT`.
pub async fn search_site(
    state: &AppState,
    info: &'static ScraperInfo,
    request: &SearchRequest,
) -> Result<Vec<Torrent>, SearchError> {
    let limit = state.config.run_async_timeout;
    match tokio::time::timeout(Duration::from_secs_f64(limit), run(state, info, request)).await {
        Ok(Ok(torrents)) => Ok(torrents),
        Ok(Err(e)) => Err(SearchError::Failed(e)),
        Err(_) => Err(SearchError::Timeout(limit)),
    }
}

async fn run(
    state: &AppState,
    info: &'static ScraperInfo,
    request: &SearchRequest,
) -> anyhow::Result<Vec<Torrent>> {
    let options = ScraperOptions {
        use_flaresolverr: request.use_flaresolverr,
    };
    let scraper = scrapers::create(info.id, &state.http, options)
        .await
        .ok_or_else(|| anyhow::anyhow!("scraper {} não registrado", info.id))?;

    let remote = &state.http.remote;
    let options = |skip: bool, query_filter: Option<&'static str>| EnrichOptions {
        skip_metadata: skip,
        skip_trackers: skip,
        query_filter,
        scraper_name: info.display_name,
        metadata_max_concurrent: state.config.metadata_max_concurrent,
    };

    let mut torrents = if request.has_query() {
        let raw = scraper.search(&request.query).await?;
        // Como o Python: o scraper aplica só os fallbacks de tamanho/data/IMDb; metadata,
        // filtro e trackers vêm depois de remover repetidos e cortar no limite.
        let (raw, _) = enrich::enrich(raw, remote, options(true, None)).await;
        let mut torrents = processing::dedupe_by_info_hash(raw);
        if let Some(max) = request.max_results {
            torrents.truncate(max);
        }
        let filter = (request.filter_results && !request.query.is_empty()).then_some(request.query.as_str());
        let opts = EnrichOptions { query_filter: filter, ..options(false, None) };
        let (torrents, stats) = enrich::enrich(torrents, remote, opts).await;
        if let Some(stats) = stats.filter(|s| s.total > 0) {
            tracing::debug!(
                "[{}]  Query: '{}' | Filter: true | Total: {} | Rejeitados: {} | Aprovados: {}",
                info.display_name,
                request.query,
                stats.total,
                stats.filtered,
                stats.approved
            );
        }
        torrents
    } else {
        let max_items = (request.is_prowlarr_test && state.config.empty_query_max_links > 0)
            .then_some(state.config.empty_query_max_links);
        let raw = scraper.get_page(&request.page, max_items, request.is_prowlarr_test).await?;
        let (raw, _) = enrich::enrich(raw, remote, options(false, None)).await;
        let mut torrents = processing::dedupe_by_info_hash(raw);
        if let Some(max) = request.max_results {
            torrents.truncate(max);
        }
        torrents
    };
    processing::finalize(&mut torrents);
    // Na listagem de teste a ordem do site é mantida, como no Python
    if !(request.is_prowlarr_test && state.config.empty_query_max_links > 0) {
        processing::sort_by_date(&mut torrents);
    }
    tracing::debug!(
        "[{}] {} resultados",
        scraper.info().display_name,
        torrents.len()
    );
    Ok(torrents)
}

/// Busca em todos os sites, no máximo `ALL_SCRAPERS_MAX_CONCURRENT` ao mesmo tempo.
/// Falha em um site não derruba os outros.
/// Com query, passa pelo cache de resultados (como o `svc.search` do Python).
pub async fn search_all(state: Arc<AppState>, request: SearchRequest) -> Vec<Torrent> {
    let semaphore = Arc::new(Semaphore::new(state.config.all_scrapers_max_concurrent.max(1)));
    let request = Arc::new(request);
    let mut tasks = Vec::new();

    for info in scrapers::all() {
        let state = Arc::clone(&state);
        let request = Arc::clone(&request);
        let semaphore = Arc::clone(&semaphore);
        tasks.push(tokio::spawn(async move {
            tracing::info!("[TODOS] Buscando em [{}]...", info.display_name);
            let _permit = semaphore.acquire_owned().await;
            let outcome = if request.has_query() {
                cache::search(&state, info, &request).await.map(|t| t.as_ref().clone())
            } else {
                search_site(&state, info, &request).await.map_err(Arc::new)
            };
            (info, outcome)
        }));
    }

    // Na ordem dos sites, como o `asyncio.gather` do Python (o sort por data é estável)
    let mut all = Vec::new();
    for task in tasks {
        match task.await {
            Ok((info, Ok(torrents))) => {
                if !torrents.is_empty() {
                    tracing::info!("[TODOS] [{}] Encontrados: {} resultados", info.display_name, torrents.len());
                }
                all.extend(torrents);
            }
            Ok((info, Err(e))) => tracing::warn!("[TODOS] Erro ao buscar em [{}]: {}", info.id, e),
            Err(e) => tracing::warn!("[TODOS] Tarefa interrompida: {e}"),
        }
    }
    processing::sort_by_date(&mut all);
    all
}
