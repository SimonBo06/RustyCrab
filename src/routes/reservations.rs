use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderValue, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};

use crate::{error::ApiError, models::Reservation};

use serde::Deserialize;

use serde_json::json;

use sqlx::PgPool;

use std::hash::{Hash, Hasher};

#[derive(Debug, Deserialize)]

pub struct ListParams {
    include_deleted: Option<String>,

    room_id: Option<String>,

    before: Option<String>,

    after: Option<String>,
}

const SELECT: &str = r#"SELECT id::text AS id, name, comment,

    "from"::text AS "from", "to"::text AS "to", room_id::text AS room_id,

    to_char(deleted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS deleted_at

    FROM reservations"#;

pub fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',

            _ => c.is_ascii_digit() || ('a'..='f').contains(&c),
        })
}

pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();

    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

async fn query_list(
    pool: &PgPool,

    p: &ListParams,

    include_deleted: bool,
) -> Result<Vec<Reservation>, ApiError> {
    if p.room_id.as_deref().is_some_and(|v| !is_uuid(v))
        || p.before.as_deref().is_some_and(|v| !is_date(v))
        || p.after.as_deref().is_some_and(|v| !is_date(v))
    {
        return Err(ApiError::BadRequest);
    }

    let sql = format!(
        r#"{SELECT} WHERE ($1 OR deleted_at IS NULL)

           AND ($2::uuid IS NULL OR room_id = $2::uuid)

           AND ($3::date IS NULL OR "from" < $3::date)

           AND ($4::date IS NULL OR "to" > $4::date)

           ORDER BY "from", id"#
    );

    let rows = sqlx::query_as::<_, Reservation>(&sql)
        .bind(include_deleted)
        .bind(p.room_id.clone())
        .bind(p.before.clone())
        .bind(p.after.clone())
        .fetch_all(pool)
        .await?;

    Ok(rows)
}

pub async fn find(pool: &PgPool, id: &str) -> Result<Option<Reservation>, ApiError> {
    if !is_uuid(id) {
        return Ok(None);
    }

    let sql = format!("{SELECT} WHERE id = $1::uuid");

    let row = sqlx::query_as::<_, Reservation>(&sql)
        .bind(id.to_string())
        .fetch_optional(pool)
        .await?;

    Ok(row)
}

fn with_etag(r: Reservation) -> Response {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    r.hash(&mut h);
    let etag = format!("\"{:016x}\"", h.finish());

    let mut resp = Json(r).into_response();

    if let Ok(v) = HeaderValue::from_str(&etag) {
        resp.headers_mut().insert(header::ETAG, v);
    }

    resp
}

async fn list_public(
    State(pool): State<PgPool>,
    Query(p): Query<ListParams>,
) -> Result<Response, ApiError> {
    let list = query_list(&pool, &p, false).await?;
    Ok(Json(json!({ "reservations": list })).into_response())
}

async fn get_public(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match find(&pool, &id).await? {
        Some(r) if r.deleted_at.is_none() => Ok(Json(r).into_response()),
        _ => Err(ApiError::NotFound),
    }
}

async fn list_all(
    State(pool): State<PgPool>,
    Query(p): Query<ListParams>,
) -> Result<Response, ApiError> {
    let include_deleted = p.include_deleted.as_deref() == Some("true");
    let list = query_list(&pool, &p, include_deleted).await?;
    Ok(Json(json!({ "reservations": list })).into_response())
}

async fn get_one(State(pool): State<PgPool>, Path(id): Path<String>) -> Result<Response, ApiError> {
    match find(&pool, &id).await? {
        Some(r) => Ok(with_etag(r)),
        None => Err(ApiError::NotFound),
    }
}

pub fn router<S: Clone + Send + Sync + 'static>(pool: PgPool) -> Router<S> {
    let public = Router::new()
        .route("/public-reservations", get(list_public))
        .route("/public-reservations/:id", get(get_public));

    let private = Router::new()
        .route("/reservations", get(list_all))
        .route("/reservations/:id", get(get_one))
        .route_layer(middleware::from_fn(crate::auth::require_auth));

    public.merge(private).with_state(pool)
}
