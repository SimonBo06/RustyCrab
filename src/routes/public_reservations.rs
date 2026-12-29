use axum::{
    extract::{Path, Query, State},
    Json,
};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{error::ApiError, models::Reservation, state::AppState};

#[derive(Debug, Deserialize)]
pub struct ReservationFilter {
    pub room_id: Option<Uuid>,
    pub before: Option<NaiveDate>,
    pub after: Option<NaiveDate>,
}

pub async fn list(
    State(state): State<AppState>,
    Query(filter): Query<ReservationFilter>,
) -> Result<Json<Value>, ApiError> {
    let reservations = sqlx::query_as::<_, Reservation>(
        r#"SELECT id, name, comment, "from", "to", room_id, deleted_at
           FROM reservations
           WHERE deleted_at IS NULL
             AND ($1::uuid IS NULL OR room_id = $1)
             AND ($2::date IS NULL OR "from" <= $2)
             AND ($3::date IS NULL OR "to" >= $3)
           ORDER BY "from", id"#,
    )
    .bind(filter.room_id)
    .bind(filter.before)
    .bind(filter.after)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(json!({ "reservations": reservations })))
}

pub async fn get_one(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Reservation>, ApiError> {
    sqlx::query_as::<_, Reservation>(
        r#"SELECT id, name, comment, "from", "to", room_id, deleted_at
           FROM reservations
           WHERE id = $1 AND deleted_at IS NULL"#,
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .map(Json)
    .ok_or(ApiError::NotFound)
}