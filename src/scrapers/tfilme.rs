// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! TFilme (porte de `scraper/tfilme.py`).

use std::collections::HashSet;

use async_trait::async_trait;
use scraper::{ElementRef, Html};

use super::base::{absolute, default_result_titles, filter_links_by_titles, should_skip_page, unique, PageTorrents, StructureLog};
use super::pipeline::{build_page_url, limit_list, PageResult};
use super::{Scraper, ScraperContext, ScraperInfo};
use crate::magnet;
use crate::models::Torrent;
use crate::parsing::audio::{detect_audio_from_html, determine_legend_info};
use crate::parsing::dom::{self, attr, outer_html, select, select_one, text_stripped};
use crate::parsing::legenda::extract_legenda_from_page;
use crate::parsing::page_info::{extract_labeled_value, extract_labeled_value_from_text};
use crate::parsing::release_year::{extract_date_from_page, extract_imdb_from_soup_in};
use crate::re;
use crate::text::normalize::{clean_title_translated_processed, find_sizes_from_text, find_year_from_text};
use crate::text::pyre::{find_all, html_unescape, search, sub, Regex};

pub static INFO: ScraperInfo = ScraperInfo {
    id: "tfilme",
    display_name: "TFilme",
    default_url: "https://torrentdosfilmes-v2.xyz/",
    use_flaresolverr_default: false,
};

const SEARCH_PATH: &str = "?s=";
const PAGE_PATTERN: &str = "category/dublado/page/{}/";
const CARD: &str = "div.post";
const CARD_LINK: &str = "div.title > a";
const SERIES_CLASS: &str = "blue";
const MOVIE_CLASS: &str = "green";
const SECTION_CLASS: &str = "titleGeral";
const MOVIES_SECTION: &str = "Últimos Filmes Adicionados";
const SERIES_SECTION: &str = "Últimas Séries Adicionadas";
const ARTICLE: &str = "article";
const TITLE_BLOCK: &str = "div.title";
const CONTENT: &str = "div.content";
const CONTENT_PARAGRAPHS: &str = "div.content p";
const TORRENT_LINK_HINTS: [&str; 7] = ["magnet:", "go.php", "get.php", "?go=", "&go=", "protlink", "systemads"];

pub fn create(ctx: ScraperContext) -> Box<dyn Scraper> {
    Box::new(TFilme { ctx, structure: StructureLog::default() })
}

struct TFilme {
    ctx: ScraperContext,
    structure: StructureLog,
}

fn has_class(el: ElementRef, class: &str) -> bool {
    el.value().classes().any(|c| c == class)
}

/// Links dos cards depois do cabeçalho de seção `section_title`, até a próxima seção.
fn section_links(doc: &Html, section_title: &str, card_class: &str) -> Vec<String> {
    let mut links = Vec::new();
    let Some(h3) = select(doc.root_element(), "h3").into_iter().find(|h| text_stripped(*h, "") == section_title) else {
        return links;
    };
    let Some(block) = h3
        .ancestors()
        .filter_map(ElementRef::wrap)
        .find(|a| a.value().name() == "div" && has_class(*a, SECTION_CLASS))
    else {
        return links;
    };
    for sibling in block.next_siblings().filter_map(ElementRef::wrap) {
        let is_div = sibling.value().name() == "div";
        if is_div && has_class(sibling, SECTION_CLASS) {
            break;
        }
        if is_div && has_class(sibling, "post") && has_class(sibling, card_class) {
            if let Some(link) = select_one(sibling, CARD_LINK) {
                let href = attr(link, "href");
                if !href.is_empty() {
                    links.push(href.to_string());
                }
            }
        }
    }
    links
}

fn post_links(doc: &Html) -> (Vec<String>, Vec<String>) {
    let mut movies = Vec::new();
    let mut series = Vec::new();
    let mut seen = HashSet::new();
    for item in select(doc.root_element(), CARD) {
        let Some(link) = select_one(item, CARD_LINK).or_else(|| select_one(item, "a[href]")) else { continue };
        let href = attr(link, "href").trim().to_string();
        if href.is_empty() || href.starts_with('#') || !seen.insert(href.clone()) {
            continue;
        }
        if has_class(item, SERIES_CLASS) {
            series.push(href);
        } else {
            movies.push(href);
        }
    }
    (movies, series)
}

fn search_results(doc: &Html, base_url: &str, variation: &str) -> Vec<String> {
    let (movies, series) = post_links(doc);
    let links = movies.into_iter().chain(series).collect();
    filter_links_by_titles(base_url, links, variation, &default_result_titles(doc, base_url))
}

fn is_probable_torrent_link(href: &str) -> bool {
    let lower = href.to_lowercase();
    TORRENT_LINK_HINTS.iter().any(|h| lower.contains(h))
}

/// Links de uma área, os prováveis de torrent primeiro.
fn scan_hrefs(root: ElementRef) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut other = Vec::new();
    for link in select(root, "a[href]") {
        let href = html_unescape(attr(link, "href").trim());
        if href.is_empty() {
            continue;
        }
        if is_probable_torrent_link(&href) {
            candidates.push(href);
        } else {
            other.push(href);
        }
    }
    candidates.extend(other);
    candidates
}

fn idioma_from(content_html: &str) -> String {
    let bold: [&Regex; 3] = [
        re!(r"(?i)<b>Idioma\s*:</b>\s*([^<]+?)(?:<br|</div|</p|$)"),
        re!(r"(?i)<b>Áudio\s*:</b>\s*([^<]+?)(?:<br|</div|</p|$)"),
        re!(r"(?i)<b>Audio\s*:</b>\s*([^<]+?)(?:<br|</div|</p|$)"),
    ];
    let plain: [&Regex; 3] = [
        re!(r"(?i)Idioma\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|$)"),
        re!(r"(?i)Áudio\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|$)"),
        re!(r"(?i)Audio\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|$)"),
    ];
    for group in [bold, plain] {
        for pattern in group {
            if let Some(caps) = search(pattern, content_html) {
                let value = html_unescape(caps[1].trim());
                return sub(re!(r"<[^>]+>"), &value, "").trim().to_string();
            }
        }
    }
    String::new()
}

struct PageLinks {
    content: Vec<String>,
    article: Vec<String>,
    document: Vec<String>,
    raw_magnets: Vec<String>,
}

enum Page {
    Missing(&'static str),
    Skipped,
    Ready(Box<PageTorrents>, PageLinks),
}

fn read_page(html: &str, url: &str, active_query: &str) -> Page {
    let doc = dom::parse(html);
    let root = doc.root_element();
    let date = extract_date_from_page(&doc, url, INFO.id);
    let Some(article) = select_one(root, ARTICLE) else { return Page::Missing(ARTICLE) };

    let title_of = |h1: ElementRef| text_stripped(h1, "").replace(" - Download", "");
    let mut page_title = select_one(article, TITLE_BLOCK).and_then(|d| select_one(d, "h1")).map(title_of).unwrap_or_default();
    if page_title.is_empty() {
        page_title = select_one(article, "h1").or_else(|| select_one(root, "h1")).map(title_of).unwrap_or_default();
    }
    if page_title.is_empty() {
        return Page::Missing("div.title > h1");
    }

    let contents = select(article, CONTENT);
    let title_labels = ["Título Original", "Titulo Original"];
    let stop_words = ["Lançamento", "Gênero", "IMDB", "Duração", "Qualidade", "Áudio", "Sinopse"];
    let mut original_title = String::new();
    for content in &contents {
        original_title = extract_labeled_value(&outer_html(*content), &title_labels);
        if original_title.is_empty() {
            original_title = extract_labeled_value_from_text(&dom::text(*content), &title_labels, &stop_words);
        }
        if !original_title.is_empty() {
            break;
        }
    }
    let translated_labels = ["Título Traduzido", "Titulo Traduzido"];
    let mut translated_stop = stop_words.to_vec();
    translated_stop.extend(title_labels);
    let mut title_translated = String::new();
    for content in &contents {
        title_translated = extract_labeled_value(&outer_html(*content), &translated_labels);
        if title_translated.is_empty() {
            title_translated = extract_labeled_value_from_text(&dom::text(*content), &translated_labels, &translated_stop);
        }
        if !title_translated.is_empty() {
            let no_tags = sub(re!(r"<[^>]+>"), &title_translated, "");
            title_translated = clean_title_translated_processed(&html_unescape(&no_tags));
            break;
        }
    }
    if should_skip_page(active_query, &page_title, &original_title, &title_translated) {
        return Page::Skipped;
    }

    let mut year = String::new();
    let mut sizes = Vec::new();
    let mut paragraphs_html = Vec::new();
    let content = contents.first().copied();
    let mut idioma = String::new();
    if let Some(content) = content {
        let content_html = outer_html(content);
        idioma = idioma_from(&content_html);
        paragraphs_html.push(content_html);
    }
    let mut audio_info: Option<&str> = None;
    if !idioma.is_empty() {
        let lower = idioma.to_lowercase();
        if lower.contains("português") || lower.contains("portugues") {
            audio_info = Some("português");
        } else if lower.contains("inglês") || lower.contains("ingles") || lower.contains("english") {
            audio_info = Some("inglês");
        }
    }
    let detect = audio_info.is_none();
    for p in select(article, CONTENT_PARAGRAPHS) {
        let text = dom::text(p);
        let p_html = outer_html(p);
        let y = find_year_from_text(&text, &page_title);
        if !y.is_empty() {
            year = y;
        }
        sizes.extend(find_sizes_from_text(&text));
        if detect && audio_info.is_none() {
            audio_info = detect_audio_from_html(&p_html);
        }
        paragraphs_html.push(p_html);
    }
    let audio_html = paragraphs_html.join(" ");

    let links = PageLinks {
        content: content.map(scan_hrefs).unwrap_or_default(),
        article: scan_hrefs(article),
        document: scan_hrefs(root),
        raw_magnets: find_all(re!(r#"(?i)magnet:\?[^"'\s<>]+"#), html).map(|c| html_unescape(&c[0])).collect(),
    };

    let imdb = extract_imdb_from_soup_in(article, content);
    let legenda = extract_legenda_from_page(&doc, INFO.id, None);
    let legend_info = if legenda.is_empty() { None } else { determine_legend_info(&legenda, "", None) };

    Page::Ready(
        Box::new(PageTorrents {
            sizes: unique(sizes),
            page_title,
            original_title,
            title_translated,
            year,
            imdb,
            audio_info: audio_info.unwrap_or_default().to_string(),
            audio_html,
            details: url.to_string(),
            date,
            legend_info,
            ..Default::default()
        }),
        links,
    )
}

/// Magnets únicos pelo info_hash (ou pelo próprio link, se não der para ler).
#[derive(Default)]
struct MagnetSet {
    magnets: Vec<String>,
    keys: HashSet<String>,
}

impl MagnetSet {
    fn add(&mut self, magnet_link: &str) {
        if !magnet_link.starts_with("magnet:") {
            return;
        }
        let key = magnet::parse(magnet_link).map(|m| m.info_hash.to_lowercase()).unwrap_or_else(|_| magnet_link.to_string());
        if self.keys.insert(key) {
            self.magnets.push(magnet_link.to_string());
        }
    }
}

impl TFilme {
    fn base_url(&self) -> &str {
        self.ctx.base_url()
    }

    async fn scan(&self, set: &mut MagnetSet, hrefs: &[String]) {
        for resolved in self.ctx.resolve_links(hrefs).await.into_iter().flatten() {
            set.add(&resolved);
        }
    }

    async fn torrents_from_page(&self, link: String, active_query: String) -> PageResult {
        let url = absolute(self.base_url(), &link);
        let Some(html) = self.ctx.fetcher.get_document(&url, self.base_url()).await else { return PageResult::default() };
        let (mut page, links) = match read_page(&html, &url, &active_query) {
            Page::Missing(what) => {
                self.structure.miss(INFO.display_name, &url, what);
                return PageResult::default();
            }
            Page::Skipped => return PageResult::skipped(),
            Page::Ready(page, links) => (page, links),
        };
        let mut set = MagnetSet::default();
        self.scan(&mut set, &links.content).await;
        if set.magnets.is_empty() {
            self.scan(&mut set, &links.article).await;
        }
        if set.magnets.is_empty() {
            self.scan(&mut set, &links.document).await;
        }
        if set.magnets.is_empty() {
            for m in &links.raw_magnets {
                set.add(m);
            }
        }
        if set.magnets.is_empty() {
            return PageResult::default();
        }
        page.magnets = set.magnets;
        self.ctx.build_torrents(&page).await.into()
    }
}

#[async_trait]
impl Scraper for TFilme {
    fn info(&self) -> &'static ScraperInfo {
        &INFO
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<Torrent>> {
        let base = self.base_url().to_string();
        Ok(self
            .ctx
            .run_search(
                INFO.display_name,
                query,
                SEARCH_PATH,
                |doc, variation| search_results(doc, &base, variation),
                |link, q| self.torrents_from_page(link, q),
            )
            .await)
    }

    async fn get_page(&self, page: &str, max_items: Option<usize>, is_test: bool) -> anyhow::Result<Vec<Torrent>> {
        self.ctx.fetcher.set_test_mode(is_test || max_items.is_none());
        let url = build_page_url(self.base_url(), PAGE_PATTERN, page);
        let Some(html) = self.ctx.fetcher.get_document(&url, self.base_url()).await else { return Ok(Vec::new()) };
        let (mut movies, mut series) = {
            let doc = dom::parse(&html);
            let mut movies = section_links(&doc, MOVIES_SECTION, MOVIE_CLASS);
            let mut series = section_links(&doc, SERIES_SECTION, SERIES_CLASS);
            if movies.is_empty() && series.is_empty() {
                (movies, series) = post_links(&doc);
                if !movies.is_empty() || !series.is_empty() {
                    tracing::info!("[TFilme] Fallback div.post: {} filmes, {} séries", movies.len(), series.len());
                }
            }
            (movies, series)
        };
        let effective_max = max_items.unwrap_or(0);
        if effective_max > 0 {
            let half = (effective_max / 2).max(1);
            movies = limit_list(movies, half);
            series = limit_list(series, half);
            tracing::info!(
                "[TFilme] Limite configurado: {effective_max} - Coletando {} filmes e {} séries",
                movies.len(),
                series.len()
            );
        }
        movies.extend(series);
        let torrents = self.ctx.process(INFO.id, movies, |link| self.torrents_from_page(link, String::new())).await;
        self.ctx.fetcher.set_test_mode(false);
        Ok(torrents)
    }
}
