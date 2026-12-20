// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Montagem e padronização do título final (metadata, temporada, componentes técnicos).
//!
//! As funções são puras: o que no Python vinha do Redis ou do iTorrents chega pronto
//! em [`RemoteHints`]. `None` equivale a `skip_metadata=True` (ou sem info_hash).

use crate::re;
use crate::text::normalize::{
    clean_title, dedupe_dotted_parts, has_non_latin, is_container_extension, remove_accents, spaces_to_dots,
    unwrap_parentheses,
};
use crate::text::pyre::{
    capitalize_dotted, char_len, compile, escape, find_all, found, html_unescape, py_int, search, strip_chars, sub,
    sub_with, unquote, zfill, Captures,
};

pub const MAX_EPISODE_NUMBER: i64 = 99;
pub const MAX_EPISODE_DIFF: i64 = 20;

/// Dados remotos já obtidos pelo chamador (Redis/cross-data e metadata do torrent).
#[derive(Debug, Clone, Default)]
pub struct RemoteHints {
    /// Resultado de `get_metadata_name` (release title salvo, cross-data ou metadata).
    pub metadata_name: Option<String>,
    /// Nome vindo de `fetch_metadata_from_itorrents`.
    pub fetched_name: Option<String>,
    /// `magnet_processed` salvo no cross-data.
    pub cross_magnet_processed: Option<String>,
}

impl RemoteHints {
    /// Nomes extras usados na detecção de áudio/legenda, na ordem do Python.
    pub fn release_names(&self) -> impl Iterator<Item = String> + '_ {
        let fetched = self.fetched_name.iter().map(|n| n.to_lowercase());
        let cross = self
            .cross_magnet_processed
            .iter()
            .filter(|c| !c.is_empty() && c.as_str() != "N/A")
            .map(|c| c.to_lowercase());
        fetched.chain(cross)
    }
}

const RELEASE_SOURCE_MARKERS: &[&str] = &["web-dl", "webrip", "bluray", "bdrip", "brrip", "dvdrip", "hdrip", "hdtv"];
const RESOLUTION_CODEC_MARKERS: &[&str] = &[
    "1080p", "720p", "480p", "2160p", "4k", "uhd", "fhd", "fullhd", "x264", "x265", "hevc", "h.264", "h.265", "h264",
    "h265", "avc",
];

pub fn is_release_title_incomplete(title: &str) -> bool {
    if char_len(title.trim()) < 3 {
        return true;
    }
    let lower = title.to_lowercase();
    let has_source = RELEASE_SOURCE_MARKERS.iter().any(|m| lower.contains(m));
    let has_quality = RESOLUTION_CODEC_MARKERS.iter().any(|m| lower.contains(m));
    has_source && !has_quality
}

pub fn is_metadata_more_complete(metadata_name: &str, cross_magnet_processed: &str) -> bool {
    if metadata_name.is_empty() || cross_magnet_processed.is_empty() {
        return false;
    }
    const INDICATORS: &[&str] = &[
        "s01e", "s02e", "s03e", "s04e", "s05e", "1080p", "720p", "480p", "2160p", "4k", "x264", "x265", "hevc",
        "h.264", "h.265", "web-dl", "webrip", "bluray", "bdrip", "dual", "dublado", "legendado",
    ];
    let meta = metadata_name.to_lowercase();
    let cross = cross_magnet_processed.to_lowercase();
    let meta_count = INDICATORS.iter().filter(|i| meta.contains(*i)).count();
    let cross_count = INDICATORS.iter().filter(|i| cross.contains(*i)).count();
    meta_count > cross_count
        || (meta_count == cross_count && char_len(metadata_name) > char_len(cross_magnet_processed))
}

pub fn looks_like_bludv_processed_release_name(name: &str) -> bool {
    let stripped = name.trim();
    found(re!(r"(?i)^-S\d{1,2}E\d{1,2}-"), stripped) && stripped.matches('.').count() >= 3
}

pub fn magnet_original_needs_raw_name(name: &str, magnet_processed: &str) -> bool {
    let stripped = name.trim();
    if char_len(stripped) < 3 || looks_like_bludv_processed_release_name(stripped) {
        return true;
    }
    let processed = magnet_processed.trim();
    !processed.is_empty() && stripped.to_lowercase() == processed.to_lowercase()
}

fn extract_base_title_from_release(magnet_processed: &str) -> String {
    let mut clean = remove_accents(&clean_title(magnet_processed));
    clean = sub(re!(r"^(19|20)\d{2}\."), &clean, "");
    clean = sub(re!(r"(?i)^(WEB-DL|WEBRip|BluRay|DVDRip|HDRip|HDTV|BDRip|BRRip)\."), &clean, "");
    clean = sub(re!(r"(?i)^(1080p|720p|480p|2160p|4K)\."), &clean, "");
    clean = sub(re!(r"(?i)^(x264|x265|H\.264|H\.265)\."), &clean, "");
    if clean.contains('.') {
        clean = sub(re!(r"\s*\.\s*"), &clean, ".");
    }
    clean = sub(re!(r"\s+"), &clean, ".");
    clean = sub(re!(r"\.{2,}"), &clean, ".");
    clean = sub(re!(r"(?i)([A-Za-z0-9]+)(?<!\.)(S\d{1,2}(?:E\d{1,2})?)"), &clean, "${1}.${2}");

    let mut base_parts: Vec<&str> = Vec::new();
    for part in clean.split('.') {
        if found(re!(r"(?i)^S\d{1,2}(?:E\d{1,2})?$"), part)
            || found(re!(r"^(19|20)\d{2}$"), part)
            || found(re!(r"(?i)^(WEB-DL|WEBRip|BluRay|1080p|720p|2160p|FULLHD|x264|x265|DUAL|DUBLADO|HDR)"), part)
        {
            break;
        }
        if is_container_extension(&part.to_lowercase()) {
            continue;
        }
        if char_len(part) > 1 {
            base_parts.push(part);
        }
    }
    let base = base_parts.join(".").replace(['-', '/'], ".");
    let base = sub(re!(r"[^\w\.]"), &base, "");
    capitalize_dotted(strip_chars(&base, "."))
}

fn split_technical_components(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }

    if found(re!(r"(?i)S\d{1,2}(?:E\d{1,2})?"), text)
        && (found(re!(r"(?i)\.S\d{1,2}E\d{1,2}\."), text)
            || found(re!(r"(?i)\.S\d{1,2}(?![E\d])\."), text)
            || found(re!(r"(?i)\.\d{3,4}p\."), text))
        && !found(
            re!(r"(?i)(WEB-DL|WEBRip|BluRay|DVDRip|HDRip|HDTV|BDRip|BRRip|CAMRip|CAM|TSRip|TS|TC|R5|SCR|DVDScr)(1080p|720p|2160p|480p|4K|UHD|FHD|FULLHD|HD|SD|HDR|x264|x265|H\.264|H\.265|AVC|HEVC)"),
            text,
        )
    {
        return text.to_string();
    }

    if text.contains('.') {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() >= 3 {
            let has_glued = parts.iter().any(|part| {
                (found(re!(r"(?i)(WEB-DL|WEBRip|1080p|720p|x264|x265|LEGENDADO|DUAL)"), part) && char_len(part) > 10)
                    || part.contains('-')
            });
            if !has_glued {
                return text.to_string();
            }
        }
    }

    let mut dual_audio: Vec<(String, String)> = Vec::new();
    let mut seasons: Vec<(String, String)> = Vec::new();
    let mut years: Vec<(String, String)> = Vec::new();

    let placeholder =|store: &mut Vec<(String, String)>, kind: &str, caps: &Captures, out: &mut String| {
        let key = format!("__{kind}_{}__", store.len());
        out.push_str(&key);
        store.push((key, caps.get(0).map_or("", |m| m.as_str()).to_string()));
    };

    let mut result = sub_with(re!(r"(?i)\bDUAL\.(5\.1|2\.0|7\.1)(?:-[A-Z0-9]+)?\b"), text, |c, o| {
        placeholder(&mut dual_audio, "DUAL_AUDIO", c, o)
    });
    result = sub_with(re!(r"(?i)\bS(\d{1,2})(?![E\d])\b"), &result, |c, o| placeholder(&mut seasons, "SEASON", c, o));
    result = sub_with(re!(r"\b(19|20)\d{2}\b"), &result, |c, o| placeholder(&mut years, "YEAR", c, o));

    result = sub(re!(r"(?i)\bH(264|265)\b"), &result, "H.${1}");
    result = sub(re!(r"(?i)(?<!\.)(x264|x265|H\.264|H\.265|AVC|HEVC)(?=-)"), &result, "${1}.");

    let patterns = [
        re!(r"(?i)(?<!\.)(WEB-DL|WEBRip|BluRay|DVDRip|HDRip|HDTV|BDRip|BRRip|DVDScr)(?![A-Za-z])"),
        re!(r"(?i)(?<![A-Za-z\.])(CAMRip|CAM|TSRip|TS|TC|R5|SCR)(?![A-Za-z])"),
        re!(r"(?i)(?<!\.)(?<!E)(2160p|1080p|720p|480p|4K|UHD|FHD|FULLHD)(?![A-Za-z0-9])"),
        re!(r"(?i)(?<![A-Za-z])(HD|SD|HDR)(?![A-Za-z])"),
        re!(r"(?i)(?<!\.)(x264|x265|H\.264|H\.265|H264|H265|AVC|HEVC)(?![A-Za-z0-9])"),
        re!(r"(?i)(?<!\.)(DUAL|DUBLADO|DDP5\.1|Atmos|AC3|AAC|MP3|FLAC|DTS|NACIONAL|Legendado|DTS-HD|TrueHD)(?![A-Za-z])"),
        re!(r"(?i)(?<!\.)(AAC|AC3|DTS|DDP)\d+\.\d+(?!\.)"),
        re!(r"(?i)(?<!\.)(\d+\.\d+)(?!\.)(?!\d)"),
    ];
    for pattern in patterns {
        result = sub(pattern, &result, ".${1}.");
    }

    for (key, value) in dual_audio.iter().chain(&seasons).chain(&years) {
        result = result.replace(key, value);
    }

    result = sub(re!(r"(?i)(?<!\.)(S\d{1,2})(?![E\d])(?!\.)"), &result, ".${1}.");
    result = sub(re!(r"(?<!\.)((19|20)\d{2})(?!\.)"), &result, ".${1}.");
    result = sub(re!(r"\.{2,}"), &result, ".");
    strip_chars(&result, ".").to_string()
}

/// Mantém só os componentes técnicos reconhecidos (temporada, ano, qualidade, codec, áudio...).
fn keep_technical_parts(text: &str, normalize_h26x: bool) -> String {
    let mut technical: Vec<String> = Vec::new();
    for part in text.split('.') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if found(re!(r"(?i)^(x264|x265|H\.264|H\.265|H264|H265|AVC|HEVC)$"), part) {
            if !normalize_h26x && found(re!(r"(?i)^H(264|265)$"), part) {
                continue;
            }
            if normalize_h26x && found(re!(r"(?i)^H(264|265)$"), part) {
                technical.push(format!("H.{}", &part[1..]));
            } else {
                technical.push(part.to_string());
            }
            continue;
        }
        let keep = found(re!(r"(?i)^S\d{1,2}$"), part)
            || found(re!(r"^(19|20)\d{2}$"), part)
            || found(re!(r"(?i)^(1080p|720p|480p|2160p|4K|HD|FHD|UHD|SD|HDR|FULLHD)$"), part)
            || found(re!(r"(?i)^(WEB-DL|WEBRip|BluRay|DVDRip|HDRip|HDTV|BDRip|BRRip|CAMRip|CAM|TSRip|TS|TC|R5|SCR|DVDScr)$"), part)
            || found(re!(r"(?i)^(DUAL|DUBLADO|DDP5\.1|Atmos|AC3|AAC|MP3|FLAC|DTS|NACIONAL|Legendado)$"), part)
            || (!normalize_h26x && found(re!(r"(?i)^(AAC|AC3|DTS|DDP)\d+\.\d+$"), part))
            || found(re!(r"(?i)^(HDR|5\.1|2\.0|7\.1|DTS-HD|TrueHD)$"), part)
            || found(re!(r"(?i)^\d+\.\d+-[A-Z0-9]+$"), part)
            || found(re!(r"^-[A-Z0-9]+$"), part)
            || found(re!(r"(?i)^\d+\.?\d*\s*(GB|MB)$"), part);
        if keep {
            technical.push(part.to_string());
        }
    }
    technical.join(".")
}

fn extract_technical_info(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let text = sub(re!(r"\s+"), text, ".");
    let text = sub_with(re!(r"(?i)(WEB-DL|DTS-HD)"), &text, |caps, out| {
        out.push_str(&caps[1].replace('-', "___HYPHEN___"))
    });
    let text = text.replace('-', ".").replace("___HYPHEN___", "-");
    let text = sub(re!(r"\.{2,}"), &text, ".");
    let text = strip_chars(&text, ".");
    if text.is_empty() {
        return String::new();
    }
    keep_technical_parts(&split_technical_components(text), false)
}

fn clean_remaining(text: &str) -> String {
    let text = strip_chars(text, ".");
    if text.is_empty() {
        return String::new();
    }
    let text = sub(re!(r"\.{2,}"), text, ".");
    if text.starts_with('.') {
        text
    } else {
        format!(".{text}")
    }
}

fn normalize_ao_episode_range(text: &str) -> String {
    sub_with(re!(r"(?i)S(\d{1,2})E(\d{1,2})[\.\-\s]+(?:AO|ATE)[\.\-\s]+(\d{1,2})(?!\d)"), text, |caps, out| {
        let start = py_int(&caps[2]).unwrap_or(0);
        let end = py_int(&caps[3]).unwrap_or(0);
        if end <= start || end > 99 {
            out.push_str(&caps[0]);
        } else {
            out.push_str(&format!("S{}E{start:02}-{end:02}", zfill(&caps[1], 2)));
        }
    })
}

fn ensure_default_format(title: &str) -> String {
    if title.is_empty() {
        return String::new();
    }
    let has_format = found(
        re!(r"(?i)(web[-\.\s]?dl|webrip|bluray|bdrip|hdrip|hdtv|dvdrip|2160p|1080p|720p|480p|4k|camrip|cam|tsrip|ts|uhd|fullhd|hdr)"),
        &title.to_lowercase(),
    );
    if has_format {
        title.to_string()
    } else if title.ends_with('.') {
        format!("{title}WEB-DL")
    } else {
        format!("{title}.WEB-DL")
    }
}

fn apply_season_temporada_tags(title: &str, magnet_processed: &str, original_title_html: &str, year: &str) -> String {
    if title.is_empty() {
        return String::new();
    }
    let context: Vec<&str> = [magnet_processed, original_title_html].into_iter().filter(|s| !s.is_empty()).collect();
    if context.is_empty() {
        return title.to_string();
    }
    let release_clean = remove_accents(&context.join(" ").to_lowercase()).replace('ª', "a").replace('º', "o");
    if !release_clean.contains("temporada") {
        return title.to_string();
    }
    let has_completo = release_clean.contains("completo") || release_clean.contains("completa");

    let mut result = title.to_string();
    let season_caps = search(re!(r"(\d+)\s*(?:a)?\s*temporada"), &release_clean)
        .or_else(|| search(re!(r"temporada\s*(?:-|:)?\s*(\d+)"), &release_clean));
    let year_in_title = !year.is_empty() && result.contains(year);

    let Some(caps) = season_caps else {
        if !year.is_empty() && !result.contains(year) {
            result = format!("{result}.{year}");
        }
        return result;
    };

    let raw = &caps[1];
    // Dígitos que não cabem em i64 continuam válidos (positivos) como no Python.
    let positive = py_int(raw).map_or(raw.chars().all(|c| c.is_ascii_digit()), |n| n > 0);
    if !positive {
        if !year_in_title && !year.is_empty() {
            result = format!("{result}.{year}");
        }
        return result;
    }

    let season_number = zfill(raw, 2);
    let has_season_info = compile(&format!(r"(?i)S0*{raw}(?:E\d+(?:-\d+)?|$)")).is_some_and(|re| found(&re, &result));
    let mut has_any_season_ep = found(re!(r"(?i)S\d{1,2}E\d{1,2}"), &result);

    if has_completo && has_any_season_ep {
        if let Some(re) = compile(&format!(r"(?i)S{season_number}E\d+")) {
            result = sub(&re, &result, &format!("S{season_number}"));
        }
        has_any_season_ep = false;
    }

    if !has_season_info && !has_any_season_ep {
        if year_in_title {
            result = result.replace(&format!(".{year}"), "");
            result = format!("{result}.S{season_number}.{year}");
        } else {
            result = format!("{result}.S{season_number}");
        }
    } else if !year_in_title && !year.is_empty() {
        result = format!("{result}.{year}");
    }

    result = sub(re!(r"(?i)\.?\b\d+\s*(?:a)?\s*temporada\s*complet[ao]?\b"), &result, "");
    result = sub(re!(r"(?i)\.?\b\d+\s*(?:a)?\s*temporada\b"), &result, "");
    result = sub(re!(r"(?i)\.?temporada\s*complet[ao]?\b"), &result, "");
    result = sub(re!(r"(?i)\.?temporada\b"), &result, "");
    result = sub(re!(r"(?i)\.?complet[ao]\b"), &result, "");
    result = sub(re!(r"\.{2,}"), &result, ".");
    strip_chars(&result, ".").to_string()
}

/// Junta episódios consecutivos (limites de número e salto como no Python).
fn collect_episodes(first: i64, numbers: impl Iterator<Item = i64>) -> Vec<i64> {
    let mut episodes = vec![first];
    for ep in numbers {
        let last = *episodes.last().expect("não vazio");
        if ep > last && ep <= MAX_EPISODE_NUMBER && ep - last <= MAX_EPISODE_DIFF {
            episodes.push(ep);
        } else {
            break;
        }
    }
    episodes
}

/// `S01E01-02`, `S01E01E02E03` ou `S01E01-E08` (5+ episódios).
fn format_episode_range(season: &str, episodes: &[i64]) -> String {
    let pad = |e: &i64| format!("{e:02}");
    match episodes.len() {
        n if n >= 5 => format!("S{season}E{}-E{}", pad(&episodes[0]), pad(episodes.last().unwrap())),
        n if n >= 3 => format!("S{season}E{}", episodes.iter().map(pad).collect::<Vec<_>>().join("E")),
        _ => format!("S{season}E{}", episodes.iter().map(pad).collect::<Vec<_>>().join("-")),
    }
}

const QUALITY_TOKENS: &[&str] = &["1080P", "720P", "480P", "2160P", "4K", "HD", "FHD", "UHD", "SD", "HDR", "FULLHD"];
const SOURCE_TOKENS: &[&str] = &[
    "WEB-DL", "WEBRIP", "BLURAY", "DVDRIP", "HDRIP", "HDTV", "BDRIP", "BRRIP", "CAMRIP", "CAM", "TSRIP", "TS", "TC",
    "R5", "SCR", "DVDSCR",
];
const CODEC_TOKENS: &[&str] = &["X264", "X265", "H.264", "H.265", "H264", "H265", "AVC", "HEVC"];
const AUDIO_TOKENS: &[&str] =
    &["DUAL", "DUBLADO", "DDP5.1", "ATMOS", "AC3", "AAC", "MP3", "FLAC", "DTS", "NACIONAL", "LEGENDADO"];

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|v| v == value) {
        list.push(value.to_string());
    }
}

fn reorder_title_components(title: &str) -> String {
    if title.is_empty() {
        return String::new();
    }
    let title = split_technical_components(title);
    let raw_parts: Vec<&str> = title.split('.').filter(|p| !p.is_empty()).collect();
    if raw_parts.is_empty() {
        return title;
    }

    let mut parts: Vec<String> = Vec::with_capacity(raw_parts.len());
    let mut i = 0;
    while i < raw_parts.len() {
        let clean = raw_parts[i].trim();
        if i + 1 < raw_parts.len() && clean.eq_ignore_ascii_case("DUAL") {
            let next = raw_parts[i + 1].trim();
            if found(re!(r"(?i)^(5\.1|2\.0|7\.1)(?:-[A-Z0-9]+)?$"), next) {
                parts.push(format!("{clean}.{next}"));
                i += 2;
                continue;
            }
        }
        parts.push(raw_parts[i].to_string());
        i += 1;
    }

    let mut season_episode: Option<String> = None;
    let mut season_only: Option<String> = None;
    let mut year: Option<String> = None;
    let mut base: Vec<String> = Vec::new();
    let mut quality: Vec<String> = Vec::new();
    let mut source: Vec<String> = Vec::new();
    let mut codec: Vec<String> = Vec::new();
    let mut audio: Vec<String> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    let mut structure_started = false;

    for part in &parts {
        let clean = part.trim();
        if clean.is_empty() {
            continue;
        }

        if let Some(caps) = search(re!(r"(?i)^S(\d{1,2})E(\d{1,2})(?:[\.\-E](\d{1,2}))+$"), clean) {
            let numbers = find_all(re!(r"[\.\-E](\d{1,2})"), clean).filter_map(|c| py_int(&c[1]));
            let episodes = collect_episodes(py_int(&caps[2]).unwrap_or(0), numbers);
            if episodes.len() >= 2 {
                season_episode = Some(format_episode_range(&zfill(&caps[1], 2), &episodes));
                structure_started = true;
                continue;
            }
        }
        if let Some(caps) = search(re!(r"(?i)^S(\d{1,2})E(\d{1,2})-(\d{1,2})$"), clean) {
            let (e1, e2) = (py_int(&caps[2]).unwrap_or(0), py_int(&caps[3]).unwrap_or(0));
            if e2 > e1 && e2 <= 99 {
                season_episode = Some(format!("S{}E{e1:02}-{e2:02}", zfill(&caps[1], 2)));
                structure_started = true;
                continue;
            }
        }
        if let Some(caps) = search(re!(r"(?i)^S(\d{1,2})E(\d{1,2})$"), clean) {
            season_episode = Some(format!("S{}E{}", zfill(&caps[1], 2), zfill(&caps[2], 2)));
            structure_started = true;
            continue;
        }
        if let Some(caps) = search(re!(r"(?i)^S(\d{1,2})$"), clean) {
            season_only = Some(format!("S{}", zfill(&caps[1], 2)));
            structure_started = true;
            continue;
        }
        if found(re!(r"^(19|20)\d{2}$"), clean) {
            if year.is_none() {
                year = Some(clean.to_string());
            }
            structure_started = true;
            continue;
        }

        let upper = clean.to_uppercase();
        if QUALITY_TOKENS.contains(&upper.as_str()) {
            let lower = clean.to_lowercase();
            if !quality.iter().any(|q| q.to_lowercase() == lower) {
                quality.push(clean.to_string());
            }
            structure_started = true;
            continue;
        }
        if SOURCE_TOKENS.contains(&upper.as_str()) {
            push_unique(&mut source, if upper == "WEB-DL" { "WEB-DL" } else { clean });
            structure_started = true;
            continue;
        }
        if CODEC_TOKENS.contains(&upper.as_str())
            || found(re!(r"(?i)^(x264|x265|H\.264|H\.265|H264|H265|AVC|HEVC)$"), clean)
        {
            let value = if found(re!(r"(?i)^H(264|265)$"), clean) { format!("H.{}", &clean[1..]) } else { clean.to_string() };
            let lower = value.to_lowercase();
            if !codec.iter().any(|c| c.to_lowercase() == lower) {
                codec.push(value);
            }
            structure_started = true;
            continue;
        }
        if AUDIO_TOKENS.contains(&upper.as_str())
            || found(re!(r"(?i)^(DUAL|DUBLADO|DDP5\.1|Atmos|AC3|AAC|MP3|FLAC|DTS|NACIONAL|Legendado)$"), clean)
        {
            if !audio.iter().any(|a| a.to_uppercase() == upper) {
                audio.push(clean.to_string());
            }
            structure_started = true;
            continue;
        }
        if found(re!(r"(?i)^DUAL\.(5\.1|2\.0|7\.1)(?:-[A-Z0-9]+)?$"), clean) {
            push_unique(&mut audio, clean);
            structure_started = true;
            continue;
        }
        if found(re!(r"(?i)^(HDR|5\.1|2\.0|7\.1|DTS-HD|TrueHD)$"), clean) {
            push_unique(&mut other, clean);
            structure_started = true;
            continue;
        }
        if found(re!(r"(?i)^\d+\.?\d*(GB|MB)$"), clean) {
            structure_started = true;
            continue;
        }
        if is_container_extension(&clean.to_lowercase()) {
            continue;
        }
        if found(re!(r"(?i)^-[A-Z0-9]+$"), clean) || (structure_started && found(re!(r"(?i)^[A-Z0-9]+$"), clean)) {
            push_unique(&mut other, clean);
            structure_started = true;
            continue;
        }
        if structure_started {
            push_unique(&mut other, clean);
        } else {
            base.push(clean.to_string());
        }
    }

    if base.is_empty() {
        base.push(parts[0].clone());
    }

    let mut ordered = base;
    if let Some(se) = season_episode.or(season_only) {
        ordered.push(se);
    }
    ordered.extend(year);
    ordered.extend(source);
    ordered.extend(quality);
    ordered.extend(codec);
    ordered.extend(audio);
    let mut seen = std::collections::HashSet::new();
    ordered.extend(other.into_iter().filter(|p| seen.insert(p.to_lowercase())));
    ordered.join(".")
}

/// Normaliza um nome vindo da metadata do torrent para o formato de release.
pub fn normalize_metadata_name(metadata_name: &str) -> String {
    let normalized = unquote(&html_unescape(metadata_name.trim()));
    let normalized = clean_title(normalized.trim());
    let normalized = sub(re!(r"\[[^\]]*\]"), &normalized, "");
    let normalized = unwrap_parentheses(&normalized);
    dedupe_dotted_parts(&spaces_to_dots(normalized.trim()))
}

const BRACKET_TECH_PATTERNS: [&str; 4] = [
    r"(?i)\[(1080p|720p|480p|2160p|4K|UHD|FHD|FULLHD|HD|SD|HDR)\]",
    r"(?i)\[(WEB-DL|WEBRip|BluRay|DVDRip|HDRip|HDTV|BDRip|BRRip|CAMRip|CAM|TSRip|TS|TC|R5|SCR|DVDScr)\]",
    r"(?i)\[(x264|x265|H\.264|H\.265|H264|H265|AVC|HEVC)\]",
    r"(?i)\[(DUAL|DUBLADO|DDP5\.1|Atmos|AC3|AAC|MP3|FLAC|DTS|NACIONAL|Legendado)\]",
];

/// Tira o conteúdo entre colchetes, mas preserva no fim os componentes técnicos.
fn move_bracket_tech_to_end(text: &str) -> String {
    let bracket_res = [
        re!(BRACKET_TECH_PATTERNS[0]),
        re!(BRACKET_TECH_PATTERNS[1]),
        re!(BRACKET_TECH_PATTERNS[2]),
        re!(BRACKET_TECH_PATTERNS[3]),
    ];
    let technical: Vec<String> =
        bracket_res.iter().flat_map(|re| find_all(re, text).map(|c| c[1].to_string()).collect::<Vec<_>>()).collect();
    let mut result = sub(re!(r"\[[^\]]*\]"), text, "");
    if !technical.is_empty() {
        result = sub(re!(r"\s+"), result.trim(), ".");
        let joined = technical.join(".");
        result = if result.is_empty() { joined } else { format!("{result}.{joined}") };
    }
    result
}

pub fn prepare_release_title(
    magnet_processed: &str,
    fallback_title: &str,
    year: &str,
    missing_dn: bool,
    hints: Option<&RemoteHints>,
) -> String {
    let fallback_title = fallback_title.trim();
    let magnet_processed = magnet_processed.trim();
    let metadata_name = hints.and_then(|h| h.metadata_name.as_deref());

    let (mut title, mut final_missing_dn);
    if char_len(magnet_processed) >= 3 {
        let normalized = unquote(&html_unescape(magnet_processed));
        let normalized = clean_title(normalized.trim());
        let normalized = move_bracket_tech_to_end(&normalized);
        let normalized = unwrap_parentheses(&normalized);
        title = dedupe_dotted_parts(&spaces_to_dots(normalized.trim()));
        if let Some(name) = metadata_name {
            if is_release_title_incomplete(&title) && !name.is_empty() && is_metadata_more_complete(name, &title) {
                title = normalize_metadata_name(name);
            }
        }
        final_missing_dn = false;
    } else if missing_dn {
        match metadata_name.filter(|n| char_len(n.trim()) >= 3) {
            Some(name) => {
                title = normalize_metadata_name(name);
                final_missing_dn = false;
            }
            None => {
                title = fallback_title.to_string();
                final_missing_dn = true;
            }
        }
    } else {
        title = fallback_title.to_string();
        final_missing_dn = false;
    }

    if char_len(title.trim()) < 3 {
        title = fallback_title.to_string();
        final_missing_dn = true;
    }

    if title.contains('.') {
        title = sub(re!(r"\s+"), &title, " ");
        title = sub(re!(r"\s*\.\s*"), &title, ".");
    } else {
        title = sub(re!(r"\s+"), &title, " ").trim().to_string();
    }

    if !year.is_empty() && !title.contains(year) {
        title = if title.contains('.') { format!("{title}.{year}") } else { format!("{title} {year}") }
            .trim()
            .to_string();
    }

    if final_missing_dn && !title.is_empty() {
        let lower = title.to_lowercase();
        let already_web_dl = lower.contains("web-dl") || lower.contains("webrip");
        let has_other_source = found(
            re!(r"(?:^|[^a-z])(camrip|cam|tsrip|ts|tc|r5|scr|dvdscr|dvdrip|hdrip|bdrip|brrip|bluray|hdtv)(?:[^a-z]|$)"),
            &lower,
        );
        if !already_web_dl && !has_other_source {
            title = if title.contains('.') { format!("{title}.WEB-DL") } else { format!("{title} WEB-DL") }
                .trim()
                .to_string();
        } else if already_web_dl && has_other_source {
            title = sub(re!(r"(?i)\.?WEB-?DL\.?"), &title, ".");
            title = sub(re!(r"(?i)\.?WEBRip\.?"), &title, ".");
            title = strip_chars(&sub(re!(r"\.{2,}"), &title, "."), " .").to_string();
        }
    }

    title.trim().to_string()
}

/// Título "base" a partir do título da página (sem temporada/ano, palavras capitalizadas).
fn base_title_from_html(text: &str) -> String {
    let base = remove_accents(&clean_title(text));
    let base = sub(re!(r"(?i)\s*\(?\s*S\d{1,2}(E\d{1,2})?.*$"), &base, "");
    let base = sub(re!(r"(?i)\s*\(?\s*(19|20)\d{2}\s*\)?\s*$"), &base, "");
    let base = base.replace([' ', '-', '/'], ".");
    let base = sub(re!(r"[^\w\.]"), &base, "");
    capitalize_dotted(strip_chars(&base, "."))
}

pub fn create_standardized_title(
    title_original_html: &str,
    year: &str,
    magnet_processed: &str,
    title_translated_html: Option<&str>,
    magnet_original: Option<&str>,
) -> String {
    let magnet_original = magnet_original.filter(|m| !m.is_empty());
    let finalize = |value: String| -> String {
        let year_str = year.trim();
        let mut value = value;
        if !year_str.is_empty() && !value.contains(year_str) {
            value = if value.is_empty() { year_str.to_string() } else { format!("{value}.{year_str}") };
        }
        let release_for_season = magnet_original.unwrap_or(magnet_processed);
        let value = apply_season_temporada_tags(&value, release_for_season, title_original_html, year);
        ensure_default_format(&reorder_title_components(&value))
    };

    let base_title = if !title_original_html.trim().is_empty() {
        if !has_non_latin(title_original_html) {
            base_title_from_html(title_original_html)
        } else {
            match title_translated_html.filter(|t| !t.trim().is_empty()) {
                Some(translated) => base_title_from_html(translated),
                None => extract_base_title_from_release(magnet_processed),
            }
        }
    } else {
        return finalize(extract_base_title_from_release(magnet_processed));
    };

    let release_source = match magnet_original {
        Some(mo) if !mo.trim().is_empty() => mo,
        _ if !magnet_processed.trim().is_empty() => magnet_processed,
        _ => return finalize(base_title),
    };
    let mut clean_release = remove_accents(&clean_title(release_source));
    clean_release = move_bracket_tech_to_end(&clean_release);
    clean_release = unwrap_parentheses(&clean_release);

    let base_norm = sub(re!(r"[\.\s]"), &base_title, "").to_lowercase();
    let release_norm = sub(re!(r"[\.\s]"), &clean_release, "").to_lowercase();
    if release_norm.starts_with(&base_norm) {
        let base_no_dots: Vec<char> = base_title.replace('.', "").chars().collect();
        if let Some((first, rest)) = base_no_dots.split_first() {
            let mut base_pattern = escape(&first.to_string()).into_owned();
            for c in rest {
                base_pattern.push_str(r"\.?");
                base_pattern.push_str(&escape(&c.to_string()));
            }
            let with_dot = compile(&format!(r"(?i)^{base_pattern}(\.)"));
            match with_dot.as_ref().and_then(|re| search(re, &clean_release).map(|c| c.get(0).unwrap().end())) {
                Some(end) => clean_release = clean_release[end..].to_string(),
                None => {
                    if let Some(re) = compile(&format!(r"(?i)^{base_pattern}(?=S\d|(?<!\d)\d)")) {
                        clean_release = sub(&re, &clean_release, "");
                    }
                }
            }
        }
        clean_release = sub(re!(r"^\.+"), &clean_release, "");
    }

    clean_release = dedupe_dotted_parts(&spaces_to_dots(clean_release.trim()));
    clean_release = normalize_ao_episode_range(&clean_release);

    // Multi-episódio (S01E01-02, S01E01.02.03...)
    let multi = search(re!(r"(?i)S(\d{1,2})E(\d{1,2})(?:\s*[\.\-]\s*\d{1,2}){1,}(?![0-9])"), &clean_release)
        .or_else(|| search(re!(r"(?i)S(\d{1,2})E(\d{1,2})(?:[\.\-]\d{1,2}){1,}(?![0-9])"), &clean_release));
    if let Some(caps) = multi {
        let full = caps.get(0).unwrap();
        let numbers = find_all(re!(r"[\.\-]\s*(\d{1,2})"), full.as_str()).filter_map(|c| py_int(&c[1]));
        let episodes = collect_episodes(py_int(&caps[2]).unwrap_or(0), numbers);
        if episodes.len() >= 2 {
            let season_ep = format_episode_range(&zfill(&caps[1], 2), &episodes);
            let year_from_release = year_before(&clean_release[..full.start()]);
            let after = sub(re!(r"\s+"), &clean_release[full.end()..], ".");
            let after = sub(re!(r"\.{2,}"), &after, ".");
            let after = split_technical_components(strip_chars(&after, "."));
            let tech = clean_remaining(&extract_technical_info(&after));
            return finalize(join_title(&base_title, &season_ep, year_from_release.as_deref(), &tech));
        }
    }

    clean_release = sub(re!(r"\s+"), &clean_release, ".");
    clean_release = sub(re!(r"\.{2,}"), &clean_release, ".");
    clean_release = strip_chars(&clean_release, ".").to_string();

    if let Some(caps) = search(re!(r"(?i)S(\d{1,2})E(\d{1,2})(?:[\.\-]\d{1,2}){1,}(?![0-9])"), &clean_release) {
        let full = caps.get(0).unwrap();
        let numbers = find_all(re!(r"[\.\-](\d{1,2})"), full.as_str()).filter_map(|c| py_int(&c[1]));
        let episodes = collect_episodes(py_int(&caps[2]).unwrap_or(0), numbers);
        if episodes.len() >= 2 {
            let season_ep = format_episode_range(&zfill(&caps[1], 2), &episodes);
            let year_from_release = year_before(&clean_release[..full.start()]);
            let after = split_technical_components(&clean_release[full.end()..]);
            let tech = clean_remaining(&extract_technical_info(&after));
            return finalize(join_title(&base_title, &season_ep, year_from_release.as_deref(), &tech));
        }
    }

    if let Some(caps) = search(re!(r"(?i)S(\d{1,2})E(\d{1,2})"), &clean_release) {
        let full = caps.get(0).unwrap();
        let season_ep = format!("S{}E{}", zfill(&caps[1], 2), zfill(&caps[2], 2));
        let year_from_release = year_before(&clean_release[..full.start()]);
        let after = split_technical_components(&clean_release[full.end()..]);
        let tech = clean_remaining(&extract_technical_info(&after));
        return finalize(join_title(&base_title, &season_ep, year_from_release.as_deref(), &tech));
    }

    let clean_release = keep_technical_parts(&clean_release, true);

    let season_only = search(re!(r"(?i)S(\d{1,2})(?![E\d])(?:[^E]|$)"), &clean_release)
        .filter(|caps| py_int(&caps[1]).is_some_and(|n| n > 0));
    if let Some(caps) = season_only {
        let season_str = format!("S{}", zfill(&caps[1], 2));
        let end = caps.get(0).unwrap().end();
        let year_from_release = if year.is_empty() { year_before(&clean_release) } else { Some(year.to_string()) };
        let rest = &clean_release[end..];
        return match year_from_release {
            Some(y) => {
                let tech = clean_remaining(&sub(re!(r"(19|20)\d{2}"), rest, ""));
                finalize(format!("{base_title}.{season_str}.{y}{tech}"))
            }
            None => finalize(format!("{base_title}.{season_str}{}", clean_remaining(rest))),
        };
    }

    let year_from_release = if year.is_empty() { year_before(&clean_release) } else { Some(year.to_string()) };
    if let Some(y) = year_from_release {
        let without_years = sub(re!(r"(19|20)\d{2}"), &clean_release, "");
        let tech = clean_remaining(&extract_technical_info(&split_technical_components(&without_years)));
        return finalize(format!("{base_title}.{y}{tech}"));
    }

    if !clean_release.is_empty() {
        let tech = clean_remaining(&extract_technical_info(&split_technical_components(&clean_release)));
        return finalize(format!("{base_title}{tech}"));
    }

    finalize(base_title)
}

/// Primeiro ano (19xx/20xx) que aparece no texto.
fn year_before(text: &str) -> Option<String> {
    search(re!(r"(19|20)\d{2}"), text).map(|c| c[0].to_string())
}

fn join_title(base: &str, season_ep: &str, year: Option<&str>, tech: &str) -> String {
    match year {
        Some(y) => format!("{base}.{season_ep}.{y}{tech}"),
        None => format!("{base}.{season_ep}{tech}"),
    }
}
