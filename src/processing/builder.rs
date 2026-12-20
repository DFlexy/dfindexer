// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Montagem de um torrent a partir do magnet e dos dados da página
//! (porte de `core/torrent_builder.py`).

use chrono::NaiveDateTime;

use crate::magnet::{self, Magnet};
use crate::models::Torrent;
use crate::parsing::audio::{add_audio_tag_if_needed, determine_legend_presence};
use crate::remote::store::CrossValue;
use crate::remote::Remote;
use crate::text::pyre::char_len;
use crate::text::release_title::{
    create_standardized_title, looks_like_bludv_processed_release_name, magnet_original_needs_raw_name,
    prepare_release_title, RemoteHints,
};

pub const DATE_FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";

/// Qual título da página usar quando o magnet não tem nome (`fallback_title_priority`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FallbackTitle {
    /// Título da página, depois o original.
    #[default]
    Page,
    /// Original se houver, senão o da página.
    OriginalThenPage,
}

/// Dados de um magnet encontrados na página de detalhes.
#[derive(Debug, Clone, Default)]
pub struct MagnetInput<'a> {
    pub magnet_link: &'a str,
    pub size: &'a str,
    pub page_title: &'a str,
    pub original_title: &'a str,
    pub title_translated: &'a str,
    pub year: &'a str,
    pub imdb: &'a str,
    pub audio_info: &'a str,
    pub audio_html: &'a str,
    /// Link da página de detalhes.
    pub details: &'a str,
    pub date: Option<NaiveDateTime>,
    pub legend_info: Option<&'a str>,
    pub fallback: FallbackTitle,
}

/// Títulos e IMDb da página, que o cross-data pode completar.
struct PageFields {
    original_title: String,
    title_translated: String,
    imdb: String,
}

fn parse_magnet(input: &MagnetInput) -> Option<Magnet> {
    match magnet::parse(input.magnet_link) {
        Ok(m) => Some(m),
        Err(e) => {
            let link: String = input.magnet_link.chars().take(80).collect();
            let message: String = e.to_string().split('\n').next().unwrap_or("").chars().take(100).collect();
            tracing::error!("Magnet parse error: ValueError: {message} (link: {link})");
            None
        }
    }
}

/// Título padronizado, tags e campos finais.
fn assemble(input: &MagnetInput, parsed: &Magnet, fields: &PageFields, hints: Option<&RemoteHints>) -> Torrent {
    let magnet_original = parsed.display_name.as_str();
    let missing_dn = char_len(magnet_original.trim()) < 3;
    let original_title = fields.original_title.as_str();
    let title_translated = fields.title_translated.as_str();

    let fallback_title = match input.fallback {
        FallbackTitle::OriginalThenPage => {
            if original_title.is_empty() {
                input.page_title
            } else {
                original_title
            }
        }
        FallbackTitle::Page => {
            if input.page_title.is_empty() {
                original_title
            } else {
                input.page_title
            }
        }
    };

    let release_title = prepare_release_title(magnet_original, fallback_title, input.year, missing_dn, hints);
    let translated = (!title_translated.is_empty()).then_some(title_translated);
    let standardized =
        create_standardized_title(original_title, input.year, &release_title, translated, Some(magnet_original));
    let final_title =
        add_audio_tag_if_needed(&standardized, &release_title, hints, Some(input.audio_info), Some(input.audio_html));
    let has_legenda = determine_legend_presence(input.legend_info, Some(input.audio_html), &release_title, hints);

    let mut display_name = magnet_original.trim().to_string();
    if magnet_original_needs_raw_name(&display_name, &release_title) {
        display_name.clear();
    }

    let displayed_original = if original_title.is_empty() { input.page_title } else { original_title };

    let non_empty = |s: &str| (!s.is_empty()).then(|| s.to_string());
    Torrent {
        title: String::new(),
        title_processed: final_title,
        original_title: displayed_original.to_string(),
        title_translated_processed: translated.map(str::to_string),
        details: input.details.to_string(),
        year: input.year.to_string(),
        imdb: fields.imdb.clone(),
        audio: Vec::new(),
        magnet_link: input.magnet_link.to_string(),
        date: input.date.map(|d| d.format(DATE_FORMAT).to_string()).unwrap_or_default(),
        info_hash: parsed.info_hash.clone(),
        trackers: magnet::process_trackers(&parsed.trackers),
        size: input.size.to_string(),
        leech_count: 0,
        seed_count: 0,
        magnet_original: non_empty(&display_name),
        magnet_processed: non_empty(&release_title),
        similarity: 1.0,
        legend: input.legend_info.and_then(non_empty),
        has_legenda,
    }
}

/// Origem da tag de áudio, guardada no cross-data (`_audio_tag_origin`).
fn audio_tag_origin(audio_info: &str, magnet_original: &str, missing_dn: bool) -> Option<&'static str> {
    if !audio_info.is_empty() {
        return Some("HTML da página (detect_audio_from_html)");
    }
    let lower = magnet_original.to_lowercase();
    if !magnet_original.is_empty() && (lower.contains("dual") || lower.contains("dublado") || lower.contains("legendado"))
    {
        return Some("magnet_processed");
    }
    missing_dn.then_some("metadata (iTorrents.org) - usado durante processamento")
}

/// Monta o torrent usando cross-data, release title salvo e metadata do iTorrents, e grava o
/// resultado no cross-data (`build_torrent_from_magnet` com `skip_metadata=False`).
pub async fn build_torrent_remote(input: &MagnetInput<'_>, remote: &Remote) -> Option<Torrent> {
    let parsed = parse_magnet(input)?;
    let hash = parsed.info_hash.clone();

    let mut fields = PageFields {
        original_title: input.original_title.to_string(),
        title_translated: input.title_translated.to_string(),
        imdb: input.imdb.to_string(),
    };
    if let Some(cross) = remote.store.cross_get(&hash).await {
        let fill = |field: &mut String, key: &str| {
            if field.is_empty() {
                if let Some(v) = cross.get(key) {
                    *field = v.to_string();
                }
            }
        };
        fill(&mut fields.original_title, "title_original_html");
        fill(&mut fields.title_translated, "title_translated_html");
        fill(&mut fields.imdb, "imdb");
    }

    let magnet_original = parsed.display_name.as_str();
    let missing_dn = char_len(magnet_original.trim()) < 3;
    if !missing_dn && !looks_like_bludv_processed_release_name(magnet_original) {
        remote.store.release_title_save(&hash, magnet_original).await;
    }

    // Mesma ordem do Python: nome da metadata (só sem `dn`), metadata do iTorrents e por
    // último o cross-data, que a etapa anterior pode ter atualizado.
    let metadata_name = if missing_dn { remote.metadata_name(&hash).await } else { None };
    let fetched = remote.metadata.fetch(&hash, None, None).await;
    let cross_processed = remote
        .store
        .cross_get(&hash)
        .await
        .and_then(|c| c.get("magnet_processed").map(str::to_string));
    let hints = RemoteHints {
        metadata_name,
        fetched_name: fetched.as_ref().and_then(|m| m.name()).map(str::to_string),
        cross_magnet_processed: cross_processed,
    };

    let mut torrent = assemble(input, &parsed, &fields, Some(&hints));
    if torrent.magnet_original.is_none() {
        if let Some(raw) = remote.raw_torrent_name(&hash).await {
            torrent.magnet_original = Some(raw.trim().to_string()).filter(|r| !r.is_empty());
        }
    }

    let display_name = torrent.magnet_original.clone();
    let mut cross = vec![
        ("title_original_html", CrossValue::text(&fields.original_title)),
        ("magnet_processed", CrossValue::opt(torrent.magnet_processed.as_deref())),
        ("magnet_original", CrossValue::opt(display_name.as_deref())),
        ("title_translated_html", CrossValue::text(&fields.title_translated)),
        ("imdb", CrossValue::text(&fields.imdb)),
        ("missing_dn", CrossValue::Bool(missing_dn)),
        ("origem_audio_tag", CrossValue::opt(audio_tag_origin(input.audio_info, magnet_original, missing_dn))),
        ("size", CrossValue::opt(Some(input.size).filter(|s| !s.trim().is_empty()))),
        ("has_legenda", CrossValue::Bool(torrent.has_legenda)),
        ("legend", CrossValue::opt(input.legend_info)),
    ];
    if missing_dn {
        if let Some(name) = display_name.as_deref() {
            cross.push(("metadata_name", CrossValue::text(name)));
        }
    }
    remote.store.cross_save(&hash, &cross).await;
    Some(torrent)
}
