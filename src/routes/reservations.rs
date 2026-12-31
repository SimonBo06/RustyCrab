use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::hash::{Hash, Hasher};

use crate::{auth::Claims, error::ApiError, models::Reservation, state::AppState};

#[derive(Debug, Deserialize)]
pub struct ListParams {
    include_deleted: Option<String>,
    room_id: Option<String>,
    before: Option<String>,
    after: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteParams {
    permanent: Option<String>,
}

/// Request body for creating/replacing a reservation (ReservationPrototype).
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

type Tx<'a> = Transaction<'a, Postgres>;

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

fn schema(msg: &str) -> ApiError {
    ApiError::BadRequest("schema_violation", msg.to_string())
}

fn parse_json(body: &Bytes) -> Result<Value, ApiError> {
    serde_json::from_slice(body).map_err(|_| {
        ApiError::BadRequest(
            "invalid_json",
            "The request body could not be parsed as JSON.".into(),
        )
    })
}

fn validate_prototype(value: Value) -> Result<Prototype, ApiError> {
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

/// POST body: a plain prototype.
fn validate_create(body: &Bytes) -> Result<Prototype, ApiError> {
    validate_prototype(parse_json(body)?)
}

/// PUT body: prototype plus optional `deleted_at: null` (= restore).
fn validate_replacement(body: &Bytes) -> Result<(Prototype, bool), ApiError> {
    let mut value = parse_json(body)?;
    let restore = match value.as_object_mut().and_then(|o| o.remove("deleted_at")) {
        None => false,
        Some(Value::Null) => true,
        Some(_) => return Err(schema("`deleted_at` may only be null (restore)")),
    };
    Ok((validate_prototype(value)?, restore))
}

// ---------- etag ----------

fn etag_of(r: &Reservation) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    r.hash(&mut h);
    format!("\"{:016x}\"", h.finish())
}

/// true if no If-Match is given, or it matches the current ETag (or is `*`).
fn if_match_ok(headers: &HeaderMap, current: Option<&Reservation>) -> bool {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return true;
    };
    let Some(r) = current else {
        return false;
    };
    let etag = etag_of(r);
    value
        .to_str()
        .map(|s| s.split(',').map(str::trim).any(|t| t == "*" || t == etag))
        .unwrap_or(false)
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
        return Err(schema("invalid query parameter"));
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

/// Same as `find`, but locks the row until the transaction ends.
async fn find_for_update(tx: &mut Tx<'_>, id: &str) -> Result<Option<Reservation>, ApiError> {
    let sql = format!("SELECT {COLS} FROM reservations WHERE id = $1::uuid FOR UPDATE");
    let row = sqlx::query_as::<_, Reservation>(&sql)
        .bind(id.to_string())
        .fetch_optional(&mut **tx)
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

/// Serializes writes per room, so two parallel requests can't both pass the overlap check.
async fn lock_room(tx: &mut Tx<'_>, room_id: &str) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(room_id.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// 409 if another non-deleted reservation of the same room overlaps.
async fn check_overlap(
    tx: &mut Tx<'_>,
    p: &Prototype,
    exclude_id: Option<&str>,
) -> Result<(), ApiError> {
    let conflict: Option<(String, String)> = sqlx::query_as(
        r#"SELECT "from"::text, "to"::text FROM reservations
           WHERE room_id = $1::uuid AND deleted_at IS NULL
             AND "from" < $3::date AND "to" > $2::date
             AND ($4::uuid IS NULL OR id <> $4::uuid)
           LIMIT 1"#,
    )
    .bind(p.room_id.clone())
    .bind(p.from.clone())
    .bind(p.to.clone())
    .bind(exclude_id.map(str::to_string))
    .fetch_optional(&mut **tx)
    .await?;

    match conflict {
        Some((f, t)) => Err(ApiError::Conflict(
            "overlapping_reservation",
            format!(
                "The room `{}` is already reserved from `{f}` to `{t}`.",
                p.room_id
            ),
        )),
        None => Ok(()),
    }
}

async fn insert_tx(
    tx: &mut Tx<'_>,
    p: &Prototype,
    id: Option<&str>,
) -> Result<Reservation, ApiError> {
    let sql = format!(
        r#"INSERT INTO reservations (id, name, comment, "from", "to", room_id)
           VALUES (COALESCE($6::uuid, uuid_generate_v4()), $1, $2, $3::date, $4::date, $5::uuid)
           RETURNING {COLS}"#
    );
    let r = sqlx::query_as::<_, Reservation>(&sql)
        .bind(p.name.clone())
        .bind(p.comment.clone())
        .bind(p.from.clone())
        .bind(p.to.clone())
        .bind(p.room_id.clone())
        .bind(id.map(str::to_string))
        .fetch_one(&mut **tx)
        .await?;
    Ok(r)
}

async fn update_tx(tx: &mut Tx<'_>, id: &str, p: &Prototype) -> Result<Reservation, ApiError> {
    let sql = format!(
        r#"UPDATE reservations SET name = $2, comment = $3, "from" = $4::date,
               "to" = $5::date, room_id = $6::uuid, deleted_at = NULL
           WHERE id = $1::uuid RETURNING {COLS}"#
    );
    let r = sqlx::query_as::<_, Reservation>(&sql)
        .bind(id.to_string())
        .bind(p.name.clone())
        .bind(p.comment.clone())
        .bind(p.from.clone())
        .bind(p.to.clone())
        .bind(p.room_id.clone())
        .fetch_one(&mut **tx)
        .await?;
    Ok(r)
}

async fn create(state: &AppState, p: &Prototype) -> Result<Reservation, ApiError> {
    check_room(state, &p.room_id).await?;
    let mut tx = state.db.begin().await?;
    lock_room(&mut tx, &p.room_id).await?;
    check_overlap(&mut tx, p, None).await?;
    let r = insert_tx(&mut tx, p, None).await?;
    tx.commit().await?;
    Ok(r)
}

/// Returns the reservation and whether it was newly created.
async fn replace(
    state: &AppState,
    id: &str,
    p: &Prototype,
    restore: bool,
    headers: &HeaderMap,
) -> Result<(Reservation, bool), ApiError> {
    check_room(state, &p.room_id).await?;
    let mut tx = state.db.begin().await?;
    lock_room(&mut tx, &p.room_id).await?;
    let existing = find_for_update(&mut tx, id).await?;

    if !if_match_ok(headers, existing.as_ref()) {
        return Err(ApiError::PreconditionFailed);
    }
    if existing.as_ref().is_some_and(|r| r.deleted_at.is_some()) && !restore {
        return Err(ApiError::Conflict(
            "deleted_reservation",
            format!("The reservation `{id}` is deleted. Set `deleted_at: null` to restore it."),
        ));
    }
    check_overlap(&mut tx, p, Some(id)).await?;

    let result = match existing {
        Some(_) => (update_tx(&mut tx, id, p).await?, false),
        None => (insert_tx(&mut tx, p, Some(id)).await?, true),
    };
    tx.commit().await?;
    Ok(result)
}

async fn delete(
    state: &AppState,
    id: &str,
    permanent: bool,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if !is_uuid(id) {
        return Err(ApiError::NotFound);
    }
    let mut tx = state.db.begin().await?;
    let existing = find_for_update(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;

    if !if_match_ok(headers, Some(&existing)) {
        return Err(ApiError::PreconditionFailed);
    }
    let sql = if permanent {
        "DELETE FROM reservations WHERE id = $1::uuid"
    } else if existing.deleted_at.is_some() {
        return Err(ApiError::NotFound);
    } else {
        "UPDATE reservations SET deleted_at = now() WHERE id = $1::uuid"
    };
    sqlx::query(sql)
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

// ---------- responses ----------

fn with_etag(r: Reservation) -> Response {
    let etag = etag_of(&r);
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

fn user_of(claims: &Claims) -> String {
    claims
        .preferred_username
        .clone()
        .or_else(|| claims.sub.clone())
        .unwrap_or_else(|| "unknown".into())
}

fn log_write(operation: &str, id: &str, user: &str) {
    tracing::info!(
        operation,
        object_type = "reservation",
        object_id = id,
        user_id = user,
        "reservation {operation}"
    );
}

// ---------- handlers ----------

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
    let p = validate_create(&body)?;
    let r = create(&state, &p).await?;
    log_write("create", &r.id, "anonymous");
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

async fn create_private(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let p = validate_create(&body)?;
    let r = create(&state, &p).await?;
    log_write("create", &r.id, &user_of(&claims));
    Ok(created(r, "reservations", true))
}

async fn replace_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(claims): Extension<Claims>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if !is_uuid(&id) {
        return Err(schema("id must be a lowercase uuid"));
    }
    let (p, restore) = validate_replacement(&body)?;
    let (r, is_new) = replace(&state, &id, &p, restore, &headers).await?;
    let operation = match (is_new, restore) {
        (true, _) => "create",
        (false, true) => "restore",
        (false, false) => "replace",
    };
    log_write(operation, &r.id, &user_of(&claims));
    Ok(if is_new {
        created(r, "reservations", true)
    } else {
        with_etag(r)
    })
}

async fn delete_one(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DeleteParams>,
    Extension(claims): Extension<Claims>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let permanent = q.permanent.as_deref() == Some("true");
    delete(&state, &id, permanent, &headers).await?;
    let operation = if permanent {
        "delete_permanent"
    } else {
        "delete"
    };
    log_write(operation, &id, &user_of(&claims));
    Ok(StatusCode::NO_CONTENT)
}

pub fn router() -> Router<AppState> {
    let public = Router::new()
        .route("/public-reservations", get(list_public).post(create_public))
        .route("/public-reservations/:id", get(get_public));
    let private = Router::new()
        .route("/reservations", get(list_all).post(create_private))
        .route(
            "/reservations/:id",
            get(get_one).put(replace_one).delete(delete_one),
        )
        .route_layer(middleware::from_fn(crate::auth::require_auth));
    public.merge(private)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reservation() -> Reservation {
        Reservation {
            id: "fb2d4c44-5bd8-4099-82bd-6f041b19bd1e".into(),
            name: "Max Mustermann".into(),
            comment: None,
            from: "2027-03-10".into(),
            to: "2027-03-11".into(),
            room_id: "44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7".into(),
            deleted_at: None,
        }
    }

    fn body(json: &str) -> Bytes {
        Bytes::from(json.to_string())
    }

    fn error_code(err: ApiError) -> &'static str {
        match err {
            ApiError::BadRequest(code, _) | ApiError::Conflict(code, _) => code,
            ApiError::NotFound => "not_found",
            ApiError::PreconditionFailed => "etag_mismatch",
            ApiError::Internal(_) => "internal_error",
        }
    }

    #[test]
    fn uuid_validation() {
        assert!(is_uuid("fb2d4c44-5bd8-4099-82bd-6f041b19bd1e"));
        assert!(!is_uuid("FB2D4C44-5BD8-4099-82BD-6F041B19BD1E"));
        assert!(!is_uuid("fb2d4c44-5bd8-4099-82bd-6f041b19bd1"));
        assert!(!is_uuid("fb2d4c44x5bd8-4099-82bd-6f041b19bd1e"));
        assert!(!is_uuid(""));
    }

    #[test]
    fn date_validation() {
        assert!(is_date("2027-03-10"));
        assert!(is_date("2028-02-29"));
        assert!(is_date("2000-02-29"));
        assert!(!is_date("2027-02-29"));
        assert!(!is_date("1900-02-29"));
        assert!(!is_date("2027-13-01"));
        assert!(!is_date("2027-04-31"));
        assert!(!is_date("2027-00-10"));
        assert!(!is_date("0000-01-01"));
        assert!(!is_date("2027-3-10"));
        assert!(!is_date("10.03.2027"));
    }

    #[test]
    fn name_validation() {
        assert!(is_words("Max Mustermann"));
        assert!(is_words("Jürgen Groß-Müller"));
        assert!(!is_words(""));
        assert!(!is_words(" Max"));
        assert!(!is_words("Max "));
        assert!(!is_words("Max  Mustermann"));
        assert!(!is_words("Max!"));
    }

    #[test]
    fn comment_validation() {
        assert!(is_comment(""));
        assert!(is_comment("I want only red pillows"));
        assert!(is_comment("line one\nline two\n"));
        assert!(!is_comment("\n"));
        assert!(!is_comment("a\n\nb"));
        assert!(!is_comment("tab\there"));
        assert!(!is_comment(&"a".repeat(2049)));
    }

    #[test]
    fn create_body_validation() {
        let ok = r#"{"name":"Max Mustermann","from":"2027-03-10","to":"2027-03-11","room_id":"44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7"}"#;
        assert!(validate_create(&body(ok)).is_ok());

        let cases = [
            ("{kaputt", "invalid_json"),
            (r#"{"name":"Max"}"#, "schema_violation"),
            (
                r#"{"name":"Max","from":"2027-03-10","to":"2027-03-11","room_id":"44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7","extra":1}"#,
                "schema_violation",
            ),
            (
                r#"{"name":"Max","from":"2027-03-10","to":"2027-03-10","room_id":"44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7"}"#,
                "invalid_date_range",
            ),
            (
                r#"{"name":"Max","from":"2027-03-12","to":"2027-03-10","room_id":"44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7"}"#,
                "invalid_date_range",
            ),
            (
                r#"{"name":"Max","from":"2027-03-10","to":"2027-03-11","room_id":"not-a-uuid"}"#,
                "schema_violation",
            ),
        ];
        for (json, expected) in cases {
            match validate_create(&body(json)) {
                Ok(_) => panic!("expected {expected} for {json}"),
                Err(e) => assert_eq!(error_code(e), expected, "body: {json}"),
            }
        }
    }

    #[test]
    fn replacement_restore_flag() {
        let base = r#""name":"Max","from":"2027-03-10","to":"2027-03-11","room_id":"44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7""#;

        let (_, restore) = validate_replacement(&body(&format!("{{{base}}}")))
            .ok()
            .unwrap();
        assert!(!restore);

        let (_, restore) = validate_replacement(&body(&format!("{{{base},\"deleted_at\":null}}")))
            .ok()
            .unwrap();
        assert!(restore);

        let err = validate_replacement(&body(&format!("{{{base},\"deleted_at\":\"2027-01-01\"}}")));
        assert!(matches!(
            err,
            Err(ApiError::BadRequest("schema_violation", _))
        ));
    }

    #[test]
    fn etag_changes_with_content() {
        let a = reservation();
        let mut b = reservation();
        assert_eq!(etag_of(&a), etag_of(&b));
        b.name = "Erika Mustermann".into();
        assert_ne!(etag_of(&a), etag_of(&b));
    }

    #[test]
    fn if_match_handling() {
        let r = reservation();
        let mut headers = HeaderMap::new();
        assert!(if_match_ok(&headers, Some(&r)), "no header -> ok");
        assert!(if_match_ok(&headers, None), "no header, no resource -> ok");

        headers.insert(
            header::IF_MATCH,
            HeaderValue::from_str(&etag_of(&r)).unwrap(),
        );
        assert!(if_match_ok(&headers, Some(&r)));
        assert!(!if_match_ok(&headers, None));

        headers.insert(header::IF_MATCH, HeaderValue::from_static("\"wrong\""));
        assert!(!if_match_ok(&headers, Some(&r)));

        headers.insert(header::IF_MATCH, HeaderValue::from_static("*"));
        assert!(if_match_ok(&headers, Some(&r)));
    }
}
