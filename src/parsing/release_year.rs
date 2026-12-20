// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Ano de lançamento e data da página (porte da parte com DOM de `utils/parsing/page_info.py`).

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use scraper::{ElementRef, Html};
use serde_json::Value;

use super::dom::{self, attr, outer_html, select, select_one, string, text, text_stripped};
use super::page_info::{match_imdb_href, parse_date_from_string};
use crate::re;
use crate::text::pyre::{found, py_int, search};

fn current_year() -> i64 {
    i64::from(chrono::Local::now().year())
}

/// Ano válido só se não for o ano atual (o ano atual costuma ser a data do post, não do lançamento).
fn not_current(year: Option<i64>) -> Option<i64> {
    year.filter(|y| *y != current_year())
}

fn starck(doc: &Html) -> Option<i64> {
    let root = doc.root_element();
    let div = select(root, "div")
        .into_iter()
        .find(|d| string(*d).is_some_and(|s| found(re!(r"(?i)Lançamentos?\s+\d{4}"), &s)))?;
    let div_text = text(div);
    let caps = search(re!(r"(19|20)\d{2}"), &div_text)?;
    not_current(py_int(&caps[0]))
}

/// tfilme e comand usam a mesma regra (`<b>Lançamento</b>` no pai).
fn bold_label(doc: &Html) -> Option<i64> {
    for b in select(doc.root_element(), "b") {
        let label = text_stripped(b, "").to_lowercase();
        if !(label.contains("lançamento") || label.contains("lancamento")) {
            continue;
        }
        let Some(parent) = dom::parent(b) else { continue };
        let html = outer_html(parent);
        if let Some(caps) = search(
            re!(r"(?i)Lançamento\s*:?\s*(?:</b>|</strong>)?\s*(?:<a[^>]*>)?\s*(\d{4})"),
            &html,
        ) {
            if let Some(year) = not_current(py_int(&caps[1])) {
                return Some(year);
            }
        }
    }
    None
}

fn rede(doc: &Html) -> Option<i64> {
    let root = doc.root_element();
    if let Some(time) = select_one(root, r#"time[itemprop="datePublished"]"#) {
        let time_text = text_stripped(time, "");
        let caps = search(re!(r"(\d{4})"), &time_text).or_else(|| search(re!(r"(\d{4})"), attr(time, "datetime")));
        if let Some(caps) = caps {
            if let Some(year) = not_current(py_int(&caps[1])) {
                return Some(year);
            }
        }
    }
    for strong in select(root, "strong") {
        let label = text_stripped(strong, "").to_lowercase();
        if !(label.contains("lançamento") || label.contains("lancamento")) {
            continue;
        }
        let Some(parent) = dom::parent(strong) else { continue };
        if let Some(caps) = search(re!(r"(?i)Lançamento\s*:?\s*(\d{4})"), &text(parent)) {
            if let Some(year) = not_current(py_int(&caps[1])) {
                return Some(year);
            }
        }
    }
    None
}

/// Conteúdo dos `<script type="application/ld+json">`.
pub fn json_ld_scripts(doc: &Html) -> Vec<String> {
    select(doc.root_element(), r#"script[type="application/ld+json"]"#)
        .into_iter()
        .map(|s| string(s).unwrap_or_else(|| text(s)).trim().to_string())
        .filter(|raw| !raw.is_empty())
        .collect()
}

/// Itens de JSON-LD que descrevem a obra (série, filme ou episódio).
pub fn json_ld_items(data: &Value) -> Vec<&Value> {
    let candidates: Vec<&Value> = match data {
        Value::Object(map) => match map.get("@graph") {
            Some(Value::Array(graph)) => graph.iter().collect(),
            _ => vec![data],
        },
        Value::Array(items) => items.iter().collect(),
        _ => vec![data],
    };
    candidates
        .into_iter()
        .filter(|item| {
            item.as_object().is_some_and(|o| {
                let kind = o.get("@type").map(py_str).unwrap_or_default();
                matches!(kind.as_str(), "TVSeries" | "Movie" | "TVEpisode")
            })
        })
        .collect()
}

/// `str(value or '')` do Python para valores JSON.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Number(n) if n.as_i64() == Some(0) || n.as_f64() == Some(0.0) => String::new(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

/// `datePublished` do JSON-LD (genérico, usado como reserva para todos os sites).
fn json_ld_date(doc: &Html) -> Option<i64> {
    for raw in json_ld_scripts(doc) {
        let data: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => {
                if let Some(caps) = search(re!(r#""datePublished"\s*:\s*"[^"]*((?:19|20)\d{2})"#), &raw) {
                    if let Some(year) = not_current(py_int(&caps[1])) {
                        return Some(year);
                    }
                }
                continue;
            }
        };
        for item in json_ld_items(&data) {
            let published = item.get("datePublished").map(py_str).unwrap_or_default();
            if let Some(caps) = search(re!(r"((?:19|20)\d{2})"), &published) {
                if let Some(year) = not_current(py_int(&caps[1])) {
                    return Some(year);
                }
            }
        }
    }
    None
}

type Extractor = fn(&Html) -> Option<i64>;

/// Mesma ordem do dicionário `SCRAPER_RELEASE_YEAR_EXTRACTORS`.
const EXTRACTORS: [(&str, Extractor); 5] = [
    ("starck", starck),
    ("tfilme", bold_label),
    ("comand", bold_label),
    ("rede", rede),
    ("json_ld", json_ld_date),
];

/// Ano de lançamento: regra do próprio site, depois as dos outros, depois "Lançamento: AAAA" no texto.
pub fn extract_release_year_from_page(doc: &Html, scraper_type: &str) -> Option<i64> {
    if let Some((_, own)) = EXTRACTORS.iter().find(|(id, _)| *id == scraper_type) {
        if let Some(year) = own(doc) {
            return Some(year);
        }
    }
    for (_, extractor) in EXTRACTORS {
        if let Some(year) = extractor(doc) {
            return Some(year);
        }
    }
    let doc_text = dom::document_text(doc);
    let caps = search(re!(r"(?i)Lançamento\s*:?\s*(\d{4})"), &doc_text)?;
    not_current(py_int(&caps[1]))
}

/// Data do torrent: data na URL, senão 31/12 do ano de lançamento.
pub fn extract_date_from_page(doc: &Html, url: &str, scraper_type: &str) -> Option<NaiveDateTime> {
    if let Some(date) = parse_date_from_string(url) {
        return Some(date);
    }
    let year = extract_release_year_from_page(doc, scraper_type)?;
    NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, 12, 31)?.and_hms_opt(0, 0, 0)
}

/// IMDb da página: link perto do rótulo "IMDb", senão o primeiro link do IMDb.
pub fn extract_imdb_from_soup(root: ElementRef) -> String {
    extract_imdb_from_soup_in(root, None)
}

/// Como [`extract_imdb_from_soup`], procurando primeiro dentro de `content_div`.
pub fn extract_imdb_from_soup_in(root: ElementRef, content_div: Option<ElementRef>) -> String {
    extract_imdb_labeled(root, content_div, "strong", re!(r"(?i)IMDb"))
}

/// Versão com o rótulo configurável (`label_tag`, `label_regex` do Python; o regex já com `(?i)`).
pub fn extract_imdb_labeled(
    root: ElementRef,
    content_div: Option<ElementRef>,
    label_tag: &str,
    label_re: &fancy_regex::Regex,
) -> String {
    for label in [label_tag, "strong", "b"] {
        let label_el = select(root, label)
            .into_iter()
            .find(|el| string(*el).is_some_and(|s| found(label_re, &s)));
        if let Some(parent) = label_el.and_then(dom::parent) {
            for a in select(parent, r#"a[href*="imdb.com"]"#) {
                if let Some(imdb) = match_imdb_href(attr(a, "href")) {
                    return imdb;
                }
            }
        }
    }
    if let Some(content) = content_div {
        for a in select(content, r#"a[href*="imdb.com"]"#) {
            if let Some(imdb) = match_imdb_href(attr(a, "href")) {
                return imdb;
            }
        }
    }
    for a in select(root, r#"a[href*="imdb.com"]"#) {
        if let Some(imdb) = match_imdb_href(attr(a, "href")) {
            return imdb;
        }
    }
    String::new()
}
