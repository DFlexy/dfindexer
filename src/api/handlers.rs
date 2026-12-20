//! Handlers HTTP (porte de `api/handlers.py`). Respostas no mesmo formato do Python.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::cache::keys;
use crate::logging::format_error;
use crate::models::{IndexerResponse, Torrent};
use crate::processing;
use crate::scrapers::{self, Resolved};
use crate::service::cache::{self, Poll};
use crate::service::{self, SearchError, SearchRequest};
use crate::state::{AppState, SharedState};

const SEARCH_PAGE: &str = include_str!("../../assets/search.html");

/// Parâmetros da query string. Tudo chega como texto, como no Flask.
#[derive(Debug, Default, Deserialize)]
pub struct RawParams {
    q: Option<String>,
    page: Option<String>,
    debug_no_filter: Option<String>,
    use_flaresolverr: Option<String>,
    max_results: Option<String>,
    wait: Option<String>,
}

impl RawParams {
    fn into_request(self) -> SearchRequest {
        let query = self.q.unwrap_or_default();
        let has_query = !query.trim().is_empty();
        let is_true = |v: &Option<String>| v.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("true"));
        let max_results = self
            .max_results
            .as_deref()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|n| *n > 0)
            .map(|n| n as usize);

        SearchRequest {
            filter_results: has_query && !is_true(&self.debug_no_filter),
            use_flaresolverr: is_true(&self.use_flaresolverr),
            is_prowlarr_test: query.is_empty(),
            page: self.page.unwrap_or_else(|| "1".to_string()),
            max_results,
            query,
        }
    }
}

pub async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

pub async fn index(State(state): State<SharedState>) -> Json<serde_json::Value> {
    let infos = scrapers::all();
    let types_info: BTreeMap<_, _> = infos.iter().map(|i| (i.id, i)).collect();
    let configured_sites: BTreeMap<_, _> = infos.iter().map(|i| (i.id, i.default_url)).collect();
    let available_types: Vec<_> = infos.iter().map(|i| i.id).collect();
    let query_params = json!({
        "q": "query de busca",
        "page": "número da página",
        "debug_no_filter": "desligar filtro de similaridade em buscas (true/false, uso interno)",
        "use_flaresolverr": "usar FlareSolverr para resolver Cloudflare (true/false)",
    });

    Json(json!({
        "time": chrono::Local::now().format("%A, %d-%b-%y %H:%M:%S UTC").to_string(),
        "build": format!("Rust Torrent Indexer v{}", env!("CARGO_PKG_VERSION")),
        "endpoints": {
            "/indexer": {
                "method": "GET",
                "description": "Indexador usando o scraper padrão",
                "query_params": query_params,
            },
            "/indexers/<site_name>": {
                "method": "GET",
                "description": "Indexador específico (utilize o tipo do scraper)",
                "query_params": query_params,
            },
        },
        "configured_sites": configured_sites,
        "available_types": available_types,
        "types_info": types_info,
        "indexed_torrents": indexed_torrents_count(&state).await,
    }))
}

/// Total de torrents no cross-data do Redis, recalculado no máximo a cada `INDEXED_COUNT_CACHE_TTL`.
async fn indexed_torrents_count(state: &AppState) -> u64 {
    let ttl = Duration::from_secs_f64(state.config.indexed_count_cache_ttl.max(0.0));
    let mut cached = state.indexed_count.lock().await;
    if let Some((value, at)) = *cached {
        if at.elapsed() < ttl {
            return value;
        }
    }
    let value = state.redis.count_keys(keys::CROSS_DATA_PATTERN).await;
    *cached = Some((value, Instant::now()));
    value
}

pub async fn indexer_site(
    State(state): State<SharedState>,
    Path(site_name): Path<String>,
    Query(params): Query<RawParams>,
) -> Response {
    let info = match scrapers::resolve(&site_name) {
        Resolved::Found(info) => info,
        Resolved::Removed => {
            tracing::warn!("Tentativa de usar scraper ID removido: {site_name}");
            return Json(IndexerResponse::default()).into_response();
        }
        Resolved::Unknown => {
            let available: Vec<_> = scrapers::all().iter().map(|i| i.id).collect();
            let message =
                format!("Scraper \"{site_name}\" não configurado. Tipos disponíveis: {available:?}");
            return (StatusCode::NOT_FOUND, Json(IndexerResponse::error(message))).into_response();
        }
    };

    let poll_mode = params.wait.as_deref() == Some("poll");
    let request = params.into_request();
    let prefix = format!("[{}]", info.display_name);

    let outcome = if poll_mode && request.has_query() {
        match cache::poll(&state, info, &request) {
            Poll::Pending(just_started) => {
                if just_started {
                    log_request(&prefix, &request);
                }
                return Json(json!({ "pending": true, "results": [], "count": 0 })).into_response();
            }
            Poll::Done(outcome) => outcome,
        }
    } else {
        log_request(&prefix, &request);
        if request.has_query() {
            cache::search(&state, info, &request).await
        } else {
            service::search_site(&state, info, &request).await.map(Arc::new).map_err(Arc::new)
        }
    };

    match outcome.as_ref().map_err(|e| e.as_ref()) {
        Ok(torrents) => respond(torrents.as_ref().clone(), &request, &prefix),
        Err(SearchError::Timeout(_)) => {
            tracing::warn!("{prefix} Site indisponível ou lento: tempo limite excedido");
            Json(IndexerResponse::default()).into_response()
        }
        Err(SearchError::Failed(e)) => {
            tracing::error!("{prefix} Unexpected error: {}", format_error(e));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(IndexerResponse::error("Internal server error")),
            )
                .into_response()
        }
    }
}

pub async fn indexer_all(
    State(state): State<SharedState>,
    Query(params): Query<RawParams>,
) -> Response {
    let request = params.into_request();
    let prefix = "[TODOS]";
    log_request(prefix, &request);
    let torrents = service::search_all(state, request.clone()).await;
    respond(torrents, &request, prefix)
}

fn respond(torrents: Vec<Torrent>, request: &SearchRequest, prefix: &str) -> Response {
    let torrents = processing::drop_invalid(torrents, prefix);
    tracing::info!(
        "{prefix}  Query: '{}' | Filter: {} | Total: {}",
        request.query,
        request.filter_results,
        torrents.len()
    );
    let mut body = IndexerResponse::with_results(torrents);
    if request.is_prowlarr_test {
        body.teste = Some(true);
    }
    Json(body).into_response()
}

fn log_request(prefix: &str, request: &SearchRequest) {
    let flag = |on: bool| if on { "ON" } else { "OFF" };
    tracing::info!(
        "{prefix} Query: '{}' | Page: {} | Filter: {} | FlareSolverr: {}",
        request.query,
        request.page,
        flag(request.filter_results),
        flag(request.use_flaresolverr),
    );
}

pub async fn search_page() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate, max-age=0"),
            (header::PRAGMA, "no-cache"),
            (header::EXPIRES, "0"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(SEARCH_PAGE),
    )
}
