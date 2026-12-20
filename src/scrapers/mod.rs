//! Registro dos sites. Cada site implementa o trait [`Scraper`] no seu próprio arquivo.

pub mod base;
mod comand;
pub mod pipeline;
mod rede;
mod starck;
mod tfilme;

use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;

use crate::http::fetcher::Fetcher;
use crate::http::HttpContext;
use crate::models::Torrent;

#[derive(Debug, Serialize)]
pub struct ScraperInfo {
    #[serde(rename = "type")]
    pub id: &'static str,
    pub display_name: &'static str,
    pub default_url: &'static str,
    /// Sites atrás do Cloudflare que precisam do FlareSolverr.
    pub use_flaresolverr_default: bool,
}

/// Opções de uma busca, repassadas para o scraper.
#[derive(Debug, Clone, Copy)]
pub struct ScraperOptions {
    pub use_flaresolverr: bool,
}

/// O que um scraper recebe ao ser criado para uma busca.
pub struct ScraperContext {
    pub fetcher: Fetcher,
    pub http: Arc<HttpContext>,
}

impl ScraperContext {
    pub fn max_workers(&self) -> usize {
        self.http.config.scraper_max_workers
    }

    pub fn sequential(&self) -> bool {
        self.fetcher.uses_flaresolverr()
    }
}

#[async_trait]
pub trait Scraper: Send + Sync {
    fn info(&self) -> &'static ScraperInfo;

    /// Busca por texto. Devolve os torrents já montados (título padronizado, magnet, hash...).
    async fn search(&self, query: &str) -> anyhow::Result<Vec<Torrent>>;

    /// Página de lançamentos recentes (busca vazia / teste do Prowlarr).
    /// `is_test`: listagem de teste, sem cache de HTML.
    async fn get_page(&self, page: &str, max_items: Option<usize>, is_test: bool) -> anyhow::Result<Vec<Torrent>>;
}

/// Ordem alfabética, como no Python.
pub fn all() -> [&'static ScraperInfo; 4] {
    [&comand::INFO, &rede::INFO, &starck::INFO, &tfilme::INFO]
}

pub async fn create(id: &str, http: &Arc<HttpContext>, options: ScraperOptions) -> Option<Box<dyn Scraper>> {
    let info = all().into_iter().find(|i| i.id == id)?;
    let fetcher = Fetcher::new(Arc::clone(http), info.default_url, info.display_name, options.use_flaresolverr).await;
    let ctx = ScraperContext { fetcher, http: Arc::clone(http) };
    let scraper: Box<dyn Scraper> = match id {
        "comand" => comand::create(ctx),
        "rede" => rede::create(ctx),
        "starck" => starck::create(ctx),
        "tfilme" => tfilme::create(ctx),
        _ => return None,
    };
    Some(scraper)
}

pub fn normalize_id(raw: &str) -> String {
    raw.trim().to_lowercase().replace('-', "_")
}

/// IDs numéricos antigos do Prowlarr. `None` = scraper removido.
const LEGACY_IDS: [(&str, Option<&str>); 8] = [
    ("1", Some("starck")),
    ("2", Some("rede")),
    ("3", None),
    ("4", Some("tfilme")),
    ("5", None),
    ("6", Some("comand")),
    ("7", None),
    ("8", None),
];

pub enum Resolved {
    Found(&'static ScraperInfo),
    Removed,
    Unknown,
}

pub fn resolve(site_name: &str) -> Resolved {
    let id = match LEGACY_IDS.iter().find(|(legacy, _)| *legacy == site_name) {
        Some((_, Some(id))) => id.to_string(),
        Some((_, None)) => return Resolved::Removed,
        None => normalize_id(site_name),
    };
    all()
        .into_iter()
        .find(|info| info.id == id)
        .map_or(Resolved::Unknown, Resolved::Found)
}
