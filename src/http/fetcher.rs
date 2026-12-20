// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Busca de páginas de um site (porte de `get_document` / `_fetch_document` do `scraper/base.py`).
//!
//! Ordem: cache local (30s) → Redis `html:long`/`html:short` → FlareSolverr (se ligado)
//! → requisição direta. Páginas buscadas vão para os três caches.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::REFERER;
use reqwest::StatusCode;
use tokio::sync::OnceCell;

use super::flaresolverr::{browser_error_code, is_challenge_page};
use super::urls::last_segment;
use super::HttpContext;
use crate::cache::keys;

const FIRST_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const FLARESOLVERR_FAILURE_TTL: u64 = 300;

/// Acesso de um scraper ao seu site. Criado a cada busca.
pub struct Fetcher {
    ctx: Arc<HttpContext>,
    pub base_url: String,
    label: &'static str,
    use_flaresolverr: bool,
    /// Listagem de teste do Prowlarr: não lê nem grava cache de HTML.
    is_test: AtomicBool,
    /// Resultado do primeiro contato com o site (`false` = fora do ar).
    online: OnceCell<bool>,
}

/// Maior espera de `Retry-After` que vale repetir. O urllib3 espera qualquer valor, e com o
/// Cloudflare pedindo 3600s a busca inteira estoura o `RUN_ASYNC_TIMEOUT` sem resultado nenhum;
/// aqui uma espera maior faz desistir só daquela página.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);

/// `Retry-After` em segundos ou como data HTTP.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let when = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let secs = (when.timestamp() - chrono::Utc::now().timestamp()).max(0);
    Some(Duration::from_secs(secs as u64))
}

fn preview(url: &str, n: usize) -> String {
    url.chars().take(n).collect()
}

fn reason_phrase(status: StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("")
}

impl Fetcher {
    /// `use_flaresolverr` só vale se o FlareSolverr estiver configurado e respondendo.
    pub async fn new(ctx: Arc<HttpContext>, base_url: &str, label: &'static str, use_flaresolverr: bool) -> Self {
        let mut base_url = base_url.trim().to_string();
        if !base_url.ends_with('/') {
            base_url.push('/');
        }
        let mut enabled = use_flaresolverr;
        if use_flaresolverr {
            match &ctx.flaresolverr {
                None => {
                    tracing::warn!("[[ FlareSolverr Não Conectado ]] - FLARESOLVERR_ADDRESS não configurado");
                    enabled = false;
                }
                Some(fs) => {
                    if let Some(error) = fs.check_reachable().await {
                        tracing::warn!("[[ FlareSolverr Não Conectado ]] - {error}");
                        enabled = false;
                    }
                }
            }
        }
        Self {
            ctx,
            base_url,
            label,
            use_flaresolverr: enabled,
            is_test: AtomicBool::new(false),
            online: OnceCell::new(),
        }
    }

    pub fn uses_flaresolverr(&self) -> bool {
        self.use_flaresolverr
    }

    pub fn set_test_mode(&self, on: bool) {
        self.is_test.store(on, Ordering::Relaxed);
    }

    fn is_test(&self) -> bool {
        self.is_test.load(Ordering::Relaxed)
    }

    pub fn client(&self) -> &reqwest::Client {
        &self.ctx.client
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.ctx.config.http_request_timeout)
    }

    /// Primeiro contato com o site: se não conectar em 10s, a busca inteira desiste dele.
    /// O resultado vale por um tempo para as próximas buscas (sem uma ida extra ao site em cada uma).
    pub async fn ensure_site_online(&self) -> bool {
        *self
            .online
            .get_or_init(|| async {
                if let Some(online) = self.ctx.site_status(&self.base_url) {
                    return online;
                }
                let result = self
                    .ctx
                    .client
                    .get(&self.base_url)
                    .header(REFERER, &self.base_url)
                    .timeout(FIRST_CONNECT_TIMEOUT)
                    .send()
                    .await;
                let online = match result {
                    Err(e) if e.is_timeout() || e.is_connect() => {
                        tracing::info!("[{}] <<<<< Está fora >>>>>", self.label);
                        false
                    }
                    _ => true,
                };
                self.ctx.set_site_status(&self.base_url, online);
                online
            })
            .await
    }

    async fn cached(&self, url: &str) -> Option<Arc<str>> {
        if self.is_test() {
            return None;
        }
        for key in [keys::html_long(url), keys::html_short(url)] {
            if let Some(bytes) = self.ctx.redis.get_bytes(&key).await {
                let html = String::from_utf8_lossy(&bytes);
                // Página de erro do Chrome ou verificação do Cloudflare guardada por versões antigas:
                // descarta e busca de novo
                if browser_error_code(&html).is_some() || is_challenge_page(&html) {
                    tracing::debug!("Cache: página de erro descartada para {}...", preview(url, 50));
                    self.invalidate(url).await;
                    return None;
                }
                return Some(Arc::from(html.as_ref()));
            }
        }
        None
    }

    async fn store(&self, url: &str, html: &Arc<str>) {
        if self.is_test() {
            return;
        }
        // Tela do Cloudflare ou página de erro (também na requisição direta) não vai para o cache
        if is_challenge_page(html) || browser_error_code(html).is_some() {
            return;
        }
        self.ctx.local_cache.set(url, Arc::clone(html));
        let cfg = &self.ctx.config;
        self.ctx.redis.set_ex(&keys::html_short(url), cfg.html_cache_ttl_short, html.as_bytes()).await;
        self.ctx.redis.set_ex(&keys::html_long(url), cfg.html_cache_ttl_long, html.as_bytes()).await;
    }

    /// HTML da página, ou `None` se não foi possível obtê-la.
    pub async fn get_document(&self, url: &str, referer: &str) -> Option<Arc<str>> {
        if !self.is_test() {
            if let Some(html) = self.ctx.local_cache.get(url) {
                return Some(html);
            }
        }
        if let Some(html) = self.cached(url).await {
            return Some(html);
        }

        let lock = self.ctx.url_lock(url);
        let _guard = lock.lock().await;
        // Outra busca pode ter trazido a página enquanto esperávamos
        if !self.is_test() {
            if let Some(html) = self.ctx.local_cache.get(url) {
                return Some(html);
            }
        }
        if let Some(html) = self.cached(url).await {
            return Some(html);
        }
        self.fetch_document(url, referer).await
    }

    /// Página já guardada (cache local ou Redis), sem ir ao site.
    pub async fn cached_document(&self, url: &str) -> Option<Arc<str>> {
        if !self.is_test() {
            if let Some(html) = self.ctx.local_cache.get(url) {
                return Some(html);
            }
        }
        self.cached(url).await
    }

    /// Tira a página dos caches (página de verificação guardada por engano).
    pub async fn invalidate(&self, url: &str) {
        self.ctx.local_cache.remove(url);
        self.ctx.redis.delete(&keys::html_long(url)).await;
        self.ctx.redis.delete(&keys::html_short(url)).await;
    }

    /// Define o resultado do primeiro contato com o site (para sites com teste próprio).
    pub fn set_online(&self, online: bool) {
        let _ = self.online.set(online);
        self.ctx.set_site_status(&self.base_url, online);
    }

    /// Busca sem olhar o cache (`_fetch_document`); o resultado ainda vai para o cache.
    pub async fn fetch_fresh(&self, url: &str, referer: &str) -> Option<Arc<str>> {
        self.fetch_document(url, referer).await
    }

    async fn fetch_document(&self, url: &str, referer: &str) -> Option<Arc<str>> {
        if !self.ensure_site_online().await {
            return None;
        }
        let referer = if referer.is_empty() { self.base_url.as_str() } else { referer };

        let has_encoded_colon = url.to_lowercase().contains("%3a");
        if self.use_flaresolverr && has_encoded_colon {
            tracing::debug!("FlareSolverr pulado: URL contém %3A para {}...", preview(url, 50));
        }
        if self.use_flaresolverr && !has_encoded_colon {
            if let Some(html) = self.fetch_via_flaresolverr(url).await {
                return Some(html);
            }
            tracing::debug!(
                "FlareSolverr habilitado mas requisição direta será feita para {}... (pode resultar em 403)",
                preview(url, 50)
            );
        }
        self.fetch_direct(url, referer).await
    }

    /// Tentativas pelo FlareSolverr. Depois de uma falha a URL fica 5 min sem nova tentativa
    /// (`flaresolverr:failure:*`), indo direto para a requisição comum.
    async fn fetch_via_flaresolverr(&self, url: &str) -> Option<Arc<str>> {
        let fs = self.ctx.flaresolverr.as_ref()?;
        let failure_key = keys::flaresolverr_failure(url);
        let site_lock = fs.site_lock(&self.base_url);
        let _guard = site_lock.lock().await;

        let session = fs.get_or_create_session(&self.base_url).await;
        if session.is_none() {
            tracing::warn!(
                "FlareSolverr: não foi possível obter/criar sessão para {}... - tentando requisição direta (pode resultar em 403)",
                preview(url, 50)
            );
        }
        if let Some(session_id) = &session {
            if let Some(html) = self.solve_checked(url, session_id, "FlareSolverr").await {
                tracing::debug!("FlareSolverr: sucesso para {}... ({} bytes)", preview(url, 50), html.len());
                return Some(html);
            }
        }

        // Falhou: tenta mais uma vez, a menos que essa URL já tenha falhado há pouco
        let recently_failed = !self.is_test() && self.ctx.redis.exists(&failure_key).await;
        if !self.is_test() {
            self.ctx.redis.set_ex(&failure_key, FLARESOLVERR_FAILURE_TTL, "1").await;
        }
        let session_id = fs.get_or_create_session(&self.base_url).await?;
        let session_changed = session.as_deref().is_some_and(|old| old != session_id);
        // Com sessão nova (a antiga foi descartada) vale tentar mesmo que a URL tenha falhado há pouco
        if recently_failed && !session_changed {
            return None;
        }
        if session_changed {
            tracing::debug!("FlareSolverr: usando nova sessão (nova: {}...)", preview(&session_id, 20));
        }
        let html = self.solve_checked(url, &session_id, "FlareSolverr retry").await;
        if html.is_some() && !self.is_test() {
            self.ctx.redis.delete(&failure_key).await;
        }
        html
    }

    /// Resolve pelo FlareSolverr e confere se o HTML é mesmo da URL pedida.
    async fn solve_checked(&self, url: &str, session_id: &str, log_label: &str) -> Option<Arc<str>> {
        let fs = self.ctx.flaresolverr.as_ref()?;
        let html = fs.solve(url, session_id, &self.base_url).await?;
        if !html.contains(url) && !html.contains(last_segment(url)) {
            tracing::warn!(
                "{log_label}: HTML retornado não corresponde à URL! URL: {}... | HTML size: {} bytes",
                preview(url, 80),
                html.len()
            );
            return None;
        }
        let html: Arc<str> = Arc::from(html);
        self.store(url, &html).await;
        Some(html)
    }

    async fn fetch_direct(&self, url: &str, referer: &str) -> Option<Arc<str>> {
        let attempts = self.ctx.config.http_retry_max_attempts + 1;
        let mut last_error = None;
        for attempt in 0..attempts {
            let result = self
                .ctx
                .client
                .get(url)
                .header(REFERER, referer)
                .timeout(self.request_timeout())
                .send()
                .await;
            match result {
                Ok(response) => {
                    let status = response.status();
                    // Como o Retry do urllib3: 413/429/503 com Retry-After são repetidos depois da espera
                    if [413, 429, 503].contains(&status.as_u16()) && attempt + 1 < attempts {
                        if let Some(wait) = retry_after(response.headers()).filter(|w| *w <= MAX_RETRY_AFTER) {
                            tracing::debug!("Retry-After {}s para {}...", wait.as_secs(), preview(url, 50));
                            tokio::time::sleep(wait).await;
                            continue;
                        }
                    }
                    if !status.is_success() {
                        let kind = if status.is_server_error() { "Server" } else { "Client" };
                        let message = format!(
                            "{} {kind} Error: {} for url: {url}",
                            status.as_u16(),
                            reason_phrase(status)
                        );
                        let message: String = message.chars().take(100).collect();
                        if [500, 502, 503, 520, 521, 522, 523, 524].contains(&status.as_u16()) {
                            tracing::warn!("Document error: HTTPError - {message}");
                        } else {
                            tracing::error!("Document error: HTTPError - {message}");
                        }
                        return None;
                    }
                    match response.bytes().await {
                        Ok(body) => {
                            let html: Arc<str> = Arc::from(String::from_utf8_lossy(&body).as_ref());
                            self.store(url, &html).await;
                            return Some(html);
                        }
                        Err(e) => last_error = Some(e),
                    }
                }
                // Só erros de conexão/tempo são repetidos (como o HTTPAdapter do requests)
                Err(e) if e.is_connect() || e.is_timeout() => last_error = Some(e),
                Err(e) => {
                    last_error = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = last_error {
            let kind = if e.is_timeout() {
                "Timeout"
            } else if e.is_connect() {
                "ConnectionError"
            } else {
                "RequestException"
            };
            let message: String = e.to_string().split('\n').next().unwrap_or("").chars().take(100).collect();
            tracing::error!("Document error: {kind} - {message} (url: {}...)", preview(url, 50));
        }
        None
    }
}
