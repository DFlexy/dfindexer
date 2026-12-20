// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Acesso HTTP aos sites (porte de `utils/http` e da parte de rede do `scraper/base.py`).
//!
//! - [`HttpContext`]: clientes compartilhados, cache local de HTML e travas por URL.
//! - [`fetcher::Fetcher`]: busca de páginas de um site (cache, FlareSolverr, requisição direta).
//! - [`flaresolverr::FlareSolverr`]: sessões e resolução do Cloudflare.

pub mod fetcher;
pub mod flaresolverr;
pub mod urls;

use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, USER_AGENT};

use crate::cache::store::RedisStore;
use crate::config::Config;
use crate::parsing::links::LinkResolver;
use crate::remote::Remote;
use flaresolverr::FlareSolverr;

pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
const LOCAL_CACHE_MAX: usize = 200;
const MAX_URL_LOCKS: usize = 500;

/// URL do proxy configurado (`PROXY_*`), no formato `tipo://[user:pass@]host:porta`.
pub fn proxy_url(config: &Config) -> Option<String> {
    let host = config.proxy_host.as_deref()?.trim();
    let port = config.proxy_port.as_deref()?.trim();
    if host.is_empty() || port.is_empty() {
        return None;
    }
    match port.parse::<i64>() {
        Ok(p) if (1..=65535).contains(&p) => {}
        _ => return None,
    }
    let kind = config.proxy_type.trim().to_lowercase();
    let kind = if ["http", "https", "socks5", "socks5h"].contains(&kind.as_str()) { kind } else { "http".into() };
    let user = config.proxy_user.as_deref().map(str::trim).unwrap_or("");
    let pass = config.proxy_pass.as_deref().map(str::trim).unwrap_or("");
    Some(if !user.is_empty() && !pass.is_empty() {
        format!("{kind}://{user}:{pass}@{host}:{port}")
    } else {
        format!("{kind}://{host}:{port}")
    })
}

fn resolve_ipv4(host: &str) -> Option<std::net::Ipv4Addr> {
    (host, 0).to_socket_addrs().ok()?.find_map(|addr| match addr.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        _ => None,
    })
}

/// Proxy e FlareSolverr na mesma máquina/rede: nesse caso o FlareSolverr é chamado sem proxy.
fn is_proxy_local(config: &Config) -> bool {
    let Some(proxy_host) = config.proxy_host.as_deref().map(str::trim) else {
        return false;
    };
    let Some(fs_host) = config
        .flaresolverr_address
        .as_deref()
        .and_then(|a| url::Url::parse(a).ok())
        .and_then(|u| u.host_str().map(str::to_string))
    else {
        return false;
    };
    if proxy_host.eq_ignore_ascii_case(&fs_host) {
        return true;
    }
    match (resolve_ipv4(proxy_host), resolve_ipv4(&fs_host)) {
        (Some(a), Some(b)) => a == b || (a.is_private() && b.is_private() && a.octets()[..3] == b.octets()[..3]),
        _ => false,
    }
}

fn with_proxy(builder: reqwest::ClientBuilder, proxy: Option<&str>) -> reqwest::ClientBuilder {
    match proxy.map(reqwest::Proxy::all) {
        Some(Ok(p)) => builder.proxy(p),
        Some(Err(e)) => {
            tracing::warn!("Proxy inválido: {e}");
            builder
        }
        None => builder,
    }
}

/// HTML guardado em memória por poucos segundos (`LOCAL_CACHE_TTL`), evita buscar a mesma página
/// duas vezes na mesma busca.
struct LocalCache {
    enabled: bool,
    ttl: Duration,
    entries: Mutex<HashMap<String, (Instant, Arc<str>)>>,
}

impl LocalCache {
    fn get(&self, url: &str) -> Option<Arc<str>> {
        if !self.enabled {
            return None;
        }
        let mut entries = self.entries.lock().ok()?;
        match entries.get(url) {
            Some((at, html)) if at.elapsed() < self.ttl => Some(Arc::clone(html)),
            Some(_) => {
                entries.remove(url);
                None
            }
            None => None,
        }
    }

    fn remove(&self, url: &str) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(url);
        }
    }

    fn set(&self, url: &str, html: Arc<str>) {
        if !self.enabled {
            return;
        }
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        if entries.len() >= LOCAL_CACHE_MAX {
            let ttl = self.ttl;
            entries.retain(|_, (at, _)| at.elapsed() < ttl);
            if entries.len() >= LOCAL_CACHE_MAX {
                if let Some(oldest) = entries.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) {
                    entries.remove(&oldest);
                }
            }
        }
        entries.insert(url.to_string(), (Instant::now(), html));
    }
}

/// Recursos de rede compartilhados por todas as buscas.
pub struct HttpContext {
    pub config: Config,
    pub redis: RedisStore,
    /// Cliente dos sites (cabeçalhos de navegador, proxy, cookies, gzip/brotli).
    pub client: reqwest::Client,
    pub proxy_enabled: bool,
    pub flaresolverr: Option<Arc<FlareSolverr>>,
    /// Metadata, cross-data e trackers.
    pub remote: Arc<Remote>,
    /// Links protegidos (go.php, get.php, encurtadores) → magnet.
    pub links: LinkResolver,
    local_cache: LocalCache,
    url_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Resultado do primeiro contato com cada site: (quando, no ar).
    site_status: Mutex<HashMap<String, (Instant, bool)>>,
}

/// Por quanto tempo vale o "site no ar" / "site fora" do primeiro contato.
const SITE_ONLINE_TTL: Duration = Duration::from_secs(120);
const SITE_OFFLINE_TTL: Duration = Duration::from_secs(30);

impl HttpContext {
    pub fn new(config: &Config, redis: RedisStore) -> anyhow::Result<Self> {
        let proxy = proxy_url(config);
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_USER_AGENT));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
        );
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7"));

        let builder = reqwest::Client::builder()
            .default_headers(headers)
            .cookie_store(true)
            .pool_max_idle_per_host(config.http_pool_maxsize)
            .connect_timeout(Duration::from_secs(config.http_request_timeout));
        let client = with_proxy(builder, proxy.as_deref()).build()?;
        let nofollow = with_proxy(
            reqwest::Client::builder()
                .cookie_store(true)
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(config.http_pool_maxsize),
            proxy.as_deref(),
        )
        .build()?;
        let links = LinkResolver::new(nofollow, client.clone(), redis.clone(), config.resolved_link_cache_ttl);

        let flaresolverr = match config.flaresolverr_address.as_deref() {
            Some(address) => {
                let fs_proxy = if is_proxy_local(config) { None } else { proxy.as_deref() };
                let fs_client = with_proxy(reqwest::Client::builder(), fs_proxy).build()?;
                let browser_proxy = if config.flaresolverr_use_proxy { proxy.clone() } else { None };
                Some(Arc::new(FlareSolverr::new(address, fs_client, browser_proxy, config, redis.clone())))
            }
            None => None,
        };

        let remote = Arc::new(Remote::new(config, redis.clone(), proxy.as_deref())?);

        Ok(Self {
            config: config.clone(),
            redis,
            remote,
            links,
            client,
            proxy_enabled: proxy.is_some(),
            flaresolverr,
            local_cache: LocalCache {
                enabled: config.local_cache_enabled,
                ttl: Duration::from_secs(config.local_cache_ttl),
                entries: Mutex::new(HashMap::new()),
            },
            url_locks: Mutex::new(HashMap::new()),
            site_status: Mutex::new(HashMap::new()),
        })
    }

    /// Resultado recente do primeiro contato com o site, se ainda vale.
    pub fn site_status(&self, base_url: &str) -> Option<bool> {
        let status = self.site_status.lock().unwrap_or_else(|e| e.into_inner());
        let (at, online) = status.get(base_url)?;
        let ttl = if *online { SITE_ONLINE_TTL } else { SITE_OFFLINE_TTL };
        (at.elapsed() < ttl).then_some(*online)
    }

    pub fn set_site_status(&self, base_url: &str, online: bool) {
        let mut status = self.site_status.lock().unwrap_or_else(|e| e.into_inner());
        status.insert(base_url.to_string(), (Instant::now(), online));
    }

    /// Trava por URL: duas buscas pedindo a mesma página esperam uma pela outra
    /// e a segunda aproveita o cache.
    fn url_lock(&self, url: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.url_locks.lock().unwrap_or_else(|e| e.into_inner());
        if locks.len() > MAX_URL_LOCKS {
            locks.retain(|key, lock| key == url || Arc::strong_count(lock) > 1);
        }
        Arc::clone(locks.entry(url.to_string()).or_default())
    }
}
