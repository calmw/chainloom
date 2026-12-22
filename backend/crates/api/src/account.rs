//! Local accounts. Bearer tokens remain the primary credential; cookies mirror the same secret.
use axum::{
    Json,
    extract::{OriginalUri, Query, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chainloom_chain::hex;
use chainloom_query::Queries;
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

fn pool(q: Option<Queries>) -> Result<Queries, StatusCode> {
    q.ok_or(StatusCode::SERVICE_UNAVAILABLE)
}
fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|part| {
                part.trim()
                    .strip_prefix("chainloom_session=")
                    .map(str::to_owned)
            })
        })
}
fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned)
        .or_else(|| cookie_token(headers))
        .filter(|v| v.len() == 72)
}
fn session(token: &str, body: Value) -> Response {
    (
        [
            ("cache-control", "private, no-store"),
            (
                "set-cookie",
                &format!("chainloom_session={token}; Path=/; HttpOnly; SameSite=Lax"),
            ),
        ],
        Json(body),
    )
        .into_response()
}

pub async fn csrf() -> impl IntoResponse {
    Json(json!({"csrf_token":"local"}))
}
pub async fn logout() -> impl IntoResponse {
    (
        [(
            "set-cookie",
            "chainloom_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
        )],
        Json(json!({"ok":true})),
    )
}
pub async fn siwe_message(
    State(q): State<Option<Queries>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let q = pool(q)?;
    let data: Value = sqlx::query_scalar("SELECT cl_login('siwe_message','', $1)")
        .bind(json!({"address": params.get("address").cloned().unwrap_or_default()}))
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    Ok(Json(data))
}
pub async fn send_otp(
    State(q): State<Option<Queries>>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, StatusCode> {
    let q = pool(q)?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let email = body["email"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let dev = std::env::var("ACCOUNT_DEV_OTP").as_deref() == Ok("true");
    if !dev && !crate::mail::configured() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let data: Value = sqlx::query_scalar("SELECT cl_login('send_otp',$1,$2)")
        .bind(email)
        .bind(json!({"dev": std::env::var("ACCOUNT_DEV_OTP").as_deref()==Ok("true")}))
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    if data["invalid"] == true {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    if !dev {
        let code = data["otp_code"]
            .as_str()
            .or_else(|| data["dev_code"].as_str())
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        crate::mail::send_otp(email, code)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    }
    if dev {
        return Ok(Json(json!({"ok":true,"dev_code":data["dev_code"]})));
    }
    Ok(Json(json!({"ok":true})))
}
pub async fn confirm_otp(
    State(q): State<Option<Queries>>,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let q = pool(q)?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let email = body["email"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?
        .to_owned();
    let data: Value = sqlx::query_scalar("SELECT cl_login('confirm_otp',$1,$2)")
        .bind(email)
        .bind(body)
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    if data["invalid"] == true {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let token = data["token"].as_str().ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(session(token, json!({"ok":true})))
}
pub async fn wallet(
    State(q): State<Option<Queries>>,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let q = pool(q)?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let message = body["message"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let signature = body["signature"]
        .as_str()
        .or(body["signed_message"].as_str())
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let nonce = message
        .lines()
        .find_map(|line| line.strip_prefix("Nonce: "))
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let recovered = recover(message, signature)?;
    let claimed = body["address"]
        .as_str()
        .or(body["address_hash"].as_str())
        .unwrap_or(&recovered);
    if claimed.to_ascii_lowercase() != recovered {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let consumed: Value = sqlx::query_scalar("SELECT cl_login('consume_nonce',$1,'{}')")
        .bind(nonce)
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    if consumed["ok"] != true {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let data: Value = sqlx::query_scalar("SELECT cl_login('wallet',$1,'{}')")
        .bind(&recovered)
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    let token = data["token"].as_str().ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(session(token, json!({"ok":true,"address_hash":recovered})))
}

fn recover(message: &str, signature: &str) -> Result<String, StatusCode> {
    let raw = hex::decode(signature).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    if raw.len() != 65 {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut recid = raw[64];
    if recid >= 27 {
        recid -= 27;
    }
    let sig = Signature::from_slice(&raw[..64]).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let rec = RecoveryId::from_byte(recid).ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let prefix = format!("\x19Ethereum Signed Message:\n{}", message.len());
    let mut payload = prefix.into_bytes();
    payload.extend(message.as_bytes());
    let digest = chainloom_chain::keccak256(payload);
    let key = VerifyingKey::recover_from_prehash(digest.as_slice(), &sig, rec)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let uncompressed = key.to_encoded_point(false);
    let hash = chainloom_chain::keccak256(&uncompressed.as_bytes()[1..]);
    Ok(format!("0x{}", hex::encode(&hash.as_slice()[12..])))
}

pub async fn link_email(
    State(q): State<Option<Queries>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let token = bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let q = pool(q)?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if body["email"].as_str().is_none() || body["otp"].as_str().is_none() {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let data: Option<Value> = sqlx::query_scalar("SELECT cl_link($1,'email',$2)")
        .bind(Sha256::digest(token.as_bytes()).to_vec())
        .bind(body)
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    let data = data.ok_or(StatusCode::UNAUTHORIZED)?;
    if data["invalid"] == true {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    Ok(session(&token, data))
}

pub async fn link_address(
    State(q): State<Option<Queries>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let token = bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let q = pool(q)?;
    let body: Value = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let message = body["message"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let signature = body["signature"]
        .as_str()
        .or(body["signed_message"].as_str())
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let nonce = message
        .lines()
        .find_map(|line| line.strip_prefix("Nonce: "))
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let recovered = recover(message, signature)?;
    let consumed: Value = sqlx::query_scalar("SELECT cl_login('consume_nonce',$1,'{}')")
        .bind(nonce)
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    if consumed["ok"] != true {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let data: Option<Value> = sqlx::query_scalar("SELECT cl_link($1,'address',$2)")
        .bind(Sha256::digest(token.as_bytes()).to_vec())
        .bind(json!({"address": recovered}))
        .fetch_one(q.0.pool())
        .await
        .map_err(super::v2::db)?;
    let data = data.ok_or(StatusCode::UNAUTHORIZED)?;
    if data["invalid"] == true {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    Ok(session(&token, data))
}

pub async fn handle(
    State(q): State<Option<Queries>>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let token = bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use k256::ecdsa::{SigningKey, signature::hazmat::PrehashSigner};

    #[test]
    fn recovers_personal_sign() {
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let message = "Chainloom SIWE";
        let prefix = format!("\x19Ethereum Signed Message:\n{}", message.len());
        let mut payload = prefix.into_bytes();
        payload.extend(message.as_bytes());
        let digest = chainloom_chain::keccak256(payload);
        let (sig, recid) = key.sign_prehash(digest.as_slice()).unwrap();
        let mut raw = sig.to_bytes().to_vec();
        raw.push(recid.to_byte() + 27);
        let recovered = recover(message, &format!("0x{}", hex::encode(raw))).unwrap();
        let uncompressed = key.verifying_key().to_encoded_point(false);
        let hash = chainloom_chain::keccak256(&uncompressed.as_bytes()[1..]);
        assert_eq!(
            recovered,
            format!("0x{}", hex::encode(&hash.as_slice()[12..]))
        );
    }
}
