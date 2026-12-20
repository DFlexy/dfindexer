// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::TcpListener;

use dfindexer::cache::store::RedisStore;
use dfindexer::config::Config;
use dfindexer::http::HttpContext;
use dfindexer::state::AppState;
use dfindexer::{api, logging, scrapers};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (config, warnings) = Config::from_env();

    // `dfindexer healthcheck`: usado pelo HEALTHCHECK do Docker (a imagem não tem curl)
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        std::process::exit(if healthcheck(config.port) { 0 } else { 1 });
    }

    logging::init(config.log_level, &config.log_format);
    logging::print_support_banner(&config.log_format);
    for warning in &warnings {
        tracing::warn!("[[ Config inválida ]] - {warning}");
    }

    let redis = RedisStore::connect(&config).await;
    let http = Arc::new(HttpContext::new(&config, redis.clone())?);
    check_flaresolverr(&http).await;

    let port = config.port;
    let state = Arc::new(AppState::new(config, redis, http));
    let app = api::router(state);

    let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await?;
    tracing::info!("Servidor iniciado na porta {port}");
    tracing::info!(
        "Scrapers disponíveis: {:?}",
        scrapers::all().iter().map(|s| s.id).collect::<Vec<_>>()
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn check_flaresolverr(http: &HttpContext) {
    match &http.flaresolverr {
        None => tracing::warn!("[[ FlareSolverr Não Conectado ]] - FLARESOLVERR_ADDRESS não configurado"),
        Some(fs) => match fs.check_reachable().await {
            None => tracing::info!("[[ FlareSolverr Conectado ]]"),
            Some(error) => tracing::warn!("[[ FlareSolverr Não Conectado ]] - {error}"),
        },
    }
}

fn healthcheck(port: u16) -> bool {
    use std::io::{Read, Write};
    use std::time::Duration;

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let request = "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = [0u8; 32];
    let read = stream.read(&mut response).unwrap_or(0);
    response[..read].starts_with(b"HTTP/1.1 200")
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut sig) = signal(SignalKind::terminate()) {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Encerrando servidor");
}
