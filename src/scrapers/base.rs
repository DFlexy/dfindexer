// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Comportamento comum dos sites (porte da parte genérica de `scraper/base.py`): variações de
//! busca, filtros dos links, links protegidos e montagem dos torrents de uma página.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Mutex;

use chrono::NaiveDateTime;
use scraper::Html;

use super::pipeline::{limit_list, normalize_query_for_flaresolverr, process_links, PageResult};
use super::ScraperContext;
use crate::http::urls::{quote, urljoin};
use crate::models::Torrent;
use crate::parsing::dom::{attr, select, select_one, text_stripped};
use crate::parsing::links::is_protected_link;
use crate::processing::builder::{build_torrent_remote, FallbackTitle, MagnetInput};
use crate::text::normalize::is_stop_word;
use crate::text::pyre::{html_unescape, is_digit};
use crate::text::query::{
    check_query_match, extract_query_season, extract_query_year, filter_urls_by_query_season, filter_urls_by_query_year,
    query_for_catalog_page, strip_stop_words_keep_season,
};

/// Avisos de layout inesperado: o primeiro de cada tipo vira warning, os seguintes debug.
#[derive(Default)]
pub struct StructureLog {
    seen: Mutex<HashSet<String>>,
}

impl StructureLog {
    pub fn miss(&self, display_name: &str, url: &str, what: &str) {
        let first = self.seen.lock().map(|mut s| s.insert(what.to_string())).unwrap_or(false);
        let url: String = url.chars().take(80).collect();
        let message =
            format!("[{display_name}] Estrutura inesperada: '{what}' não encontrado em {url} (possível mudança no layout do site)");
        if first {
            tracing::warn!("{message}");
        } else {
            tracing::debug!("{message}");
        }
    }
}

/// `link` absoluto (relativo ao site).
pub fn absolute(base_url: &str, link: &str) -> String {
    if !link.is_empty() && !link.starts_with("http") {
        urljoin(base_url, link)
    } else {
        link.to_string()
    }
}

/// Variações da busca: a própria, sem stop words (opcional), sem o ano final e só a primeira
/// palavra (buscas de duas palavras).
pub fn search_variations(query: &str, strip_stop_words: bool) -> Vec<String> {
    let mut variations = vec![query.to_string()];
    if strip_stop_words {
        let stripped = strip_stop_words_keep_season(query);
        if !stripped.is_empty() && stripped != query {
            variations.push(stripped);
        }
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    if let Some(last) = words.last() {
        let prefix: String = last.chars().take(2).collect();
        if words.len() >= 2 && is_digit(last) && last.chars().count() == 4 && (prefix == "19" || prefix == "20") {
            let without_year = words[..words.len() - 1].join(" ");
            if !variations.contains(&without_year) {
                variations.push(without_year);
            }
        }
    }
    if words.len() == 2 && !is_stop_word(&words[0].to_lowercase()) {
        variations.push(words[0].to_string());
    }
    variations
}

/// URL de resultado normalizada para comparar com os títulos dos cards.
pub fn normalize_search_result_url(base_url: &str, href: &str) -> String {
    if href.is_empty() {
        return String::new();
    }
    let joined = urljoin(base_url, href);
    let without_fragment = joined.split('#').next().unwrap_or("");
    without_fragment.trim_end_matches('/').to_lowercase()
}

/// Títulos dos resultados de uma busca WordPress comum (`_collect_search_result_titles`).
pub fn default_result_titles(doc: &Html, base_url: &str) -> HashMap<String, String> {
    const ARTICLES: [&str; 5] = ["article.post", "article", ".post", ".item", ".result"];
    const LINKS: [&str; 7] =
        ["h1.entry-title a", "h2.entry-title a", "h3.entry-title a", "header.entry-header a", "h1 a", "h2 a", "h3 a"];
    let mut titles = HashMap::new();
    for article_sel in ARTICLES {
        for article in select(doc.root_element(), article_sel) {
            let Some(link) = LINKS.iter().find_map(|sel| select_one(article, sel)) else { continue };
            let title = text_stripped(link, "");
            let normalized = normalize_search_result_url(base_url, attr(link, "href").trim());
            if !normalized.is_empty() && !title.is_empty() {
                titles.insert(normalized, title);
            }
        }
    }
    titles
}

/// Mantém os links cujo título (quando conhecido) casa com a busca.
pub fn filter_links_by_titles(
    base_url: &str,
    links: Vec<String>,
    query: &str,
    titles: &HashMap<String, String>,
) -> Vec<String> {
    if links.is_empty() || query.trim().is_empty() || titles.is_empty() {
        return links;
    }
    links
        .into_iter()
        .filter(|href| match titles.get(&normalize_search_result_url(base_url, href)) {
            None => true,
            Some(title) => check_query_match(query, title, "", ""),
        })
        .collect()
}

/// A página não casa com a busca ativa (`_should_skip_page_by_query`).
pub fn should_skip_page(active_query: &str, page_title: &str, original_title: &str, title_translated: &str) -> bool {
    if active_query.trim().is_empty() {
        return false;
    }
    !check_query_match(&query_for_catalog_page(active_query), page_title, original_title, title_translated)
}

/// Dados de uma página de detalhes prontos para montar os torrents.
#[derive(Debug, Default, Clone)]
pub struct PageTorrents {
    pub magnets: Vec<String>,
    pub sizes: Vec<String>,
    pub page_title: String,
    pub original_title: String,
    pub title_translated: String,
    pub year: String,
    pub imdb: String,
    pub audio_info: String,
    pub audio_html: String,
    pub details: String,
    pub date: Option<NaiveDateTime>,
    pub legend_info: Option<String>,
    pub fallback: FallbackTitle,
}

impl ScraperContext {
    pub fn base_url(&self) -> &str {
        &self.fetcher.base_url
    }

    /// `_resolve_link`: magnet direto, ou link protegido resolvido até o magnet.
    pub async fn resolve_link(&self, href: &str) -> Option<String> {
        if href.is_empty() {
            return None;
        }
        let href = html_unescape(href.trim());
        if href.starts_with("magnet:") {
            return Some(html_unescape(&href.replace("&amp;", "&").replace("&#038;", "&")));
        }
        if is_protected_link(&href) {
            return self.http.links.resolve(&href, self.base_url()).await;
        }
        None
    }

    /// Resolve vários links mantendo a ordem (`None` nos que não deram magnet).
    pub async fn resolve_links(&self, hrefs: &[String]) -> Vec<Option<String>> {
        futures::future::join_all(hrefs.iter().map(|h| self.resolve_link(h))).await
    }

    /// Filtros de ano e temporada no link (`_filter_search_links_by_query_*`).
    pub fn filter_links_by_query(&self, display_name: &str, query: &str, links: Vec<String>) -> Vec<String> {
        let tolerance = self.http.config.query_year_link_tolerance;
        let before = links.len();
        let links = filter_urls_by_query_year(query, links, tolerance);
        if links.len() != before {
            tracing::debug!(
                "[{display_name}] Filtro por ano no link ({} ±{tolerance}): {before} → {} páginas",
                extract_query_year(query).unwrap_or_default(),
                links.len()
            );
        }
        let before = links.len();
        let links = filter_urls_by_query_season(query, links);
        if links.len() != before {
            tracing::debug!(
                "[{display_name}] Filtro por temporada no link (S{}): {before} → {} páginas",
                extract_query_season(query).unwrap_or_default(),
                links.len()
            );
        }
        links
    }

    /// Busca padrão: para cada variação abre `base + caminho + query` e lê os links com `extract`
    /// (que já filtra pelos títulos dos cards). Devolve os links únicos na ordem.
    pub async fn default_search_links<E>(&self, query: &str, search_path: &str, extract: E) -> Vec<String>
    where
        E: Fn(&Html, &str) -> Vec<String>,
    {
        let mut links = Vec::new();
        let mut seen = HashSet::new();
        for variation in search_variations(query, true) {
            let url = format!("{}{search_path}{}", self.base_url(), quote(&variation, "/"));
            let Some(html) = self.fetcher.get_document(&url, self.base_url()).await else { continue };
            let page_links = extract(&crate::parsing::dom::parse(&html), &variation);
            for href in page_links {
                let absolute = urljoin(self.base_url(), &href);
                if seen.insert(absolute.clone()) {
                    links.push(absolute);
                }
            }
        }
        links
    }

    /// Fluxo completo de uma busca padrão: links → filtros → páginas.
    pub async fn run_search<E, F, Fut>(&self, display_name: &str, query: &str, search_path: &str, extract: E, process: F) -> Vec<Torrent>
    where
        E: Fn(&Html, &str) -> Vec<String>,
        F: Fn(String, String) -> Fut,
        Fut: Future<Output = PageResult>,
    {
        let query = normalize_query_for_flaresolverr(query, self.fetcher.uses_flaresolverr());
        let active = query.trim().to_string();
        let links = self.default_search_links(&query, search_path, extract).await;
        let links = self.filter_links_by_query(display_name, &query, links);
        if links.is_empty() {
            tracing::debug!("[{display_name}] Nenhuma página encontrada para a query: '{query}'");
        }
        self.process(display_name, links, |link| process(link, active.clone())).await
    }

    /// Listagem padrão: página `page` do site, links extraídos por `extract`, limitados a `max_items`.
    pub async fn run_get_page<E, F, Fut>(
        &self,
        display_name: &str,
        page_pattern: &str,
        page: &str,
        max_items: Option<usize>,
        is_test: bool,
        extract: E,
        process: F,
    ) -> Vec<Torrent>
    where
        E: Fn(&Html) -> Vec<String>,
        F: Fn(String, String) -> Fut,
        Fut: Future<Output = PageResult>,
    {
        self.fetcher.set_test_mode(is_test || max_items.is_none());
        let url = super::pipeline::build_page_url(self.base_url(), page_pattern, page);
        let Some(html) = self.fetcher.get_document(&url, self.base_url()).await else { return Vec::new() };
        let links = extract(&crate::parsing::dom::parse(&html));
        let links = limit_list(links, max_items.unwrap_or(0));
        self.process(display_name, links, |link| process(link, String::new())).await
    }

    pub async fn process<F, Fut>(&self, display_name: &str, links: Vec<String>, process: F) -> Vec<Torrent>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = PageResult>,
    {
        process_links(links, process, display_name, self.sequential(), self.max_workers()).await
    }

    /// `build_torrents_from_magnets`: um torrent por magnet; o tamanho é o de mesmo índice.
    pub async fn build_torrents(&self, page: &PageTorrents) -> Vec<Torrent> {
        let mut torrents = Vec::new();
        for (idx, magnet) in page.magnets.iter().enumerate() {
            let input = MagnetInput {
                magnet_link: magnet,
                size: page.sizes.get(idx).map_or("", String::as_str),
                page_title: &page.page_title,
                original_title: &page.original_title,
                title_translated: &page.title_translated,
                year: &page.year,
                imdb: &page.imdb,
                audio_info: &page.audio_info,
                audio_html: &page.audio_html,
                details: &page.details,
                date: page.date,
                legend_info: page.legend_info.as_deref(),
                fallback: page.fallback,
            };
            if let Some(torrent) = build_torrent_remote(&input, &self.http.remote).await {
                torrents.push(torrent);
            }
        }
        torrents
    }
}

/// Remove repetidos mantendo a ordem (`list(dict.fromkeys(...))`).
pub fn unique<T: Clone + Eq + std::hash::Hash>(items: Vec<T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|i| seen.insert(i.clone())).collect()
}
