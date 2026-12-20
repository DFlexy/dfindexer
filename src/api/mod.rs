mod handlers;

use axum::routing::get;
use axum::Router;

use crate::state::SharedState;

pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/", get(handlers::index))
        .route("/health", get(handlers::health))
        .route("/indexer", get(handlers::indexer_all))
        .route("/indexers/{site_name}", get(handlers::indexer_site))
        .route("/api", get(handlers::search_page))
        .with_state(state)
}
