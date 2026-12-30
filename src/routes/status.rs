use axum::Json;
use serde_json::{Value, json};

pub async fn get_status() -> Json<Value> {
    Json(json!({ "authors": ["Simon Boch"], "api_version": "4.1.1" }))
}
