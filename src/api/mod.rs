pub mod content;
pub mod error;

use axum::{Router, routing::get};
use tower_http::{compression::CompressionLayer, trace::TraceLayer};

use crate::{db::Database, schema::registry::SharedRegistry};
use error::ApiError;

#[derive(Clone)]
pub struct AppState {
    pub database: Database,
    pub registry: SharedRegistry,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route(
            "/api/{collection}",
            get(content::list).post(content::create),
        )
        .route("/api/{collection}/{id}", get(content::find))
        .fallback(async || ApiError::NotFound)
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
