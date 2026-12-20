// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Processamento das páginas de uma busca (porte de `scraper/pipeline.py`).

use std::collections::HashSet;
use std::future::Future;

use futures::stream::{self, StreamExt};

use crate::models::Torrent;

/// Resultado de uma página de detalhes.
#[derive(Debug, Default)]
pub struct PageResult {
    pub torrents: Vec<Torrent>,
    /// A página foi descartada por não casar com a busca (não conta como "processada").
    pub skipped_by_query: bool,
}

impl PageResult {
    pub fn skipped() -> Self {
        Self { torrents: Vec::new(), skipped_by_query: true }
    }
}

impl From<Vec<Torrent>> for PageResult {
    fn from(torrents: Vec<Torrent>) -> Self {
        Self { torrents, skipped_by_query: false }
    }
}

/// `max_items` > 0 limita a lista; 0 = sem limite.
pub fn limit_list<T>(mut items: Vec<T>, max_items: usize) -> Vec<T> {
    if max_items > 0 {
        items.truncate(max_items);
    }
    items
}

/// O FlareSolverr não aceita `:` na busca.
pub fn normalize_query_for_flaresolverr(query: &str, use_flaresolverr: bool) -> String {
    if use_flaresolverr && query.contains(':') {
        query.replace(':', " ")
    } else {
        query.to_string()
    }
}

pub fn build_page_url(base_url: &str, page_pattern: &str, page: &str) -> String {
    if page == "1" {
        base_url.to_string()
    } else {
        format!("{base_url}{}", page_pattern.replace("{}", page))
    }
}

/// Processa as páginas (em paralelo, ou uma por vez com FlareSolverr) mantendo a ordem dos
/// links no resultado.
pub async fn process_links<F, Fut>(
    links: Vec<String>,
    process: F,
    scraper_name: &str,
    sequential: bool,
    max_workers: usize,
) -> Vec<Torrent>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = PageResult>,
{
    let mut seen = HashSet::new();
    let total_before = links.len();
    let links: Vec<String> = links.into_iter().filter(|l| seen.insert(l.clone())).collect();
    if links.len() != total_before {
        tracing::debug!("Removidas {} duplicatas de links", total_before - links.len());
    }
    if links.is_empty() {
        return Vec::new();
    }

    let prefix = if scraper_name.is_empty() { String::new() } else { format!("[{scraper_name}] ") };
    let total = links.len();
    let workers = if sequential { 1 } else { max_workers.clamp(1, total) };
    if sequential {
        tracing::debug!("{prefix}Processando {total} links SEQUENCIALMENTE (FlareSolverr ativo)");
    } else {
        tracing::debug!("{prefix}Processando {total} links em PARALELO");
    }

    let results: Vec<PageResult> = stream::iter(links.iter().cloned().map(&process)).buffered(workers).collect().await;

    for (idx, (link, result)) in links.iter().zip(&results).enumerate() {
        let label = if result.skipped_by_query { "Página ignorada" } else { "Página processada" };
        tracing::debug!("{prefix}[{:02}] {label} | {link}", idx + 1);
    }

    let processed: Vec<usize> = (0..total).filter(|i| !results[*i].skipped_by_query).collect();
    let torrent_count: usize = results.iter().map(|r| r.torrents.len()).sum();
    if processed.len() < total {
        tracing::info!(
            "{prefix}Processamento completo: {torrent_count} torrents de {} páginas processadas ({total} links)",
            processed.len()
        );
    } else {
        tracing::info!("{prefix}Processamento completo: {torrent_count} torrents de {total} links. Páginas processadas na ordem:");
    }
    for (seq, idx) in processed.iter().enumerate() {
        tracing::info!(
            "{prefix}Página processada [{:02}/{:02}]: {} - {} magnets encontrados",
            seq + 1,
            processed.len(),
            links[*idx],
            results[*idx].torrents.len()
        );
    }
    if processed.len() >= 2 && torrent_count == 0 {
        tracing::warn!(
            "{prefix}Nenhum torrent extraído de {} páginas processadas — possível mudança na estrutura do site",
            processed.len()
        );
    }

    results.into_iter().flat_map(|r| r.torrents).collect()
}
