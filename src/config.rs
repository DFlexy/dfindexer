//! Configuração via variáveis de ambiente. Mesmos nomes, padrões e limites do `app/config.py`.

use std::env;
use std::fmt::Display;

#[derive(Debug, Clone)]
#[allow(dead_code)] // campos usados a partir das próximas fases
pub struct Config {
    pub port: u16,

    pub redis_host: Option<String>,
    pub redis_port: u16,
    pub redis_db: i64,

    pub html_cache_ttl_short: u64,
    pub html_cache_ttl_long: u64,
    pub flaresolverr_session_ttl: u64,

    pub log_level: i64,
    pub log_format: String,

    pub flaresolverr_address: Option<String>,

    pub empty_query_max_links: usize,
    pub tracker_max_workers: usize,
    pub metadata_max_concurrent: usize,
    pub flaresolverr_max_sessions: usize,
    pub scraper_max_workers: usize,

    pub http_request_timeout: u64,
    pub http_pool_connections: usize,
    pub http_pool_maxsize: usize,

    pub local_cache_enabled: bool,
    pub local_cache_ttl: u64,
    pub tracker_scraping_enabled: bool,
    pub query_year_link_tolerance: i64,

    pub max_query_length: usize,
    pub max_episode_number: u32,
    pub max_episode_diff: u32,
    pub info_hash_length: usize,

    pub release_title_cache_ttl: u64,
    pub metadata_cache_ttl: u64,
    pub tracker_cache_ttl: u64,
    pub imdb_cache_ttl: u64,
    pub resolved_link_cache_ttl: u64,
    pub cross_data_ttl_with_tracker: u64,
    pub cross_data_ttl_default: u64,

    pub http_retry_max_attempts: u32,
    pub http_retry_backoff_base: f64,

    pub proxy_type: String,
    pub proxy_host: Option<String>,
    pub proxy_port: Option<String>,
    pub proxy_user: Option<String>,
    pub proxy_pass: Option<String>,

    pub run_async_timeout: f64,
    pub all_scrapers_max_concurrent: usize,
    pub indexed_count_cache_ttl: f64,
    pub search_result_cache_ttl: u64,

    pub flaresolverr_session_create_timeout: u64,
    pub flaresolverr_solve_timeout: u64,
    /// Repassar o proxy (`PROXY_*`) ao Chrome do FlareSolverr. Desligado por padrão: era o que
    /// acontecia na prática no Python, e pelo Tor o Cloudflare demora ou não libera.
    pub flaresolverr_use_proxy: bool,

    /// Endereço do iTorrents (metadata dos torrents). Trocar só para um espelho/teste.
    pub itorrents_url: String,
}

impl Config {
    /// Lê o ambiente. Valores inválidos caem no padrão (ou no limite) e geram um aviso,
    /// que é registrado no log depois que o logging é inicializado.
    pub fn from_env() -> (Self, Vec<String>) {
        let mut e = EnvReader::default();

        let config = Config {
            port: e.int("PORT", 7006, Some(1), Some(65535)) as u16,

            redis_host: string("REDIS_HOST"),
            redis_port: e.int("REDIS_PORT", 6379, Some(1), Some(65535)) as u16,
            redis_db: e.int("REDIS_DB", 0, Some(0), None),

            html_cache_ttl_short: e.duration("HTML_CACHE_TTL_SHORT", "10m", 1),
            html_cache_ttl_long: e.duration("HTML_CACHE_TTL_LONG", "12h", 1),
            flaresolverr_session_ttl: e.duration("FLARESOLVERR_SESSION_TTL", "8h", 60),

            log_level: e.int("LOG_LEVEL", 1, None, None),
            log_format: string("LOG_FORMAT").unwrap_or_else(|| "console".to_string()),

            flaresolverr_address: string("FLARESOLVERR_ADDRESS"),

            empty_query_max_links: e.int("EMPTY_QUERY_MAX_LINKS", 16, Some(0), None) as usize,
            tracker_max_workers: e.int("TRACKER_MAX_WORKERS", 30, Some(1), None) as usize,
            metadata_max_concurrent: e.int("METADATA_MAX_CONCURRENT", 128, Some(1), None) as usize,
            flaresolverr_max_sessions: e.int("FLARESOLVERR_MAX_SESSIONS", 15, Some(1), None) as usize,
            scraper_max_workers: e.int("SCRAPER_MAX_WORKERS", 16, Some(1), None) as usize,

            http_request_timeout: e.int("HTTP_REQUEST_TIMEOUT", 20, Some(1), None) as u64,
            http_pool_connections: e.int("HTTP_POOL_CONNECTIONS", 50, Some(1), None) as usize,
            http_pool_maxsize: e.int("HTTP_POOL_MAXSIZE", 100, Some(1), None) as usize,

            local_cache_enabled: flag("LOCAL_CACHE_ENABLED"),
            local_cache_ttl: e.int("LOCAL_CACHE_TTL", 30, Some(1), None) as u64,
            tracker_scraping_enabled: flag("TRACKER_SCRAPING_ENABLED"),
            query_year_link_tolerance: e.int("QUERY_YEAR_LINK_TOLERANCE", 1, Some(0), None),

            max_query_length: e.int("MAX_QUERY_LENGTH", 200, Some(1), None) as usize,
            max_episode_number: 99,
            max_episode_diff: 20,
            info_hash_length: 40,

            release_title_cache_ttl: e.duration("RELEASE_TITLE_CACHE_TTL", "7d", 1),
            metadata_cache_ttl: e.duration("METADATA_CACHE_TTL", "7d", 1),
            tracker_cache_ttl: e.duration("TRACKER_CACHE_TTL", "24h", 1),
            imdb_cache_ttl: e.duration("IMDB_CACHE_TTL", "7d", 1),
            resolved_link_cache_ttl: e.duration("RESOLVED_LINK_CACHE_TTL", "7d", 1),
            cross_data_ttl_with_tracker: e.duration("CROSS_DATA_TTL_WITH_TRACKER", "24h", 1),
            cross_data_ttl_default: e.duration("CROSS_DATA_TTL_DEFAULT", "30d", 1),

            http_retry_max_attempts: e.int("HTTP_RETRY_MAX_ATTEMPTS", 3, Some(0), None) as u32,
            http_retry_backoff_base: e.float("HTTP_RETRY_BACKOFF_BASE", 1.0, Some(0.0)),

            proxy_type: string("PROXY_TYPE")
                .map(|v| v.to_lowercase())
                .unwrap_or_else(|| "http".to_string()),
            proxy_host: string("PROXY_HOST"),
            proxy_port: string("PROXY_PORT"),
            proxy_user: string("PROXY_USER"),
            proxy_pass: string("PROXY_PASS"),

            run_async_timeout: e.float("RUN_ASYNC_TIMEOUT", 180.0, Some(1.0)),
            all_scrapers_max_concurrent: e.int("ALL_SCRAPERS_MAX_CONCURRENT", 4, Some(1), None)
                as usize,
            indexed_count_cache_ttl: e.float("INDEXED_COUNT_CACHE_TTL", 60.0, Some(0.0)),
            search_result_cache_ttl: e.duration("SEARCH_RESULT_CACHE_TTL", "90s", 0),

            flaresolverr_session_create_timeout: e.int(
                "FLARESOLVERR_SESSION_CREATE_TIMEOUT",
                90,
                Some(5),
                None,
            ) as u64,
            flaresolverr_solve_timeout: e.int("FLARESOLVERR_SOLVE_TIMEOUT", 60, Some(5), None)
                as u64,
            flaresolverr_use_proxy: string("FLARESOLVERR_USE_PROXY").is_some_and(|v| v.to_lowercase() == "true"),

            itorrents_url: string("ITORRENTS_URL")
                .map(|u| u.trim_end_matches('/').to_string())
                .unwrap_or_else(|| "https://itorrents.org".to_string()),
        };

        (config, e.warnings)
    }
}

fn string(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Ligado por padrão; só desliga com o valor `false`.
fn flag(name: &str) -> bool {
    string(name).map_or(true, |v| v.to_lowercase() != "false")
}

/// Aceita `90s`, `10m`, `12h`, `7d` ou um número de segundos.
pub fn parse_duration(raw: &str) -> Option<i64> {
    let raw = raw.trim().to_lowercase();
    let (number, multiplier) = match raw.chars().last()? {
        's' => (&raw[..raw.len() - 1], 1),
        'm' => (&raw[..raw.len() - 1], 60),
        'h' => (&raw[..raw.len() - 1], 3600),
        'd' => (&raw[..raw.len() - 1], 86400),
        _ => (raw.as_str(), 1),
    };
    number.trim().parse::<i64>().ok().map(|n| n * multiplier)
}

#[derive(Default)]
struct EnvReader {
    warnings: Vec<String>,
}

impl EnvReader {
    fn warn(&mut self, name: &str, raw: &str, fallback: impl Display) {
        self.warnings
            .push(format!("{name}='{raw}' é inválido; usando {fallback}"));
    }

    fn int(&mut self, name: &str, default: i64, min: Option<i64>, max: Option<i64>) -> i64 {
        let Some(raw) = string(name) else {
            return default;
        };
        let Ok(value) = raw.parse::<i64>() else {
            self.warn(name, &raw, default);
            return default;
        };
        if let Some(min) = min.filter(|m| value < *m) {
            self.warn(name, &raw, min);
            return min;
        }
        if let Some(max) = max.filter(|m| value > *m) {
            self.warn(name, &raw, max);
            return max;
        }
        value
    }

    fn float(&mut self, name: &str, default: f64, min: Option<f64>) -> f64 {
        let Some(raw) = string(name) else {
            return default;
        };
        let Ok(value) = raw.parse::<f64>() else {
            self.warn(name, &raw, default);
            return default;
        };
        if let Some(min) = min.filter(|m| value < *m) {
            self.warn(name, &raw, min);
            return min;
        }
        value
    }

    fn duration(&mut self, name: &str, default: &str, min: i64) -> u64 {
        let default_secs = parse_duration(default).unwrap_or(0);
        let value = match string(name) {
            None => default_secs,
            Some(raw) => match parse_duration(&raw) {
                Some(v) if v >= min => v,
                Some(_) => {
                    self.warn(name, &raw, min);
                    min
                }
                None => {
                    self.warn(name, &raw, default);
                    default_secs
                }
            },
        };
        value.max(0) as u64
    }
}
