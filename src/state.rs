use std::sync::Arc;
use std::time::Instant;

use tokio::sync::Mutex;

use crate::cache::store::RedisStore;
use crate::config::Config;
use crate::http::HttpContext;
use crate::service::cache::SearchCache;

pub struct AppState {
    pub config: Config,
    pub redis: RedisStore,
    pub http: Arc<HttpContext>,
    /// Contagem de torrents indexados no Redis e quando foi calculada.
    pub indexed_count: Mutex<Option<(u64, Instant)>>,
    /// Resultados de busca recentes, buscas em andamento e buscas em modo poll.
    pub search_cache: SearchCache,
}

pub type SharedState = Arc<AppState>;

impl AppState {
    pub fn new(config: Config, redis: RedisStore, http: Arc<HttpContext>) -> Self {
        Self {
            config,
            redis,
            http,
            indexed_count: Mutex::new(None),
            search_cache: SearchCache::default(),
        }
    }
}
