// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Detecção de áudio/idioma e legendas a partir de texto (os extratores que
//! dependem do HTML de cada site ficam junto dos scrapers).

use crate::re;
use crate::text::pyre::{found, sub};
use crate::text::release_title::RemoteHints;

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| text.contains(n))
}

pub fn detect_audio_from_idioma_text(idioma_text: &str) -> Option<&'static str> {
    if idioma_text.is_empty() {
        return None;
    }
    let lower = idioma_text.to_lowercase();
    let mut detected = Vec::new();
    if contains_any(&lower, &["português", "portugues", "pt-br", "ptbr", "pt br"]) {
        detected.push("português");
    }
    if contains_any(&lower, &["inglês", "ingles", "english"]) {
        detected.push("inglês");
    }
    if contains_any(&lower, &["japonês", "japones", "japanese", "jap"]) {
        detected.push("japonês");
    }
    match detected.len() {
        0 => None,
        1 => Some(detected[0]),
        _ if detected.contains(&"português") => Some("dual"),
        _ => Some(detected[0]),
    }
}

pub fn detect_audio_from_html(html_content: &str) -> Option<&'static str> {
    if html_content.is_empty() {
        return None;
    }
    let text = sub(re!(r"<[^>]+>"), html_content, " ");
    let text = sub(re!(r"\s+"), &text, " ");

    let has_idioma_label = found(re!(r"(?i)(?:Áudio|Idioma)\s*:?"), html_content);
    let has_portugues = found(re!(r"(?is)(?:Áudio|Idioma)\s*:?\s*(?:<[^>]+>)*\s*.*?Português"), html_content)
        || found(re!(r"(?i)(?:Áudio|Idioma)\s*:?\s*.*?Português"), &text);
    let has_multi = found(re!(r"(?i)Multi-?Áudio|Multi-?Audio"), html_content);
    let has_ingles_audio =
        found(re!(r"(?is)(?:Áudio|Idioma)\s*:?\s*(?:<[^>]+>)*\s*.*?(?:Inglês|Ingles|English)"), html_content)
            || found(re!(r"(?i)(?:Áudio|Idioma)\s*:?\s*.*?(?:Inglês|Ingles|English)"), &text);
    let has_ingles = found(re!(r"(?i)Inglês|Ingles|English"), html_content);
    let has_legenda_legendado = found(re!(r"(?is)Legenda\s*:?\s*(?:<[^>]+>)*\s*.*?Legendado"), html_content)
        || found(re!(r"(?i)Legenda\s*:?\s*.*?Legendado"), &text);
    let has_legenda_ingles =
        found(re!(r"(?is)Legenda\s*:?\s*(?:<[^>]+>)*\s*.*?(?:Inglês|Ingles|English)"), html_content)
            || found(re!(r"(?i)Legenda\s*:?\s*.*?(?:Inglês|Ingles|English)"), &text);
    let has_legenda_portugues =
        found(re!(r"(?is)Legenda\s*:?\s*(?:<[^>]+>)*\s*.*?(?:PT-BR|PTBR|Português|Portugues|PT)"), html_content)
            || found(re!(r"(?i)Legenda\s*:?\s*.*?(?:PT-BR|PTBR|Português|Portugues|PT)"), &text);

    if has_portugues {
        return Some(if has_multi || has_ingles_audio || has_ingles { "dual" } else { "português" });
    }
    if has_ingles_audio || (has_idioma_label && has_ingles) {
        return has_legenda_portugues.then_some("legendado");
    }
    if has_legenda_legendado || has_legenda_portugues || has_legenda_ingles {
        return Some("legendado");
    }
    None
}

fn mentions_brazilian(text: &str) -> bool {
    contains_any(text, &["dual", "dublado", "nacional", "portugues", "português"])
}

fn mentions_subtitle(text: &str) -> bool {
    contains_any(text, &["legendado", "legenda"]) || found(re!(r"\bleg\b"), text)
}

fn mentions_english(text: &str) -> bool {
    text.contains("dual") || mentions_subtitle(text)
}

fn mentions_japanese(text: &str) -> bool {
    contains_any(text, &["japonês", "japones", "japanese"]) || found(re!(r"\bjap\b"), text)
}

/// Remove do título as palavras de áudio/legenda que viraram tag.
fn strip_words(title: &str, patterns: &[&fancy_regex::Regex]) -> String {
    let mut t = title.to_string();
    for re in patterns {
        t = sub(re, &t, ".");
    }
    let t = sub(re!(r"\.{2,}"), &t, ".");
    t.trim_matches('.').to_string()
}

pub fn add_audio_tag_if_needed(
    title: &str,
    magnet_processed: &str,
    hints: Option<&RemoteHints>,
    audio_info_from_html: Option<&str>,
    audio_html_content: Option<&str>,
) -> String {
    let title = title.replace("[Brazilian]", "").replace("[Eng]", "").replace("[Jap]", "");
    let mut title = sub(re!(r"\s+"), &title, " ").trim().to_string();

    let audio_info = audio_info_from_html.filter(|s| !s.is_empty()).map(str::to_lowercase);
    let release_lower = magnet_processed.to_lowercase();
    let remote: Vec<String> = hints.map(|h| h.release_names().collect()).unwrap_or_default();

    let mut brazilian = false;
    let mut english = false;
    if let Some(info) = &audio_info {
        if found(re!(r"\bdual\b"), info) {
            brazilian = true;
            english = true;
        } else if info.contains("português") || info.contains("portugues") {
            brazilian = true;
        }
    }
    if !brazilian && !magnet_processed.is_empty() && mentions_brazilian(&release_lower) {
        brazilian = true;
    }
    if !brazilian && remote.iter().any(|n| mentions_brazilian(n)) {
        brazilian = true;
    }

    if let Some(info) = &audio_info {
        if contains_any(info, &["inglês", "ingles", "english", "legendado"]) {
            english = true;
        }
    }
    if !english && !magnet_processed.is_empty() && mentions_english(&release_lower) {
        english = true;
    }
    if !english && remote.iter().any(|n| mentions_english(n)) {
        english = true;
    }
    if !english {
        if let Some(html) = audio_html_content.filter(|s| !s.is_empty()) {
            english = found(re!(r"(?is)(?:Áudio|Idioma)\s*:?\s*(?:<[^>]+>)*\s*.*?(?:Inglês|Ingles|English)"), html);
        }
    }

    let mut japanese = audio_info
        .as_deref()
        .is_some_and(|info| contains_any(info, &["japonês", "japones", "japanese", "jap"]));
    if !japanese && !magnet_processed.is_empty() && mentions_japanese(&release_lower) {
        japanese = true;
    }
    if !japanese && remote.iter().any(|n| mentions_japanese(n)) {
        japanese = true;
    }

    let mut tags = Vec::new();
    if brazilian {
        tags.push("[Brazilian]");
    }
    if english {
        tags.push("[Eng]");
    }
    if japanese {
        tags.push("[Jap]");
    }
    if tags.is_empty() {
        return title;
    }

    if brazilian || english {
        title = strip_words(&title, &[re!(r"(?i)\.?\.?DUAL(?![\.\s]?(?:5\.1|2\.0|7\.1))\.?\.?")]);
    }
    if brazilian {
        title = strip_words(
            &title,
            &[
                re!(r"(?i)\.?\.?DUBLADO\.?\.?"),
                re!(r"(?i)\.?\.?NACIONAL\.?\.?"),
                re!(r"(?i)\.?\.?PORTUGUES\.?\.?"),
                re!(r"(?i)\.?\.?PORTUGUÊS\.?\.?"),
            ],
        );
    }
    if japanese {
        title = strip_words(
            &title,
            &[
                re!(r"(?i)\.?\.?JAPONÊS\.?\.?"),
                re!(r"(?i)\.?\.?JAPONES\.?\.?"),
                re!(r"(?i)\.?\.?JAPANESE\.?\.?"),
                re!(r"(?i)\.?\.?JAP\.?\.?"),
            ],
        );
    }
    title = strip_words(
        &title,
        &[re!(r"(?i)\.?\.?LEGENDADO\.?\.?"), re!(r"(?i)\.?\.?LEGENDA\.?\.?"), re!(r"(?i)\.?\.?LEG\.?\.?")],
    );
    format!("{} {}", title.trim_end(), tags.join(" "))
}

pub fn determine_legend_info(legenda: &str, magnet_processed: &str, hints: Option<&RemoteHints>) -> Option<String> {
    if !legenda.is_empty() {
        let original = legenda.trim();
        let lower = original.to_lowercase();
        let upper = original.to_uppercase();

        if upper == "S/L" || upper == "S.L." || found(re!(r"^\s*s[/\.]l\s*$"), &lower) {
            return Some(if upper == "S/L" || upper == "S.L." { upper } else { original.to_string() });
        }

        let mut detected: Vec<&str> = Vec::new();
        if lower.contains("s/l") || lower.contains("s.l.") || found(re!(r"\bs[/\.]l\b"), &lower) {
            detected.push(if original.contains("S/L") {
                "S/L"
            } else if original.contains("S.L.") {
                "S.L."
            } else {
                "legendado"
            });
        }
        if contains_any(&lower, &["português", "portugues", "pt-br", "ptbr", "pt br"])
            || found(re!(r"\bpt\s*[-:]?\s*br\b"), &lower)
        {
            detected.push("Português");
        }
        if contains_any(&lower, &["inglês", "ingles", "english"]) || found(re!(r"\beng\b"), &lower) {
            detected.push("Inglês");
        }
        if contains_any(&lower, &["espanhol", "espanol", "spanish"]) || found(re!(r"\besp\b"), &lower) {
            detected.push("Espanhol");
        }
        if contains_any(&lower, &["japonês", "japones", "japanese"]) || found(re!(r"\bjap\b"), &lower) {
            detected.push("Japonês");
        }
        detected.truncate(3);
        if !detected.is_empty() {
            return Some(detected.join(", "));
        }
    }

    if !magnet_processed.is_empty() && mentions_subtitle(&magnet_processed.to_lowercase()) {
        return Some("legendado".to_string());
    }
    if let Some(h) = hints {
        if h.release_names().any(|n| mentions_subtitle(&n)) {
            return Some("legendado".to_string());
        }
    }
    None
}

pub fn determine_legend_presence(
    legend_info_from_html: Option<&str>,
    audio_html_content: Option<&str>,
    magnet_processed: &str,
    hints: Option<&RemoteHints>,
) -> bool {
    if let Some(info) = legend_info_from_html.filter(|s| !s.is_empty()) {
        let lower = info.to_lowercase();
        if contains_any(&lower, &["legendado", "s/l", "s.l."]) || found(re!(r"\bs[/\.]l\b"), &lower) {
            return true;
        }
    }
    if let Some(html) = audio_html_content.filter(|s| !s.is_empty()) {
        if found(re!(r"(?i)(?:legendado|legenda|\bleg\b|s[/\.]l\b)"), html) {
            return true;
        }
    }
    if !magnet_processed.is_empty() && mentions_subtitle(&magnet_processed.to_lowercase()) {
        return true;
    }
    hints.is_some_and(|h| h.release_names().any(|n| mentions_subtitle(&n)))
}
