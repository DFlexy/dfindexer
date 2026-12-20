//! Acabamento dos torrents antes da resposta (porte de `core/torrent_processor.py` e da
//! validação final de `api/handlers.py`). O enriquecimento (metadata, trackers) entra na fase 4.

pub mod builder;
pub mod enrich;

use std::collections::HashSet;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};

use crate::models::Torrent;
use builder::DATE_FORMAT;

/// Preenche os campos obrigatórios que ficaram vazios (equivale a `remove_internal_fields`).
pub fn finalize(torrents: &mut [Torrent]) {
    for t in torrents.iter_mut() {
        if t.title.is_empty() {
            t.title = t.title_processed.clone();
        }
        if t.date.trim().is_empty() {
            t.date = Local::now().format(DATE_FORMAT).to_string();
        }
        if t.details.is_empty() {
            t.details = t.magnet_link.clone();
        }
        if t.info_hash.is_empty() {
            if let Some(hash) = info_hash_from_magnet(&t.magnet_link) {
                t.info_hash = hash;
            }
        }
    }
}

/// Mais recentes primeiro; datas inválidas vão para o fim.
pub fn sort_by_date(torrents: &mut [Torrent]) {
    torrents.sort_by_cached_key(|t| std::cmp::Reverse(parse_date(&t.date)));
}

/// Remove repetidos pelo info_hash, mantendo a primeira ocorrência.
pub fn dedupe_by_info_hash(torrents: Vec<Torrent>) -> Vec<Torrent> {
    let mut seen = HashSet::new();
    torrents
        .into_iter()
        .filter(|t| {
            let hash = t.info_hash.trim().to_lowercase();
            hash.len() != 40 || seen.insert(hash)
        })
        .collect()
}

/// Descarta resultados sem título, magnet, hash ou link de detalhes (o Prowlarr rejeitaria).
pub fn drop_invalid(torrents: Vec<Torrent>, log_prefix: &str) -> Vec<Torrent> {
    let before = torrents.len();
    let valid: Vec<Torrent> = torrents
        .into_iter()
        .filter(|t| {
            let mut missing = Vec::new();
            if t.title.is_empty() && t.title_processed.is_empty() {
                missing.push("title");
            }
            if t.magnet_link.is_empty() {
                missing.push("magnet");
            }
            if t.info_hash.is_empty() {
                missing.push("info_hash");
            }
            if t.details.is_empty() {
                missing.push("details");
            }
            if !missing.is_empty() {
                let preview: String = t.title.chars().take(60).collect();
                tracing::warn!(
                    "{log_prefix} Removendo resultado inválido: {preview} | Faltam campos: {}",
                    missing.join(", ")
                );
            }
            missing.is_empty()
        })
        .collect();
    if valid.len() < before {
        tracing::warn!(
            "{log_prefix} {} resultados removidos na validação final. Antes: {before}, Depois: {}",
            before - valid.len(),
            valid.len()
        );
    }
    valid
}

fn parse_date(value: &str) -> Option<NaiveDateTime> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        // Como o Python: descarta o fuso sem converter
        return Some(dt.naive_local());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S") {
        return Some(dt);
    }
    let day = value.split('T').next().unwrap_or(value);
    NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
}

/// Extrai o hash de `xt=urn:btih:<40 hex>` de um magnet.
pub fn info_hash_from_magnet(magnet: &str) -> Option<String> {
    const MARKER: &str = "xt=urn:btih:";
    let lower = magnet.to_ascii_lowercase();
    let start = lower.find(MARKER)? + MARKER.len();
    let candidate = lower.get(start..start + 40)?;
    candidate
        .chars()
        .all(|c| c.is_ascii_hexdigit())
        .then(|| candidate.to_string())
}
