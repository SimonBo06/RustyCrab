use serde::Serialize;

#[derive(Debug, Serialize, Hash, sqlx::FromRow)]
pub struct Reservation {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub from: String,
    pub to: String,
    pub room_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
}
