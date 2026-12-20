//! Local stand-ins for Blockscout side services that this chain can serve itself.
use super::v2::{self, Params};
use axum::{
    Json,
    extract::{Query, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chainloom_chain::{hex, keccak256};
use chainloom_query::Queries;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{collections::HashMap, time::Duration};

const REGISTRY: &str = "0x00000000000C2E074eC69A0dFb2997BA6C7d2e1e";

pub async fn store_csv(pool: &PgPool, body: String) -> Result<String, StatusCode> {
    if body.len() > 32 * 1024 * 1024 {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    sqlx::query_scalar::<_, Option<String>>("SELECT csv_store($1)")
        .bind(body)
        .fetch_one(pool)
        .await
        .map_err(v2::db)?
        .ok_or(StatusCode::TOO_MANY_REQUESTS)
}

async fn shared_csv(
    pool: &PgPool,
    id: &str,
    body: bool,
) -> Result<(Option<String>, String), StatusCode> {
    if id.len() != 36
        || !id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
    {
        return Err(StatusCode::NOT_FOUND);
    }
    sqlx::query_as("SELECT payload,expiry FROM csv_read($1::text::uuid,$2)")
        .bind(id)
        .bind(body)
        .fetch_optional(pool)
        .await
        .map_err(v2::db)?
        .ok_or(StatusCode::NOT_FOUND)
}

pub async fn download(
    State(q): State<Option<Queries>>,
    Query(params): Query<Params>,
) -> Result<Response, StatusCode> {
    let q = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let id = params.get("id").ok_or(StatusCode::NOT_FOUND)?;
    let body = shared_csv(q.0.pool(), id, true)
        .await?
        .0
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [
            ("cache-control", "private, no-store"),
            ("content-type", "text/csv; charset=utf-8"),
            ("content-disposition", "attachment; filename=chainloom.csv"),
        ],
        body,
    )
        .into_response())
}

pub async fn export_status(pool: &PgPool, id: &str) -> Result<Value, StatusCode> {
    let (_, expiry) = shared_csv(pool, id, false).await?;
    Ok(json!({"status":"completed","file_id":id,"expires_at":expiry}))
}

pub async fn swagger() -> impl IntoResponse {
    (
        [("content-type", "application/yaml; charset=utf-8")],
        include_str!("bens.swagger.yaml"),
    )
}

pub async fn get(
    State(q): State<Option<Queries>>,
    axum::extract::Path(path): axum::extract::Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let p = pool.0.pool();
    let raw = raw.unwrap_or_default();
    let params = query_map(&raw);
    let parts = path.trim_matches('/').split('/').collect::<Vec<_>>();
    let body = match parts.as_slice() {
        ["metadata"] => metadata(p, &raw).await?,
        ["public-tag-types"] => json!({"tagTypes":[
            {"id":"name","type":"name","description":"Verified contract or token name"},
            {"id":"protocol","type":"protocol","description":"Token standard"}
        ]}),
        ["tags:search"] => {
            tag_search(p, params.get("slug").map(String::as_str).unwrap_or("")).await?
        }
        ["protocols"] => protocols().await,
        ["addresses:lookup"] => {
            address_lookup(
                params
                    .get("address")
                    .or(params.get("resolved_to"))
                    .map(String::as_str)
                    .unwrap_or(""),
            )
            .await?
        }
        ["addresses", address] => address_domain(address).await?,
        ["domains:lookup"] => {
            domain_lookup(params.get("name").map(String::as_str).unwrap_or("")).await?
        }
        ["domains", name] => domain_info(name).await?,
        ["domains", name, "events"] => domain_events(p, name).await?,
        ["chains", _, "verified-addresses"] => verified(p).await?,
        ["chains", _, "verified-addresses:type"] => verified(p).await?,
        ["chains", _, "token-infos", hash] => token_info(p, hash).await?,
        ["chains", _, "pools"] => json!({"pools":[],"next_page_params":null}),
        ["chains", _, "pools", _] => return Err(StatusCode::NOT_FOUND),
        ["chains", _, "marketplace", "dapps"] => json!([]),
        ["chains", _, "token-info-submissions", "selectors"] => json!({"selectors":[]}),
        ["chains", _, "token-info-submissions"] => {
            json!({"submissions":[],"next_page_params":null})
        }
        _ => return Err(StatusCode::NOT_FOUND),
    };
    Ok(Json(body).into_response())
}

pub async fn post(
    State(q): State<Option<Queries>>,
    axum::extract::Path(path): axum::extract::Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let _ = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let parts = path.trim_matches('/').split('/').collect::<Vec<_>>();
    match parts.as_slice() {
        ["solidity:visualize-contracts"] | ["solidity:visualize-storage"] => {
            let req: Value =
                serde_json::from_slice(&body).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
            let svg = visualize(&req);
            Ok(Json(json!({"svg": base64(&svg), "png": ""})).into_response())
        }
        ["addresses:submit"] | ["chains", _, "metadata-submissions", "tag"] => {
            Ok(Json(json!({"message":"OK"})).into_response())
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

fn query_map(raw: &str) -> HashMap<String, String> {
    raw.split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((decode(k), decode(v)))
        })
        .collect()
}
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 2;
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn addresses(raw: &str) -> Vec<String> {
    raw.split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            let key = decode(k);
            (key == "addresses" || key == "addresses[]").then(|| decode(v).to_ascii_lowercase())
        })
        .filter(|v| v2::bytes(v, 20).is_ok())
        .take(50)
        .collect()
}

async fn metadata(p: &PgPool, raw: &str) -> Result<Value, StatusCode> {
    let mut addresses_json = serde_json::Map::new();
    for address in addresses(raw) {
        let addr = v2::bytes(&address, 20)?;
        let mut tags = Vec::new();
        if let Some(name) = sqlx::query_scalar::<_, Option<String>>(
            "SELECT settings->>'contract' FROM current_verifications WHERE address=$1",
        )
        .bind(&addr)
        .fetch_optional(p)
        .await
        .map_err(v2::db)?
        .flatten()
        {
            tags.push(json!({"slug":name.to_ascii_lowercase(),"name":name,"tagType":"name","ordinal":0,"meta":null}));
        }
        if let Some(row) = sqlx::query_as::<_, (Option<String>, Option<String>)>(
            "SELECT name, standard FROM explorer_tokens WHERE contract=$1",
        )
        .bind(&addr)
        .fetch_optional(p)
        .await
        .map_err(v2::db)?
        {
            if let Some(name) = row.0 {
                tags.push(json!({"slug":name.to_ascii_lowercase(),"name":name,"tagType":"name","ordinal":10,"meta":null}));
            }
            if let Some(standard) = row.1 {
                tags.push(json!({"slug":standard.to_ascii_lowercase(),"name":standard,"tagType":"protocol","ordinal":20,"meta":null}));
            }
        }
        addresses_json.insert(address, json!({"tags":tags,"reputation":null}));
    }
    Ok(json!({"addresses": addresses_json}))
}

async fn tag_search(p: &PgPool, slug: &str) -> Result<Value, StatusCode> {
    let slug = slug.trim();
    if slug.is_empty() || slug.len() > 64 {
        return Ok(json!({"items":[],"next_page_params":null}));
    }
    let items: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('address',cl_address(address),'name',settings->>'contract') FROM current_verifications WHERE settings->>'contract' ILIKE $1 ORDER BY verified_at DESC LIMIT 50",
    )
    .bind(format!("%{slug}%"))
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({"items":items,"next_page_params":null}))
}

async fn verified(p: &PgPool) -> Result<Value, StatusCode> {
    let items: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('addressHash',cl_hex(address),'contractName',settings->>'contract') FROM current_verifications ORDER BY verified_at DESC LIMIT 100",
    )
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({"verifiedAddresses": items}))
}

async fn token_info(p: &PgPool, hash: &str) -> Result<Value, StatusCode> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('addressHash',item->>'address_hash','name',name,'symbol',symbol,'decimals',item->>'decimals','type',standard) FROM explorer_tokens WHERE contract=$1",
    )
    .bind(v2::bytes(hash, 20)?)
    .fetch_optional(p)
    .await
    .map_err(v2::db)?
    .ok_or(StatusCode::NOT_FOUND)
}

fn protocol() -> Value {
    json!({"id":"ens","short_name":"ENS","title":"Ethereum Name Service","description":"ENS names resolved from the configured registry","tld_list":["eth"]})
}

async fn protocols() -> Value {
    if registry_ready().await {
        json!({"items":[protocol()]})
    } else {
        json!({"items":[]})
    }
}

async fn address_lookup(address: &str) -> Result<Value, StatusCode> {
    let Some(name) = reverse(address).await? else {
        return Ok(json!({"items":[],"next_page_params":null}));
    };
    Ok(json!({"items":[domain_json(&name, address).await?],"next_page_params":null}))
}
async fn address_domain(address: &str) -> Result<Value, StatusCode> {
    let name = reverse(address).await?;
    Ok(json!({"domain": name.map(|n| json!({"name": n})), "resolved_address": {"hash": address}}))
}
async fn domain_lookup(name: &str) -> Result<Value, StatusCode> {
    if name.is_empty() {
        return Ok(json!({"items":[],"next_page_params":null}));
    }
    let resolved = resolve(name).await?;
    if resolved.is_none() && owner(name).await?.is_none() {
        return Ok(json!({"items":[],"next_page_params":null}));
    }
    Ok(
        json!({"items":[domain_json(name, resolved.as_deref().unwrap_or("")).await?],"next_page_params":null}),
    )
}
async fn domain_info(name: &str) -> Result<Value, StatusCode> {
    let resolved = resolve(name).await?.unwrap_or_default();
    if resolved.is_empty() && owner(name).await?.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    domain_json(name, &resolved).await
}
async fn domain_events(p: &PgPool, name: &str) -> Result<Value, StatusCode> {
    let node = namehash(name);
    let items: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('transaction_hash',item->>'transaction_hash','block_number',height,'name',$2) FROM explorer_logs WHERE emitter=$1 AND topic1=$3 ORDER BY height DESC LIMIT 50",
    )
    .bind(v2::bytes(REGISTRY, 20)?)
    .bind(name)
    .bind(node.as_slice())
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({"items":items,"next_page_params":null}))
}
async fn domain_json(name: &str, resolved: &str) -> Result<Value, StatusCode> {
    let owner = owner(name).await?;
    Ok(json!({
        "id": format!("0x{}", hex::encode(namehash(name))),
        "name": name,
        "resolved_address": if resolved.is_empty() { Value::Null } else { json!({"hash": resolved}) },
        "owner": owner.map(|hash| json!({"hash": hash})),
        "protocol": protocol(),
        "expiry_date": null,
        "registration_date": null
    }))
}

fn namehash(name: &str) -> [u8; 32] {
    let mut node = [0u8; 32];
    if name.is_empty() {
        return node;
    }
    for label in name.trim_end_matches('.').split('.').rev() {
        let mut buf = [0u8; 64];
        buf[..32].copy_from_slice(&node);
        buf[32..].copy_from_slice(keccak256(label.as_bytes()).as_slice());
        node.copy_from_slice(keccak256(buf).as_slice());
    }
    node
}

async fn registry_ready() -> bool {
    matches!(eth_call_code(REGISTRY).await, Ok(code) if code.len() > 2)
}
async fn reverse(address: &str) -> Result<Option<String>, StatusCode> {
    let addr = v2::bytes(address, 20)?;
    if !registry_ready().await {
        return Ok(None);
    }
    let node = namehash(&format!("{}.addr.reverse", hex::encode(addr)));
    let resolver = resolver_of(&node).await?;
    let Some(resolver) = resolver else {
        return Ok(None);
    };
    let mut data = hex::decode("691f3431").unwrap();
    data.extend_from_slice(&node);
    let out = eth_call(&resolver, &data).await?;
    Ok(decode_string(&out).filter(|s| !s.is_empty()))
}
async fn resolve(name: &str) -> Result<Option<String>, StatusCode> {
    if !registry_ready().await {
        return Ok(None);
    }
    let node = namehash(name);
    let Some(resolver) = resolver_of(&node).await? else {
        return Ok(None);
    };
    let mut data = hex::decode("3b3b57de").unwrap();
    data.extend_from_slice(&node);
    let out = eth_call(&resolver, &data).await?;
    if out.len() < 32 {
        return Ok(None);
    }
    let addr = &out[out.len() - 20..];
    if addr.iter().all(|b| *b == 0) {
        Ok(None)
    } else {
        Ok(Some(format!("0x{}", hex::encode(addr))))
    }
}
async fn owner(name: &str) -> Result<Option<String>, StatusCode> {
    if !registry_ready().await {
        return Ok(None);
    }
    let mut data = hex::decode("02571be3").unwrap();
    data.extend_from_slice(&namehash(name));
    let out = eth_call(REGISTRY, &data).await?;
    if out.len() < 32 {
        return Ok(None);
    }
    let addr = &out[out.len() - 20..];
    if addr.iter().all(|b| *b == 0) {
        Ok(None)
    } else {
        Ok(Some(format!("0x{}", hex::encode(addr))))
    }
}
async fn resolver_of(node: &[u8; 32]) -> Result<Option<String>, StatusCode> {
    let mut data = hex::decode("0178b8bf").unwrap();
    data.extend_from_slice(node);
    let out = eth_call(REGISTRY, &data).await?;
    if out.len() < 32 {
        return Ok(None);
    }
    let addr = &out[out.len() - 20..];
    if addr.iter().all(|b| *b == 0) {
        Ok(None)
    } else {
        Ok(Some(format!("0x{}", hex::encode(addr))))
    }
}

async fn eth_call_code(address: &str) -> Result<String, StatusCode> {
    rpc("eth_getCode", json!([address, "latest"])).await
}
async fn eth_call(to: &str, data: &[u8]) -> Result<Vec<u8>, StatusCode> {
    let result = rpc(
        "eth_call",
        json!([{"to": to, "data": format!("0x{}", hex::encode(data))}, "latest"]),
    )
    .await?;
    hex::decode(result.trim_start_matches("0x")).map_err(|_| StatusCode::BAD_GATEWAY)
}
async fn rpc(method: &str, params: Value) -> Result<String, StatusCode> {
    let url = std::env::var("READ_RPC_URL").map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let body: Value = client
        .post(url)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?
        .json()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    body["result"]
        .as_str()
        .map(str::to_owned)
        .ok_or(StatusCode::BAD_GATEWAY)
}
fn decode_string(out: &[u8]) -> Option<String> {
    if out.len() < 64 {
        return None;
    }
    let len = u32::from_be_bytes(out[60..64].try_into().ok()?) as usize;
    let start = 64usize;
    let end = start.checked_add(len)?;
    String::from_utf8(out.get(start..end)?.to_vec()).ok()
}

fn visualize(req: &Value) -> String {
    let mut contracts: Vec<(String, String, Vec<String>)> = Vec::new();
    if let Some(sources) = req["sources"].as_object() {
        for (file, source) in sources {
            let text = source.as_str().unwrap_or("");
            let mut cursor = 0;
            while cursor < text.len() {
                let slice = &text[cursor..];
                let next = ["contract ", "interface ", "library ", "function "]
                    .iter()
                    .filter_map(|keyword| slice.find(keyword).map(|at| (at, *keyword)))
                    .min_by_key(|(at, _)| *at);
                let Some((at, keyword)) = next else { break };
                let after = &slice[at + keyword.len()..];
                if keyword == "function " {
                    let name = after.split('(').next().unwrap_or("").trim();
                    if !name.is_empty()
                        && let Some((_, _, fns)) = contracts.last_mut()
                        && fns.len() < 40
                    {
                        fns.push(name.to_string());
                    }
                } else {
                    let name = after
                        .split([' ', '{', '(', '\n'])
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !name.is_empty() {
                        contracts.push((file.clone(), name.to_string(), Vec::new()));
                    }
                }
                cursor += at + keyword.len();
            }
        }
    }
    if contracts.is_empty() {
        contracts.push(("source".into(), "Contract".into(), Vec::new()));
    }
    let width = 280;
    let mut y = 24;
    let mut boxes = String::new();
    for (file, name, fns) in &contracts {
        let height = 36 + fns.len() as i32 * 18;
        boxes.push_str(&format!(
            "<rect x='24' y='{y}' width='{width}' height='{height}' rx='6' fill='#f7f7f8' stroke='#222'/>\
             <text x='36' y='{}' font-size='14' font-family='monospace'>{}</text>\
             <text x='36' y='{}' font-size='10' fill='#666'>{}</text>",
            y + 18,
            escape(name),
            y + 32,
            escape(file)
        ));
        for (i, func) in fns.iter().enumerate() {
            boxes.push_str(&format!(
                "<text x='36' y='{}' font-size='12' font-family='monospace'>+ {}()</text>",
                y + 50 + i as i32 * 18,
                escape(func)
            ));
        }
        y += height + 16;
    }
    format!("<svg xmlns='http://www.w3.org/2000/svg' width='340' height='{y}'>{boxes}</svg>")
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn base64(input: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}
