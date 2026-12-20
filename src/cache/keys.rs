//! Chaves do Redis. Precisam ser idênticas às do Python (`cache/store.py`) para que os dois
//! compartilhem o mesmo cache durante a migração.

use crate::http::urls::url_hash;

pub const CROSS_DATA_PATTERN: &str = "cross:torrent:*";

pub fn cross_data(info_hash: &str) -> String {
    format!("cross:torrent:{}", info_hash.to_lowercase())
}

pub fn metadata(info_hash: &str) -> String {
    format!("metadata:data:{}", info_hash.to_lowercase())
}

pub fn metadata_failure(info_hash: &str) -> String {
    format!("metadata:failure:{}", info_hash.to_lowercase())
}

pub fn metadata_failure_503(info_hash: &str) -> String {
    format!("metadata:failure503:{}", info_hash.to_lowercase())
}

pub fn tracker(info_hash: &str) -> String {
    format!("tracker:data:{}", info_hash.to_lowercase())
}

pub const TRACKER_LIST: &str = "tracker:list:";

pub fn imdb(info_hash: &str) -> String {
    format!("imdb:hash:{}", info_hash.to_lowercase())
}

/// Título base normalizado (minúsculo, espaços simples) → md5.
pub fn imdb_title(base_title: &str) -> String {
    let normalized = base_title.to_lowercase();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("imdb:title:{}", url_hash(&normalized))
}

pub fn release_title(info_hash: &str) -> String {
    format!("release:title:{}", info_hash.to_lowercase())
}

pub const CIRCUIT_METADATA: &str = "circuit:metadata";
pub const CIRCUIT_TRACKER: &str = "circuit:tracker";

pub fn flaresolverr_session(base_url: &str) -> String {
    format!("flaresolverr:session:{base_url}")
}

pub fn flaresolverr_created(base_url: &str) -> String {
    format!("flaresolverr:created:{base_url}")
}

pub fn flaresolverr_session_creation_failure(base_url: &str) -> String {
    format!("flaresolverr:session_creation_failure:{base_url}")
}

pub fn html_long(url: &str) -> String {
    format!("html:long:{}", url_hash(url))
}

pub fn html_short(url: &str) -> String {
    format!("html:short:{}", url_hash(url))
}

pub fn flaresolverr_failure(url: &str) -> String {
    format!("flaresolverr:failure:{}", url_hash(url))
}
