//! The Imago server: photos on disk, a database of what is known about them,
//! and an HTTP interface to both. `docs/architecture.md` explains how the parts fit.

pub mod api;
pub mod auth;
pub mod config;
pub mod error;
pub mod files;
pub mod ingest;
pub mod media;
pub mod previews;
pub mod query;
pub mod scan;
pub mod share;
pub mod store;
pub mod web;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderValue, header};
use tower_http::compression::CompressionLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use crate::files::Files;
use crate::previews::Queue;
use crate::store::Store;

pub struct App {
    pub store: Store,
    pub files: Files,
    pub previews: Queue,
    pub logins: auth::Logins,
    /// Scans one at a time.
    pub scanning: tokio::sync::Mutex<()>,
}

pub type AppState = Arc<App>;

pub fn router(app: AppState, web: Option<PathBuf>) -> anyhow::Result<Router> {
    let mut router = Router::new()
        // Photos are compressed already.
        .nest(
            "/api",
            api::routes().layer(CompressionLayer::new()).merge(media::routes()).merge(share::routes()),
        )
        .with_state(app);
    if let Some(dir) = web {
        router = router.fallback_service(web::routes(&dir)?);
    }
    let set = |name, value| SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value));
    Ok(router
        .layer(set(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(set(header::REFERRER_POLICY, "no-referrer"))
        .layer(TraceLayer::new_for_http().make_span_with(|request: &axum::extract::Request| {
            // Not the whole address: that of a shared album is a secret.
            let path = request.uri().path();
            let path =
                if path.starts_with("/api/shared/") || path.starts_with("/s/") { "(shared)" } else { path };
            tracing::debug_span!("request", method = %request.method(), path)
        })))
}
