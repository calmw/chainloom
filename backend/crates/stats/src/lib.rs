//! Read from one canonical snapshot per request. Missing history is not a zero day.
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    routing::get,
};
use serde_json::Value;
use sqlx::PgPool;

pub fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/health/live", get(|| async { "ok" }))
        .route("/api/v1/stats/daily", get(daily))
        .with_state(pool)
}

#[derive(serde::Deserialize)]
struct Window {
    days: Option<i32>,
}
async fn daily(
    State(pool): State<PgPool>,
    Query(w): Query<Window>,
) -> Result<Json<Value>, StatusCode> {
    let days = w.days.unwrap_or(7);
    if !(1..=90).contains(&days) {
        return Err(StatusCode::BAD_REQUEST);
    }
    sqlx::query_scalar(include_str!("daily.sql"))
        .bind(days)
        .fetch_optional(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map(Json)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}
