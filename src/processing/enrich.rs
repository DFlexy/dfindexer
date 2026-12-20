// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Enriquecimento dos resultados (porte de `core/torrent_enricher_async.py` e
//! `core/enrichment.py`): títulos completados pela metadata, filtro da busca, tamanho, data,
//! IMDb, seeds/leechers dos trackers e nome original do torrent.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Local;
use futures::stream::{self, StreamExt};

use super::builder::DATE_FORMAT;
use crate::cache::keys;
use crate::magnet;
use crate::models::Torrent;
use crate::parsing::audio::add_audio_tag_if_needed;
use crate::re;
use crate::remote::store::{CrossData, CrossValue, Metadata};
use crate::remote::{can_skip_metadata_fetch, Remote};
use crate::text::normalize::{format_bytes, remove_accents};
use crate::text::pyre::{char_len, strip_chars, sub};
use crate::text::query::check_query_match;
use crate::text::release_title::{
    create_standardized_title, is_metadata_more_complete, is_release_title_incomplete,
    looks_like_bludv_processed_release_name, magnet_original_needs_raw_name, prepare_release_title,
};

/// O que fazer no enriquecimento.
#[derive(Debug, Clone, Copy)]
pub struct EnrichOptions<'a> {
    pub skip_metadata: bool,
    pub skip_trackers: bool,
    /// Filtra pela busca (`QueryFilter`).
    pub query_filter: Option<&'a str>,
    /// Nome do site, para os logs.
    pub scraper_name: &'a str,
    /// `METADATA_MAX_CONCURRENT`.
    pub metadata_max_concurrent: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FilterStats {
    pub total: usize,
    pub filtered: usize,
    pub approved: usize,
}

/// Campos internos do Python (`_metadata`, `_metadata_fetched`).
#[derive(Default)]
struct State {
    metadata: Option<Arc<Metadata>>,
    fetched: bool,
}

type Item = (Torrent, State);

fn opt_str(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("")
}

fn hash_of(t: &Torrent) -> String {
    t.info_hash.trim().to_lowercase()
}

/// Título usado nos logs de metadata.
fn title_for_log(t: &Torrent) -> Option<String> {
    [
        t.title_processed.as_str(),
        t.original_title.as_str(),
        opt_str(&t.title_translated_processed),
        opt_str(&t.magnet_processed),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .map(str::to_string)
}

/// Enriquecimento completo. Devolve os torrents e, se houve filtro, as contagens.
pub async fn enrich(torrents: Vec<Torrent>, remote: &Remote, opts: EnrichOptions<'_>) -> (Vec<Torrent>, Option<FilterStats>) {
    if torrents.is_empty() {
        return (torrents, None);
    }
    let mut items: Vec<Item> = torrents.into_iter().map(|t| (t, State::default())).collect();

    if !opts.skip_metadata {
        ensure_titles_complete(&mut items, remote, &opts, false).await;
    }

    let mut stats = None;
    if let Some(query) = opts.query_filter {
        let total = items.len();
        items.retain(|(t, _)| query_matches(query, t));
        stats = Some(FilterStats { total, filtered: total - items.len(), approved: items.len() });
    }
    if items.is_empty() {
        return (Vec::new(), stats);
    }

    if !opts.skip_metadata {
        ensure_titles_complete(&mut items, remote, &opts, true).await;
        fetch_metadata_batch(&mut items, remote, &opts).await;
    }

    let cross = remote.store.cross_bulk(&items.iter().map(|(t, _)| hash_of(t)).collect::<Vec<_>>()).await;
    apply_size_fallback(&mut items, remote, opts.skip_metadata, &cross).await;
    apply_date_fallback(&mut items);
    apply_imdb_fallback(&mut items, remote).await;

    if !opts.skip_trackers && remote.tracker_scraping_enabled {
        attach_peers(&mut items, remote, &cross, opts.scraper_name).await;
    }
    if !opts.skip_metadata {
        resolve_display_names(&mut items, remote, &opts).await;
    }
    (items.into_iter().map(|(t, _)| t).collect(), stats)
}

/// Filtro da busca com o log de cada resultado (`QueryFilter`).
fn query_matches(query: &str, t: &Torrent) -> bool {
    let approved =
        check_query_match(query, &t.title_processed, &t.original_title, opt_str(&t.title_translated_processed));
    let preview = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let label = if approved { "Aprovado" } else { "Rejeitado" };
    tracing::debug!(
        "Resultado {label}: Query='{}' | Title='{}' | Original='{}' | Translated='{}'",
        preview(query, 50),
        preview(&t.title_processed, 60),
        preview(&t.original_title, 40),
        preview(opt_str(&t.title_translated_processed), 40)
    );
    approved
}

// ---------- títulos ----------

/// Completa o torrent com o cross-data salvo (`hydrate_torrent_from_cross_data`).
fn hydrate(t: &mut Torrent, cross: Option<&CrossData>) {
    let Some(cross) = cross else { return };
    if t.original_title.is_empty() {
        if let Some(v) = cross.get("title_original_html") {
            t.original_title = v.to_string();
        }
    }
    if opt_str(&t.title_translated_processed).is_empty() {
        if let Some(v) = cross.get("title_translated_html") {
            t.title_translated_processed = Some(v.to_string());
        }
    }
    if let Some(v) = cross.get("magnet_processed") {
        t.magnet_processed = Some(v.to_string());
    }
    if opt_str(&t.magnet_original).trim().is_empty() {
        let candidate = cross.get("metadata_name").or_else(|| cross.get("magnet_original")).map(str::trim);
        if let Some(candidate) = candidate.filter(|c| !c.is_empty() && *c != "N/A") {
            if !looks_like_bludv_processed_release_name(candidate) {
                t.magnet_original = Some(candidate.to_string());
            }
        }
    }
}

/// `resolve_magnet_original_for_torrent`. Devolve `true` se trocou o nome.
async fn resolve_magnet_original(t: &mut Torrent, state: &State, remote: &Remote, fetch_remote: bool) -> bool {
    let hash = hash_of(t);
    let current = opt_str(&t.magnet_original).trim().to_string();
    let processed = opt_str(&t.magnet_processed).trim().to_string();

    if let Some(name) = state.metadata.as_ref().and_then(|m| m.name()).map(str::trim) {
        if !name.is_empty() && !magnet_original_needs_raw_name(name, &processed) {
            t.magnet_original = Some(name.to_string());
            return true;
        }
    }
    if !current.is_empty() && !magnet_original_needs_raw_name(&current, &processed) {
        return false;
    }
    if hash.len() == 40 && fetch_remote {
        if let Some(raw) = remote.raw_torrent_name(&hash).await {
            t.magnet_original = Some(raw);
            return true;
        }
    }
    false
}

/// `torrent_needs_metadata_title_upgrade`.
fn needs_title_upgrade(t: &Torrent, state: &State) -> bool {
    if state.fetched || t.info_hash.is_empty() {
        return false;
    }
    let title = t.title_processed.trim();
    let magnet =
        if opt_str(&t.magnet_original).is_empty() { opt_str(&t.magnet_processed) } else { opt_str(&t.magnet_original) }
            .trim();
    if char_len(title) < 10 {
        return true;
    }
    is_release_title_incomplete(title) || is_release_title_incomplete(magnet)
}

/// `upgrade_torrent_title_from_metadata`: refaz o título com o nome da metadata, se ele for
/// mais completo que o atual.
fn upgrade_title_from_metadata(t: &mut Torrent, metadata: &Metadata) -> bool {
    let name = metadata.name().unwrap_or("").trim().to_string();
    if char_len(&name) < 3 {
        return false;
    }
    let current = [t.title_processed.as_str(), opt_str(&t.magnet_original), opt_str(&t.magnet_processed)]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("");
    if !is_metadata_more_complete(&name, current) {
        return false;
    }
    let year = t.year.clone();
    let original = t.original_title.clone();
    let translated = opt_str(&t.title_translated_processed).to_string();
    let magnet_original = if opt_str(&t.magnet_original).is_empty() { name.clone() } else { opt_str(&t.magnet_original).to_string() };
    let base = if !original.is_empty() { original.clone() } else { translated.clone() };

    let release = prepare_release_title(&name, &base, &year, false, None);
    let standardized = create_standardized_title(
        &base,
        &year,
        &release,
        (!translated.is_empty()).then_some(translated.as_str()),
        Some(&magnet_original),
    );
    t.title_processed = add_audio_tag_if_needed(&standardized, &release, None, None, None);
    let needs_raw = magnet_original_needs_raw_name(opt_str(&t.magnet_original), &release);
    t.magnet_processed = Some(release);
    if needs_raw || opt_str(&t.magnet_original).trim().is_empty() {
        t.magnet_original = Some(name);
    }
    true
}

fn apply_metadata(t: &mut Torrent, state: &mut State, metadata: Arc<Metadata>) {
    upgrade_title_from_metadata(t, &metadata);
    if let Some(name) = metadata.name() {
        t.magnet_original = Some(name.trim().to_string());
    }
    state.metadata = Some(metadata);
    state.fetched = true;
}

/// `_ensure_titles_complete`: cross-data, nome original e título pela metadata.
async fn ensure_titles_complete(items: &mut [Item], remote: &Remote, opts: &EnrichOptions<'_>, fetch_remote: bool) {
    let cross = remote.store.cross_bulk(&items.iter().map(|(t, _)| hash_of(t)).collect::<Vec<_>>()).await;
    let mut to_upgrade = Vec::new();
    for (i, (t, state)) in items.iter_mut().enumerate() {
        let hash = hash_of(t);
        hydrate(t, cross.get(&hash));
        if !hash.is_empty() {
            resolve_magnet_original(t, state, remote, fetch_remote).await;
        }
        if hash.len() != 40 || !needs_title_upgrade(t, state) {
            continue;
        }
        match remote.metadata.cached(&hash).await.filter(|m| m.name().is_some()) {
            Some(cached) => apply_metadata(t, state, cached),
            None if fetch_remote => to_upgrade.push((i, hash, title_for_log(t))),
            None => {}
        }
    }
    if to_upgrade.is_empty() {
        return;
    }
    let limit = (opts.metadata_max_concurrent / 4).clamp(4, 24);
    let results: Vec<(usize, Option<Arc<Metadata>>)> = stream::iter(to_upgrade)
        .map(|(i, hash, title)| async move {
            (i, remote.metadata.fetch(&hash, Some(opts.scraper_name), title.as_deref()).await)
        })
        .buffered(limit)
        .collect()
        .await;
    for (i, metadata) in results {
        if let Some(metadata) = metadata.filter(|m| m.name().is_some()) {
            let (t, state) = &mut items[i];
            apply_metadata(t, state, metadata);
        }
    }
}

/// `_fetch_metadata_batch`: metadata dos torrents que ainda não têm.
async fn fetch_metadata_batch(items: &mut [Item], remote: &Remote, opts: &EnrichOptions<'_>) {
    let indexes: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, (t, state))| {
            !t.magnet_link.is_empty()
                && (!state.fetched
                    || magnet_original_needs_raw_name(opt_str(&t.magnet_original), opt_str(&t.magnet_processed)))
        })
        .map(|(i, _)| i)
        .collect();
    if indexes.is_empty() {
        return;
    }
    let cross = remote.store.cross_bulk(&indexes.iter().map(|&i| hash_of(&items[i].0)).collect::<Vec<_>>()).await;

    let jobs: Vec<(usize, String, bool, Option<String>)> = indexes
        .into_iter()
        .map(|i| {
            let t = &items[i].0;
            let hash = if t.info_hash.is_empty() {
                magnet::parse(&t.magnet_link).map(|m| m.info_hash).unwrap_or_default()
            } else {
                t.info_hash.clone()
            };
            let skip = can_skip_metadata_fetch(
                opt_str(&t.magnet_original),
                opt_str(&t.magnet_processed),
                cross.get(&hash.to_lowercase()),
            );
            (i, hash, skip, title_for_log(t))
        })
        .collect();

    let limit = (opts.metadata_max_concurrent / 4).clamp(4, 32);
    let results: Vec<(usize, Option<Arc<Metadata>>)> = stream::iter(jobs)
        .map(|(i, hash, skip, title)| async move {
            if hash.is_empty() || skip {
                return (i, None);
            }
            if let Some(cached) = remote.metadata.cached(&hash).await {
                return (i, Some(cached));
            }
            (i, remote.metadata.fetch(&hash, Some(opts.scraper_name), title.as_deref()).await)
        })
        .buffered(limit)
        .collect()
        .await;

    for (i, metadata) in results {
        let Some(metadata) = metadata else { continue };
        let (t, state) = &mut items[i];
        apply_metadata(t, state, Arc::clone(&metadata));
        let hash = hash_of(t);
        remote.save_metadata_name_to_cross_data(&hash, &metadata).await;
    }
}

/// `_resolve_magnet_display_names`: garante o nome original do torrent em `magnet_original`.
async fn resolve_display_names(items: &mut [Item], remote: &Remote, opts: &EnrichOptions<'_>) {
    let mut still_need = Vec::new();
    for (i, (t, state)) in items.iter_mut().enumerate() {
        let current = opt_str(&t.magnet_original).trim().to_string();
        let processed = opt_str(&t.magnet_processed).trim().to_string();
        if !magnet_original_needs_raw_name(&current, &processed) {
            continue;
        }
        if resolve_magnet_original(t, state, remote, true).await {
            continue;
        }
        if !t.magnet_link.is_empty() && !state.fetched {
            still_need.push((i, hash_of(t), title_for_log(t)));
        } else if let Some(name) = state.metadata.as_ref().and_then(|m| m.name()) {
            t.magnet_original = Some(name.trim().to_string());
        }
    }
    if still_need.is_empty() {
        return;
    }
    let limit = still_need.len().clamp(4, 16);
    let results: Vec<(usize, Option<Arc<Metadata>>)> = stream::iter(still_need)
        .map(|(i, hash, title)| async move {
            if hash.is_empty() {
                return (i, None);
            }
            (i, remote.metadata.fetch(&hash, Some(opts.scraper_name), title.as_deref()).await)
        })
        .buffered(limit)
        .collect()
        .await;
    for (i, metadata) in results {
        let Some(metadata) = metadata.filter(|m| m.name().is_some()) else { continue };
        let (t, state) = &mut items[i];
        t.magnet_original = metadata.name().map(|n| n.trim().to_string());
        state.metadata = Some(Arc::clone(&metadata));
        state.fetched = true;
        let hash = hash_of(t);
        remote.save_metadata_name_to_cross_data(&hash, &metadata).await;
    }
}

// ---------- tamanho, data e IMDb ----------

/// Tamanho: cross-data; senão metadata; senão parâmetro `xl` do magnet; senão o da página.
async fn apply_size_fallback(items: &mut [Item], remote: &Remote, skip_metadata: bool, cross: &HashMap<String, CrossData>) {
    for (t, state) in items.iter_mut() {
        if t.magnet_link.is_empty() {
            continue;
        }
        let html_size = std::mem::take(&mut t.size);
        let hash = hash_of(t);
        if let Some(size) = cross.get(&hash).and_then(|c| c.get("size")).map(str::trim).filter(|s| !s.is_empty()) {
            t.size = size.to_string();
            continue;
        }

        let from_metadata = (!skip_metadata)
            .then(|| state.metadata.as_ref().and_then(|m| m.size))
            .flatten()
            .map(format_bytes);
        let from_xl = || {
            magnet::parse(&t.magnet_link)
                .ok()
                .and_then(|m| m.params.into_iter().find(|(k, _)| k == "xl").map(|(_, v)| v))
                .filter(|xl| !xl.is_empty())
                .and_then(|xl| xl.trim().parse::<i64>().ok())
                .map(format_bytes)
        };
        let size = from_metadata
            .filter(|s| !s.is_empty())
            .or_else(|| from_xl().filter(|s| !s.is_empty()))
            .or_else(|| (!html_size.is_empty()).then_some(html_size));
        if let Some(size) = size {
            if hash.len() == 40 {
                remote.store.cross_save(&hash, &[("size", CrossValue::text(&size))]).await;
            }
            t.size = size;
        }
    }
}

/// Sem data: usa a hora atual (local, como o Python).
fn apply_date_fallback(items: &mut [Item]) {
    for (t, _) in items.iter_mut() {
        if t.date.is_empty() {
            t.date = Local::now().format(DATE_FORMAT).to_string();
        }
    }
}

fn is_valid_imdb(value: &str) -> bool {
    value.strip_prefix("tt").is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

/// Título "base" para achar o IMDb de outros torrents do mesmo título (`extract_base_title_for_imdb`).
pub fn extract_base_title_for_imdb(title: &str) -> Option<String> {
    if title.is_empty() {
        return None;
    }
    let mut t = sub(re!(r"(?i)\s*\[Brazilian\]\s*"), title, "");
    t = sub(re!(r"(?i)\s*\[Eng\]\s*"), &t, "");
    t = sub(re!(r"(?i)\s*\[br-dub\]\s*"), &t, "");
    for pattern in [
        re!(r"(?i)\.WEB-DL\.?"),
        re!(r"(?i)\.WEBRip\.?"),
        re!(r"(?i)\.BluRay\.?"),
        re!(r"(?i)\.DVDRip\.?"),
        re!(r"(?i)\.HDRip\.?"),
        re!(r"(?i)\.HDTV\.?"),
        re!(r"(?i)\.BDRip\.?"),
        re!(r"(?i)\.BRRip\.?"),
        re!(r"(?i)\.1080p\.?"),
        re!(r"(?i)\.720p\.?"),
        re!(r"(?i)\.2160p\.?"),
        re!(r"(?i)\.4K\.?"),
        re!(r"(?i)\.HD\.?"),
        re!(r"(?i)\.FHD\.?"),
        re!(r"(?i)\.UHD\.?"),
        re!(r"(?i)\.SD\.?"),
        re!(r"(?i)\.HDR\.?"),
        re!(r"(?i)\.x264\.?"),
        re!(r"(?i)\.x265\.?"),
        re!(r"(?i)\.HEVC\.?"),
        re!(r"(?i)\.AVC\.?"),
        re!(r"(?i)\.DUAL\.?"),
        re!(r"(?i)\.DUBLADO\.?"),
        re!(r"(?i)\.NACIONAL\.?"),
        re!(r"(?i)\.LEGENDADO\.?"),
        re!(r"(?i)\.LEGENDA\.?"),
    ] {
        t = sub(pattern, &t, ".");
    }
    t = sub(re!(r"\.{2,}"), &t, ".");
    t = strip_chars(&t, " .").to_string();
    t = remove_accents(&t).to_lowercase().trim().to_string();
    t = sub(re!(r"\.+$"), &t, "");
    t = sub(re!(r"\.+"), &t, ".");
    t = sub(re!(r"\s+"), &t, " ").trim().replace(' ', ".");
    t = sub(re!(r"\.{2,}"), &t, ".");
    let t = t.trim_matches('.').to_string();
    (char_len(&t) >= 3).then_some(t)
}

/// IMDb por hash ou por título salvo no Redis; senão o da metadata (`apply_imdb_fallback`).
async fn apply_imdb_fallback(items: &mut [Item], remote: &Remote) {
    if remote.store.redis.connection().await.is_none() {
        return;
    }
    for (t, state) in items.iter_mut() {
        let imdb = t.imdb.trim().to_string();
        let hash = hash_of(t);
        let base = extract_base_title_for_imdb(&t.title_processed);
        let save = |imdb: String| {
            let hash = hash.clone();
            let base = base.clone();
            async move {
                if hash.len() == 40 {
                    remote.store.imdb_set(&keys::imdb(&hash), &imdb).await;
                }
                if let Some(base) = base {
                    remote.store.imdb_set(&keys::imdb_title(&base), &imdb).await;
                }
            }
        };

        if is_valid_imdb(&imdb) {
            save(imdb).await;
            continue;
        }
        if hash.len() == 40 {
            if let Some(cached) = remote.store.imdb_get(&keys::imdb(&hash)).await.filter(|v| is_valid_imdb(v)) {
                t.imdb = cached;
                continue;
            }
        }
        if let Some(base) = &base {
            if let Some(cached) = remote.store.imdb_get(&keys::imdb_title(base)).await.filter(|v| is_valid_imdb(v)) {
                t.imdb = cached;
                continue;
            }
        }
        if let Some(from_metadata) = state.metadata.as_ref().and_then(|m| m.imdb.clone()).filter(|v| is_valid_imdb(v)) {
            t.imdb = from_metadata.clone();
            save(from_metadata).await;
        }
    }
}

// ---------- trackers ----------

fn tracker_log_id(t: &Torrent, scraper_name: &str, hash: &str) -> String {
    let mut parts = Vec::new();
    if !scraper_name.is_empty() {
        parts.push(format!("[{scraper_name}]"));
    }
    if !t.title_processed.is_empty() {
        parts.push(t.title_processed.chars().take(120).collect());
    }
    parts.push(format!("(hash: {hash})"));
    parts.join(" ")
}

/// `_attach_peers`: seeds/leechers do cross-data ou dos trackers.
async fn attach_peers(items: &mut [Item], remote: &Remote, cross: &HashMap<String, CrossData>, scraper_name: &str) {
    let mut wanted: Vec<(String, Vec<String>)> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    let mut log_ids: HashMap<String, String> = HashMap::new();

    for (t, _) in items.iter_mut() {
        let hash = hash_of(t);
        if hash.len() != 40 || t.seed_count > 0 || t.leech_count > 0 {
            continue;
        }
        let log_id = tracker_log_id(t, scraper_name, &hash);
        if let Some(c) = cross.get(&hash) {
            if let (Some(seed), Some(leech)) = (c.tracker("tracker_seed"), c.tracker("tracker_leech")) {
                t.seed_count = seed;
                t.leech_count = leech;
                tracing::debug!("[Tracker] Buscando: {log_id} → (S:{seed} L:{leech}) cache");
                continue;
            }
        }
        let trackers =
            if t.trackers.is_empty() { magnet::extract_trackers_from_magnet(&t.magnet_link) } else { t.trackers.clone() };
        if trackers.is_empty() {
            continue;
        }
        let mut unique: Vec<String> = Vec::new();
        for tracker in trackers {
            if !unique.contains(&tracker) {
                unique.push(tracker);
            }
        }
        let idx = *position.entry(hash.clone()).or_insert_with(|| {
            wanted.push((hash.clone(), Vec::new()));
            wanted.len() - 1
        });
        wanted[idx].1.extend(unique);
        log_ids.insert(hash, log_id);
    }
    if wanted.is_empty() {
        return;
    }

    let peers = remote.trackers.peers_bulk(wanted).await;
    for (t, _) in items.iter_mut() {
        let hash = hash_of(t);
        if hash.len() != 40 {
            continue;
        }
        let Some(p) = peers.get(&hash).copied() else {
            if let Some(log_id) = log_ids.get(&hash) {
                tracing::debug!("[Tracker] Buscando: {log_id} → Não encontrado");
            }
            continue;
        };
        t.leech_count = p.leech;
        t.seed_count = p.seed;
        if remote.store.peers_get(&hash).await.is_none() {
            remote.store.peers_set(&hash, p).await;
        }
        remote
            .store
            .cross_save(
                &hash,
                &[("tracker_seed", CrossValue::Int(p.seed as i64)), ("tracker_leech", CrossValue::Int(p.leech as i64))],
            )
            .await;
        tracing::debug!("[Tracker] Buscando: {} → (S:{} L:{}) Salvo", tracker_log_id(t, scraper_name, &hash), p.seed, p.leech);
    }
}
