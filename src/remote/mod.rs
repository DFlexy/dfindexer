// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Dados que vêm de fora da página do site: metadata do iTorrents, cross-data e release
//! title salvos no Redis, e seeds/leechers dos trackers.

pub mod bencode;
pub mod metadata;
mod socks_udp;
pub mod store;
pub mod tracker;

use std::sync::Arc;

use crate::cache::store::RedisStore;
use crate::config::Config;
use crate::text::pyre::char_len;
use crate::text::release_title::{
    is_metadata_more_complete, looks_like_bludv_processed_release_name, magnet_original_needs_raw_name,
    normalize_metadata_name,
};
use metadata::MetadataService;
use store::{CrossData, CrossValue, Metadata, RemoteStore};
use tracker::TrackerService;

pub struct Remote {
    pub store: Arc<RemoteStore>,
    pub metadata: MetadataService,
    pub trackers: TrackerService,
    pub tracker_scraping_enabled: bool,
}

impl Remote {
    pub fn new(config: &Config, redis: RedisStore, proxy: Option<&str>) -> anyhow::Result<Self> {
        let store = Arc::new(RemoteStore::new(config, redis));
        Ok(Self {
            metadata: MetadataService::new(config, proxy, Arc::clone(&store))?,
            trackers: TrackerService::new(config, Arc::clone(&store))?,
            store,
            tracker_scraping_enabled: config.tracker_scraping_enabled,
        })
    }

    /// `get_metadata_name`: release title salvo, cross-data, metadata em cache e por último o iTorrents.
    pub async fn metadata_name(&self, info_hash: &str) -> Option<String> {
        if let Some(title) = self.store.release_title_get(info_hash).await {
            return Some(title);
        }
        let mut cross_processed: Option<String> = None;
        if let Some(cross) = self.store.cross_get(info_hash).await {
            if let Some(name) = cross.get("metadata_name").map(str::trim).filter(|n| valid_name(n)) {
                return Some(name.to_string());
            }
            cross_processed = cross.get("magnet_processed").map(str::trim).filter(|n| valid_name(n)).map(str::to_string);
        }
        if let Some(cached) = self.metadata.cached(info_hash).await {
            if let Some(name) = cached.name().map(str::trim).filter(|n| char_len(n) >= 3) {
                match &cross_processed {
                    Some(processed) if !is_metadata_more_complete(name, processed) => return Some(processed.clone()),
                    _ => {
                        self.save_metadata_name(info_hash, name, false).await;
                        return Some(name.to_string());
                    }
                }
            }
        }
        if cross_processed.is_some() {
            return cross_processed;
        }
        let fetched = self.metadata.fetch(info_hash, None, None).await?;
        fetched.name().map(str::trim).filter(|n| char_len(n) >= 3).map(str::to_string)
    }

    /// `get_raw_torrent_name`: nome original do torrent (cross-data, cache ou iTorrents).
    pub async fn raw_torrent_name(&self, info_hash: &str) -> Option<String> {
        if info_hash.len() != 40 {
            return None;
        }
        if let Some(cross) = self.store.cross_get(info_hash).await {
            for key in ["metadata_name", "magnet_original"] {
                if let Some(name) = cross.get(key).map(str::trim) {
                    if valid_name(name) && !looks_like_bludv_processed_release_name(name) {
                        return Some(name.to_string());
                    }
                }
            }
        }
        if let Some(cached) = self.metadata.cached(info_hash).await {
            if let Some(name) = cached.name().map(str::trim) {
                if char_len(name) >= 3 && !looks_like_bludv_processed_release_name(name) {
                    return Some(name.to_string());
                }
            }
        }
        let fetched = self.metadata.fetch(info_hash, None, None).await?;
        let name = fetched.name()?.trim();
        if char_len(name) < 3 {
            return None;
        }
        self.store
            .cross_save(
                info_hash,
                &[("metadata_name", CrossValue::text(name)), ("magnet_original", CrossValue::text(name))],
            )
            .await;
        Some(name.to_string())
    }

    /// Grava o nome da metadata no cross-data. `with_original`: também como `magnet_original`.
    async fn save_metadata_name(&self, info_hash: &str, name: &str, with_original: bool) {
        let normalized = normalize_metadata_name(name);
        let mut fields = vec![("metadata_name", CrossValue::text(name))];
        if with_original {
            fields.push(("magnet_original", CrossValue::text(name)));
        }
        fields.push(("magnet_processed", CrossValue::text(&normalized)));
        self.store.cross_save(info_hash, &fields).await;
    }

    /// `save_metadata_name_to_cross_data`.
    pub async fn save_metadata_name_to_cross_data(&self, info_hash: &str, metadata: &Metadata) {
        let hash = info_hash.to_lowercase();
        if hash.len() != 40 {
            return;
        }
        let Some(name) = metadata.name().map(str::trim).filter(|n| char_len(n) >= 3) else {
            return;
        };
        let cross_processed = self
            .store
            .cross_get(&hash)
            .await
            .and_then(|c| c.get("magnet_processed").map(|v| v.trim().to_string()))
            .filter(|v| !v.is_empty());
        let save = match &cross_processed {
            None => true,
            Some(processed) => !is_metadata_more_complete(name, processed),
        };
        if save {
            self.save_metadata_name(&hash, name, true).await;
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "N/A" && char_len(name) >= 3
}

/// `can_skip_metadata_fetch`: o cross-data já tem tudo o que a metadata traria.
pub fn can_skip_metadata_fetch(magnet_original: &str, magnet_processed: &str, cross: Option<&CrossData>) -> bool {
    let Some(cross) = cross else {
        return false;
    };
    if cross.get("magnet_processed").is_none() || cross.get("size").is_none() {
        return false;
    }
    let meta_name = cross.get("metadata_name").unwrap_or("").trim();
    if !meta_name.is_empty() && !magnet_original_needs_raw_name(meta_name, "") {
        return true;
    }
    let mo = if magnet_original.is_empty() { cross.get("magnet_original").unwrap_or("") } else { magnet_original }.trim();
    let mp =
        if magnet_processed.is_empty() { cross.get("magnet_processed").unwrap_or("") } else { magnet_processed }.trim();
    !mo.is_empty() && !magnet_original_needs_raw_name(mo, mp)
}
