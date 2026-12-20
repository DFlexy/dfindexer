// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Legenda informada na página de cada site (porte dos `_extract_legenda_*` de
//! `utils/parsing/audio.py`).

use scraper::{ElementRef, Html};

use crate::parsing::dom::{self, outer_html, select, select_one, text_stripped};
use crate::re;
use crate::text::pyre::{found, html_unescape, search, sub, Regex};

const STOP_REDE: [&str; 6] = ["Nota", "Tamanho", "Imdb", "Vídeo", "Áudio", "Idioma"];
const STOP_REDE_SHORT: [&str; 5] = ["Nota", "Tamanho", "Imdb", "Vídeo", "Áudio"];
const STOP_COMAND: [&str; 12] =
    ["Nota", "Tamanho", "IMDb", "Vídeo", "Áudio", "Audio", "Canais", "Fansub", "Qualidade", "Duração", "Formato", "Status"];
const STOP_STARCK: [&str; 6] = ["Nota", "Tamanho", "IMDb", "Vídeo", "Áudio", "Idioma"];
const STOP_TFILME: [&str; 5] = ["Tamanho", "IMDb", "Vídeo", "Áudio", "Idioma"];

/// Corta no primeiro termo da lista que aparecer (na ordem da lista).
fn cut_stop_words(text: String, stop_words: &[&str]) -> String {
    for word in stop_words {
        if let Some(idx) = text.find(word) {
            return text[..idx].trim().to_string();
        }
    }
    text
}

fn strip_tags(text: &str) -> String {
    sub(re!(r"<[^>]+>"), text, "").trim().to_string()
}

fn collapse(text: &str) -> String {
    sub(re!(r"\s+"), text, " ").trim().to_string()
}

/// group(1).strip() → unescape → sem tags → espaços simples (→ corte nas palavras de parada).
fn clean(raw: &str, stop_words: Option<&[&str]>) -> String {
    let text = collapse(&strip_tags(&html_unescape(raw.trim())));
    match stop_words {
        Some(words) => cut_stop_words(text, words),
        None => text,
    }
}

fn group1(re: &Regex, text: &str) -> Option<String> {
    search(re, text).map(|c| c.get(1).map_or("", |m| m.as_str()).to_string())
}

/// `tag.get_text(separator=sep)`: todos os textos, sem cortar espaços.
fn text_sep(el: ElementRef, sep: &str) -> String {
    el.text().collect::<Vec<_>>().join(sep)
}

fn is_label(line: &str) -> bool {
    found(re!(r"(?i)^(Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma)"), line)
}

/// Linhas "Legenda: valor" (ou rótulo numa linha e valor na seguinte).
fn from_lines(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        if !found(re!(r"(?i)^Legendas?\s*:"), line) {
            continue;
        }
        if let Some(value) = group1(re!(r"(?i)Legendas?\s*:\s*(.+?)$"), line) {
            let value = cut_stop_words(value.trim().to_string(), &STOP_REDE);
            if !value.is_empty() {
                return Some(value);
            }
        }
        if let Some(next) = lines.get(i + 1).map(|l| l.trim()) {
            if !next.is_empty() && !STOP_REDE.contains(&next) && !is_label(next) {
                return Some(next.to_string());
            }
        }
    }
    None
}

fn rede(doc: &Html) -> String {
    let root = doc.root_element();
    for card in select(root, ".spec-card-glass") {
        let (Some(label), Some(value)) = (select_one(card, "small"), select_one(card, "strong")) else { continue };
        if found(re!(r"(?i)legend"), &text_stripped(label, " ")) {
            let value = text_stripped(value, " ");
            if !value.is_empty() {
                return value;
            }
        }
    }
    let Some(info_div) = select_one(root, "div#informacoes") else { return String::new() };
    let info_html = outer_html(info_div);

    let full_patterns: [&Regex; 2] = [
        re!(r"(?is)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*[\n\r\t\s]*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma|$)"),
        re!(r"(?is)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma|$)"),
    ];
    let more_patterns: [&Regex; 4] = [
        re!(r"(?is)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*\n\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)"),
        re!(r"(?is)<strong>Legendas?\s*:\s*</strong>\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)"),
        re!(r"(?is)<b>Legendas?\s*:</b>\s*([^<]+?)(?:<br|</div|</p|</b|Nota|Tamanho|$)"),
        re!(r"(?is)<[^>]*>Legendas?\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</div|</p|$)"),
    ];
    for pattern in full_patterns.into_iter().chain(more_patterns) {
        if let Some(raw) = group1(pattern, &info_html) {
            let value = clean(&raw, Some(&STOP_REDE));
            if !value.is_empty() {
                return value;
            }
        }
    }

    let paragraphs = select(root, "div#informacoes > p");
    for p in &paragraphs {
        let html = sub(re!(r"<br\s*/?>"), &outer_html(*p).replace('\t', " "), "<br>");
        let first = group1(
            re!(r"(?is)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*[\n\r\t]*\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)"),
            &html,
        )
        .or_else(|| {
            group1(re!(r"(?is)<strong>Legendas?\s*:\s*</strong>\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)"), &html)
        });
        for raw in [
            first,
            group1(re!(r"(?is)<b>Legendas?\s*:</b>\s*([^<]+?)(?:<br|</div|</p|</b|$)"), &html),
            group1(re!(r"(?is)Legendas?\s*:\s*(?:<br\s*/?>)?\s*([^<\n\r]+?)(?:<br|</div|</p|Nota|Tamanho|$)"), &html),
        ]
        .into_iter()
        .flatten()
        {
            let value = clean(&raw, None);
            if !value.is_empty() {
                return value;
            }
        }

        let parts: Vec<&str> = html.split("<br>").collect();
        for (i, part) in parts.iter().enumerate() {
            if found(re!(r"(?i)<strong>Legendas?\s*:"), part) {
                if let Some(raw) = group1(re!(r"(?is)</strong>\s*[\n\r\t]*\s*([^<\n\r]+?)(?:<br|$)"), part) {
                    let value = clean(&raw, None);
                    if !value.is_empty() {
                        return value;
                    }
                }
                if let Some(next) = parts.get(i + 1) {
                    let next_clean = strip_tags(next);
                    if !next_clean.is_empty() && !STOP_REDE.contains(&next_clean.as_str()) && !found(re!(r"(?i)^\s*<strong>"), next)
                    {
                        return next_clean.trim().to_string();
                    }
                }
            }
            let line_clean = sub(re!(r"<[^>]*>"), part, "").trim().to_string();
            if line_clean.contains("Legendas:") || line_clean.contains("Legenda:") {
                let pieces: Vec<&str> = line_clean.split(':').collect();
                if pieces.len() > 1 {
                    let extracted = pieces[1..].join(":").trim().to_string();
                    if !extracted.is_empty() {
                        return extracted;
                    }
                }
                if let Some(next) = parts.get(i + 1) {
                    let next_line = sub(re!(r"<[^>]*>"), next, "").trim().to_string();
                    if !next_line.is_empty() && !STOP_REDE_SHORT.contains(&next_line.as_str()) {
                        return next_line;
                    }
                }
            }
        }
    }

    let info_text = text_sep(info_div, "\n");
    if let Some(value) = from_lines(&info_text) {
        return value;
    }
    if let Some(raw) = group1(re!(r"(?i)Legendas?\s*:\s*([^\n]+?)(?:\n|Nota|Tamanho|Imdb|Vídeo|Áudio|$)"), &info_text) {
        let value = cut_stop_words(collapse(raw.trim()), &STOP_REDE);
        if !value.is_empty() {
            return value;
        }
    }
    for p in &paragraphs {
        if let Some(value) = from_lines(&text_sep(*p, "\n")) {
            return value;
        }
        if let Some(raw) = group1(
            re!(r"(?i)Legendas?\s*:\s*([^\n\r]+?)(?:\s|$|Nota|Tamanho|Imdb|Vídeo|Áudio|Idioma)"),
            &text_sep(*p, " "),
        ) {
            let value = cut_stop_words(collapse(raw.trim()), &STOP_REDE);
            if !value.is_empty() {
                return value;
            }
        }
    }
    String::new()
}

fn content_div(doc: &Html) -> Option<ElementRef<'_>> {
    let root = doc.root_element();
    select_one(root, "div.content").or_else(|| select_one(root, "div.entry-content")).or_else(|| select_one(root, "article"))
}

fn from_content(content: Option<ElementRef>, patterns: &[&Regex], stop_words: &[&str]) -> String {
    let Some(content) = content else { return String::new() };
    let html = outer_html(content);
    for pattern in patterns {
        if let Some(raw) = group1(pattern, &html) {
            let value = clean(&raw, Some(stop_words));
            if !value.is_empty() {
                return value;
            }
        }
    }
    String::new()
}

fn comand(doc: &Html, content: Option<ElementRef>) -> String {
    let patterns = [
        re!(r"(?is)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|</span|Canais|Fansub|Qualidade|Duração|Formato|Vídeo|Nota|Tamanho|IMDb|Áudio|Audio|Status|$)"),
        re!(r"(?is)<[^>]*>Legendas?\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</div|</p|Canais|Fansub|Qualidade|$)"),
        re!(r"(?is)<strong>Legendas?\s*:\s*</strong>\s*(?:<br\s*/?>)?\s*\n\s*([^<\n\r]+?)(?:<br|</div|</p|</strong|Nota|Tamanho|$)"),
    ];
    from_content(content.or_else(|| content_div(doc)), &patterns, &STOP_COMAND)
}

fn starck(doc: &Html) -> String {
    let Some(capa) = select_one(doc.root_element(), "div.capa") else { return String::new() };
    let patterns = [
        re!(r"(?is)Legenda\s*:\s*([^<\n\r]+?)(?:<br|</p|</div|Nota|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)"),
        re!(r"(?is)<[^>]*>Legenda\s*:\s*</[^>]*>([^<\n\r]+?)(?:<br|</p|</div|Nota|Tamanho|$)"),
        re!(r"(?is)Legendas?\s*:\s*([^<\n\r]+?)(?:<br|</p|</div|Nota|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)"),
    ];
    for p in select(capa, ".post-description p") {
        let html = outer_html(p);
        for pattern in patterns {
            if let Some(raw) = group1(pattern, &html) {
                let value = clean(&raw, Some(&STOP_STARCK));
                if !value.is_empty() {
                    return value;
                }
            }
        }
        let text = select(p, "span").into_iter().map(dom::text).collect::<Vec<_>>().join(" ");
        if text.to_lowercase().contains("legenda") {
            if let Some(raw) =
                group1(re!(r"(?is)legenda\s*:\s*([^\n\r]+?)(?:\n|Nota|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)"), &text)
            {
                let value = collapse(raw.trim());
                if !value.is_empty() {
                    return value;
                }
            }
        }
    }
    String::new()
}

fn tfilme(doc: &Html) -> String {
    let Some(article) = select_one(doc.root_element(), "article") else { return String::new() };
    let Some(content) = select_one(article, "div.content") else { return String::new() };
    let html = outer_html(content);
    for pattern in [
        re!(r"(?i)<b>Legenda:</b>\s*([^<]+?)(?:<br|</div|</p|</b|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)"),
        re!(r"(?i)Legenda\s*:\s*([^<\n\r]+?)(?:<br|</div|</p|Tamanho|IMDb|Vídeo|Áudio|Idioma|$)"),
    ] {
        if let Some(raw) = group1(pattern, &html) {
            let value = cut_stop_words(strip_tags(&html_unescape(raw.trim())), &STOP_TFILME);
            if !value.is_empty() {
                return value;
            }
        }
    }
    String::new()
}

/// `extract_legenda_from_page(doc, scraper_type, content_div=...)`.
pub fn extract_legenda_from_page(doc: &Html, scraper_type: &str, content: Option<ElementRef>) -> String {
    match scraper_type {
        "rede" => rede(doc),
        "comand" => comand(doc, content),
        "starck" => starck(doc),
        "tfilme" => tfilme(doc),
        _ => String::new(),
    }
}
