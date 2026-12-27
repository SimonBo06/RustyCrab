
use axum::{routing::get, Json, Router};

use serde_json::{json, Value};

use std::env;

use tracing_subscriber::EnvFilter;

#[tokio::main]

async fn main() {

    tracing_subscriber::fmt()

        .json()

        .with_env_filter(EnvFilter::try_from_env("LOG_LEVEL").unwrap_or_else(|_| EnvFilter::new("info")))

        .init();

    let port = env::var("PORT").unwrap_or_else(|_| "3000".into());

    let app = Router::new()

        .route("/status", get(status))

        .route("/health/live", get(|| async { Json(json!({ "live": true })) }));

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}"))

        .await

        .expect("port konnte nicht gebunden werden");

    tracing::info!(%port, "reservations service started");

    axum::serve(listener, app).await.expect("server error");

}

async fn status() -> Json<Value> {

    // Felder an specs/v4/reservations-v4.yaml anpassen

    Json(json!({ "authors": ["Simon Boch"], "api_version": "4.0.0" }))

}

