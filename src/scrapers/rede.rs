// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Rede (porte de `scraper/rede.py`).

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use scraper::Html;

use super::base::{absolute, filter_links_by_titles, normalize_search_result_url, should_skip_page, unique, PageTorrents, StructureLog};
use super::pipeline::PageResult;
use super::{Scraper, ScraperContext, ScraperInfo};
use crate::http::urls::urlencode;
use crate::models::Torrent;
use crate::parsing::audio::{detect_audio_from_idioma_text, determine_legend_info};
use crate::parsing::dom::{self, attr, outer_html, select, select_one, text_stripped};
use crate::parsing::legenda::extract_legenda_from_page;
use crate::parsing::page_info::parse_date_from_string;
use crate::parsing::release_year::{extract_date_from_page, extract_imdb_from_soup_in};
use crate::processing::builder::FallbackTitle;
use crate::re;
use crate::text::normalize::{find_sizes_from_text, is_stop_word};
use crate::text::pyre::{is_digit, search, sub};

pub static INFO: ScraperInfo = ScraperInfo {
    id: "rede",
    display_name: "Rede",
    default_url: "https://redestorrents.com/",
    use_flaresolverr_default: false,
};

const PAGE_PATTERN: &str = "pagina/{}/";
const CARD: &str = "a.cover-link";
const CARD_TITLE: &str = "article.custom-card";
const PAGINATION: &str = "a.page-link, .pagination a, nav[aria-label] a.page-link";
const SEARCH_TOKEN: &str = r#"form[role="search"] input[name="token"], input[name="token"]"#;
const TITLE: &str = "h1.movie-title";
const TITLE_CRUMB: &str = r#".breadcrumb-item.active [itemprop="name"], .breadcrumb-item.active"#;
const ORIGINAL_TITLE: &str = "p.original-title";
const YEAR: &str = r#"time[itemprop="datePublished"]"#;
const PUBLISHED: &str = r#"time[itemprop="dateCreated"]"#;
const SPECS: &str = ".spec-card-glass";
const DOWNLOADS: &str = "section.download-section, .download-list";
const DOWNLOAD_BUTTON: &str = "a.download-btn[href]";

pub fn create(ctx: ScraperContext) -> Box<dyn Scraper> {
    Box::new(Rede { ctx, structure: StructureLog::default() })
}

struct Rede {
    ctx: ScraperContext,
    structure: StructureLog,
}

fn extract_search_results(doc: &Html) -> Vec<String> {
    select(doc.root_element(), CARD).into_iter().map(|a| attr(a, "href")).filter(|h| !h.is_empty()).map(str::to_string).collect()
}

fn result_titles(doc: &Html, base_url: &str) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    for link in select(doc.root_element(), CARD) {
        let href = attr(link, "href").trim();
        let mut title = select_one(link, CARD_TITLE).map(|c| attr(c, "data-title").trim().to_string()).unwrap_or_default();
        if title.is_empty() {
            title = attr(link, "title").to_string();
            if title.is_empty() {
                title = text_stripped(link, "");
            }
            title = title.trim().to_string();
        }
        let normalized = normalize_search_result_url(base_url, href);
        if !normalized.is_empty() && !title.is_empty() {
            titles.insert(normalized, title);
        }
    }
    titles
}

fn is_search_results_page(doc: &Html, query: &str) -> bool {
    let root = doc.root_element();
    let title = select_one(root, "title").map(|t| text_stripped(t, " ").to_lowercase()).unwrap_or_default();
    let h1 = select_one(root, "h1").map(|h| text_stripped(h, " ").to_lowercase()).unwrap_or_default();
    let blob = format!("{title} {h1}");
    if ["encontrados para", "busca por", "resultados para"].iter().any(|m| blob.contains(m)) {
        return true;
    }
    let query = query.trim().to_lowercase();
    !query.is_empty() && h1.contains(&query) && !h1.contains("catálogo") && !h1.contains("catalogo")
}

/// Formato da paginação da busca: `Some(true)` = `page=N`, `Some(false)` = `/N/`.
fn pagination_format(doc: &Html) -> Option<bool> {
    for link in select(doc.root_element(), PAGINATION) {
        let href = attr(link, "href").to_lowercase();
        if href.contains("/2/") || href.contains("pagina/2") {
            if !href.contains("index.php") && !href.contains("page=") {
                return Some(false);
            }
        } else if href.contains("page=2") {
            return Some(true);
        }
    }
    None
}

fn has_next_page(doc: &Html, page: u32, query_format: bool) -> bool {
    for link in select(doc.root_element(), PAGINATION) {
        let href = attr(link, "href");
        let text = text_stripped(link, "").to_lowercase();
        let next = page + 1;
        if query_format {
            if href.contains(&format!("page={next}")) {
                return true;
            }
        } else if href.contains(&format!("/{next}/")) || href.contains(&format!("pagina/{next}")) {
            return true;
        }
        if ["próxima", "next", ">", "»"].contains(&text.as_str()) {
            return true;
        }
        if let Ok(n) = text.parse::<i64>() {
            if n > i64::from(page) {
                return true;
            }
        }
    }
    false
}

/// Resultado de uma página de busca.
struct SearchPage {
    is_results: bool,
    links: Vec<String>,
    format: Option<bool>,
    next: bool,
}

fn read_search_page(doc: &Html, base_url: &str, variation: &str, page: u32, known_format: Option<bool>) -> SearchPage {
    let is_results = is_search_results_page(doc, variation);
    let links = filter_links_by_titles(base_url, extract_search_results(doc), variation, &result_titles(doc, base_url));
    let format = if page == 1 { pagination_format(doc) } else { known_format };
    let next = format.is_some_and(|f| has_next_page(doc, page, f));
    SearchPage { is_results, links, format, next }
}

fn clean_page_title(title_text: &str) -> String {
    let cleaned = sub(re!(r"(?i)\s+Torrent\b.*$"), title_text, "").trim().to_string();
    if !cleaned.is_empty() {
        return cleaned;
    }
    let cleaned = sub(re!(r"\s*\(\d{4}\).*$"), title_text, "").trim().to_string();
    if cleaned.is_empty() {
        title_text.trim().to_string()
    } else {
        cleaned
    }
}

fn spec_value(doc: &Html, labels: &[&str]) -> String {
    for card in select(doc.root_element(), SPECS) {
        let (Some(label), Some(value)) = (select_one(card, "small"), select_one(card, "strong")) else { continue };
        let label = text_stripped(label, " ").to_lowercase();
        if labels.iter().any(|c| label.contains(&c.to_lowercase())) {
            return text_stripped(value, " ");
        }
    }
    String::new()
}

/// `datetime.fromisoformat` (data e hora locais da string, sem converter fuso).
fn from_iso(raw: &str) -> Option<NaiveDateTime> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.naive_local());
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some(dt);
        }
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f%:z", "%Y-%m-%d %H:%M:%S%.f%:z", "%Y-%m-%dT%H:%M:%S%z"] {
        if let Ok(dt) = DateTime::parse_from_str(raw, fmt) {
            return Some(dt.naive_local());
        }
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0))
}

fn page_date(doc: &Html, url: &str) -> Option<NaiveDateTime> {
    if let Some(created) = select_one(doc.root_element(), PUBLISHED) {
        let raw = attr(created, "datetime").trim();
        if !raw.is_empty() {
            if let Some(dt) = from_iso(raw) {
                return Some(dt);
            }
        }
        if let Some(dt) = parse_date_from_string(&text_stripped(created, " ")) {
            return Some(dt);
        }
    }
    extract_date_from_page(doc, url, INFO.id)
}

fn download_hrefs(doc: &Html) -> (Vec<String>, Vec<String>) {
    let root = doc.root_element();
    let mut scoped: Vec<String> = select(root, DOWNLOADS)
        .into_iter()
        .flat_map(|block| select(block, "a[href]").into_iter().map(|a| attr(a, "href").to_string()))
        .collect();
    if scoped.is_empty() {
        scoped = select(root, DOWNLOAD_BUTTON).into_iter().map(|a| attr(a, "href").to_string()).collect();
    }
    let all = select(root, "a[href]").into_iter().map(|a| attr(a, "href").to_string()).collect();
    (scoped.into_iter().filter(|h| !h.is_empty()).collect(), all)
}

enum Page {
    Missing(&'static str),
    Skipped,
    Ready(Box<PageTorrents>, Vec<String>, Vec<String>),
}

fn read_page(html: &str, url: &str, active_query: &str) -> Page {
    let doc = dom::parse(html);
    let root = doc.root_element();
    let date = page_date(&doc, url);

    let Some(h1) = select_one(root, TITLE).or_else(|| select_one(root, "h1")) else { return Page::Missing(TITLE) };
    let title_text = text_stripped(h1, "");
    let title = match select_one(root, TITLE_CRUMB) {
        Some(crumb) => text_stripped(crumb, ""),
        None => clean_page_title(&title_text),
    };
    if title.is_empty() {
        return Page::Missing("título em h1.movie-title / breadcrumb");
    }

    let mut year = String::new();
    if let Some(year_el) = select_one(root, YEAR) {
        let year_re = re!(r"(\d{4})");
        if let Some(caps) = search(year_re, &text_stripped(year_el, "")).or_else(|| search(year_re, attr(year_el, "datetime"))) {
            year = caps[1].to_string();
        }
    }
    if year.is_empty() {
        if let Some(caps) = search(re!(r"\((\d{4})\)"), &title_text) {
            year = caps[1].to_string();
        }
    }

    let mut original_title = select_one(root, ORIGINAL_TITLE).map(|e| text_stripped(e, "")).unwrap_or_default();
    let title_translated = title.clone();
    if original_title.is_empty() {
        original_title = title.clone();
    }
    if should_skip_page(active_query, &title, &original_title, &title_translated) {
        return Page::Skipped;
    }

    let idioma = spec_value(&doc, &["Idioma", "Áudio", "Audio"]);
    let tamanho = spec_value(&doc, &["Tamanho"]);
    let audio_info = if idioma.is_empty() { None } else { detect_audio_from_idioma_text(&idioma) };

    let mut blocks = Vec::new();
    let specs_html: String = select(root, SPECS).into_iter().map(outer_html).collect();
    if !specs_html.is_empty() {
        blocks.push(specs_html);
    }
    let download_html: String = select(root, DOWNLOADS).into_iter().map(outer_html).collect();
    if !download_html.is_empty() {
        blocks.push(download_html);
    }
    if !idioma.is_empty() {
        blocks.push(format!("Idioma: {idioma}"));
    }
    let mut audio_html = blocks.join(" ");

    let legenda = extract_legenda_from_page(&doc, INFO.id, None);
    let legend_info = if legenda.is_empty() { None } else { determine_legend_info(&legenda, "", None) };
    if !legenda.is_empty() && !audio_html.contains("Legenda") && !audio_html.to_lowercase().contains("legenda") {
        audio_html.push_str(&format!(" Legenda: {legenda}"));
    }

    let mut sizes = if tamanho.is_empty() { Vec::new() } else { find_sizes_from_text(&tamanho) };
    for name in select(root, ".download-name") {
        sizes.extend(find_sizes_from_text(&text_stripped(name, " ")));
    }

    let imdb = extract_imdb_from_soup_in(root, select_one(root, SPECS));
    let (scoped, all) = download_hrefs(&doc);
    Page::Ready(
        Box::new(PageTorrents {
            sizes: unique(sizes),
            page_title: title,
            original_title,
            title_translated,
            year,
            imdb,
            audio_info: audio_info.unwrap_or_default().to_string(),
            audio_html,
            details: url.to_string(),
            date,
            legend_info,
            fallback: FallbackTitle::OriginalThenPage,
            ..Default::default()
        }),
        scoped,
        all,
    )
}

impl Rede {
    fn base_url(&self) -> &str {
        self.ctx.base_url()
    }

    async fn search_token(&self) -> String {
        let mut html = self.ctx.fetcher.fetch_fresh(self.base_url(), self.base_url()).await;
        if html.is_none() {
            html = self.ctx.fetcher.get_document(self.base_url(), self.base_url()).await;
        }
        let Some(html) = html else { return String::new() };
        let doc = dom::parse(&html);
        select_one(doc.root_element(), SEARCH_TOKEN).map(|e| attr(e, "value").trim().to_string()).unwrap_or_default()
    }

    fn search_url(&self, variation: &str, page: u32, token: &str) -> String {
        let mut params = vec![("hp_bot_check".to_string(), String::new()), ("busca".to_string(), variation.to_string())];
        if !token.is_empty() {
            params.push(("token".into(), token.to_string()));
        }
        if page > 1 {
            params.push(("page".into(), page.to_string()));
        }
        format!("{}index.php?{}", self.base_url(), urlencode(&params))
    }

    async fn search_page(&self, variation: &str, page: u32, token: &str, format: Option<bool>) -> Option<SearchPage> {
        let url = self.search_url(variation, page, token);
        let html = self.ctx.fetcher.get_document(&url, self.base_url()).await?;
        Some(read_search_page(&dom::parse(&html), self.base_url(), variation, page, format))
    }

    async fn search_variations(&self, query: &str) -> Vec<String> {
        let mut variations = vec![query.to_string()];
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

        let mut token = self.search_token().await;
        let mut links = Vec::new();
        let mut seen = HashSet::new();
        for variation in &variations {
            let mut page = 1;
            let mut format = None;
            loop {
                let Some(mut result) = self.search_page(variation, page, &token, format).await else { break };
                if !result.is_results {
                    if page == 1 && !token.is_empty() {
                        token = self.search_token().await;
                        match self.search_page(variation, page, &token, format).await {
                            Some(r) if r.is_results => result = r,
                            _ => {
                                tracing::debug!("[Rede] Busca não retornou resultados válidos para '{variation}'");
                                break;
                            }
                        }
                    } else {
                        break;
                    }
                }
                if result.links.is_empty() {
                    break;
                }
                for link in &result.links {
                    let absolute_url = absolute(self.base_url(), link);
                    if seen.insert(absolute_url.clone()) {
                        links.push(absolute_url);
                    }
                }
                if page == 1 {
                    format = result.format;
                }
                if page == 1 && format.is_none() {
                    break;
                }
                if !result.next {
                    break;
                }
                page += 1;
                if page > 20 {
                    break;
                }
            }
        }
        links
    }

    async fn torrents_from_page(&self, link: String, active_query: String) -> PageResult {
        let url = absolute(self.base_url(), &link);
        let Some(html) = self.ctx.fetcher.get_document(&url, self.base_url()).await else { return PageResult::default() };
        let (mut page, scoped, all) = match read_page(&html, &url, &active_query) {
            Page::Missing(what) => {
                self.structure.miss(INFO.display_name, &url, what);
                return PageResult::default();
            }
            Page::Skipped => return PageResult::skipped(),
            Page::Ready(page, scoped, all) => (page, scoped, all),
        };
        let mut magnets = collect_magnets(&self.ctx, &scoped).await;
        if magnets.is_empty() {
            let all: Vec<String> = all.into_iter().filter(|h| !h.is_empty()).collect();
            magnets = collect_magnets(&self.ctx, &all).await;
        }
        if magnets.is_empty() {
            return PageResult::default();
        }
        page.magnets = magnets;
        self.ctx.build_torrents(&page).await.into()
    }
}

/// Resolve os links e guarda os magnets únicos, na ordem.
async fn collect_magnets(ctx: &ScraperContext, hrefs: &[String]) -> Vec<String> {
    let resolved = ctx.resolve_links(hrefs).await;
    unique(resolved.into_iter().flatten().filter(|m| m.starts_with("magnet:")).collect())
}

#[async_trait]
impl Scraper for Rede {
    fn info(&self) -> &'static ScraperInfo {
        &INFO
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<Torrent>> {
        let query = super::pipeline::normalize_query_for_flaresolverr(query, self.ctx.fetcher.uses_flaresolverr());
        let active = query.trim().to_string();
        let links = self.search_variations(&query).await;
        let links = self.ctx.filter_links_by_query(INFO.display_name, &query, links);
        if links.is_empty() {
            tracing::debug!("[{}] Nenhuma página encontrada para a query: '{query}'", INFO.display_name);
        }
        Ok(self.ctx.process(INFO.display_name, links, |link| self.torrents_from_page(link, active.clone())).await)
    }

    async fn get_page(&self, page: &str, max_items: Option<usize>, is_test: bool) -> anyhow::Result<Vec<Torrent>> {
        Ok(self
            .ctx
            .run_get_page(INFO.id, PAGE_PATTERN, page, max_items, is_test, extract_search_results, |link, q| {
                self.torrents_from_page(link, q)
            })
            .await)
    }
}
