// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! DF Indexer: indexador de torrents brasileiros para Prowlarr/Sonarr/Radarr.

pub mod api;
pub mod cache;
pub mod config;
pub mod http;
pub mod logging;
pub mod magnet;
pub mod models;
pub mod parsing;
pub mod processing;
pub mod remote;
pub mod scrapers;
pub mod service;
pub mod state;
pub mod text;
