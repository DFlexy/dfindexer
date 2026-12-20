// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Comando (porte de `scraper/comand.py`).

use async_trait::async_trait;
use chrono::{NaiveDate, NaiveDateTime};
use scraper::{ElementRef, Html};

use super::base::{absolute, default_result_titles, filter_links_by_titles, should_skip_page, unique, PageTorrents, StructureLog};
use super::pipeline::PageResult;
use super::{Scraper, ScraperContext, ScraperInfo};
use crate::http::urls::urljoin;
use crate::models::Torrent;
use crate::parsing::audio::{detect_audio_from_html, determine_legend_info};
use crate::parsing::dom::{self, attr, outer_html, select, select_one, text_stripped};
use crate::parsing::legenda::extract_legenda_from_page;
use crate::parsing::release_year::{extract_date_from_page, extract_imdb_from_soup_in};
use crate::processing::builder::FallbackTitle;
use crate::re;
use crate::text::normalize::{clean_title_translated_processed, find_sizes_from_text, find_year_from_text};
use crate::text::pyre::{found, html_unescape, search, sub, zfill, Regex};

pub static INFO: ScraperInfo = ScraperInfo {
    id: "comand",
    display_name: "Comando",
    default_url: "https://comando1.com/",
    use_flaresolverr_default: true,
};

const SEARCH_PATH: &str = "?s=";
const PAGE_PATTERN: &str = "page/{}/";
const CARD: &str = "article";
const SEARCH_CARD: &str = "article.post";
const CARD_LINK: &str = "h2.entry-title a";
const CARD_LINK_ALT: &str = "header.entry-header h1.entry-title a, h1.entry-title a, header.entry-header a";
const SEARCH_LINK: &str = "header.entry-header h1.entry-title a";
const SEARCH_LINK_ALT: &str = "h1.entry-title a, header.entry-header a";
const ARTICLE: &str = "article";
const TITLE: &str = "h1.entry-title, header.entry-header h1.entry-title";
const CONTENT: &str = "div.entry-content";
const PUBLISHED: &str = r#"div.entry-date[itemprop="datePublished"]"#;

const STOP_TITLE: [&str; 14] = [
    "Sinopse", "Gênero", "Lançamento", "Duração", "Formato", "Qualidade", "Áudio", "Audio", "Legenda", "Tamanho", "IMDb",
    "Título Traduzido", "TEMPORADA", "Temporada",
];
const SINOPSE_INDICATORS: [&str; 20] = [
    "mauro", "michel", "joelsas", "garoto", "mineiro", "adora", "futebol", "jogo", "botao", "vida", "muda", "completamente",
    "pais", "saem", "ferias", "inesperada", "um dia", "sua vida", "que adora", "anos que",
];

pub fn create(ctx: ScraperContext) -> Box<dyn Scraper> {
    Box::new(Comando { ctx, structure: StructureLog::default() })
}

struct Comando {
    ctx: ScraperContext,
    structure: StructureLog,
}

fn month_number(name: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = [
        "janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro", "novembro",
        "dezembro",
    ];
    MONTHS.iter().position(|m| *m == name).map(|i| i as u32 + 1)
}

fn parse_localized_date(text: &str) -> Option<NaiveDateTime> {
    let caps = search(re!(r"(?i)(\d{1,2})\s+de\s+(\w+)\s+de\s+(\d{4})"), text)?;
    let month = month_number(&caps[2].to_lowercase())?;
    let day: u32 = zfill(&caps[1], 2).parse().ok()?;
    let year: i32 = caps[3].parse().ok()?;
    NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(0, 0, 0)
}

fn links_from_page(doc: &Html, base_url: &str) -> Vec<String> {
    let mut links = Vec::new();
    for article in select(doc.root_element(), CARD) {
        let Some(link) = select_one(article, CARD_LINK).or_else(|| select_one(article, CARD_LINK_ALT)) else { continue };
        let href = attr(link, "href");
        if !href.is_empty() {
            links.push(if href.starts_with("http") { href.to_string() } else { urljoin(base_url, href) });
        }
    }
    links
}

fn search_results(doc: &Html, base_url: &str, variation: &str) -> Vec<String> {
    let root = doc.root_element();
    let mut links: Vec<String> = select(root, SEARCH_CARD)
        .into_iter()
        .filter_map(|a| select_one(a, SEARCH_LINK))
        .map(|l| attr(l, "href").to_string())
        .filter(|h| !h.is_empty())
        .collect();
    if links.is_empty() {
        links = select(root, CARD)
            .into_iter()
            .filter_map(|a| select_one(a, SEARCH_LINK_ALT))
            .map(|l| attr(l, "href").to_string())
            .filter(|h| !h.is_empty())
            .collect();
    }
    filter_links_by_titles(base_url, links, variation, &default_result_titles(doc, base_url))
}

/// Corta no primeiro termo da lista (sem diferenciar maiúsculas), contando em caracteres.
fn cut_ci(text: &str, stop_words: &[&str]) -> String {
    let lower = text.to_lowercase();
    for word in stop_words {
        if let Some(byte_idx) = lower.find(&word.to_lowercase()) {
            let char_idx = lower[..byte_idx].chars().count();
            return text.chars().take(char_idx).collect::<String>().trim().to_string();
        }
    }
    text.to_string()
}

fn collapse(text: &str) -> String {
    sub(re!(r"\s+"), text, " ").trim().to_string()
}

fn strip_tags(text: &str) -> String {
    sub(re!(r"<[^>]+>"), text, "")
}

/// Limpeza comum dos títulos originais: corte, descarte de sinopse, limite de 200 e pontuação final.
fn finish_title(mut title: String, stop_words: &[&str], label: &str, limit: bool, trailing: &str) -> String {
    title = cut_ci(&title, stop_words);
    if title.to_lowercase().contains("sinopse") {
        let preview: String = title.chars().take(100).collect();
        tracing::warn!("[Comand] Título descartado{label} por conter 'Sinopse'{}: {preview}...", if label.is_empty() { " após processamento" } else { "" });
        return String::new();
    }
    if limit && title.chars().count() > 200 {
        title = title.chars().take(200).collect::<String>().trim().to_string();
    }
    strip_chars_end(&title, trailing)
}

fn from_html_pattern(re: &Regex, html: &str) -> Option<String> {
    let caps = search(re, html)?;
    Some(collapse(&html_unescape(strip_tags(caps[1].trim()).trim())))
}

fn original_title_from(content: ElementRef) -> String {
    let html = outer_html(content);
    let stop_short = &STOP_TITLE[..12];

    if let Some(t) = from_html_pattern(
        re!(r"(?is)<strong>T[íi]tulo Original</strong>\s*[:\s]\s*(?:<br\s*/?>)?\s*([^<]+?)(?=<span|<br|</p|</strong|<strong>Sinopse|<strong>Gênero|Gênero|Sinopse|Lançamento|Duração|Formato|Qualidade|Áudio|Audio|Legenda|Tamanho|IMDb|TEMPORADA|Temporada|$)"),
        &html,
    ) {
        let t = finish_title(t, &STOP_TITLE, "", true, " .,:;");
        if !t.is_empty() {
            return t;
        }
    }
    if let Some(t) = from_html_pattern(
        re!(r"(?is)<b>T[íi]tulo Original[:\s]*</b>\s*(?:<br\s*/?>)?\s*([^<]+?)(?:<span|<br|</p|</b|<strong|Gênero|Sinopse|Lançamento|Duração|Formato|Qualidade|Áudio|Audio|Legenda|Tamanho|IMDb|TEMPORADA|$)"),
        &html,
    ) {
        let t = finish_title(t, &STOP_TITLE, " (Padrão 2)", true, " .,:;");
        if !t.is_empty() {
            return t;
        }
    }
    if let Some(t) = from_html_pattern(
        re!(r"(?is)T[íi]tulo Original[:\s]*</b>\s*(?:<br\s*/?>)?\s*([^<]+?)(?:<br|</p|</b|<strong|Gênero|Sinopse|Lançamento|Duração|Formato|Qualidade|Áudio|Audio|Legenda|Tamanho|IMDb|$)"),
        &html,
    ) {
        let t = finish_title(t, stop_short, " (Padrão 3)", false, " .,:;-");
        if !t.is_empty() {
            return t;
        }
    }
    for elem in select(content, "b, strong, p, span") {
        if !found(re!(r"(?i)T[íi]tulo Original"), &dom::text(elem)) {
            continue;
        }
        let next = elem.next_siblings().find_map(ElementRef::wrap);
        let mut title = match next {
            Some(next) => text_stripped(next, ""),
            None => search(re!(r"(?is)T[íi]tulo Original[:\s]*</b>\s*(?:<br\s*/?>)?\s*([^<]+)"), &outer_html(elem))
                .map(|c| html_unescape(strip_tags(c[1].trim()).trim()))
                .unwrap_or_default(),
        };
        if title.is_empty() {
            continue;
        }
        title = collapse(&html_unescape(strip_tags(&title).trim()));
        title = finish_title(title, &STOP_TITLE, " (Padrão 4)", true, " .,:;");
        if !title.is_empty() {
            return title;
        }
        break;
    }
    let text = dom::text(content);
    if let Some(caps) = search(
        re!(r"(?i)T[íi]tulo Original[:\s]+([^\n]+?)(?:\n|Sinopse|Gênero|Lançamento|Duração|Formato|Qualidade|Áudio|Audio|Legenda|Tamanho|IMDb|TEMPORADA|Temporada|$)"),
        &text,
    ) {
        let t = html_unescape(caps[1].trim());
        return finish_title(t, &STOP_TITLE, " (Padrão 5)", true, " .,:;");
    }
    String::new()
}

fn translated_title_from(content: ElementRef) -> String {
    let html = outer_html(content);
    let finish = |t: String| clean_title_translated_processed(&strip_chars_end(&t, " .,:;-"));
    for pattern in [
        re!(r"(?is)<strong>T[íi]tulo Traduzido</strong>\s*[:\s]\s*(?:<br\s*/?>)?\s*([^<]+?)(?:<br|</p|</strong|$)"),
        re!(r"(?is)<b>T[íi]tulo Traduzido[:\s]*</b>\s*(?:<br\s*/?>)?\s*([^<]+?)(?:<br|</p|$)"),
    ] {
        if let Some(t) = from_html_pattern(pattern, &html) {
            let t = finish(t);
            if !t.is_empty() {
                return t;
            }
        }
    }
    search(re!(r"(?i)T[íi]tulo Traduzido[:\s]+([^\n]+?)(?:\n|$)"), &dom::text(content))
        .map(|c| strip_chars_end(c[1].trim(), " .,:;-"))
        .unwrap_or_default()
}

fn strip_chars_end(text: &str, chars: &str) -> String {
    text.trim_end_matches(|c| chars.contains(c)).to_string()
}

enum Page {
    Missing(&'static str),
    /// Página sem `div.entry-content`: o Python falha aqui (legend_info indefinido).
    NoContent,
    Skipped,
    Ready(Box<PageTorrents>, Vec<String>, Vec<String>),
}

fn read_page(html: &str, url: &str, active_query: &str) -> Page {
    let doc = dom::parse(html);
    let root = doc.root_element();
    let date = select_one(root, PUBLISHED)
        .and_then(|d| select_one(d, "a"))
        .and_then(|a| parse_localized_date(&text_stripped(a, "")))
        .or_else(|| extract_date_from_page(&doc, url, INFO.id));

    let Some(article) = select_one(root, ARTICLE) else { return Page::Missing(ARTICLE) };
    let page_title = select_one(article, TITLE)
        .map(|t| match select_one(t, "a") {
            Some(a) => text_stripped(a, ""),
            None => text_stripped(t, ""),
        })
        .unwrap_or_default();

    let content = select_one(article, CONTENT);
    let mut original_title = String::new();
    let mut year = String::new();
    let mut sizes = Vec::new();
    let mut imdb = String::new();
    let mut title_translated = String::new();
    if let Some(content) = content {
        let html = outer_html(content);
        original_title = original_title_from(content);
        year = search(re!(r"(?i)Lançamento[:\s]*</b>\s*<a[^>]*>(\d{4})</a>"), &html)
            .or_else(|| search(re!(r"(?i)Lançamento[:\s]*</b>\s*(?:<br\s*/?>)?\s*(\d{4})"), &html))
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        if year.is_empty() {
            year = find_year_from_text(&dom::text(content), &page_title);
        }
        if let Some(caps) = search(re!(r"(?is)Tamanho[:\s]*</b>\s*(?:<br\s*/?>)?\s*([^<\n]+?)(?:<br|</p|$)"), &html) {
            sizes.extend(find_sizes_from_text(&html_unescape(strip_tags(&caps[1]).trim())));
        }
        if sizes.is_empty() {
            sizes.extend(find_sizes_from_text(&dom::text(content)));
        }
        imdb = extract_imdb_from_soup_in(content, Some(content));
        title_translated = translated_title_from(content);
    }
    if !title_translated.is_empty() {
        title_translated = clean_title_translated_processed(&html_unescape(&strip_tags(&title_translated)));
    }

    if !original_title.is_empty() {
        let lower = original_title.to_lowercase().trim().to_string();
        let preview: String = original_title.chars().take(100).collect();
        if lower.starts_with("sinopse") {
            tracing::warn!("[Comand] Título descartado por começar com 'Sinopse': {preview}...");
            original_title.clear();
        } else if original_title.chars().count() > 100 {
            let count = SINOPSE_INDICATORS.iter().filter(|i| lower.contains(*i)).count();
            if count >= 3 {
                tracing::warn!("[Comand] Título descartado por conter {count} indicadores de sinopse: {preview}...");
                original_title.clear();
            }
        }
    }
    if original_title.is_empty() {
        original_title = page_title.clone();
    }
    if should_skip_page(active_query, &page_title, &original_title, &title_translated) {
        return Page::Skipped;
    }
    let Some(content) = content else { return Page::NoContent };

    let content_html = outer_html(content);
    let mut blocks = vec![content_html.clone()];
    let mut audio_info = detect_audio_from_html(&content_html);
    if audio_info.is_none() {
        for el in select(content, "p, span, div, strong, em, li, b") {
            let el_html = outer_html(el);
            audio_info = detect_audio_from_html(&el_html);
            blocks.push(el_html);
            if audio_info.is_some() {
                break;
            }
        }
    }
    let legenda = extract_legenda_from_page(&doc, INFO.id, Some(content));
    let legend_info = if legenda.is_empty() { None } else { determine_legend_info(&legenda, "", None) };

    let content_hrefs = select(content, "a[href]").into_iter().map(|a| attr(a, "href").to_string()).filter(|h| !h.is_empty()).collect();
    let all_hrefs = select(root, "a[href]").into_iter().map(|a| attr(a, "href").to_string()).filter(|h| !h.is_empty()).collect();

    Page::Ready(
        Box::new(PageTorrents {
            sizes: unique(sizes),
            page_title,
            original_title,
            title_translated,
            year,
            imdb,
            audio_info: audio_info.unwrap_or_default().to_string(),
            audio_html: blocks.join(" "),
            details: url.to_string(),
            date,
            legend_info,
            fallback: FallbackTitle::OriginalThenPage,
            ..Default::default()
        }),
        content_hrefs,
        all_hrefs,
    )
}

impl Comando {
    fn base_url(&self) -> &str {
        self.ctx.base_url()
    }

    async fn magnets(&self, hrefs: &[String]) -> Vec<String> {
        let resolved = self.ctx.resolve_links(hrefs).await;
        unique(resolved.into_iter().flatten().filter(|m| m.starts_with("magnet:")).collect())
    }

    async fn torrents_from_page(&self, link: String, active_query: String) -> PageResult {
        let url = absolute(self.base_url(), &link);
        let Some(html) = self.ctx.fetcher.get_document(&url, self.base_url()).await else { return PageResult::default() };
        let (mut page, content_hrefs, all_hrefs) = match read_page(&html, &url, &active_query) {
            Page::Missing(what) => {
                self.structure.miss(INFO.display_name, &url, what);
                return PageResult::default();
            }
            Page::NoContent => {
                let link: String = url.chars().take(50).collect();
                tracing::warn!("[{}] Page error: página sem div.entry-content (link: {link}...)", INFO.display_name);
                return PageResult::default();
            }
            Page::Skipped => return PageResult::skipped(),
            Page::Ready(page, content, all) => (page, content, all),
        };
        let mut magnets = self.magnets(&content_hrefs).await;
        if magnets.is_empty() {
            magnets = self.magnets(&all_hrefs).await;
        }
        if magnets.is_empty() {
            return PageResult::default();
        }
        page.magnets = magnets;
        self.ctx.build_torrents(&page).await.into()
    }
}

#[async_trait]
impl Scraper for Comando {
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
        let base = self.base_url().to_string();
        Ok(self
            .ctx
            .run_get_page(INFO.id, PAGE_PATTERN, page, max_items, is_test, |doc| links_from_page(doc, &base), |link, q| {
                self.torrents_from_page(link, q)
            })
            .await)
    }
}
