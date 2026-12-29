use std::env;

/// Runtime configuration, read from environment variables.
/// Defaults match the biletado kind environment.
#[derive(Clone)]
pub struct Config {
    pub port: u16,
    pub db_host: String,
    pub db_port: u16,
    pub db_user: String,
    pub db_password: String,
    pub db_name: String,
    pub assets_api_host: String,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            port: parse_or("PORT", 9000),
            db_host: var_or("POSTGRES_RESERVATIONS_HOST", "postgres"),
            db_port: parse_or("POSTGRES_RESERVATIONS_PORT", 5432),
            db_user: var_or("POSTGRES_RESERVATIONS_USER", "postgres"),
            db_password: var_or("POSTGRES_RESERVATIONS_PASSWORD", "postgres"),
            db_name: var_or("POSTGRES_RESERVATIONS_DBNAME", "reservations_v4"),
            assets_api_host: var_or("ASSETS_API_HOST", "http://assets")
                .trim()
                .trim_end_matches('/')
                .to_string(),
        }
    }
}

fn var_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn parse_or<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}