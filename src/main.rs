mod auth;
mod config;
mod db;
mod error;
mod models;
mod routes;
mod state;

use std::{sync::Arc, time::Duration};

use axum::{Router, routing::get};
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use tracing_subscriber::EnvFilter;

use crate::{
    config::Config,
    routes::{health, public_reservations, status},
    state::AppState,
};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            EnvFilter::try_from_env("LOG_LEVEL").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_env();
    let port = config.port;

    let state = AppState {
        db: db::create_pool(&config),
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("failed to build http client"),
        config: Arc::new(config),
    };

    let api = Router::new()
        .route(
            "/status/auth",
            axum::routing::get(crate::auth::status_auth)
                .layer(axum::middleware::from_fn(crate::auth::require_auth)),
        )
        .route("/status", get(status::get_status))
        .route("/health", get(health::health))
        .route("/health/live", get(health::live))
        .route("/health/ready", get(health::ready))
        .route("/public-reservations", get(public_reservations::list))
        .route(
            "/public-reservations/:id",
            get(public_reservations::get_one),
        );

    let app = Router::new()
        .nest("/api/v4/reservations", api)
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::permissive())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}"))
        .await
        .expect("failed to bind port");
    tracing::info!(port, "reservations service started");
    axum::serve(listener, app).await.expect("server error");
}
