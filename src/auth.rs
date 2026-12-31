use axum::{
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::Jwk};
use serde::{Deserialize, Serialize};
use std::sync::RwLock;

/// Claims we read from the Keycloak access token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    #[serde(default)]
    pub sub: Option<String>,
    pub exp: usize,
    #[serde(default)]
    pub preferred_username: Option<String>,
}

/// Cached Keycloak signing keys (refetched when an unknown kid shows up).
static JWKS: RwLock<Vec<Jwk>> = RwLock::new(Vec::new());

fn jwks_url() -> String {
    let host = std::env::var("KEYCLOAK_HOST").unwrap_or_else(|_| "keycloak".into());
    let realm = std::env::var("KEYCLOAK_REALM").unwrap_or_else(|_| "biletado".into());
    let base = if host.starts_with("http://") || host.starts_with("https://") {
        host
    } else {
        format!("http://{host}")
    };
    format!(
        "{}/auth/realms/{realm}/protocol/openid-connect/certs",
        base.trim_end_matches('/')
    )
}

async fn fetch_jwks() -> Result<Vec<Jwk>, String> {
    let body: serde_json::Value = reqwest::get(jwks_url())
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    // Keep only signing keys; Keycloak also publishes an encryption key.
    let keys = body["keys"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|k| k["use"] == "sig")
        .filter_map(|k| serde_json::from_value::<Jwk>(k).ok())
        .collect();
    Ok(keys)
}

fn find_key(kid: &str) -> Option<Jwk> {
    JWKS.read()
        .ok()?
        .iter()
        .find(|k| k.common.key_id.as_deref() == Some(kid))
        .cloned()
}

async fn key_for(kid: &str) -> Result<DecodingKey, String> {
    let jwk = match find_key(kid) {
        Some(k) => k,
        None => {
            let keys = fetch_jwks().await?;
            if let Ok(mut cache) = JWKS.write() {
                *cache = keys;
            }
            find_key(kid).ok_or("unknown kid")?
        }
    };
    DecodingKey::from_jwk(&jwk).map_err(|e| e.to_string())
}

async fn validate(token: &str) -> Result<Claims, String> {
    let header = decode_header(token).map_err(|e| e.to_string())?;
    let kid = header.kid.ok_or("token has no kid")?;
    let key = key_for(&kid).await?;

    let mut validation = Validation::new(Algorithm::RS256);
    validation.validate_aud = false;

    decode::<Claims>(token, &key, &validation)
        .map(|d| d.claims)
        .map_err(|e| e.to_string())
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        axum::Json(serde_json::json!({
            "errors": [{ "code": "not_authorized", "message": "no (valid) authentication given" }]
        })),
    )
        .into_response()
}

/// Middleware: rejects requests without a valid Bearer token.
/// On success the Claims are available in handlers via `Extension<auth::Claims>`.
pub async fn require_auth(mut req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);

    let Some(token) = token else {
        return unauthorized();
    };

    match validate(&token).await {
        Ok(claims) => {
            req.extensions_mut().insert(claims);
            next.run(req).await
        }
        Err(e) => {
            tracing::warn!(error = %e, "authentication failed");
            unauthorized()
        }
    }
}

/// GET /api/v4/reservations/status/auth -> 204 if the token is valid.
pub async fn status_auth() -> StatusCode {
    StatusCode::NO_CONTENT
}
