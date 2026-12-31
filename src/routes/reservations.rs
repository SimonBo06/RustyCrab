use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};

use serde::Deserialize;

use serde_json::json;

use sqlx::PgPool;

use std::hash::{Hash, Hasher};

use crate::{error::ApiError, models::Reservation, state::AppState};

#[derive(Debug, Deserialize)]

pub struct ListParams {
    include_deleted: Option<String>,

    room_id: Option<String>,

    before: Option<String>,

    after: Option<String>,
}

/// Request body for creating a reservation (ReservationPrototype).

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]

pub struct Prototype {
    pub name: String,

    #[serde(default)]
    pub comment: Option<String>,

    pub from: String,

    pub to: String,

    pub room_id: String,
}

const COLS: &str = r#"id::text AS id, name, comment,

    "from"::text AS "from", "to"::text AS "to", room_id::text AS room_id,

    to_char(deleted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS deleted_at"#;

const EXTRA_CHARS: &str = "äöüÄÖÜßĉĝĥĵŝŭĈĜĤIĴŜŬ";

// ---------- validation helpers ----------

pub fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',

            _ => c.is_ascii_digit() || ('a'..='f').contains(&c),
        })
}

/// YYYY-MM-DD and a real calendar date.

pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();

    if b.len() != 10
        || !b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        return false;
    }

    let num = |r: std::ops::Range<usize>| s[r].parse::<u32>().unwrap_or(0);

    let (y, m, d) = (num(0..4), num(5..7), num(8..10));

    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;

    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,

        4 | 6 | 9 | 11 => 30,

        2 if leap => 29,

        2 => 28,

        _ => return false,
    };

    y >= 1 && (1..=max).contains(&d)
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '.' || EXTRA_CHARS.contains(c)
}

/// Words of allowed characters, separated by single spaces.

fn is_words(s: &str) -> bool {
    !s.is_empty()
        && s.split(' ')
            .all(|w| !w.is_empty() && w.chars().all(is_word_char))
}

/// Lines of words separated by LF, max 2048 chars, may be empty.

fn is_comment(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }

    if s.chars().count() > 2048 {
        return false;
    }

    let body = s.strip_suffix('\n').unwrap_or(s);

    body.split('\n').all(is_words)
}

fn validate(body: &Bytes) -> Result<Prototype, ApiError> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| {
        ApiError::BadRequest(
            "invalid_json",
            "The request body could not be parsed as JSON.".into(),
        )
    })?;

    let schema = |msg: &str| ApiError::BadRequest("schema_violation", msg.to_string());

    let p: Prototype = serde_json::from_value(value).map_err(|e| schema(&e.to_string()))?;

    if !is_words(&p.name) {
        return Err(schema(
            "`name` must contain printable characters only, separated by single spaces",
        ));
    }

    if p.comment.as_deref().is_some_and(|c| !is_comment(c)) {
        return Err(schema("`comment` has an invalid format"));
    }

    if !is_date(&p.from) || !is_date(&p.to) {
        return Err(schema("`from` and `to` must be valid dates (YYYY-MM-DD)"));
    }

    if !is_uuid(&p.room_id) {
        return Err(schema("`room_id` must be a lowercase uuid"));
    }

    if p.from >= p.to {
        return Err(ApiError::BadRequest(
            "invalid_date_range",
            "`from` must be strictly before `to`.".into(),
        ));
    }

    Ok(p)
}

// ---------- database / assets ----------

async fn query_list(
    pool: &PgPool,

    p: &ListParams,

    include_deleted: bool,
) -> Result<Vec<Reservation>, ApiError> {
    if p.room_id.as_deref().is_some_and(|v| !is_uuid(v))
        || p.before.as_deref().is_some_and(|v| !is_date(v))
        || p.after.as_deref().is_some_and(|v| !is_date(v))
    {
        return Err(ApiError::BadRequest(
            "schema_violation",
            "invalid query parameter".into(),
        ));
    }

    let sql = format!(
        r#"SELECT {COLS} FROM reservations WHERE ($1 OR deleted_at IS NULL)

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

    let sql = format!("SELECT {COLS} FROM reservations WHERE id = $1::uuid");

    let row = sqlx::query_as::<_, Reservation>(&sql)
        .bind(id.to_string())
        .fetch_optional(pool)
        .await?;

    Ok(row)
}

/// Room existence is checked via the assets API (required by the spec).

async fn check_room(state: &AppState, room_id: &str) -> Result<(), ApiError> {
    let url = format!(
        "{}/api/v3/assets/rooms/{room_id}",
        state.config.assets_api_host
    );

    let resp = state
        .http
        .get(&url)
        .send()
        .await
        .map_err(|e| ApiError::Internal(format!("assets request failed: {e}")))?;

    match resp.status().as_u16() {
        200..=299 => Ok(()),

        404 => Err(ApiError::BadRequest(
            "room_not_found",
            format!("The room `{room_id}` does not exist."),
        )),

        s => Err(ApiError::Internal(format!("assets returned {s} for {url}"))),
    }
}

/// Overlap check + insert in one transaction. The advisory lock per room

/// prevents two parallel requests from both passing the overlap check.

async fn insert(pool: &PgPool, p: &Prototype) -> Result<Reservation, ApiError> {
    let mut tx = pool.begin().await?;

    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(p.room_id.clone())
        .execute(&mut *tx)
        .await?;

    let conflict: Option<(String, String)> = sqlx::query_as(
        r#"SELECT "from"::text, "to"::text FROM reservations

           WHERE room_id = $1::uuid AND deleted_at IS NULL

             AND "from" < $3::date AND "to" > $2::date

           LIMIT 1"#,
    )
    .bind(p.room_id.clone())
    .bind(p.from.clone())
    .bind(p.to.clone())
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((f, t)) = conflict {
        return Err(ApiError::Conflict(
            "overlapping_reservation",
            format!(
                "The room `{}` is already reserved from `{f}` to `{t}`.",
                p.room_id
            ),
        ));
    }

    let sql = format!(
        r#"INSERT INTO reservations (name, comment, "from", "to", room_id)

           VALUES ($1, $2, $3::date, $4::date, $5::uuid) RETURNING {COLS}"#
    );

    let r = sqlx::query_as::<_, Reservation>(&sql)
        .bind(p.name.clone())
        .bind(p.comment.clone())
        .bind(p.from.clone())
        .bind(p.to.clone())
        .bind(p.room_id.clone())
        .fetch_one(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(r)
}

// ---------- responses ----------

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

fn created(r: Reservation, collection: &str, etag: bool) -> Response {
    let location = format!("/api/v4/reservations/{collection}/{}", r.id);

    let mut resp = if etag {
        with_etag(r)
    } else {
        Json(r).into_response()
    };

    *resp.status_mut() = StatusCode::CREATED;

    if let Ok(v) = HeaderValue::from_str(&location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }

    resp
}

// ---------- handlers ----------

async fn create(state: &AppState, body: &Bytes) -> Result<Reservation, ApiError> {
    let p = validate(body)?;

    check_room(state, &p.room_id).await?;

    insert(&state.db, &p).await
}

async fn list_public(
    State(state): State<AppState>,

    Query(p): Query<ListParams>,
) -> Result<Response, ApiError> {
    let list = query_list(&state.db, &p, false).await?;

    Ok(Json(json!({ "reservations": list })).into_response())
}

async fn get_public(
    State(state): State<AppState>,

    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match find(&state.db, &id).await? {
        Some(r) if r.deleted_at.is_none() => Ok(Json(r).into_response()),

        _ => Err(ApiError::NotFound),
    }
}

async fn create_public(State(state): State<AppState>, body: Bytes) -> Result<Response, ApiError> {
    let r = create(&state, &body).await?;

    Ok(created(r, "public-reservations", false))
}

async fn list_all(
    State(state): State<AppState>,

    Query(p): Query<ListParams>,
) -> Result<Response, ApiError> {
    let include_deleted = p.include_deleted.as_deref() == Some("true");

    let list = query_list(&state.db, &p, include_deleted).await?;

    Ok(Json(json!({ "reservations": list })).into_response())
}

async fn get_one(
    State(state): State<AppState>,

    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match find(&state.db, &id).await? {
        Some(r) => Ok(with_etag(r)),

        None => Err(ApiError::NotFound),
    }
}

async fn create_private(State(state): State<AppState>, body: Bytes) -> Result<Response, ApiError> {
    let r = create(&state, &body).await?;

    Ok(created(r, "reservations", true))
}

pub fn router() -> Router<AppState> {
    let public = Router::new()
        .route("/public-reservations", get(list_public).post(create_public))
        .route("/public-reservations/{id}", get(get_public));

    let private = Router::new()
        .route("/reservations", get(list_all).post(create_private))
        .route("/reservations/{id}", get(get_one))
        .route_layer(middleware::from_fn(crate::auth::require_auth));

    public.merge(private)
}
