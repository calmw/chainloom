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
                p,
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
            domain_lookup(p, params.get("name").map(String::as_str).unwrap_or("")).await?
        }
        ["domains", name] => domain_info(p, name).await?,
        ["domains", name, "events"] => domain_events(p, name).await?,
        ["chains", _, "verified-addresses"] => verified(p).await?,
        ["chains", _, "verified-addresses:type"] => verified(p).await?,
        ["chains", _, "token-infos", hash] => token_info(p, hash).await?,
        ["chains", chain, "pools"] => {
            list_pools(
                p,
                chain,
                params.get("query").map(String::as_str).unwrap_or(""),
            )
            .await?
        }
        ["chains", chain, "pools", hash] => pool_info(p, chain, hash).await?,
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

async fn address_lookup(p: &PgPool, address: &str) -> Result<Value, StatusCode> {
    let Some(name) = reverse(address).await? else {
        return Ok(json!({"items":[],"next_page_params":null}));
    };
    Ok(json!({"items":[domain_json(p, &name, address).await?],"next_page_params":null}))
}
async fn address_domain(address: &str) -> Result<Value, StatusCode> {
    let name = reverse(address).await?;
    Ok(json!({"domain": name.map(|n| json!({"name": n})), "resolved_address": {"hash": address}}))
}
async fn domain_lookup(p: &PgPool, name: &str) -> Result<Value, StatusCode> {
    if name.is_empty() {
        return Ok(json!({"items":[],"next_page_params":null}));
    }
    let resolved = resolve(name).await?;
    if resolved.is_none() && owner(name).await?.is_none() {
        return Ok(json!({"items":[],"next_page_params":null}));
    }
    Ok(
        json!({"items":[domain_json(p, name, resolved.as_deref().unwrap_or("")).await?],"next_page_params":null}),
    )
}
async fn domain_info(p: &PgPool, name: &str) -> Result<Value, StatusCode> {
    let resolved = resolve(name).await?.unwrap_or_default();
    if resolved.is_empty() && owner(name).await?.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    domain_json(p, name, &resolved).await
}
async fn domain_events(p: &PgPool, name: &str) -> Result<Value, StatusCode> {
    let node = namehash(name);
    let label = eth_label(name).map(|label| keccak256(label.as_bytes()));
    let items: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('transaction_hash',l.item->>'transaction_hash','block_number',l.height,'timestamp',b.timestamp,'name',$2) FROM explorer_logs l JOIN blocks b ON b.hash=l.block_hash WHERE (l.emitter=$1 AND l.topic1=$3) OR ($4::bytea IS NOT NULL AND l.topic1=$4) ORDER BY l.height DESC LIMIT 50",
    )
    .bind(v2::bytes(REGISTRY, 20)?)
    .bind(name)
    .bind(node.as_slice())
    .bind(label.as_ref().map(|v| v.as_slice()))
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({"items":items,"next_page_params":null}))
}
async fn domain_json(p: &PgPool, name: &str, resolved: &str) -> Result<Value, StatusCode> {
    let owner = owner(name).await?;
    let expiry = expiry_date(name).await;
    Ok(json!({
        "id": format!("0x{}", hex::encode(namehash(name))),
        "name": name,
        "resolved_address": if resolved.is_empty() { Value::Null } else { json!({"hash": resolved}) },
        "owner": owner.map(|hash| json!({"hash": hash})),
        "protocol": protocol(),
        "expiry_date": expiry,
        "registration_date": registration_date(p, name).await
    }))
}
pub async fn search_ens(query: &str) -> Option<Value> {
    let name = query.trim().trim_end_matches('.').to_ascii_lowercase();
    if !name.contains('.') || name.len() > 255 {
        return None;
    }
    let resolved = resolve(&name).await.ok().flatten();
    if resolved.is_none() && owner(&name).await.ok().flatten().is_none() {
        return None;
    }
    let expiry = expiry_date(&name).await;
    let address = resolved.clone();
    Some(json!({
        "type": "ens_domain",
        "name": name,
        "address_hash": address,
        "is_smart_contract_verified": false,
        "is_smart_contract_address": false,
        "ens_info": {
            "address_hash": resolved,
            "expiry_date": expiry,
            "name": name,
            "names_count": 1,
            "protocol": protocol()
        },
        "priority": 0,
        "reputation": "ok"
    }))
}
async fn registration_date(p: &PgPool, name: &str) -> Value {
    let Some(label) = eth_label(name) else {
        return Value::Null;
    };
    let topic = keccak256(label.as_bytes());
    let registered = keccak256(b"NameRegistered(string,bytes32,address,uint256)");
    let registered_cost = keccak256(b"NameRegistered(string,bytes32,address,uint256,uint256)");
    let ts: Option<i64> = sqlx::query_scalar(
        "SELECT extract(epoch from b.timestamp)::bigint FROM explorer_logs l JOIN blocks b ON b.hash=l.block_hash WHERE l.topic1=$1 AND l.topic0 IN ($2,$3) ORDER BY l.height ASC LIMIT 1",
    )
    .bind(topic.as_slice())
    .bind(registered.as_slice())
    .bind(registered_cost.as_slice())
    .fetch_optional(p)
    .await
    .ok()
    .flatten();
    ts.map(|v| json!(iso8601(v as u64))).unwrap_or(Value::Null)
}
fn eth_label(name: &str) -> Option<&str> {
    let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
    (labels.len() >= 2 && labels.last() == Some(&"eth")).then_some(labels[labels.len() - 2])
}
async fn expiry_date(name: &str) -> Value {
    let Some(label) = eth_label(name) else {
        return Value::Null;
    };
    let registrar = std::env::var("ENS_REGISTRAR")
        .unwrap_or_else(|_| "0x57f1887a8BF19b14fC0dF6Fd9B2acc9Af147eA85".into());
    let id = keccak256(label.as_bytes());
    let mut data = keccak256(b"nameExpires(uint256)")[..4].to_vec();
    data.extend_from_slice(id.as_slice());
    let Ok(out) = eth_call(&registrar, &data).await else {
        return Value::Null;
    };
    if out.len() < 32 {
        return Value::Null;
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&out[out.len() - 8..]);
    let ts = u64::from_be_bytes(bytes);
    if ts == 0 {
        Value::Null
    } else {
        json!(iso8601(ts))
    }
}
fn iso8601(ts: u64) -> String {
    let secs = ts as i64;
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400) as u32;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i32 + era as i32 * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i32::from(m <= 2), m, d)
}
async fn list_pools(p: &PgPool, chain: &str, query: &str) -> Result<Value, StatusCode> {
    let items = pool_rows(p, chain, None, query).await?;
    Ok(json!({"items": items, "next_page_params": null}))
}
async fn pool_info(p: &PgPool, chain: &str, hash: &str) -> Result<Value, StatusCode> {
    pool_rows(p, chain, Some(hash), "")
        .await?
        .into_iter()
        .next()
        .ok_or(StatusCode::NOT_FOUND)
}
#[derive(sqlx::FromRow)]
struct PoolLog {
    emitter: Vec<u8>,
    topic0: Vec<u8>,
    topic1: Vec<u8>,
    topic2: Vec<u8>,
    topic3: Option<Vec<u8>>,
    data: Vec<u8>,
    base_symbol: Option<String>,
    quote_symbol: Option<String>,
    base_icon: Option<String>,
    quote_icon: Option<String>,
}
async fn pool_rows(
    p: &PgPool,
    chain: &str,
    hash: Option<&str>,
    query: &str,
) -> Result<Vec<Value>, StatusCode> {
    let pair = keccak256(b"PairCreated(address,address,address,uint256)");
    let pool = keccak256(b"PoolCreated(address,address,uint24,int24,address)");
    let want = hash.map(|h| v2::bytes(h, 20)).transpose()?;
    let limit: i64 = if hash.is_some() { 5000 } else { 200 };
    let rows: Vec<PoolLog> = sqlx::query_as(
        "SELECT l.emitter,l.topic0,l.topic1,l.topic2,l.topic3,l.data,t0.symbol AS base_symbol,t1.symbol AS quote_symbol,t0.item->>'icon_url' AS base_icon,t1.item->>'icon_url' AS quote_icon
         FROM explorer_logs l
         LEFT JOIN explorer_tokens t0 ON t0.contract=substring(l.topic1 from 13)
         LEFT JOIN explorer_tokens t1 ON t1.contract=substring(l.topic2 from 13)
         WHERE l.topic0 IN ($1,$2) AND l.topic1 IS NOT NULL AND l.topic2 IS NOT NULL
         ORDER BY l.height DESC LIMIT $3",
    )
    .bind(pair.as_slice())
    .bind(pool.as_slice())
    .bind(limit)
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    let factories: Vec<Vec<u8>> = std::env::var("DEX_FACTORIES")
        .unwrap_or_default()
        .split(',')
        .filter_map(|item| {
            hex::decode(item.trim())
                .ok()
                .filter(|bytes| bytes.len() == 20)
        })
        .collect();
    let q = query.trim().to_ascii_lowercase();
    let mut items = Vec::new();
    for PoolLog {
        emitter,
        topic0,
        topic1: token0,
        topic2: token1,
        topic3,
        data,
        base_symbol: sym0,
        quote_symbol: sym1,
        base_icon: icon0,
        quote_icon: icon1,
    } in rows
    {
        if !factories.is_empty() && !factories.iter().any(|factory| factory == &emitter) {
            continue;
        }
        if token0.len() < 32 || token1.len() < 32 {
            continue;
        }
        let Some(pool_addr) = pool_address(&topic0, pair.as_slice(), &data) else {
            continue;
        };
        if want.as_ref().is_some_and(|want| want != &pool_addr) {
            continue;
        }
        let base = format!("0x{}", hex::encode(&token0[12..]));
        let quote = format!("0x{}", hex::encode(&token1[12..]));
        let contract = format!("0x{}", hex::encode(&pool_addr));
        let base_sym = sym0.unwrap_or_else(|| "TOKEN".into());
        let quote_sym = sym1.unwrap_or_else(|| "TOKEN".into());
        if !q.is_empty()
            && !contract.contains(&q)
            && !base.contains(&q)
            && !quote.contains(&q)
            && !base_sym.to_ascii_lowercase().contains(&q)
            && !quote_sym.to_ascii_lowercase().contains(&q)
        {
            continue;
        }
        let v3 = topic0.as_slice() == pool.as_slice();
        let fee = if v3 {
            topic3
                .as_ref()
                .and_then(|t| t.get(29..32))
                .map(|b| u32::from_be_bytes([0, b[0], b[1], b[2]]).to_string())
        } else {
            Some("3000".into())
        };
        items.push(json!({
            "pool_id": contract,
            "contract_address": contract,
            "chain_id": chain,
            "is_contract": true,
            "base_token_address": base,
            "base_token_symbol": base_sym,
            "base_token_icon_url": icon0,
            "quote_token_address": quote,
            "quote_token_symbol": quote_sym,
            "quote_token_icon_url": icon1,
            "base_token_fully_diluted_valuation_usd": "0",
            "base_token_market_cap_usd": "0",
            "fee": fee,
            "liquidity": "0",
            "dex": {"id": if v3 { "uniswap_v3" } else { "uniswap_v2" }, "name": if v3 { "Uniswap V3" } else { "Uniswap V2" }},
            "coin_gecko_terminal_url": ""
        }));
        if items.len() >= 50 {
            break;
        }
    }
    Ok(items)
}
fn pool_address(topic0: &[u8], pair_topic: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    if topic0 == pair_topic {
        data.get(12..32).map(|v| v.to_vec())
    } else {
        data.get(44..64).map(|v| v.to_vec())
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iso8601_formats_unix_epoch() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_704_067_200), "2024-01-01T00:00:00Z");
    }
}
