//! Formato JSON consumido pelo Prowlarr (ver docker/prowlarr.yml).

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Torrent {
    pub title: String,
    pub title_processed: String,
    pub original_title: String,
    pub title_translated_processed: Option<String>,
    pub details: String,
    pub year: String,
    pub imdb: String,
    pub audio: Vec<String>,
    pub magnet_link: String,
    pub date: String,
    pub info_hash: String,
    pub trackers: Vec<String>,
    pub size: String,
    pub leech_count: u64,
    pub seed_count: u64,
    pub magnet_original: Option<String>,
    pub magnet_processed: Option<String>,
    pub similarity: f64,
    pub legend: Option<String>,
    pub has_legenda: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct IndexerResponse {
    pub results: Vec<Torrent>,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teste: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IndexerResponse {
    pub fn with_results(results: Vec<Torrent>) -> Self {
        Self {
            count: results.len(),
            results,
            ..Default::default()
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            error: Some(message.into()),
            ..Default::default()
        }
    }
}
