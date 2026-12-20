// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! Cliente do FlareSolverr (porte de `FlareSolverrClient`). Uma sessão por site, guardada no
//! Redis (compartilhada com outras instâncias) ou em memória quando não há Redis.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::cache::keys;
use crate::cache::store::RedisStore;
use crate::config::Config;

const REACHABLE_CHECK_TTL: Duration = Duration::from_secs(30);
const SESSION_CREATION_FAILURE_TTL: u64 = 120;
const LOG_REPEAT_WINDOW: Duration = Duration::from_secs(60);
/// Sessão confirmada há menos que isso não é conferida de novo. Se o FlareSolverr reiniciar
/// nesse meio tempo, o erro "session not found" do `request.get` descarta a sessão.
const SESSION_VALIDATION_TTL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    /// Sessões criadas por esta instância (para respeitar `FLARESOLVERR_MAX_SESSIONS`).
    active: HashMap<String, Instant>,
    /// Sessões por site quando não há Redis: (id, expira em).
    shared: HashMap<String, (String, Instant)>,
    /// Último aviso por chave, para não repetir o mesmo log a cada página.
    last_log: HashMap<String, Instant>,
    reachable: Option<(Instant, Option<String>)>,
    /// Última vez que cada sessão foi confirmada no FlareSolverr (evita um `sessions.list` por página).
    validated: HashMap<String, Instant>,
}

pub struct FlareSolverr {
    api_url: String,
    client: reqwest::Client,
    /// Proxy no formato do FlareSolverr (`{"url", "username", "password"}`), já aceito pelo Chrome.
    proxy: Option<Value>,
    session_ttl: u64,
    max_sessions: usize,
    create_timeout: Duration,
    solve_timeout: u64,
    redis: RedisStore,
    state: Mutex<State>,
    /// Uma requisição por vez para cada site (as sessões do FlareSolverr não são paralelas).
    site_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    creation_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn lock_for(map: &Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>, key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 50 {
        map.retain(|k, lock| k == key || Arc::strong_count(lock) > 1);
    }
    Arc::clone(map.entry(key.to_string()).or_default())
}

fn short(id: &str) -> String {
    id.chars().take(20).collect()
}

fn preview(url: &str) -> String {
    url.chars().take(50).collect()
}

/// Motivo curto de um erro do FlareSolverr, para o log.
fn error_reason(detail: &str) -> String {
    let lower = detail.to_lowercase();
    if lower.contains("connection refused") || lower.contains("max retries exceeded") || lower.contains("newconnectionerror") {
        return "conexão recusada".into();
    }
    if lower.contains("timeout") || lower.contains("timed out") {
        return "tempo esgotado".into();
    }
    if lower.contains("tab crashed") || lower.contains("chromedriver") || lower.contains("can't start new thread") {
        return "navegador caiu".into();
    }
    let text = if detail.is_empty() { "erro desconhecido" } else { detail };
    text.split('\n').next().unwrap_or("").trim().chars().take(80).collect()
}

fn is_session_gone(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("session") && (lower.contains("not found") || lower.contains("invalid"))
}

fn is_browser_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("tab crashed") || lower.contains("chromedriver") || lower.contains("chrome")
}

fn describe(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "Timeout"
    } else if e.is_connect() {
        "ConnectionError"
    } else if e.is_status() {
        "HTTPError"
    } else if e.is_decode() {
        "JSONDecodeError"
    } else {
        "RequestException"
    }
}

/// Converte o proxy (`tipo://[user:pass@]host:porta`) para o que o Chrome do FlareSolverr aceita.
/// O Chrome não conhece `socks5h` (vira `socks5`, que no Chrome já resolve o DNS pelo proxy) e não
/// aceita usuário/senha em SOCKS: nesse caso o FlareSolverr fica sem proxy, como antes no Python
/// (que mandava o proxy num formato que o FlareSolverr ignorava). Com proxy inválido o Chrome só
/// devolve uma página de erro (`ERR_NO_SUPPORTED_PROXIES`).
fn browser_proxy(proxy: &str) -> Option<Value> {
    let parsed = match url::Url::parse(proxy) {
        Ok(u) => u,
        Err(_) => {
            tracing::warn!("FlareSolverr: proxy inválido, usando o FlareSolverr sem proxy");
            return None;
        }
    };
    let scheme = match parsed.scheme() {
        "socks5h" => "socks5",
        other => other,
    };
    let host = parsed.host_str()?;
    let port = parsed.port_or_known_default()?;
    let user = parsed.username();
    let pass = parsed.password().unwrap_or("");
    let has_auth = !user.is_empty() && !pass.is_empty();
    if has_auth && scheme.starts_with("socks") {
        tracing::warn!(
            "FlareSolverr: o Chrome não aceita proxy SOCKS com usuário/senha; o FlareSolverr vai acessar os sites sem proxy"
        );
        return None;
    }
    let mut value = json!({"url": format!("{scheme}://{host}:{port}")});
    if has_auth {
        let decode = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
        value["username"] = json!(decode(user));
        value["password"] = json!(decode(pass));
    }
    Some(value)
}

/// Código de erro da página de erro do próprio Chrome (`ERR_...`), quando o navegador do
/// FlareSolverr não conseguiu abrir o site e devolveu essa página como se fosse o HTML.
pub fn browser_error_code(html: &str) -> Option<&str> {
    if !html.contains("class=\"neterror\"") && !html.contains("id=\"main-frame-error\"") {
        return None;
    }
    let start = html.find("\"errorCode\":\"")? + "\"errorCode\":\"".len();
    let end = html[start..].find('"')? + start;
    Some(&html[start..end]).filter(|c| !c.is_empty()).or(Some("ERR_DESCONHECIDO"))
}

/// Página de verificação do Cloudflare que não foi resolvida.
pub fn is_challenge_page(html: &str) -> bool {
    // Corte em limite de caractere: cortar no meio de um acento derrubaria a tarefa
    let mut cut = html.len().min(4000);
    while !html.is_char_boundary(cut) {
        cut -= 1;
    }
    let head = &html[..cut];
    (head.contains("<title>Just a moment") || head.contains("<title>Um momento"))
        && html.contains("/cdn-cgi/challenge-platform/")
}

impl FlareSolverr {
    pub fn new(address: &str, client: reqwest::Client, proxy: Option<String>, config: &Config, redis: RedisStore) -> Self {
        Self {
            api_url: format!("{}/v1", address.trim_end_matches('/')),
            client,
            proxy: proxy.as_deref().and_then(browser_proxy),
            session_ttl: config.flaresolverr_session_ttl,
            max_sessions: config.flaresolverr_max_sessions,
            create_timeout: Duration::from_secs(config.flaresolverr_session_create_timeout),
            solve_timeout: config.flaresolverr_solve_timeout,
            redis,
            state: Mutex::new(State::default()),
            site_locks: Mutex::new(HashMap::new()),
            creation_locks: Mutex::new(HashMap::new()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Trava de uso do FlareSolverr para um site.
    pub fn site_lock(&self, base_url: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock_for(&self.site_locks, base_url)
    }

    /// `None` se o FlareSolverr responde; senão a descrição do erro. Reaproveitado por 30s.
    pub async fn check_reachable(&self) -> Option<String> {
        if let Some((at, error)) = &self.state().reachable {
            if at.elapsed() < REACHABLE_CHECK_TTL {
                return error.clone();
            }
        }
        let error = match self.client.get(&self.api_url).timeout(Duration::from_secs(2)).send().await {
            Ok(r) if [200, 404, 405].contains(&r.status().as_u16()) => None,
            Ok(r) => Some(format!("Status {}", r.status().as_u16())),
            Err(e) if e.is_timeout() => Some("Connection timeout".into()),
            Err(e) if e.is_connect() => Some("Connection refused".into()),
            Err(e) => Some(format!("{}: {e}", describe(&e))),
        };
        self.state().reachable = Some((Instant::now(), error.clone()));
        error
    }

    fn should_log(&self, key: &str) -> bool {
        let mut state = self.state();
        let now = Instant::now();
        if state.last_log.get(key).is_some_and(|t| now.duration_since(*t) < LOG_REPEAT_WINDOW) {
            return false;
        }
        state.last_log.retain(|_, t| now.duration_since(*t) < Duration::from_secs(300));
        state.last_log.insert(key.to_string(), now);
        true
    }

    fn log_http_error(&self, url: &str, status: &str, detail: &str) {
        let reason = error_reason(detail);
        let (host, path) = match url::Url::parse(url) {
            Ok(u) => (u.host_str().unwrap_or(url).to_string(), u.path().to_string()),
            Err(_) => (url.to_string(), String::new()),
        };
        let mut slug: String = path.trim_matches('/').rsplit('/').next().unwrap_or("").to_string();
        if slug.chars().count() > 48 {
            slug = format!("{}...", slug.chars().take(45).collect::<String>());
        }
        let target = if slug.is_empty() { host } else { format!("{host}/{slug}") };
        let message = format!("FlareSolverr erro {status}: {target} ({reason})");
        if self.should_log(&format!("fs_err_{url}")) {
            tracing::warn!("{message}");
            if !detail.is_empty() {
                tracing::debug!("FlareSolverr detalhe: {}", detail.chars().take(300).collect::<String>());
            }
        } else {
            tracing::debug!("{message}");
        }
    }

    async fn post(&self, payload: &Value, timeout: Duration) -> Result<reqwest::Response, reqwest::Error> {
        self.client.post(&self.api_url).json(payload).timeout(timeout).send().await
    }

    async fn validate_session(&self, session_id: &str) -> bool {
        if self.state().validated.get(session_id).is_some_and(|at| at.elapsed() < SESSION_VALIDATION_TTL) {
            return true;
        }
        let valid = self.list_has_session(session_id).await;
        let mut state = self.state();
        if valid {
            state.validated.retain(|_, at| at.elapsed() < SESSION_VALIDATION_TTL);
            state.validated.insert(session_id.to_string(), Instant::now());
        } else {
            state.validated.remove(session_id);
        }
        valid
    }

    /// `true` também quando a lista não pôde ser lida (na dúvida, a sessão é mantida).
    async fn list_has_session(&self, session_id: &str) -> bool {
        let response = match self.post(&json!({"cmd": "sessions.list"}), Duration::from_secs(10)).await {
            Ok(r) => r,
            Err(_) => return true,
        };
        let Ok(body) = response.error_for_status().map(|r| r.json::<Value>()) else {
            return true;
        };
        let Ok(body) = body.await else {
            return true;
        };
        let valid = body
            .get("sessions")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|s| s.as_str() == Some(session_id)));
        if !valid {
            tracing::debug!("FlareSolverr: sessão {}... não encontrada na lista", short(session_id));
        }
        valid
    }

    fn prune_expired(&self, state: &mut State) -> usize {
        let ttl = Duration::from_secs(if self.session_ttl > 0 { self.session_ttl } else { 8 * 3600 });
        let before = state.active.len();
        state.active.retain(|_, created| created.elapsed() < ttl);
        if state.active.len() < before {
            tracing::debug!("FlareSolverr: {} sessão(ões) expirada(s) liberada(s) do limite", before - state.active.len());
        }
        state.active.len()
    }

    fn can_create_session(&self) -> bool {
        let mut state = self.state();
        let active = self.prune_expired(&mut state);
        if active >= self.max_sessions {
            tracing::warn!(
                "FlareSolverr: limite de sessões atingido ({active}/{}). Sites com Cloudflare vão cair para requisição direta.",
                self.max_sessions
            );
            return false;
        }
        true
    }

    fn add_active(&self, session_id: &str) {
        let mut state = self.state();
        state.active.insert(session_id.to_string(), Instant::now());
        tracing::debug!("FlareSolverr: sessão criada ({}/{})", state.active.len(), self.max_sessions);
    }

    fn remove_active(&self, session_id: &str) {
        let mut state = self.state();
        state.active.remove(session_id);
        state.validated.remove(session_id);
        tracing::debug!("FlareSolverr: sessão removida ({}/{})", state.active.len(), self.max_sessions);
    }

    async fn redis_enabled(&self) -> bool {
        self.redis.connection().await.is_some()
    }

    async fn create_session(&self, base_url: &str, redis_on: bool) -> Option<String> {
        let failure_key = keys::flaresolverr_session_creation_failure(base_url);
        let session_key = keys::flaresolverr_session(base_url);
        if redis_on && self.redis.exists(&failure_key).await {
            tracing::warn!("FlareSolverr: falha recente ao criar sessão para {base_url}, aguardando antes de tentar novamente");
            return None;
        }

        if !self.can_create_session() {
            if redis_on {
                if let Some(cached) = self.redis.get_string(&session_key).await {
                    if self.validate_session(&cached).await {
                        tracing::debug!("FlareSolverr: reutilizando sessão (limite)");
                        return Some(cached);
                    }
                }
            }
            tracing::warn!("Não é possível criar nova sessão FlareSolverr. Limite atingido ({} sessões).", self.max_sessions);
            return None;
        }

        let session_id = format!("dfindexer_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let mut payload = json!({"cmd": "sessions.create", "session": session_id});
        if let Some(proxy) = &self.proxy {
            payload["proxy"] = proxy.clone();
        }

        let result = match self.post(&payload, self.create_timeout).await.and_then(|r| r.error_for_status()) {
            Ok(r) => r.json::<Value>().await,
            Err(e) => Err(e),
        };
        let body = match result {
            Ok(body) => body,
            Err(e) => {
                if e.is_timeout() {
                    tracing::warn!(
                        "Timeout ao criar sessão FlareSolverr (FlareSolverr pode estar demorando para iniciar Chrome). Tente novamente em alguns segundos."
                    );
                } else if e.is_status() {
                    tracing::error!(
                        "FlareSolverr retornou erro HTTP ao criar sessão para {base_url}: {e}. O FlareSolverr pode estar com problemas (Chrome/chromedriver crashando)."
                    );
                } else if e.is_connect() {
                    tracing::warn!("FlareSolverr não está acessível em {}. Verifique se o serviço está rodando e acessível.", self.api_url);
                } else {
                    tracing::error!("Erro ao criar sessão FlareSolverr para {base_url}: {}", describe(&e));
                }
                if redis_on {
                    self.redis.set_ex(&failure_key, SESSION_CREATION_FAILURE_TTL, "1").await;
                }
                return None;
            }
        };

        let created = body
            .get("session")
            .and_then(Value::as_str)
            .filter(|_| body.get("status").and_then(Value::as_str) == Some("ok"))
            .map(str::to_string);
        let Some(created) = created else {
            tracing::warn!("Falha ao criar sessão FlareSolverr: {body}");
            return None;
        };

        if redis_on {
            self.redis.delete(&failure_key).await;
        }
        self.add_active(&created);

        if redis_on {
            match self.redis.get_string(&session_key).await {
                None => {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    self.redis.set_ex(&session_key, self.session_ttl, &created).await;
                    self.redis
                        .set_ex(&keys::flaresolverr_created(base_url), self.session_ttl, now.to_string())
                        .await;
                    tracing::debug!(
                        "FlareSolverr: sessão criada e salva no cache para {base_url} (ID: {}...)",
                        short(&created)
                    );
                }
                Some(existing) => {
                    tracing::debug!(
                        "FlareSolverr: sessão já existe no cache para {base_url}, usando existente (ID: {}...)",
                        short(&existing)
                    );
                    let _ = self
                        .post(&json!({"cmd": "sessions.destroy", "session": created}), Duration::from_secs(5))
                        .await;
                    self.remove_active(&created);
                    return Some(existing);
                }
            }
        }
        tracing::debug!("FlareSolverr: sessão criada para {base_url} (ID: {}...)", short(&created));
        Some(created)
    }

    /// Sessão do site: reaproveita a do cache (validando no FlareSolverr) ou cria uma nova.
    pub async fn get_or_create_session(&self, base_url: &str) -> Option<String> {
        let redis_on = self.redis_enabled().await;
        let session_key = keys::flaresolverr_session(base_url);

        if redis_on {
            match self.redis.get_string(&session_key).await {
                Some(cached) => {
                    if self.validate_session(&cached).await {
                        if self.should_log(&format!("reused_{base_url}")) {
                            tracing::info!(
                                "FlareSolverr: sessão encontrada e reutilizada para {base_url} (ID: {}...)",
                                short(&cached)
                            );
                        }
                        return Some(cached);
                    }
                    if self.redis.get_string(&session_key).await.as_deref() == Some(cached.as_str()) {
                        tracing::warn!(
                            "FlareSolverr: sessão inválida detectada, removendo do cache para {base_url} (ID: {}...)",
                            short(&cached)
                        );
                        self.redis.delete(&session_key).await;
                        self.redis.delete(&keys::flaresolverr_created(base_url)).await;
                    }
                }
                None => tracing::debug!("FlareSolverr: nenhuma sessão encontrada no cache para {base_url}"),
            }
        } else {
            let cached = self.state().shared.get(base_url).cloned();
            if let Some((id, expires)) = cached {
                if Instant::now() < expires && self.validate_session(&id).await {
                    return Some(id);
                }
                tracing::debug!("FlareSolverr: sessão inválida/expirada no cache compartilhado, removendo para {base_url}");
                self.state().shared.remove(base_url);
            }
        }

        let creation_lock = lock_for(&self.creation_locks, base_url);
        let _guard = creation_lock.lock().await;
        if redis_on {
            if let Some(cached) = self.redis.get_string(&session_key).await {
                if self.validate_session(&cached).await {
                    tracing::debug!(
                        "FlareSolverr: sessão já foi criada por outra tarefa para {base_url} (ID: {}...)",
                        short(&cached)
                    );
                    return Some(cached);
                }
            }
        }
        let session = self.create_session(base_url, redis_on).await;
        if !redis_on {
            if let Some(id) = &session {
                let expires = Instant::now() + Duration::from_secs(self.session_ttl);
                self.state().shared.insert(base_url.to_string(), (id.clone(), expires));
            }
        }
        session
    }

    async fn invalidate_session(&self, session_id: &str, base_url: &str) {
        let session_key = keys::flaresolverr_session(base_url);
        if self.redis.get_string(&session_key).await.as_deref() == Some(session_id) {
            tracing::debug!("FlareSolverr: invalidando sessão do cache para {base_url}");
            self.redis.delete(&session_key).await;
            self.redis.delete(&keys::flaresolverr_created(base_url)).await;
        }
        {
            let mut state = self.state();
            if state.shared.get(base_url).is_some_and(|(id, _)| id == session_id) {
                state.shared.remove(base_url);
            }
        }
        self.remove_active(session_id);
    }

    /// POST com corpo JSON pelo navegador do FlareSolverr (verificação de acesso do Starck).
    /// Devolve o corpo da resposta, ou a mensagem de erro.
    pub async fn post_json(&self, url: &str, session_id: &str, post_data: &str, referer: &str) -> Result<String, String> {
        let mut payload = json!({
            "cmd": "request.post",
            "url": url,
            "session": session_id,
            "postData": post_data,
            "headers": {"Content-Type": "application/json; charset=UTF-8", "Referer": referer},
            "maxTimeout": 60000,
        });
        if let Some(proxy) = &self.proxy {
            payload["proxy"] = proxy.clone();
        }
        let response = self.post(&payload, Duration::from_secs(90)).await.map_err(|e| describe(&e))?;
        let response = response.error_for_status().map_err(|_| "HTTPError".to_string())?;
        let body: Value = response.json().await.map_err(|e| describe(&e))?;
        if body.get("status").and_then(Value::as_str) != Some("ok") {
            return Err(body.get("message").and_then(Value::as_str).unwrap_or("erro desconhecido").to_string());
        }
        Ok(body.pointer("/solution/response").and_then(Value::as_str).unwrap_or("").to_string())
    }

    /// Busca a URL pelo navegador do FlareSolverr. `None` em qualquer falha.
    pub async fn solve(&self, url: &str, session_id: &str, base_url: &str) -> Option<String> {
        let mut payload = json!({
            "cmd": "request.get",
            "url": url,
            "session": session_id,
            "maxTimeout": self.solve_timeout * 1000,
        });
        if let Some(proxy) = &self.proxy {
            payload["proxy"] = proxy.clone();
        }
        let response = match self.post(&payload, Duration::from_secs(self.solve_timeout + 30)).await {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                tracing::warn!("Timeout ao resolver {url} via FlareSolverr");
                return None;
            }
            Err(e) if e.is_connect() => {
                tracing::error!("Erro ao resolver {}... via FlareSolverr: conexão recusada ou indisponível", preview(url));
                return None;
            }
            Err(e) => {
                tracing::error!("Erro ao resolver {}... via FlareSolverr: {}", preview(url), describe(&e));
                return None;
            }
        };

        let status = response.status();
        if status.as_u16() == 500 {
            let text = response.text().await.unwrap_or_default();
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| text.chars().take(200).collect());
            let temporary = !detail.is_empty() && {
                let lower = detail.to_lowercase();
                !is_session_gone(&detail) && (is_browser_error(&detail) || lower.contains("can't start new thread"))
            };
            if temporary {
                tracing::debug!("FlareSolverr: erro temporário detectado para {}...: {}", preview(url), detail.chars().take(100).collect::<String>());
            } else {
                self.log_http_error(url, "500", &detail);
            }
            if is_session_gone(&detail) {
                self.invalidate_session(session_id, base_url).await;
            }
            return None;
        }
        if !status.is_success() {
            tracing::error!("Erro ao resolver {}... via FlareSolverr: HTTPError", preview(url));
            return None;
        }

        let body: Value = match response.json().await {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("Erro ao resolver {}... via FlareSolverr: {}", preview(url), describe(&e));
                return None;
            }
        };
        if body.get("status").and_then(Value::as_str) == Some("ok") {
            let html = body.pointer("/solution/response").and_then(Value::as_str).unwrap_or("");
            if html.is_empty() {
                tracing::warn!("FlareSolverr retornou resposta vazia para {}... (status=ok mas response vazio)", preview(url));
                return None;
            }
            if let Some(code) = browser_error_code(html) {
                let hint = if code.contains("PROXI") || code.contains("PROXY") || code.contains("TUNNEL") || code.contains("SOCKS") {
                    " - confira PROXY_TYPE/PROXY_HOST/PROXY_PORT (o Chrome do FlareSolverr não conseguiu usar o proxy)"
                } else {
                    ""
                };
                if self.should_log(&format!("neterror:{base_url}:{code}")) {
                    tracing::warn!("FlareSolverr: o navegador não abriu {}... ({code}){hint}", preview(url));
                }
                if !hint.is_empty() {
                    // A sessão guarda o proxy com que foi criada: descarta para criar outra com o
                    // proxy atual (sessões antigas tinham o proxy em formato que o Chrome recusa)
                    self.invalidate_session(session_id, base_url).await;
                    let _ = self
                        .post(&json!({"cmd": "sessions.destroy", "session": session_id}), Duration::from_secs(5))
                        .await;
                }
                return None;
            }
            if is_challenge_page(html) {
                tracing::warn!("FlareSolverr: verificação do Cloudflare não resolvida para {}...", preview(url));
                return None;
            }
            return Some(html.to_string());
        }

        let message = body.get("message").and_then(Value::as_str).unwrap_or("Erro desconhecido");
        let status = body.get("status").and_then(Value::as_str).unwrap_or("unknown");
        self.log_http_error(url, status, message);
        if is_session_gone(message) {
            self.invalidate_session(session_id, base_url).await;
        } else if is_browser_error(message) {
            tracing::debug!(
                "FlareSolverr: erro temporário do Chrome detectado, mantendo sessão: {}",
                message.chars().take(100).collect::<String>()
            );
        }
        None
    }
}
