// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Starck (porte de `scraper/starck.py`): endereço com versão no domínio (v35, v36...), página
//! de verificação de acesso antes do site e magnets escondidos em `data-u`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{ACCEPT, CONTENT_TYPE, ORIGIN, REFERER};
use scraper::{ElementRef, Html};
use tokio::sync::OnceCell;

use super::base::{absolute, search_variations, should_skip_page, PageTorrents, StructureLog};
use super::pipeline::{build_page_url, limit_list, normalize_query_for_flaresolverr, PageResult};
use super::{Scraper, ScraperContext, ScraperInfo};
use crate::http::urls::{quote, urljoin};
use crate::magnet;
use crate::models::Torrent;
use crate::parsing::audio::{detect_audio_from_html, determine_legend_info};
use crate::parsing::dom::{self, attr, outer_html, select, select_one, text_stripped};
use crate::parsing::legenda::extract_legenda_from_page;
use crate::parsing::links::decode_data_u;
use crate::parsing::release_year::extract_date_from_page;
use crate::re;
use crate::text::normalize::{clean_title_translated_processed, find_sizes_from_text, find_year_from_text, remove_accents};
use crate::text::pyre::{find_all, found, html_unescape, search, sub};

pub static INFO: ScraperInfo = ScraperInfo {
    id: "starck",
    display_name: "Starck",
    default_url: "https://www.starckfilmes-v37.com/",
    use_flaresolverr_default: false,
};

const SEARCH_PATH: &str = "?s=";
const PAGE_PATTERN: &str = "page/{}/";
const CATALOG: &str = "div.post-catalog, div.home.post-catalog";
const CARD: &str = ".item";
const CARD_CONTENT: &str = "div.sub-item";
const CARD_LINK_HINT: &str = "catalog";
const POST: &str = "div.post";
const CAPA: &str = "div.capa";
const TITLE: &str = ".post-description > h2";
const SHEET_PARAGRAPHS: &str = ".post-description p";
const ALT_TITLE: &str = "h2.post-title";
const BUTTONS: &str = ".post-buttons";

const GATE_SOFT_MARKERS: [&str; 11] = [
    "createGenericNotification",
    "Análise de acesso",
    "Comunicado Importante",
    "Ir para o novo site",
    "sendVerification",
    "unshuffleString",
    "Verificação de Segurança",
    "Confirmo que sou um usuário humano",
    "Continuar para o site",
    "Verificação Automática",
    "Verificação concluída",
];
const DEFAULT_TIME_MONIT: &str = "14542588";
const DEFAULT_VERIFY_PATH: &str = "/current-address";
const VERSION_STEPS: u32 = 3;
const VERSION_TIMEOUT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------------------------
// Página de verificação de acesso
// ---------------------------------------------------------------------------------------------

fn strip_quotes(s: &str) -> &str {
    let mut chars = s.chars();
    match (chars.next(), chars.next_back()) {
        (Some(a), Some(b)) if s.chars().count() >= 2 && a == b && (a == '"' || a == '\'') => &s[1..s.len() - 1],
        _ => s,
    }
}

fn unshuffle_string(text: &str) -> String {
    let s = strip_quotes(text.trim());
    let chars: Vec<char> = s.chars().collect();
    let length = chars.len();
    if length == 0 {
        return String::new();
    }
    let mut used = vec![false; length];
    let mut out = String::with_capacity(s.len());
    let mut n = 0;
    for _ in 0..length {
        while used[n] {
            n = (n + 1) % length;
        }
        used[n] = true;
        out.push(chars[n]);
        n = (n + 3) % length;
    }
    out
}

fn normalize_verify_path(path: &str) -> Option<String> {
    let p = strip_quotes(path.trim()).trim();
    if p.is_empty() {
        return None;
    }
    let p = if p.starts_with('/') { p.to_string() } else { format!("/{p}") };
    if p.contains("://") || p.contains('?') || p.contains('#') || p.contains(' ') {
        return None;
    }
    Some(p)
}

fn is_current_address_path(path: &str) -> bool {
    normalize_verify_path(path).is_some_and(|n| n.trim_end_matches('/').to_lowercase() == DEFAULT_VERIFY_PATH)
}

/// (caminho conhecido, primeiro candidato plausível).
fn scan_verify_path_candidates(chunk: &str) -> (Option<String>, Option<String>) {
    let mut fallback = None;
    let mut seen = HashSet::new();
    for caps in find_all(re!(r#"["'](/?[A-Za-z0-9_./-]{6,64})["']"#), chunk) {
        let raw = caps[1].to_string();
        if !seen.insert(raw.clone()) {
            continue;
        }
        for candidate in [raw.clone(), unshuffle_string(&raw)] {
            if candidate.is_empty() {
                continue;
            }
            if is_current_address_path(&candidate) {
                return (Some(DEFAULT_VERIFY_PATH.to_string()), None);
            }
            let Some(norm) = normalize_verify_path(&candidate) else { continue };
            if norm.rsplit('/').next().unwrap_or("").contains('.') {
                continue;
            }
            let len = norm.chars().count();
            if fallback.is_none() && (6..=48).contains(&len) {
                fallback = Some(norm);
            }
        }
    }
    (None, fallback)
}

/// Trecho de `text` em volta de `byte_idx` (quantidades em caracteres, como no Python).
fn char_window(text: &str, byte_idx: usize, before: usize, after: usize) -> &str {
    let start = text[..byte_idx].char_indices().rev().nth(before.saturating_sub(1)).map_or(0, |(i, _)| i);
    let start = if before == 0 { byte_idx } else { start };
    let end = text[byte_idx..].char_indices().nth(after).map_or(text.len(), |(i, _)| byte_idx + i);
    &text[start..end]
}

fn discover_verify_path(html: &str) -> Option<String> {
    if html.is_empty() {
        return None;
    }
    if html.contains(DEFAULT_VERIFY_PATH) {
        return Some(DEFAULT_VERIFY_PATH.to_string());
    }
    let (known, _) = scan_verify_path_candidates(html);
    if known.is_some() {
        return known;
    }
    let idx = html.find("timeMonit")?;
    let (known, near) = scan_verify_path_candidates(char_window(html, idx, 400, 3000));
    known.or(near)
}

fn has_catalog_html(html: &str) -> bool {
    (html.contains("post-catalog") && html.contains("/catalog/"))
        || (html.contains("sub-item") && html.contains("/catalog/"))
        || html.contains("post-buttons")
        || html.contains("data-u=")
        || html.contains("class=\"post\"")
        || html.contains("class='post'")
}

fn soft_gate_score(html: &str) -> usize {
    let mut score = GATE_SOFT_MARKERS.iter().filter(|m| html.contains(*m)).count();
    let low = html.to_lowercase();
    if low.contains("verifica") && ["humano", "segurança", "seguranca", "acesso"].iter().any(|w| low.contains(w)) {
        score += 1;
    }
    score
}

fn is_gate_page(html: &str) -> bool {
    if html.is_empty() || has_catalog_html(html) {
        return false;
    }
    html.contains("timeMonit") || discover_verify_path(html).is_some() || soft_gate_score(html) >= 2
}

fn extract_time_monit(html: &str) -> String {
    search(re!(r#"(?i)["']?timeMonit["']?\s*:\s*["']([^"']+)["']"#), html)
        .map_or_else(|| DEFAULT_TIME_MONIT.to_string(), |c| c[1].to_string())
}

/// (esquema, host) de uma URL http(s).
fn scheme_netloc(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some((scheme, &rest[..end]))
}

fn normalize_base_url(url: &str) -> Option<String> {
    if !url.starts_with("http") {
        return None;
    }
    let (scheme, netloc) = scheme_netloc(url.trim())?;
    if scheme.is_empty() || netloc.is_empty() {
        return None;
    }
    Some(format!("{}://{netloc}/", scheme.to_lowercase()))
}

fn version_urls(base_url: &str) -> Vec<String> {
    let normalized = normalize_base_url(base_url).unwrap_or_else(|| base_url.to_string());
    let Some((scheme, netloc)) = scheme_netloc(&normalized) else { return vec![normalized] };
    let Some(caps) = search(re!(r"(?i)(starckfilmes-v)(\d+)"), netloc) else { return vec![normalized.clone()] };
    let whole = caps.get(0).expect("grupo 0");
    let number: u64 = caps[2].parse().unwrap_or(0);
    (0..=u64::from(VERSION_STEPS))
        .map(|step| format!("{scheme}://{}{}{}{}/", &netloc[..whole.start()], &caps[1], number + step, &netloc[whole.end()..]))
        .collect()
}

fn has_version(netloc: &str) -> bool {
    found(re!(r"(?i)(starckfilmes-v)(\d+)"), netloc)
}

/// Troca o domínio de uma URL do Starck pelo endereço atual.
fn rewrite_host(url: &str, base_url: &str) -> String {
    if !url.starts_with("http") {
        return url.to_string();
    }
    let (Some((scheme, netloc)), Some((base_scheme, base_netloc))) = (scheme_netloc(url), scheme_netloc(base_url)) else {
        return url.to_string();
    };
    if !has_version(netloc) || !has_version(base_netloc) || (netloc == base_netloc && scheme == base_scheme) {
        return url.to_string();
    }
    let rest = &url[scheme.len() + 3 + netloc.len()..];
    format!("{base_scheme}://{base_netloc}{rest}")
}

// ---------------------------------------------------------------------------------------------
// Página de detalhes
// ---------------------------------------------------------------------------------------------

fn season_from_title(page_title: &str) -> String {
    let text = remove_accents(page_title).to_lowercase().replace('ª', "a").replace('º', "o");
    let caps = search(re!(r"(\d{1,2})\s*a?\s*temporada"), &text).or_else(|| search(re!(r"temporada\s*(\d{1,2})"), &text));
    match caps.and_then(|c| c[1].parse::<u32>().ok()) {
        Some(n) if (1..=99).contains(&n) => format!("{n:02}"),
        _ => String::new(),
    }
}

fn episode_code(label: &str, season: &str) -> String {
    if season.is_empty() {
        return String::new();
    }
    let text = sub(re!(r"\s+"), &remove_accents(label).to_lowercase(), " ");
    if let Some(caps) = search(re!(r"episodio?s?\s*(\d{1,2})\s*(?:ao|ate|a|e)\s*(\d{1,2})"), &text) {
        let (start, end): (u32, u32) = (caps[1].parse().unwrap_or(0), caps[2].parse().unwrap_or(0));
        if 0 < start && start < end && end <= 99 {
            return format!("S{season}E{start:02}-{end:02}");
        }
    }
    if let Some(caps) = search(re!(r"episodio\s*(\d{1,2})"), &text) {
        let episode: u32 = caps[1].parse().unwrap_or(0);
        if (1..=99).contains(&episode) {
            return format!("S{season}E{episode:02}");
        }
    }
    String::new()
}

fn quality_token(text: &str) -> String {
    search(re!(r"(?i)\b(2160p|1080p|720p|480p|4k)\b"), text).map(|c| c[1].to_lowercase()).unwrap_or_default()
}

fn with_display_name(magnet_link: &str, display_name: &str) -> String {
    if magnet_link.is_empty() || display_name.is_empty() || found(re!(r"(?i)(?:^|[?&])dn="), magnet_link) {
        return magnet_link.to_string();
    }
    format!("{magnet_link}&dn={}", quote(display_name, "/"))
}

fn display_name_of(magnet_link: &str) -> String {
    magnet::parse(magnet_link).map(|m| m.display_name).unwrap_or_default()
}

fn raw_data_u_values(page_html: &str) -> Vec<String> {
    let low = page_html.to_lowercase();
    // Os índices de `low` valem para `page_html` enquanto a minúscula não muda o tamanho em bytes
    let chunk = if low.len() != page_html.len() {
        page_html
    } else {
        match low.find("post-buttons") {
            None => page_html,
            Some(i) => match low[i + 1..].find("post-content").map(|j| j + i + 1) {
                Some(j) if j > i => &page_html[i..j],
                _ => {
                    let end = page_html[i..].char_indices().nth(900_000).map_or(page_html.len(), |(k, _)| i + k);
                    &page_html[i..end]
                }
            },
        }
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for pattern in [re!(r#"(?i)data-u\s*=\s*"([^"]*)""#), re!(r#"(?i)data-u\s*=\s*'([^']*)'"#)] {
        for caps in find_all(pattern, chunk) {
            let value = caps[1].trim().to_string();
            if !value.is_empty() && seen.insert(value.clone()) {
                out.push(value);
            }
        }
    }
    out
}

/// Botão de download com `data-u` (o magnet vem embaralhado no atributo).
struct DataUButton {
    value: String,
    label: String,
    data_text: String,
    dual: bool,
}

/// Link comum dentro do post.
struct PostLink {
    href: String,
    in_buttons: bool,
    label: String,
}

struct Parsed {
    page: PageTorrents,
    buttons: Vec<DataUButton>,
    raw_data_u: Vec<String>,
    links: Vec<PostLink>,
    /// Estado de "seção DUAL" depois de percorrer os botões (vale para os links comuns).
    final_dual: bool,
    season: String,
}

enum Page {
    Missing(&'static str),
    Skipped,
    Ready(Box<Parsed>),
}

fn is_descendant_of(el: ElementRef, ancestor: ElementRef) -> bool {
    el.ancestors().any(|a| a.id() == ancestor.id())
}

fn closest<'a>(el: ElementRef<'a>, matches: impl Fn(ElementRef) -> bool) -> Option<ElementRef<'a>> {
    el.ancestors().filter_map(ElementRef::wrap).find(|a| matches(*a))
}

fn read_page(html: &str, url: &str, active_query: &str) -> Page {
    let doc = dom::parse(html);
    let root = doc.root_element();
    let date = extract_date_from_page(&doc, url, INFO.id);
    let Some(post) = select_one(root, POST) else { return Page::Missing(POST) };
    let Some(capa) = select_one(post, CAPA) else { return Page::Missing(CAPA) };

    let page_title = select_one(capa, TITLE).map(|t| text_stripped(t, "")).unwrap_or_default();
    let paragraphs = select(capa, SHEET_PARAGRAPHS);
    let mut original_title = String::new();
    for p in &paragraphs {
        let spans = select(*p, "span");
        if spans.len() >= 2 && dom::text(spans[0]).contains("Nome Original:") {
            original_title = text_stripped(spans[1], "");
            break;
        }
    }
    let mut title_translated = String::new();
    for p in &paragraphs {
        let spans = select(*p, "span");
        if spans.len() >= 2 {
            let label = dom::text(spans[0]);
            if label.contains("Título Traduzido:") || label.contains("Titulo Traduzido:") {
                title_translated = clean_title_translated_processed(&html_unescape(&text_stripped(spans[1], "")));
                break;
            }
        }
    }
    if title_translated.is_empty() {
        if let Some(alt) = select_one(capa, ALT_TITLE) {
            title_translated = clean_title_translated_processed(&html_unescape(&text_stripped(alt, "")));
        }
    }
    if !title_translated.is_empty() {
        let no_tags = sub(re!(r"<[^>]+>"), &title_translated, "");
        title_translated = clean_title_translated_processed(&html_unescape(&no_tags));
    }
    if should_skip_page(active_query, &page_title, &original_title, &title_translated) {
        return Page::Skipped;
    }

    let mut year = String::new();
    let mut sizes = Vec::new();
    let mut audio_info: Option<&str> = None;
    let mut paragraphs_html = Vec::new();
    for p in &paragraphs {
        let text = select(*p, "span").into_iter().map(dom::text).collect::<Vec<_>>().join(" ");
        let p_html = outer_html(*p);
        let y = find_year_from_text(&text, &page_title);
        if !y.is_empty() {
            year = y;
        }
        sizes.extend(find_sizes_from_text(&text));
        if audio_info.is_none() {
            audio_info = detect_audio_from_html(&p_html);
        }
        paragraphs_html.push(p_html);
    }

    let buttons_root = select_one(post, BUTTONS).unwrap_or(post);
    let season = season_from_title(&page_title);
    let mut dual_section = false;
    let mut buttons = Vec::new();
    for block in select(buttons_root, "h3, p") {
        if block.value().name() == "h3" {
            dual_section = remove_accents(&text_stripped(block, " ")).to_lowercase().contains("dual");
            continue;
        }
        let Some(data_el) = select_one(block, "[data-u]") else { continue };
        buttons.push(DataUButton {
            value: html_unescape(attr(data_el, "data-u").trim()),
            label: text_stripped(block, " "),
            data_text: text_stripped(data_el, " "),
            dual: dual_section,
        });
    }

    let links = select(post, "a[href]")
        .into_iter()
        .filter(|a| attr(*a, "data-u").is_empty())
        .filter_map(|a| {
            let href = attr(a, "href");
            if href.is_empty() || href.to_lowercase().contains("get.php") {
                return None;
            }
            let in_buttons = is_descendant_of(a, buttons_root);
            let label = if let Some(p) = closest(a, |e| e.value().name() == "p") {
                text_stripped(p, " ")
            } else if let Some(button) =
                closest(a, |e| e.value().name() == "span" && e.value().classes().any(|c| c == "btn-down"))
            {
                text_stripped(button, " ")
            } else {
                text_stripped(a, " ")
            };
            Some(PostLink { href: href.to_string(), in_buttons, label })
        })
        .collect();

    let legenda = extract_legenda_from_page(&doc, INFO.id, None);
    let legend_info = if legenda.is_empty() { None } else { determine_legend_info(&legenda, "", None) };

    Page::Ready(Box::new(Parsed {
        page: PageTorrents {
            sizes,
            page_title,
            original_title,
            title_translated,
            year,
            audio_info: audio_info.unwrap_or_default().to_string(),
            audio_html: paragraphs_html.join(" "),
            details: url.to_string(),
            date,
            legend_info,
            ..Default::default()
        },
        buttons,
        raw_data_u: raw_data_u_values(html),
        links,
        final_dual: dual_section,
        season,
    }))
}

/// Magnets únicos pelo info_hash.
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

fn synthetic_name(parts: Vec<String>) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".")
}

// ---------------------------------------------------------------------------------------------
// Listas de links
// ---------------------------------------------------------------------------------------------

fn catalog_root(doc: &Html) -> ElementRef<'_> {
    select_one(doc.root_element(), CATALOG).unwrap_or_else(|| doc.root_element())
}

fn catalog_links_of(sub_item: ElementRef) -> impl Iterator<Item = ElementRef> {
    select(sub_item, "a[href]").into_iter().filter(|a| attr(*a, "href").contains(CARD_LINK_HINT))
}

fn page_links(doc: &Html, base_url: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    let items = select(catalog_root(doc), CARD);
    for item in &items {
        let Some(sub_item) = select_one(*item, CARD_CONTENT) else { continue };
        let link = catalog_links_of(sub_item)
            .find(|a| closest(*a, |e| e.value().name() == "h3").is_none() && !attr(*a, "title").trim().is_empty());
        if let Some(link) = link {
            let href = attr(link, "href");
            let href = if href.starts_with("http") { href.to_string() } else { urljoin(base_url, href) };
            if seen.insert(href.clone()) {
                links.push(href);
            }
        }
    }
    tracing::debug!("[Starck] Encontrados {} itens na página e extraídos {} links únicos", items.len(), links.len());
    links
}

fn search_results(doc: &Html, base_url: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for item in select(catalog_root(doc), CARD) {
        let Some(sub_item) = select_one(item, CARD_CONTENT) else { continue };
        let Some(link) = catalog_links_of(sub_item).find(|a| !attr(*a, "title").trim().is_empty()) else { continue };
        let href = attr(link, "href");
        let href = if href.starts_with("http") { href.to_string() } else { urljoin(base_url, href) };
        if seen.insert(href.clone()) {
            links.push(href);
        }
    }
    links
}

// ---------------------------------------------------------------------------------------------
// Scraper
// ---------------------------------------------------------------------------------------------

pub fn create(ctx: ScraperContext) -> Box<dyn Scraper> {
    let base = ctx.base_url().to_string();
    Box::new(Starck {
        ctx,
        base: RwLock::new(base),
        online: OnceCell::new(),
        gate_attempted: Mutex::new(HashSet::new()),
        structure: StructureLog::default(),
    })
}

struct Starck {
    ctx: ScraperContext,
    /// Endereço atual (muda quando a versão do domínio avança).
    base: RwLock<String>,
    online: OnceCell<bool>,
    gate_attempted: Mutex<HashSet<String>>,
    structure: StructureLog,
}

impl Starck {
    fn base_url(&self) -> String {
        self.base.read().map(|b| b.clone()).unwrap_or_default()
    }

    fn set_base_url(&self, url: String) {
        if let Ok(mut base) = self.base.write() {
            *base = url;
        }
    }

    /// Primeiro contato: tenta o endereço atual e as próximas versões do domínio.
    async fn ensure_online(&self) -> bool {
        *self
            .online
            .get_or_init(|| async {
                let candidates = version_urls(&self.base_url());
                for (index, candidate) in candidates.iter().enumerate() {
                    let result = self
                        .ctx
                        .fetcher
                        .client()
                        .get(candidate)
                        .header(REFERER, candidate)
                        .timeout(VERSION_TIMEOUT)
                        .send()
                        .await;
                    if result.is_err() {
                        continue;
                    }
                    if index > 0 {
                        tracing::info!("[Starck] Endereço não respondeu em 2s, usando {candidate}");
                    }
                    self.set_base_url(candidate.clone());
                    self.ctx.fetcher.set_online(true);
                    return true;
                }
                tracing::info!("[{}] <<<<< Está fora >>>>>", INFO.display_name);
                self.ctx.fetcher.set_online(false);
                false
            })
            .await
    }

    async fn get_document(&self, url: &str, referer: &str) -> Option<Arc<str>> {
        if let Some(html) = self.ctx.fetcher.cached_document(url).await {
            return Some(html);
        }
        self.fetch_document(url, referer).await
    }

    /// Busca a página e, se cair na verificação de acesso, passa por ela e busca de novo.
    async fn fetch_document(&self, url: &str, referer: &str) -> Option<Arc<str>> {
        if !self.ensure_online().await {
            return None;
        }
        let base = self.base_url();
        let url = rewrite_host(url, &base);
        let referer = if referer.is_empty() { String::new() } else { rewrite_host(referer, &base) };
        let referer_or_base = if referer.is_empty() { base.clone() } else { referer.clone() };
        let html = self.ctx.fetcher.fetch_fresh(&url, &referer_or_base).await;
        let Some(page_html) = html else { return None };
        if !is_gate_page(&page_html) {
            return Some(page_html);
        }

        let gate_key = url.trim_end_matches('/').to_lowercase();
        let first = self.gate_attempted.lock().map(|mut g| g.insert(gate_key)).unwrap_or(false);
        if !first {
            tracing::warn!("[Starck] Página de verificação persistente após bypass: {}", url.chars().take(80).collect::<String>());
            return None;
        }
        self.ctx.fetcher.invalidate(&url).await;

        let resolved = self.bypass_access(&url, &page_html, &referer_or_base).await;
        let Some(resolved) = resolved else {
            tracing::warn!("[Starck] Falha ao passar pela verificação de acesso");
            return None;
        };
        if !resolved.is_empty() {
            self.apply_resolved_base_url(&resolved);
        }
        self.ctx.fetcher.fetch_fresh(&url, &referer_or_base).await
    }

    fn apply_resolved_base_url(&self, resolved: &str) {
        let Some(new_base) = normalize_base_url(resolved) else { return };
        if let Some(current) = normalize_base_url(&self.base_url()) {
            if scheme_netloc(&new_base).map(|(_, n)| n.to_string()) == scheme_netloc(&current).map(|(_, n)| n.to_string()) {
                return;
            }
        }
        self.set_base_url(new_base);
    }

    /// `Some(endereço novo)`, `Some("")` (verificado, mesmo endereço) ou `None` (falhou).
    async fn bypass_access(&self, url: &str, html: &str, referer: &str) -> Option<String> {
        let (scheme, netloc) = scheme_netloc(url)?;
        let origin = format!("{scheme}://{netloc}");
        let path = discover_verify_path(html).unwrap_or_else(|| DEFAULT_VERIFY_PATH.to_string());
        let verify_url = urljoin(&format!("{}/", origin.trim_end_matches('/')), path.trim_start_matches('/'));
        let page_referer = if referer.is_empty() { url } else { referer };
        let time_monit = extract_time_monit(html);
        let post_data = serde_json::json!({ "timeMonit": time_monit }).to_string();

        let mut resolved = None;
        if self.ctx.fetcher.uses_flaresolverr() {
            if let Some(fs) = self.ctx.http.flaresolverr.as_ref() {
                if let Some(session) = fs.get_or_create_session(&self.base_url()).await {
                    match fs.post_json(&verify_url, &session, &post_data, page_referer).await {
                        Ok(body) if !body.is_empty() => resolved = Some(unshuffle_string(&body)),
                        Ok(_) => {}
                        Err(e) => tracing::warn!("[Starck] FlareSolverr falhou na verificação: {e}"),
                    }
                }
            }
        }
        if resolved.is_none() {
            resolved = self.post_verification(&verify_url, &origin, page_referer, &post_data).await;
        }
        let resolved = resolved?;
        Some(if resolved.to_lowercase().contains("http") { resolved } else { String::new() })
    }

    async fn post_verification(&self, verify_url: &str, origin: &str, referer: &str, post_data: &str) -> Option<String> {
        let timeout = Duration::from_secs(self.ctx.http.config.http_request_timeout.max(30));
        const MAX_ATTEMPTS: u32 = 3;
        for attempt in 1..=MAX_ATTEMPTS {
            let result = self
                .ctx
                .fetcher
                .client()
                .post(verify_url)
                .header(CONTENT_TYPE, "application/json; charset=UTF-8")
                .header(ACCEPT, "*/*")
                .header(ORIGIN, origin)
                .header(REFERER, referer)
                .body(post_data.to_string())
                .timeout(timeout)
                .send()
                .await;
            match result {
                Ok(response) => {
                    let status = response.status();
                    if !status.is_success() {
                        tracing::warn!("[Starck] Verificação de acesso retornou HTTP {} para {verify_url}", status.as_u16());
                        return None;
                    }
                    return Some(unshuffle_string(&response.text().await.unwrap_or_default()));
                }
                Err(e) if e.is_timeout() && !e.is_connect() => {
                    if attempt < MAX_ATTEMPTS {
                        tracing::warn!(
                            "[Starck] Timeout na verificação de acesso (tentativa {attempt}/{MAX_ATTEMPTS}), retentando: ReadTimeout"
                        );
                        tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
                        continue;
                    }
                    tracing::warn!("[Starck] Timeout na verificação de acesso após {MAX_ATTEMPTS} tentativas para {verify_url}");
                    return None;
                }
                Err(e) => {
                    let kind = if e.is_connect() { "ConnectionError" } else if e.is_timeout() { "ConnectTimeout" } else { "RequestException" };
                    tracing::warn!("[Starck] Erro de rede na verificação de acesso: {kind} para {verify_url}");
                    return None;
                }
            }
        }
        None
    }

    async fn torrents_from_page(&self, link: String, active_query: String) -> PageResult {
        let base = self.base_url();
        let url = absolute(&base, &link);
        let Some(html) = self.get_document(&url, &base).await else { return PageResult::default() };
        let parsed = match read_page(&html, &url, &active_query) {
            Page::Missing(what) => {
                self.structure.miss(INFO.display_name, &url, what);
                return PageResult::default();
            }
            Page::Skipped => return PageResult::skipped(),
            Page::Ready(parsed) => parsed,
        };
        let Parsed { mut page, buttons, raw_data_u, links, final_dual, season } = *parsed;

        let mut set = MagnetSet::default();
        let mut seen_data_u = HashSet::new();
        for button in buttons {
            if button.value.is_empty() || seen_data_u.contains(&button.value) {
                continue;
            }
            let Some(mut decoded) = decode_data_u(&button.value).filter(|m| m.starts_with("magnet:")) else { continue };
            seen_data_u.insert(button.value.clone());
            if display_name_of(&decoded).trim().is_empty() {
                let quality_source = if button.data_text.is_empty() { &button.label } else { &button.data_text };
                let mut parts = vec![episode_code(&button.label, &season)];
                if !page.year.is_empty() {
                    parts.push(page.year.clone());
                }
                parts.push("WEB-DL".into());
                parts.push(quality_token(quality_source));
                if button.dual {
                    parts.push("DUAL".into());
                }
                decoded = with_display_name(&decoded, &synthetic_name(parts));
            }
            set.add(&decoded);
        }
        for value in raw_data_u {
            let value = html_unescape(value.trim());
            if value.is_empty() || !seen_data_u.insert(value.clone()) {
                continue;
            }
            if let Some(decoded) = decode_data_u(&value) {
                set.add(&decoded);
            }
        }

        let hrefs: Vec<String> = links.iter().map(|l| l.href.clone()).collect();
        let resolved_links = self.ctx.resolve_links(&hrefs).await;
        for (link, resolved) in links.iter().zip(resolved_links) {
            let Some(mut resolved) = resolved else { continue };
            if display_name_of(&resolved).trim().is_empty() && link.in_buttons {
                let code = episode_code(&link.label, &season);
                let dual = final_dual || remove_accents(&link.label).to_lowercase().contains("dual");
                let mut parts = Vec::new();
                if !code.is_empty() {
                    parts.push(code);
                } else if !page.original_title.is_empty() {
                    parts.push(sub(re!(r"\s+"), page.original_title.trim(), "."));
                }
                if !page.year.is_empty() {
                    parts.push(page.year.clone());
                }
                parts.push("WEB-DL".into());
                parts.push(quality_token(&link.label));
                if dual {
                    parts.push("DUAL".into());
                }
                resolved = with_display_name(&resolved, &synthetic_name(parts));
            }
            set.add(&resolved);
        }
        if set.magnets.is_empty() {
            return PageResult::default();
        }
        page.magnets = set.magnets;
        self.ctx.build_torrents(&page).await.into()
    }

    async fn process(&self, display_name: &str, links: Vec<String>, active: &str) -> Vec<Torrent> {
        self.ctx.process(display_name, links, |link| self.torrents_from_page(link, active.to_string())).await
    }
}

#[async_trait]
impl Scraper for Starck {
    fn info(&self) -> &'static ScraperInfo {
        &INFO
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<Torrent>> {
        let query = normalize_query_for_flaresolverr(query, self.ctx.fetcher.uses_flaresolverr());
        let active = query.trim().to_string();
        self.ensure_online().await;
        let mut links = Vec::new();
        let mut seen = HashSet::new();
        for variation in search_variations(&query, true) {
            let base = self.base_url();
            let url = format!("{base}{SEARCH_PATH}{}", quote(&variation, "/"));
            let Some(html) = self.get_document(&url, &base).await else { continue };
            let page_links = search_results(&dom::parse(&html), &self.base_url());
            for href in page_links {
                let absolute_url = urljoin(&self.base_url(), &href);
                if seen.insert(absolute_url.clone()) {
                    links.push(absolute_url);
                }
            }
        }
        let links = self.ctx.filter_links_by_query(INFO.display_name, &query, links);
        if links.is_empty() {
            tracing::debug!("[{}] Nenhuma página encontrada para a query: '{query}'", INFO.display_name);
        }
        Ok(self.process(INFO.display_name, links, &active).await)
    }

    async fn get_page(&self, page: &str, max_items: Option<usize>, is_test: bool) -> anyhow::Result<Vec<Torrent>> {
        self.ctx.fetcher.set_test_mode(is_test || max_items.is_none());
        let base = self.base_url();
        let url = build_page_url(&base, PAGE_PATTERN, page);
        let Some(html) = self.get_document(&url, &base).await else { return Ok(Vec::new()) };
        let links = page_links(&dom::parse(&html), &self.base_url());
        let links = limit_list(links, max_items.unwrap_or(0));
        Ok(self.process(INFO.id, links, "").await)
    }
}
