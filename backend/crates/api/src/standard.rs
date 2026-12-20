//! Standard EVM routes that follow official Blockscout request and response shapes.
use crate::v2::{self, Params};
use axum::{
    Json,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chainloom_chain::hex;
use chainloom_query::{Queries, decode};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static LIMITS: OnceLock<Mutex<HashMap<String, (Instant, u32)>>> = OnceLock::new();
static SECRET: OnceLock<Vec<u8>> = OnceLock::new();

fn secret() -> &'static [u8] {
    SECRET.get_or_init(|| {
        std::env::var("API_V2_TOKEN_SECRET")
            .ok()
            .filter(|v| v.len() >= 16)
            .unwrap_or_else(|| format!("chainloom-{}", std::process::id()))
            .into_bytes()
    })
}

fn hmac(message: &str) -> String {
    let mut key = [0u8; 64];
    let raw = secret();
    if raw.len() > 64 {
        key[..32].copy_from_slice(&Sha256::digest(raw));
    } else {
        key[..raw.len()].copy_from_slice(raw);
    }
    let mut inner = Sha256::new();
    inner.update(key.iter().map(|b| b ^ 0x36).collect::<Vec<_>>());
    inner.update(message.as_bytes());
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(key.iter().map(|b| b ^ 0x5c).collect::<Vec<_>>());
    outer.update(inner);
    hex::encode(outer.finalize())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn client_ip(headers: &HeaderMap, addr: Option<SocketAddr>) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| addr.map(|a| a.ip().to_string()))
        .unwrap_or_else(|| "unknown".into())
}

fn rate_disabled() -> bool {
    matches!(
        std::env::var("API_RATE_LIMIT_DISABLED").as_deref(),
        Ok("true" | "1")
    )
}

fn hit(key: &str, limit: u32, window: Duration) -> bool {
    let store = LIMITS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = store.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    map.retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(120));
    let entry = map.entry(key.to_owned()).or_insert((now, 0));
    if now.duration_since(entry.0) >= window {
        *entry = (now, 0);
    }
    if entry.1 >= limit {
        return false;
    }
    entry.1 += 1;
    true
}

pub async fn limit(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if rate_disabled() || request.uri().path() == "/api/v2/key" {
        return next.run(request).await;
    }
    let headers = request.headers().clone();
    let ip = client_ip(&headers, Some(addr));
    let token = headers
        .get("x-api-v2-temp-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| cookie(&headers, "api_v2_temp_token"));
    let allowed = if let Some(token) = token.filter(|t| token_ok(t, &ip)) {
        hit(&format!("token:{token}"), 5, Duration::from_secs(1))
    } else {
        hit(&format!("ip:{ip}"), 300, Duration::from_secs(60))
    };
    if !allowed {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    next.run(request).await
}

fn urlencoding(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            raw.split(';').find_map(|part| {
                let (k, v) = part.trim().split_once('=')?;
                (k == name).then_some(v)
            })
        })
}

fn token_ok(token: &str, ip: &str) -> bool {
    let Some((exp, mac)) = token.split_once('.') else {
        return false;
    };
    let Ok(exp) = exp.parse::<u64>() else {
        return false;
    };
    exp >= now() && hmac(&format!("{ip}:{exp}")) == mac
}

fn captcha_required() -> bool {
    let disabled = matches!(
        std::env::var("RE_CAPTCHA_DISABLED").as_deref(),
        Ok("true" | "1")
    );
    let secret = std::env::var("RE_CAPTCHA_SECRET_KEY").unwrap_or_default();
    let v3 = std::env::var("RE_CAPTCHA_V3_SECRET_KEY").unwrap_or_default();
    !disabled && (!secret.is_empty() || !v3.is_empty())
}

async fn captcha_ok(params: &Params, body: &V) -> bool {
    if !captcha_required() {
        return true;
    }
    let get = |key: &str| {
        body.get(key)
            .and_then(V::as_str)
            .or_else(|| params.get(key).map(String::as_str))
            .unwrap_or("")
    };
    let bypass = std::env::var("RE_CAPTCHA_BYPASS_TOKEN").unwrap_or_default();
    if !bypass.is_empty() && get("recaptcha_bypass_token") == bypass {
        return true;
    }
    let (secret, response) = if !get("recaptcha_v3_response").is_empty() {
        (
            std::env::var("RE_CAPTCHA_V3_SECRET_KEY").unwrap_or_default(),
            get("recaptcha_v3_response").to_owned(),
        )
    } else {
        (
            std::env::var("RE_CAPTCHA_SECRET_KEY").unwrap_or_default(),
            get("recaptcha_response").to_owned(),
        )
    };
    if secret.is_empty() || response.is_empty() {
        return false;
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
    {
        Ok(client) => client,
        Err(_) => return false,
    };
    let Ok(response) = client
        .post("https://www.google.com/recaptcha/api/siteverify")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!(
            "secret={}&response={}",
            urlencoding(&secret),
            urlencoding(&response)
        ))
        .send()
        .await
    else {
        return false;
    };
    let Ok(body) = response.json::<V>().await else {
        return false;
    };
    body["success"] == true
}

pub async fn issue_key(
    headers: HeaderMap,
    Query(params): Query<Params>,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let parsed = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).unwrap_or(json!({}))
    };
    if !captcha_ok(&params, &parsed).await {
        return Err(StatusCode::FORBIDDEN);
    }
    let ip = client_ip(&headers, None);
    let ttl = 30 * 60;
    let exp = now() + ttl;
    let token = format!("{exp}.{}", hmac(&format!("{ip}:{exp}")));
    let mut response = Json(json!({"message":"OK"})).into_response();
    if params.get("in_header").map(String::as_str) == Some("true")
        || parsed["in_header"] == "true"
        || parsed["in_header"] == true
    {
        if let Ok(value) = HeaderValue::from_str(&token) {
            response.headers_mut().insert("x-api-v2-temp-token", value);
        }
        if let Ok(value) = HeaderValue::from_str(&ttl.to_string()) {
            response
                .headers_mut()
                .insert("x-api-v2-temp-token-ttl", value);
        }
    } else if let Ok(value) = HeaderValue::from_str(&format!(
        "api_v2_temp_token={token}; Max-Age={ttl}; Path=/; SameSite=Lax"
    )) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    Ok(response)
}

pub async fn lookup(p: &PgPool, route: &[&str], params: &Params) -> Result<Option<V>, StatusCode> {
    Ok(Some(match route {
        ["openapi"] => openapi(),
        ["utils", "decode-calldata"] => decode_calldata(p, params, None).await?,
        _ => return Ok(None),
    }))
}

pub async fn decode_post(p: &PgPool, params: &Params, body: &V) -> Result<V, StatusCode> {
    decode_calldata(p, params, Some(body)).await
}

async fn decode_calldata(p: &PgPool, params: &Params, body: Option<&V>) -> Result<V, StatusCode> {
    let raw = body
        .and_then(|v| v.get("calldata").and_then(V::as_str))
        .or_else(|| params.get("calldata").map(String::as_str))
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let data = hex::decode(raw).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let address = body
        .and_then(|v| v.get("address_hash").and_then(V::as_str))
        .or_else(|| params.get("address_hash").map(String::as_str));
    let abi = if let Some(address) = address {
        let addr = v2::bytes(address, 20)?;
        sqlx::query_scalar::<_, Option<V>>("SELECT abi FROM current_verifications WHERE address=$1")
            .bind(addr)
            .fetch_optional(p)
            .await
            .map_err(v2::db)?
            .flatten()
    } else {
        None
    };
    Ok(json!({"result": decode::calldata(abi, &data)}))
}

pub async fn supply(p: &PgPool) -> Result<V, StatusCode> {
    let row: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT coalesce(q.total_supply, (SELECT sum(value) FROM address_current_balances))::text, coalesce(q.circulating_supply, q.total_supply, (SELECT sum(value) FROM address_current_balances))::text FROM market_quotes q",
    )
    .fetch_one(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({
        "total_supply": row.0.unwrap_or_else(|| "0".into()),
        "circulating_supply": row.1
    }))
}

pub async fn tags(
    p: &PgPool,
    headers: &HeaderMap,
    kind: &str,
    hash: &str,
) -> Result<V, StatusCode> {
    let personal = personal_tags(p, headers, kind, hash).await?;
    if kind == "address" {
        let addr = v2::bytes(hash, 20)?;
        let common: V = sqlx::query_scalar("SELECT cl_public_tags($1)")
            .bind(addr)
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
        return Ok(json!({
            "personal_tags": personal.0,
            "watchlist_names": personal.1,
            "common_tags": common
        }));
    }
    let tx = v2::bytes(hash, 32)?;
    let parties: Option<(Vec<u8>, Option<Vec<u8>>)> =
        sqlx::query_as("SELECT from_address, to_address FROM explorer_txs WHERE tx_hash=$1")
            .bind(tx)
            .fetch_optional(p)
            .await
            .map_err(v2::db)?;
    let mut common = Vec::new();
    if let Some((from, to)) = parties {
        for addr in [Some(from), to].into_iter().flatten() {
            let tags: V = sqlx::query_scalar("SELECT cl_public_tags($1)")
                .bind(addr)
                .fetch_one(p)
                .await
                .map_err(v2::db)?;
            if let Some(items) = tags.as_array() {
                common.extend(items.iter().cloned());
            }
        }
    }
    Ok(json!({
        "personal_transaction_tag": personal.2,
        "personal_tags": personal.0,
        "watchlist_names": personal.1,
        "common_tags": common
    }))
}

async fn personal_tags(
    p: &PgPool,
    headers: &HeaderMap,
    kind: &str,
    hash: &str,
) -> Result<(Vec<V>, Vec<V>, Option<V>), StatusCode> {
    let Some(token) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return Ok((Vec::new(), Vec::new(), None));
    };
    let resource = if kind == "address" {
        "tags/address"
    } else {
        "tags/transaction"
    };
    let data: Option<V> = sqlx::query_scalar("SELECT cl_account($1,$2,'GET',NULL,'{}'::jsonb)")
        .bind(Sha256::digest(token.as_bytes()).to_vec())
        .bind(resource)
        .fetch_one(p)
        .await
        .map_err(v2::db)?;
    let items = data
        .as_ref()
        .and_then(|v| v["items"].as_array())
        .cloned()
        .unwrap_or_default();
    let key = if kind == "address" {
        "address_hash"
    } else {
        "transaction_hash"
    };
    let matched = items
        .into_iter()
        .filter(|item| {
            item[key]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(hash))
        })
        .collect::<Vec<_>>();
    let personal = matched
        .iter()
        .map(|item| json!({"label": item["name"], "display_name": item["name"]}))
        .collect::<Vec<_>>();
    let tx_tag = matched.first().map(|item| json!({"label": item["name"]}));
    let watch: Option<V> =
        sqlx::query_scalar("SELECT cl_account($1,'watchlist','GET',NULL,'{}'::jsonb)")
            .bind(Sha256::digest(token.as_bytes()).to_vec())
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
    let names = watch
        .as_ref()
        .and_then(|v| v["items"].as_array())
        .into_iter()
        .flatten()
        .filter(|item| {
            item["address_hash"]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(hash))
        })
        .map(|item| json!({"label": item["name"], "display_name": item["name"]}))
        .collect();
    Ok((personal, names, tx_tag))
}

pub async fn raw_trace(p: &PgPool, hash: &str) -> Result<V, StatusCode> {
    let tx = v2::bytes(hash, 32)?;
    let place: Option<(i64, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT b.height, t.block_hash, t.tx_index FROM canonical_transactions t JOIN blocks b ON b.hash=t.block_hash WHERE t.tx_hash=$1",
    )
    .bind(&tx)
    .fetch_optional(p)
    .await
    .map_err(v2::db)?;
    let Some((height, block, index)) = place else {
        return Ok(json!([]));
    };
    if let Some(live) = live_trace(hash, height, &block, index).await {
        return Ok(live);
    }
    let stored: Option<(V, i64, Vec<u8>, i32)> = sqlx::query_as(
        "SELECT c.root, b.height, c.block_hash, c.tx_index FROM call_traces c JOIN canonical_transactions t USING(block_hash,tx_index) JOIN blocks b ON b.hash=c.block_hash WHERE t.tx_hash=$1",
    )
    .bind(&tx)
    .fetch_optional(p)
    .await
    .map_err(v2::db)?;
    if let Some((root, height, block, index)) = stored {
        let mut out = Vec::new();
        flatten_trace(&root, hash, height, &block, index, &[], &mut out);
        return Ok(V::Array(out));
    }
    let internals: Vec<(i32, String, Option<Vec<u8>>, Option<Vec<u8>>, String, Option<String>, Option<Vec<u8>>, Option<Vec<u8>>, Option<String>, Vec<i32>)> = sqlx::query_as(
        "SELECT trace_index, kind, from_address, to_address, value::text, gas_used::text, input, output, error, trace_path FROM explorer_internal WHERE tx_hash=$1 ORDER BY trace_index",
    )
    .bind(&tx)
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    if internals.is_empty() {
        return Ok(json!([]));
    }
    Ok(V::Array(
        internals
            .into_iter()
            .map(|row| parity_from_internal(hash, row))
            .collect(),
    ))
}

async fn live_trace(hash: &str, height: i64, block: &[u8], index: i32) -> Option<V> {
    let url = std::env::var("READ_RPC_URL")
        .ok()
        .filter(|v| !v.is_empty())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .ok()?;
    if let Some(result) = rpc_result(&client, &url, "trace_transaction", json!([hash])).await
        && result.as_array().is_some_and(|a| !a.is_empty())
    {
        return Some(result);
    }
    let result = rpc_result(
        &client,
        &url,
        "debug_traceTransaction",
        json!([hash, {"tracer":"callTracer","timeout":"8s"}]),
    )
    .await?;
    let mut out = Vec::new();
    flatten_trace(&result, hash, height, block, index, &[], &mut out);
    Some(V::Array(out))
}

async fn rpc_result(client: &reqwest::Client, url: &str, method: &str, params: V) -> Option<V> {
    let body: V = client
        .post(url)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    body.get("result").cloned().filter(|v| !v.is_null())
}

fn flatten_trace(
    node: &V,
    hash: &str,
    height: i64,
    block: &[u8],
    index: i32,
    path: &[u32],
    out: &mut Vec<V>,
) {
    let kind = node["type"].as_str().unwrap_or("CALL").to_ascii_lowercase();
    let calls = node["calls"].as_array().cloned().unwrap_or_default();
    let mut action = json!({
        "from": node["from"],
        "gas": node["gas"],
        "value": node.get("value").cloned().unwrap_or(json!("0x0")),
    });
    if kind.contains("create") {
        action["init"] = node.get("input").cloned().unwrap_or(json!("0x"));
    } else {
        action["callType"] = json!(if kind == "staticcall" {
            "staticcall"
        } else if kind == "delegatecall" {
            "delegatecall"
        } else if kind == "callcode" {
            "callcode"
        } else {
            "call"
        });
        action["to"] = node.get("to").cloned().unwrap_or(V::Null);
        action["input"] = node.get("input").cloned().unwrap_or(json!("0x"));
    }
    out.push(json!({
        "action": action,
        "blockHash": if block.is_empty() { V::Null } else { json!(format!("0x{}", hex::encode(block))) },
        "blockNumber": height,
        "result": {"gasUsed": node.get("gasUsed").cloned().unwrap_or(json!("0x0")), "output": node.get("output").cloned().unwrap_or(json!("0x"))},
        "subtraces": calls.len(),
        "traceAddress": path,
        "transactionHash": hash,
        "transactionPosition": index,
        "type": if kind.contains("create") { "create" } else if kind.contains("suicide") || kind.contains("selfdestruct") { "suicide" } else { "call" },
        "error": node.get("error").cloned().unwrap_or(V::Null)
    }));
    for (i, child) in calls.iter().enumerate() {
        let mut next = path.to_vec();
        next.push(i as u32);
        flatten_trace(child, hash, height, block, index, &next, out);
    }
}

fn parity_from_internal(
    hash: &str,
    row: (
        i32,
        String,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        String,
        Option<String>,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<String>,
        Vec<i32>,
    ),
) -> V {
    let (_, kind, from, to, value, gas, input, output, error, path) = row;
    let kind = kind.to_ascii_lowercase();
    json!({
        "action": {
            "callType": kind,
            "from": from.map(|v| format!("0x{}", hex::encode(v))),
            "to": to.map(|v| format!("0x{}", hex::encode(v))),
            "value": value,
            "gas": gas,
            "input": input.as_ref().map(|v| format!("0x{}", hex::encode(v))),
            "init": input.as_ref().map(|v| format!("0x{}", hex::encode(v)))
        },
        "result": {"gasUsed": gas, "output": output.map(|v| format!("0x{}", hex::encode(v)))},
        "subtraces": 0,
        "traceAddress": path,
        "transactionHash": hash,
        "type": if kind.contains("create") { "create" } else { "call" },
        "error": error
    })
}

fn openapi() -> V {
    json!({
        "openapi": "3.0.0",
        "info": {"title": "Chainloom API", "version": env!("CARGO_PKG_VERSION")},
        "paths": {
            "/api/v2/blocks": {"get": {"summary": "List blocks"}},
            "/api/v2/transactions": {"get": {"summary": "List transactions"}},
            "/api/v2/stats": {"get": {"summary": "Network stats"}},
            "/api/v2/utils/decode-calldata": {
                "get": {"summary": "Decode calldata"},
                "post": {"summary": "Decode calldata"}
            },
            "/api/v2/advanced-filters": {"get": {"summary": "Advanced filters"}},
            "/api/v2/advanced-filters/csv": {"get": {"summary": "Export advanced filters"}},
            "/api/v2/smart-contracts/{address}": {"get": {"summary": "Verified contract"}},
            "/api/v2/transactions/{hash}/raw-trace": {"get": {"summary": "Raw traces"}},
            "/api/v2/key": {"post": {"summary": "Issue a temporary API token"}},
            "/api/v1/supply": {"get": {"summary": "Coin supply"}},
            "/api/eth-rpc": {"post": {"summary": "JSON-RPC proxy"}},
            "/api/account/v2/tags/address/{hash}": {"get": {"summary": "Address tags"}},
            "/api/account/v2/tags/transaction/{hash}": {"get": {"summary": "Transaction tags"}}
        }
    })
}

pub async fn supply_route(State(q): State<Option<Queries>>) -> Result<Json<V>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(supply(pool.0.pool()).await?))
}

pub async fn address_tags(
    State(q): State<Option<Queries>>,
    axum::extract::Path(hash): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Json<V>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(tags(pool.0.pool(), &headers, "address", &hash).await?))
}

pub async fn transaction_tags(
    State(q): State<Option<Queries>>,
    axum::extract::Path(hash): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Result<Json<V>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(
        tags(pool.0.pool(), &headers, "transaction", &hash).await?,
    ))
}
