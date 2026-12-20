//! Conexão com o Redis. Se o Redis estiver fora, tenta reconectar no máximo a cada 30s
//! (em vez de pagar o timeout de conexão em toda requisição). Depois de conectado, o
//! `ConnectionManager` reconecta sozinho.

use std::sync::Arc;
use std::time::{Duration, Instant};

use redis::aio::ConnectionManager;
use tokio::sync::Mutex;

use crate::config::Config;

const RECONNECT_COOLDOWN: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Limite de cada comando: um Redis travado (sem cair) não pode segurar a busca.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// Executa um comando com [`COMMAND_TIMEOUT`]; estouro vira erro como os outros.
async fn timed<T>(future: impl std::future::Future<Output = redis::RedisResult<T>>) -> redis::RedisResult<T> {
    match tokio::time::timeout(COMMAND_TIMEOUT, future).await {
        Ok(result) => result,
        Err(_) => Err(redis::RedisError::from((redis::ErrorKind::IoError, "timeout no comando do Redis"))),
    }
}

#[derive(Clone)]
pub struct RedisStore {
    inner: Arc<Inner>,
}

struct Inner {
    url: Option<String>,
    state: Mutex<ConnState>,
}

#[derive(Default)]
struct ConnState {
    conn: Option<ConnectionManager>,
    last_attempt: Option<Instant>,
}

impl RedisStore {
    pub async fn connect(config: &Config) -> Self {
        let url = config
            .redis_host
            .as_ref()
            .map(|host| format!("redis://{host}:{}/{}", config.redis_port, config.redis_db));
        let store = Self {
            inner: Arc::new(Inner {
                url,
                state: Mutex::new(ConnState::default()),
            }),
        };

        match (store.inner.url.is_some(), store.connection().await.is_some()) {
            (_, true) => tracing::info!("[[ Redis Conectado ]]"),
            (true, false) => tracing::warn!("[[ Redis Não Conectado ]]"),
            (false, false) => {
                tracing::warn!("[[ Redis Não Conectado ]] - REDIS_HOST não configurado")
            }
        }
        store
    }

    /// Conexão pronta para uso, ou `None` se o Redis não está configurado/disponível.
    pub async fn connection(&self) -> Option<ConnectionManager> {
        let url = self.inner.url.as_ref()?;
        let mut state = self.inner.state.lock().await;

        if let Some(conn) = &state.conn {
            return Some(conn.clone());
        }
        if state
            .last_attempt
            .is_some_and(|t| t.elapsed() < RECONNECT_COOLDOWN)
        {
            return None;
        }
        state.last_attempt = Some(Instant::now());

        let client = match redis::Client::open(url.as_str()) {
            Ok(c) => c,
            Err(e) => {
                tracing::debug!("[Redis] URL inválida: {e}");
                return None;
            }
        };
        match tokio::time::timeout(CONNECT_TIMEOUT, ConnectionManager::new(client)).await {
            Ok(Ok(conn)) => {
                state.conn = Some(conn.clone());
                Some(conn)
            }
            Ok(Err(e)) => {
                tracing::debug!("[Redis] Falha ao conectar: {e}");
                None
            }
            Err(_) => {
                tracing::debug!("[Redis] Timeout ao conectar");
                None
            }
        }
    }

    /// `GET` de um valor binário. Erros contam como ausência.
    pub async fn get_bytes(&self, key: &str) -> Option<Vec<u8>> {
        let mut conn = self.connection().await?;
        let result: redis::RedisResult<Option<Vec<u8>>> = timed(redis::cmd("GET").arg(key).query_async(&mut conn)).await;
        match result {
            Ok(value) => value.filter(|v| !v.is_empty()),
            Err(e) => {
                tracing::debug!("[Redis] Erro no GET: {e}");
                None
            }
        }
    }

    pub async fn get_string(&self, key: &str) -> Option<String> {
        self.get_bytes(key).await.map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// `SETEX`. Devolve `false` se o Redis não está disponível ou falhou.
    pub async fn set_ex(&self, key: &str, ttl_secs: u64, value: impl AsRef<[u8]>) -> bool {
        let Some(mut conn) = self.connection().await else {
            return false;
        };
        let mut cmd = redis::cmd("SETEX");
        cmd.arg(key).arg(ttl_secs.max(1)).arg(value.as_ref());
        let result: redis::RedisResult<()> = timed(cmd.query_async(&mut conn)).await;
        result.map_err(|e| tracing::debug!("[Redis] Erro no SETEX: {e}")).is_ok()
    }

    pub async fn exists(&self, key: &str) -> bool {
        let Some(mut conn) = self.connection().await else {
            return false;
        };
        let result: redis::RedisResult<i64> = timed(redis::cmd("EXISTS").arg(key).query_async(&mut conn)).await;
        result.unwrap_or(0) > 0
    }

    pub async fn delete(&self, key: &str) {
        if let Some(mut conn) = self.connection().await {
            let _: redis::RedisResult<i64> = timed(redis::cmd("DEL").arg(key).query_async(&mut conn)).await;
        }
    }

    /// Executa um comando qualquer. `None` se o Redis está fora ou o comando falhou.
    pub async fn query<T: redis::FromRedisValue>(&self, cmd: &redis::Cmd) -> Option<T> {
        let mut conn = self.connection().await?;
        match timed(cmd.query_async(&mut conn)).await {
            Ok(value) => Some(value),
            Err(e) => {
                tracing::debug!("[Redis] Erro no comando: {e}");
                None
            }
        }
    }

    /// Executa vários comandos numa ida só (pipeline sem transação).
    pub async fn query_pipeline<T: redis::FromRedisValue>(&self, pipe: &redis::Pipeline) -> Option<T> {
        let mut conn = self.connection().await?;
        match timed(pipe.query_async(&mut conn)).await {
            Ok(value) => Some(value),
            Err(e) => {
                tracing::debug!("[Redis] Erro no pipeline: {e}");
                None
            }
        }
    }

    /// `true` se o Redis está configurado (não garante que está conectado agora).
    pub fn is_configured(&self) -> bool {
        self.inner.url.is_some()
    }

    /// Conta as chaves que casam com o padrão usando SCAN (não bloqueia o Redis como KEYS).
    pub async fn count_keys(&self, pattern: &str) -> u64 {
        let Some(mut conn) = self.connection().await else {
            return 0;
        };
        let mut cursor: u64 = 0;
        let mut total: u64 = 0;
        loop {
            let mut cmd = redis::cmd("SCAN");
            cmd.arg(cursor).arg("MATCH").arg(pattern).arg("COUNT").arg(1000);
            let result: redis::RedisResult<(u64, Vec<String>)> = timed(cmd.query_async(&mut conn)).await;
            match result {
                Ok((next, keys)) => {
                    total += keys.len() as u64;
                    if next == 0 {
                        return total;
                    }
                    cursor = next;
                }
                Err(e) => {
                    tracing::debug!("[Redis] Erro ao contar chaves: {e}");
                    return total;
                }
            }
        }
    }
}
