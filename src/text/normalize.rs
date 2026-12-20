// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Constantes e normalização básica de texto (acentos, títulos, tamanhos).

use crate::re;
use crate::text::pyre::{found, search, strip_chars, sub, sub_with};

pub const STOP_WORDS: &[&str] = &[
    "the", "my", "a", "an", "and", "of", "to", "in", "for", "or", "as", "os", "o", "e", "de", "do", "da",
    "em", "que", "temporada", "season", "gli", "dei", "del", "della", "delle", "degli", "dello", "dall",
    "dalla", "dalle", "dallo", "dall'", "los", "las", "el", "la", "les", "des", "du", "le",
];

pub const CONTAINER_EXTENSIONS: &[&str] = &["mkv", "mp4", "avi", "mpeg", "mov"];

pub fn is_stop_word(word: &str) -> bool {
    STOP_WORDS.contains(&word)
}

pub fn is_container_extension(word: &str) -> bool {
    CONTAINER_EXTENSIONS.contains(&word)
}

/// Faixas de escritas não latinas (CJK, cirílico, árabe, hebraico, grego, índicas...).
pub const NON_LATIN_CLASS: &str = r"[\x{4e00}-\x{9fff}\x{3040}-\x{309f}\x{30a0}-\x{30ff}\x{ac00}-\x{d7af}\x{0400}-\x{04ff}\x{0e00}-\x{0e7f}\x{0900}-\x{09ff}\x{0600}-\x{06ff}\x{0590}-\x{05ff}\x{0370}-\x{03ff}\x{0c00}-\x{0c7f}\x{0b80}-\x{0bff}\x{0c80}-\x{0cff}\x{0d00}-\x{0d7f}\x{0a80}-\x{0aff}\x{0b00}-\x{0b7f}]";

pub fn has_non_latin(text: &str) -> bool {
    found(re!(NON_LATIN_CLASS), text)
}

pub fn remove_accents(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'á' | 'à' | 'ã' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ı' => 'i',
            'ó' | 'ò' | 'õ' | 'ô' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'Á' | 'À' | 'Ã' | 'Â' | 'Ä' => 'A',
            'É' | 'È' | 'Ê' | 'Ë' => 'E',
            'Í' | 'Ì' | 'Î' | 'Ï' | 'İ' => 'I',
            'Ó' | 'Ò' | 'Õ' | 'Ô' | 'Ö' => 'O',
            'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
            'Ç' => 'C',
            'Ñ' => 'N',
            'ş' => 's',
            'Ş' => 'S',
            'ğ' => 'g',
            'Ğ' => 'G',
            other => other,
        })
        .collect()
}

pub fn clean_title(title: &str) -> String {
    let release_clean = re!(
        r"(?i)(COMANDO\.TO|COMANDOTORRENTS|WWW\.BLUDV\.TV|BLUDV|WWW\.COMANDOTORRENTS|TORRENTBR|BAIXEFILMES|\[EZTVx\.to\]|\[TGx\]|\[rartv\]|\[YTS\.MX\]|TRUFFLE|ETHEL|FLUX|GalaxyRG|TOONSHUB|ERAI\.RAWS|HIDRATORRENTS\.ORG|NETFLIX|WWW\.[A-Z0-9.-]+\.[A-Z]{2,}|\[ACESSE[^\]]*\])\s*-?\s*"
    );
    let mut cleaned = sub(release_clean, title, "");
    cleaned = sub(re!(r"\s+"), &cleaned, " ");
    cleaned = sub(re!(r"\.{2,}"), &cleaned, ".");
    cleaned = sub(re!(r"^\.|\.$"), &cleaned, "");
    cleaned = sub(re!(r"\s*\.\s*"), &cleaned, ".");
    cleaned = sub(re!(r"(?i)(^|[.\s_-])(?:mkv|mp4|avi|mpeg|mov)(?=$|[.\s_-])"), &cleaned, "${1}");
    cleaned = sub(re!(r"\.{2,}"), &cleaned, ".");
    strip_chars(&cleaned, ".").trim().to_string()
}

pub fn clean_title_translated_processed(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let tags = re!(r"<[^>]+>");
    let mut t = text.to_string();
    while found(tags, &t) {
        t = sub(tags, &t, "");
    }
    t = crate::text::pyre::html_unescape(&t);

    t = sub(re!(r"(?i)^\s*T[íi]tulo\s+Traduzido\s*:?\s*"), &t, "");
    t = sub(re!(r"(?i)\s*T[íi]tulo\s+Traduzido\s*:?\s*"), &t, "");
    t = sub(re!(r"(?i)&ord[fm];"), &t, "");
    t = crate::text::pyre::html_unescape(&t);

    t = sub(re!(r"(?i)\s*[0-9]+[ªº]\s*Temporada\s*"), &t, "");
    t = sub(re!(r"(?i)\s*[0-9]+[aªº]\s*Temporada\s*"), &t, "");
    t = sub(re!(r"(?i)\s*S\d{1,2}(?:E\d{1,2})?\s*"), &t, "");
    t = sub(re!(r"(?i)\s*Temporada\s*"), &t, "");
    t = sub(re!(r"(?i)\s*Torrent\s*"), &t, "");

    t = sub(re!(r"(?i)(\d+)\s*Complet[ao]\b"), &t, "${1}");
    t = sub(re!(r"(?i)([A-Za-z]+)Complet[ao]\b"), &t, "${1}");
    t = sub(re!(r"(?i)\bComplet[ao]\b"), &t, "");

    t = sub(re!(r"(?i)\b(?:Dublado|DUBLADO|Nacional|NACIONAL|Portugues|PORTUGUES|Português|PORTUGUÊS)\b"), &t, "");
    t = sub(re!(r"(?i)\b(?:Legendado|LEGENDADO|Legenda|LEGENDA|Leg|LEG)\b"), &t, "");
    t = sub(re!(r"(?i)\b(?:Dual|DUAL)(?![\.\s]?(?:5\.1|2\.0|7\.1))\b"), &t, "");
    t = sub(re!(r"(?i)\b(?:Download|DOWNLOAD|Assistir|ASSISTIR|Online|ONLINE|ou|OU|e|E)\b"), &t, "");

    t = sub(re!(r"\s*\([0-9]{4}(?:-[0-9]{4})?\)\s*"), &t, "");
    t = sub(re!(r"\s+(19|20)\d{2}\s*$"), &t, "");

    t = sub(re!(r"(?i)\s*—\s*[^—]+Torrent\s*–\s*Baixe\s+Filmes\s+e\s+S[ée]ries\s*$"), &t, "");
    t = sub(re!(r"(?i)\s*—\s*[^—]+$"), &t, "");
    t = sub(re!(r"(?i)\s*–\s*[^–]+$"), &t, "");
    t = sub(re!(r"(?i)\s*Baixe\s+Filmes\s+e\s+S[ée]ries\s*"), &t, "");

    t = sub(re!(r"(?i).*?T[íi]tulo\s+Original:.*$"), &t, "");
    t = sub(re!(r"(?i).*?IMDb:.*$"), &t, "");
    t = sub(re!(r"(?i).*?Lançamento.*$"), &t, "");

    t = sub(re!(r"(?i)([A-Za-z]+)\1+"), &t, "${1}");

    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() > 1 {
        let mut dedup: Vec<&str> = Vec::with_capacity(words.len());
        let mut prev: Option<String> = None;
        for word in words {
            let lower = word.to_lowercase();
            if prev.as_deref() != Some(lower.as_str()) {
                dedup.push(word);
                prev = Some(lower);
            }
        }
        t = dedup.join(" ");
    }

    let t = t.trim_end_matches([' ', '.', ',', ':', ';', '—', '–', '-']);
    sub(re!(r"\s+"), t, " ").trim().to_string()
}

pub fn find_year_from_text(text: &str, title: &str) -> String {
    if let Some(caps) = search(re!(r"(?:Lançamento|Year):\s*.*?(\d{4})"), text) {
        return caps[1].to_string();
    }
    if let Some(caps) = search(re!(r"\((\d{4})\)"), title) {
        return caps[1].to_string();
    }
    String::new()
}

pub fn find_sizes_from_text(text: &str) -> Vec<String> {
    crate::text::pyre::find_all(re!(r"(\d+[\.,]?\d+)\s*(GB|MB)"), text)
        .map(|caps| format!("{} {}", &caps[1], &caps[2]))
        .collect()
}

pub fn format_bytes(size: i64) -> String {
    if size <= 0 {
        return String::new();
    }
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut idx = 0;
    let mut value = size as f64;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{} {}", value as i64, UNITS[idx])
    } else {
        format!("{value:.2} {}", UNITS[idx])
    }
}

/// `re.sub(r'\s+', '.', ...)` seguido de colapsar pontos repetidos.
pub(crate) fn spaces_to_dots(text: &str) -> String {
    let dotted = sub(re!(r"\s+"), text, ".");
    sub(re!(r"\.{2,}"), &dotted, ".")
}

/// Remove partes vazias e duplicatas consecutivas (sem diferenciar maiúsculas).
pub(crate) fn dedupe_dotted_parts(text: &str) -> String {
    let mut cleaned: Vec<&str> = Vec::new();
    let mut prev: Option<String> = None;
    for part in text.split('.') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let lower = part.to_lowercase();
        if prev.as_deref() != Some(lower.as_str()) {
            cleaned.push(part);
            prev = Some(lower);
        }
    }
    strip_chars(&cleaned.join("."), ".").to_string()
}

/// `re.sub(r'\(([^)]+)\)', lambda m: m.group(1).replace(' ', '.'), text)`.
pub(crate) fn unwrap_parentheses(text: &str) -> String {
    sub_with(re!(r"\(([^)]+)\)"), text, |caps, out| out.push_str(&caps[1].replace(' ', ".")))
}
