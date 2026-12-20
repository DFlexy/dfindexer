// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Campos da página que dependem só de texto: valores rotulados, IMDb e datas.

use chrono::{Datelike, NaiveDate, NaiveDateTime};

use crate::re;
use crate::text::pyre::{compile, escape, html_unescape, py_int, search, sub};

const LABELED_FIELD_VARIANTS: [&str; 3] = [
    r"(?i)(?:<b>|<strong>)\s*{label}\s*(?:</b>|</strong>)\s*:\s*([^<\n\r]+)",
    r"(?i)(?:<b>|<strong>)\s*{label}\s*:\s*(?:</b>|</strong>)\s*([^<\n\r]+)",
    r"(?i){label}\s*:\s*([^<\n\r]+)",
];

pub fn extract_labeled_value(html_content: &str, labels: &[&str]) -> String {
    for label in labels {
        for variant in LABELED_FIELD_VARIANTS {
            let Some(re) = compile(&variant.replace("{label}", &escape(label))) else {
                continue;
            };
            if let Some(caps) = search(&re, html_content) {
                let value = sub(re!(r"<[^>]+>"), caps[1].trim(), "");
                return html_unescape(&value).trim().to_string();
            }
        }
    }
    String::new()
}

pub fn extract_labeled_value_from_text(text: &str, labels: &[&str], stop_words: &[&str]) -> String {
    for label in labels {
        for variant in [format!("{label}:"), format!("{label} :")] {
            let Some((_, after)) = text.split_once(&variant) else {
                continue;
            };
            let mut part = after.trim();
            if let Some(idx) = stop_words.iter().find_map(|w| part.find(w)) {
                part = &part[..idx];
            }
            return part.split('\n').next().unwrap_or("").trim().to_string();
        }
    }
    String::new()
}

pub fn match_imdb_href(href: &str) -> Option<String> {
    search(re!(r"imdb\.com/pt/title/(tt\d+)"), href)
        .or_else(|| search(re!(r"imdb\.com/title/(tt\d+)"), href))
        .map(|caps| caps[1].to_string())
}

fn month_from_name(name: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = [
        "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november",
        "december",
    ];
    let lower = name.to_lowercase();
    MONTHS.iter().position(|m| *m == lower).map(|i| i as u32 + 1)
}

fn ymd(year: i64, month: i64, day: i64) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(year as i32, u32::try_from(month).ok()?, u32::try_from(day).ok()?)?.and_hms_opt(0, 0, 0)
}

/// `datetime.strptime` dos formatos aceitos pelo indexador.
pub fn parse_date_from_string(date_str: &str) -> Option<NaiveDateTime> {
    if let Some(c) = search(re!(r"(\d{4})-(\d{2})-(\d{2})"), date_str) {
        if let Some(d) = ymd(py_int(&c[1])?, py_int(&c[2])?, py_int(&c[3])?) {
            return Some(d);
        }
    }
    if let Some(c) = search(re!(r"(\d{2})-(\d{2})-(\d{4})"), date_str) {
        if let Some(d) = ymd(py_int(&c[3])?, py_int(&c[2])?, py_int(&c[1])?) {
            return Some(d);
        }
    }
    if let Some(c) = search(re!(r"(\d{2})/(\d{2})/(\d{4})"), date_str) {
        if let Some(d) = ymd(py_int(&c[3])?, py_int(&c[2])?, py_int(&c[1])?) {
            return Some(d);
        }
    }
    // '%d, %B' (sem ano: o Python usa 1900); a vírgula é obrigatória no formato
    if let Some(c) = search(re!(r"(\d{1,2})(,?) ([A-Za-z]+)"), date_str) {
        if !c[2].is_empty() {
            if let Some(d) = month_from_name(&c[3]).and_then(|m| ymd(1900, i64::from(m), py_int(&c[1])?)) {
                return Some(d);
            }
        }
    }
    // '%B %d, %Y'
    if let Some(c) = search(re!(r"([A-Za-z]+) (\d{1,2})(,?) (\d{4})"), date_str) {
        if !c[3].is_empty() {
            if let Some(d) = month_from_name(&c[1]).and_then(|m| ymd(py_int(&c[4])?, i64::from(m), py_int(&c[2])?)) {
                return Some(d);
            }
        }
    }

    let caps = search(re!(r"\b(19|20)\d{2}\b"), date_str)?;
    let year = py_int(&caps[0])?;
    if year != i64::from(chrono::Local::now().year()) {
        return ymd(year, 12, 31);
    }
    None
}
