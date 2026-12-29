use axum::{extract::State, http::StatusCode, Json};
use serde_json::{json, Value};

use crate::state::AppState;

pub async fn live() -> Json<Value> {
    Json(json!({ "live": true }))
}

pub async fn ready(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let body = readiness(&state).await;
    let status = if body["ready"] == json!(true) {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(body))
}

pub async fn health(State(state): State<AppState>) -> Json<Value> {
    let mut body = readiness(&state).await;
    body["live"] = json!(true);
    Json(body)
}

async fn readiness(state: &AppState) -> Value {
    let db_connected = sqlx::query("SELECT 1").execute(&state.db).await.is_ok();
    let assets_live = assets_live(state).await;
    json!({
        "ready": db_connected && assets_live,
        "databases": { "reservations": { "connected": db_connected } },
        "assets": { "live": assets_live },
    })
}

async fn assets_live(state: &AppState) -> bool {
    let url = format!("{}/api/v3/assets/health/live", state.config.assets_api_host);
    match state.http.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => resp
            .json::<Value>()
            .await
            .map(|v| v["live"] == json!(true))
            .unwrap_or(false),
        Ok(resp) => {
            tracing::warn!(status = %resp.status(), %url, "assets service not live");
            false
        }
        Err(err) => {
            tracing::warn!(error = %err, %url, "assets service unreachable");
            false
        }
    }
}