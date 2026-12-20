// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Comparação entre query de busca e títulos/URLs (temporada, ano, palavras).

use std::collections::BTreeSet;

use crate::re;
use crate::text::normalize::{is_stop_word, remove_accents};
use crate::text::pyre::{compile, escape, find_all, found, is_digit, py_int, search, sub, sub_with, zfill};

fn is_season_word(word: &str) -> bool {
    word == "temporada" || word == "season"
}

/// `re.sub(r'[^\w]', '', word)`.
fn word_chars(word: &str) -> String {
    sub(re!(r"[^\w]"), word, "")
}

fn is_query_year(word: &str) -> bool {
    is_digit(word) && word.chars().count() == 4 && (word.starts_with("19") || word.starts_with("20"))
}

pub fn strip_stop_words_keep_season(query: &str) -> String {
    query
        .split_whitespace()
        .filter(|w| {
            let low = w.to_lowercase();
            is_season_word(&low) || !is_stop_word(&low)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn extract_query_year(query: &str) -> Option<String> {
    query
        .to_lowercase()
        .split_whitespace()
        .map(word_chars)
        .find(|clean| is_query_year(clean))
}

fn season_in_range(raw: &str) -> Option<u32> {
    py_int(raw).filter(|s| (1..=99).contains(s)).map(|s| s as u32)
}

pub fn extract_query_season(query: &str) -> Option<u32> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    if let Some(caps) = search(re!(r"(?i)\b(?:temporada|season)\s*(\d{1,2})\b"), q) {
        if let Some(season) = season_in_range(&caps[1]) {
            return Some(season);
        }
    }
    if let Some(caps) = search(re!(r"(?i)\bs(\d{1,2})(?:e\d{1,2})?\b"), q) {
        if let Some(season) = season_in_range(&caps[1]) {
            return Some(season);
        }
    }

    let lower = q.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let mut trailing = Vec::new();
    for word in words.iter().rev() {
        let clean = word_chars(word);
        if clean.is_empty() {
            continue;
        }
        if is_digit(&clean) && clean.chars().count() <= 2 {
            trailing.push(clean);
            continue;
        }
        break;
    }
    if trailing.len() == 1 {
        let has_season_hint = words.iter().any(|w| is_season_word(&word_chars(w).to_lowercase()));
        if has_season_hint {
            return season_in_range(&trailing[0]);
        }
    }
    None
}

pub fn title_has_season(text: &str, season: u32) -> bool {
    if text.is_empty() {
        return false;
    }
    let normalized = remove_accents(&text.to_lowercase().replace('.', " "));
    let normalized = sub(re!(r"\s+"), &normalized, " ");
    let season = i64::from(season);

    let temporada = re!(r"(?i)\b(\d{1,2})\s*[ªºa]?\s*temporada\b|\btemporada\s*(\d{1,2})\b|\bseason\s*(\d{1,2})\b");
    for caps in find_all(temporada, &normalized) {
        if (1..=3).filter_map(|i| caps.get(i)).any(|g| py_int(g.as_str()) == Some(season)) {
            return true;
        }
    }
    for caps in find_all(re!(r"(?i)\bs(\d{1,2})(?:e\d{1,2}|[\W_]|$)"), &normalized) {
        if py_int(&caps[1]) == Some(season) {
            return true;
        }
    }
    let padded = format!("{season:02}");
    let bare = season.to_string();
    for token in [padded, bare] {
        let pattern = format!(r"(?i)(?<![0-9a-z])s{}(?![0-9a-z])", escape(&token));
        if compile(&pattern).is_some_and(|re| found(&re, &normalized)) {
            return true;
        }
    }
    false
}

pub fn extract_years_from_text(text: &str) -> BTreeSet<String> {
    find_all(re!(r"\b((?:19|20)\d{2})\b"), text).map(|c| c[1].to_string()).collect()
}

fn url_slug(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    let path = if url.contains("://") { url_path(url) } else { url };
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    last.split('?').next().unwrap_or("").to_string()
}

/// `urlparse(url).path`.
fn url_path(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let Some(slash) = after_scheme.find('/') else {
        return "";
    };
    let path = &after_scheme[slash..];
    let end = path.find(['?', '#']).unwrap_or(path.len());
    let path = &path[..end];
    // ';params' do último segmento não fazem parte do path em urlparse
    match path.rfind('/') {
        Some(last_slash) => match path[last_slash..].find(';') {
            Some(semi) => &path[..last_slash + semi],
            None => path,
        },
        None => path,
    }
}

fn normalize_url_slug_for_year(url: &str) -> String {
    sub(re!(r"-(?:\d{1,2}-\d{1,2}-(?:19|20)\d{2}|(?:19|20)\d{2}-\d{1,2}-\d{1,2})$"), &url_slug(url), "")
}

pub fn slug_has_season(url: &str, season: u32) -> Option<bool> {
    if url.is_empty() {
        return None;
    }
    let slug = remove_accents(&normalize_url_slug_for_year(url).to_lowercase());
    let pattern = re!(
        r"(?i)(?:^|[-_/])(\d{1,2})a?-?temporada(?:[-_/]|$)|(?:^|[-_/])temporada-?(\d{1,2})(?:[-_/]|$)|(?:^|[-_/])s(\d{1,2})(?:e\d{1,2})?(?:[-_/]|$)"
    );
    let found: BTreeSet<i64> = find_all(pattern, &slug)
        .flat_map(|caps| (1..=3).filter_map(|i| caps.get(i).and_then(|g| py_int(g.as_str()))).collect::<Vec<_>>())
        .collect();
    if found.is_empty() {
        return None;
    }
    Some(found.contains(&i64::from(season)))
}

pub fn filter_urls_by_query_season(query: &str, urls: Vec<String>) -> Vec<String> {
    let Some(season) = extract_query_season(query) else {
        return urls;
    };
    urls.into_iter().filter(|url| slug_has_season(url, season) != Some(false)).collect()
}

pub fn slug_year_matches_query_year(slug_year: &str, query_year: &str, tolerance: i64) -> bool {
    match (py_int(slug_year), py_int(query_year)) {
        (Some(a), Some(b)) => (a - b).abs() <= tolerance,
        _ => false,
    }
}

pub fn filter_urls_by_query_year(query: &str, urls: Vec<String>, tolerance: i64) -> Vec<String> {
    let Some(query_year) = extract_query_year(query) else {
        return urls;
    };
    urls.into_iter()
        .filter(|url| {
            let years = extract_years_from_text(&normalize_url_slug_for_year(url));
            years.is_empty() || years.iter().any(|y| slug_year_matches_query_year(y, &query_year, tolerance))
        })
        .collect()
}

fn query_word_spans_title_words(title_normalized: &str, query_word: &str) -> bool {
    let query_compact = sub(re!(r"[^a-z0-9]"), &remove_accents(&query_word.to_lowercase()), "");
    if query_compact.len() < 4 {
        return false;
    }
    let words: Vec<&str> = find_all(re!(r"[a-z0-9]+"), title_normalized)
        .map(|c| c.get(0).map_or("", |m| m.as_str()))
        .collect();
    for start in 0..words.len() {
        let mut joined = String::new();
        for word in words.iter().skip(start).take(4) {
            joined.push_str(word);
            if joined == query_compact {
                return true;
            }
            if joined.len() > query_compact.len() {
                break;
            }
        }
    }
    false
}

/// Páginas de catálogo citam a temporada, não SxxExx: mantém a temporada para a checagem.
pub fn query_for_catalog_page(query: &str) -> String {
    if query.is_empty() {
        return String::new();
    }
    let replaced = sub_with(re!(r"(?i)\bs(\d{1,2})e\d{1,2}\b"), query, |caps, out| {
        out.push_str(&format!("temporada {}", py_int(&caps[1]).unwrap_or(0)));
    });
    sub(re!(r"\s+"), &replaced, " ").trim().to_string()
}

fn is_title_word(word: &str) -> bool {
    !is_digit(word) || word.chars().count() >= 3
}

fn season_tokens_in(title: &str, digits: &str) -> bool {
    title.contains(&format!("s{digits}")) || title.contains(&format!("s{}", zfill(digits, 2)))
}

pub fn check_query_match(query: &str, title: &str, title_original_html: &str, title_translated_html: &str) -> bool {
    if query.trim().is_empty() {
        return true;
    }

    let query_lower = query.to_lowercase();
    let mut clean_query_words: Vec<String> = Vec::new();
    for word in query_lower.split_whitespace() {
        let clean = word_chars(word);
        if clean.is_empty() {
            continue;
        }
        if clean.is_ascii() && is_stop_word(&clean.to_lowercase()) {
            continue;
        }
        clean_query_words.push(if clean.is_ascii() { clean.to_lowercase() } else { clean });
    }
    if clean_query_words.is_empty() {
        return true;
    }

    let non_year: Vec<String> = clean_query_words.iter().filter(|w| !is_query_year(w)).cloned().collect();
    if !non_year.is_empty() {
        clean_query_words = non_year;
    }

    let first_title_word = clean_query_words.iter().find(|w| is_title_word(w)).cloned();

    let combined = format!("{title} {title_original_html} {title_translated_html}").to_lowercase().replace('.', " ");
    let combined = remove_accents(&sub(re!(r"\s+"), &combined, " "));

    if let Some(season) = extract_query_season(query) {
        if !title_has_season(&combined, season) {
            return false;
        }
    }

    if let Some(caps) = search(re!(r"(?i)s(\d{1,2})e(\d{1,2})"), query) {
        if !title_matches_query_episode(title, &zfill(&caps[1], 2), py_int(&caps[2]).unwrap_or(0)) {
            return false;
        }
    }

    let title_normalized = &combined;
    let mut matches = 0usize;
    let mut matched_words: Vec<&String> = Vec::new();
    let mut first_title_word_matched = false;

    for query_word in &clean_query_words {
        let normalized = remove_accents(query_word);
        let escaped = escape(&normalized);
        let whole = compile(&format!(r"(?i)\b{escaped}\b")).is_some_and(|re| found(&re, title_normalized));
        let partial = whole || compile(&format!(r"(?i)\b{escaped}(?=\w)")).is_some_and(|re| found(&re, title_normalized));
        if whole || partial {
            matches += 1;
            matched_words.push(query_word);
            if Some(query_word) == first_title_word.as_ref() {
                first_title_word_matched = true;
            }
            continue;
        }
        if is_digit(&normalized) && season_tokens_in(title_normalized, &normalized) {
            matches += 1;
            matched_words.push(query_word);
        }
    }

    if clean_query_words.len() > 1 && first_title_word.is_some() && !first_title_word_matched {
        return false;
    }

    let total_words = clean_query_words.len();
    match total_words {
        1 => matches == 1 || query_word_spans_title_words(title_normalized, &clean_query_words[0]),
        2 => matches == 2,
        _ => {
            let has_title_match = matched_words.iter().any(|w| is_title_word(w));
            if total_words >= 5 {
                let first_words_matches =
                    clean_query_words.iter().take(4).filter(|w| matched_words.contains(w)).count();
                let min_matches = 2.max((total_words as f64 * 0.3) as usize);
                return if first_words_matches >= 2 || matches >= min_matches { has_title_match } else { false };
            }
            let title_words_count = clean_query_words.iter().filter(|w| is_title_word(w)).count();
            let title_word_matches = matched_words.iter().filter(|w| is_title_word(w)).count();
            let season_match_count = clean_query_words
                .iter()
                .filter(|w| is_digit(w) && w.chars().count() <= 2 && season_tokens_in(title_normalized, w))
                .count();
            let total_valid = title_word_matches + season_match_count;
            match total_words {
                3 => total_valid >= title_words_count,
                4 => total_valid >= 3,
                _ => matches >= 2 && has_title_match,
            }
        }
    }
}

fn title_matches_query_episode(title: &str, query_season: &str, query_episode: i64) -> bool {
    let presence = format!(r"(?i)s{query_season}e(\d{{1,2}})(?:[\.\-\sE]|$)");
    if !compile(&presence).is_some_and(|re| found(&re, title)) {
        return false;
    }
    let pattern = format!(r"(?i)s{query_season}e(\d{{1,2}})(?:[\.\-\sE]+(\d{{1,2}}))*");
    let Some(re) = compile(&pattern) else {
        return false;
    };
    let Some(caps) = search(&re, title) else {
        return false;
    };
    let first_ep_str = &caps[1];
    let mut episodes = vec![py_int(first_ep_str).unwrap_or(0)];
    let match_text = caps.get(0).map_or("", |m| m.as_str());
    let prefix_len = format!("s{query_season}e{first_ep_str}").len();
    let remaining = match_text.get(prefix_len..).unwrap_or("");
    for caps in find_all(re!(r"(\d{1,2})"), remaining) {
        let ep = py_int(&caps[1]).unwrap_or(0);
        if ep > *episodes.last().expect("não vazio") {
            episodes.push(ep);
        }
    }
    if episodes.len() == 1 {
        return episodes[0] == query_episode;
    }
    episodes.contains(&query_episode) || (episodes[0] <= query_episode && query_episode <= *episodes.last().unwrap())
}
