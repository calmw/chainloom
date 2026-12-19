//! Local bearer accounts. No implicit identity from headers supplied by a proxy.
use axum::{
    Json,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chainloom_query::Queries;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub async fn handle(
    State(q): State<Option<Queries>>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 72)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let path = uri.path();
    let mut resource = path
        .strip_prefix("/api/account/v2/user/")
        .unwrap_or("transactions");
    let mut id = None;
    if method == Method::DELETE || method == Method::PUT {
        let (name, key) = resource.rsplit_once('/').ok_or(StatusCode::BAD_REQUEST)?;
        id = Some(key.parse::<i64>().map_err(|_| StatusCode::BAD_REQUEST)?);
        resource = name;
    }
    if body.len() > 8192 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let body = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?
    };
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut data: Value =
        sqlx::query_scalar::<_, Option<Value>>("SELECT cl_account($1,$2,$3,$4,$5)")
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .bind(resource)
            .bind(method.as_str())
            .bind(id)
            .bind(body)
            .fetch_one(pool.0.pool())
            .await
            .map_err(super::v2::db)?
            .ok_or(StatusCode::UNAUTHORIZED)?;
    if data["invalid"] == true {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    if path.starts_with("/api/v2/main-page/") {
        data = data["items"].take();
        if let Some(a) = data.as_array_mut() {
            a.truncate(6)
        }
    }
    Ok(([("cache-control", "private, no-store")], Json(data)).into_response())
}
