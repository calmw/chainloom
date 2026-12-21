//! Standard-chain routes that previously returned empty placeholders.
use super::v2::{self, Params};
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
};
use chainloom_chain::hex;
use chainloom_query::Queries;
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::time::Duration;

const MULTIPLIER_TOPIC: &str = "2205df4534432b2f60654a3fdb48737ffdaf3e9edb1a498bd985bc026b15b055";

pub async fn lookup(
    p: &PgPool,
    route: &[&str],
    params: &Params,
    limit: i64,
) -> Result<Option<V>, StatusCode> {
    Ok(Some(match route {
        ["beacon", "deposits"] | ["beacon", "deposits", "count"] => {
            deposits(
                p,
                None,
                None,
                None,
                route.ends_with(&["count"]),
                params,
                limit,
            )
            .await?
        }
        ["blocks", _, "beacon", "deposits"] => {
            let (height, hash) = block_key(route[1])?;
            deposits(p, height, hash.as_deref(), None, false, params, limit).await?
        }
        ["addresses", _, "beacon", "deposits"] => {
            deposits(
                p,
                None,
                None,
                Some(v2::bytes(route[1], 20)?),
                false,
                params,
                limit,
            )
            .await?
        }
        ["transactions", hash, "beacon", "deposits"] => {
            deposits_for_tx(p, &v2::bytes(hash, 32)?, params, limit).await?
        }
        ["transactions", hash, "fhe-operations"] => {
            fhe_operations(p, &v2::bytes(hash, 32)?).await?
        }
        ["tokens", addr, "ui-multiplier-changes"] => {
            multipliers(p, &v2::bytes(addr, 20)?, params, limit).await?
        }
        ["blobs", hash] => blob(p, hash).await?,
        ["smart-contracts", addr, "audit-reports"] => {
            audit_reports(p, &v2::bytes(addr, 20)?).await?
        }
        _ => return Ok(None),
    }))
}

pub async fn gas_price_oracle(State(q): State<Option<Queries>>) -> Result<Json<V>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(gas_prices(pool.0.pool()).await?))
}

static GAS_PRICES: std::sync::LazyLock<crate::cache::Managed<(), V>> =
    std::sync::LazyLock::new(|| {
        crate::cache::Managed::new("gas", "GAS", 1, 2, |_, v: &V| 64 + v.to_string().len())
    });

pub async fn report_cache() {
    GAS_PRICES.report().await;
}

pub async fn gas_prices(p: &PgPool) -> Result<V, StatusCode> {
    GAS_PRICES
        .load((), load_gas_prices(p))
        .await
        .map_err(|e| *e)
}

async fn load_gas_prices(p: &PgPool) -> Result<V, StatusCode> {
    let row: Option<(Option<f64>, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT percentile_cont(0.35) WITHIN GROUP (ORDER BY price), percentile_cont(0.6) WITHIN GROUP (ORDER BY price), percentile_cont(0.9) WITHIN GROUP (ORDER BY price) FROM (SELECT coalesce(r.effective_gas_price,t.gas_price)::float8/1e9 price FROM blocks b JOIN canonical_transactions c ON c.block_hash=b.hash JOIN transactions t USING(tx_hash) JOIN receipts r ON r.block_hash=c.block_hash AND r.tx_index=c.tx_index WHERE b.canonical AND coalesce(r.effective_gas_price,t.gas_price) IS NOT NULL ORDER BY b.height DESC, c.tx_index DESC LIMIT 200) s",
    )
    .fetch_optional(p)
    .await
    .map_err(v2::db)?;
    let (slow, average, fast) = row.unwrap_or((None, None, None));
    Ok(json!({
        "slow": slow.map(round_gwei),
        "average": average.map(round_gwei),
        "fast": fast.map(round_gwei)
    }))
}

fn round_gwei(value: f64) -> f64 {
    (value * 100.0).ceil() / 100.0
}

pub fn admin_ok(headers: &HeaderMap, params: &Params, body: Option<&V>) -> bool {
    let expected = std::env::var("ADMIN_API_KEY").unwrap_or_default();
    if expected.is_empty() {
        return false;
    }
    let provided = headers
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| params.get("api_key").map(String::as_str))
        .or_else(|| body.and_then(|v| v.get("api_key").and_then(V::as_str)))
        .unwrap_or("");
    provided == expected
}

pub async fn write(
    p: &PgPool,
    method: &str,
    route: &[&str],
    headers: &HeaderMap,
    params: &Params,
    body: &V,
) -> Result<Option<V>, StatusCode> {
    match (method, route) {
        ("GET", ["scam-badge-addresses"]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::NOT_FOUND);
            }
            Ok(Some(list_badges(p).await?))
        }
        ("POST", ["scam-badge-addresses"]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::NOT_FOUND);
            }
            Ok(Some(change_badges(p, body, true).await?))
        }
        ("DELETE", ["scam-badge-addresses"]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::NOT_FOUND);
            }
            Ok(Some(change_badges(p, body, false).await?))
        }
        ("POST", ["import", "token-info"]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            import_token(p, body).await?;
            Ok(Some(json!({"message":"Success"})))
        }
        ("DELETE", ["import", "token-info"]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            let hash = body["token_address_hash"]
                .as_str()
                .or(body["token_address"].as_str())
                .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
            sqlx::query("DELETE FROM imported_token_info WHERE contract=$1")
                .bind(v2::bytes(hash, 20)?)
                .execute(p)
                .await
                .map_err(v2::db)?;
            Ok(Some(json!({"message":"Success"})))
        }
        ("POST", ["import", "smart-contracts", addr, "audit-reports"]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            import_audit(p, &v2::bytes(addr, 20)?, body).await?;
            Ok(Some(json!({"message":"Success"})))
        }
        ("GET", ["import", "smart-contracts", addr]) => {
            if !admin_ok(headers, params, Some(body)) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            Ok(Some(search_contract(p, &v2::bytes(addr, 20)?).await?))
        }
        _ => Ok(None),
    }
}

async fn deposits(
    p: &PgPool,
    height: Option<i64>,
    block: Option<&[u8]>,
    from: Option<Vec<u8>>,
    count_only: bool,
    params: &Params,
    limit: i64,
) -> Result<V, StatusCode> {
    if count_only {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM beacon_deposit_logs")
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
        return Ok(json!({"count": count}));
    }
    page_deposits(p, height, block, from.as_deref(), None, params, limit).await
}

async fn deposits_for_tx(
    p: &PgPool,
    tx: &[u8],
    params: &Params,
    limit: i64,
) -> Result<V, StatusCode> {
    page_deposits(p, None, None, None, Some(tx), params, limit).await
}

type DepositRow = (i64, i32, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, String);

async fn page_deposits(
    p: &PgPool,
    height: Option<i64>,
    block: Option<&[u8]>,
    from: Option<&[u8]>,
    tx: Option<&[u8]>,
    params: &Params,
    limit: i64,
) -> Result<V, StatusCode> {
    let cursor = params
        .get("index")
        .map(|v| {
            v.parse::<i64>()
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)
        })
        .transpose()?;
    let rows: Vec<DepositRow> = sqlx::query_as(
        "SELECT height, log_index, data, from_address, tx_hash, block_hash, timestamp::text FROM beacon_deposit_logs WHERE ($1::bigint IS NULL OR height=$1) AND ($2::bytea IS NULL OR block_hash=$2) AND ($3::bytea IS NULL OR from_address=$3) AND ($4::bytea IS NULL OR tx_hash=$4) ORDER BY height DESC, log_index DESC LIMIT 5000",
    )
    .bind(height)
    .bind(block)
    .bind(from)
    .bind(tx)
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    let mut items = rows
        .into_iter()
        .filter_map(decode_deposit)
        .collect::<Vec<_>>();
    fill_deposit_status(p, &mut items).await?;
    items.sort_by_key(|item| std::cmp::Reverse(item["index"].as_i64().unwrap_or(0)));
    if let Some(index) = cursor {
        items.retain(|item| item["index"].as_i64().unwrap_or(0) < index);
    }
    let more = items.len() as i64 > limit;
    items.truncate(limit as usize);
    let next = items
        .last()
        .filter(|_| more)
        .map(|item| json!({"index": item["index"]}));
    Ok(json!({"items": items, "next_page_params": next}))
}

fn block_key(key: &str) -> Result<(Option<i64>, Option<Vec<u8>>), StatusCode> {
    if key.starts_with("0x") {
        Ok((None, Some(v2::bytes(key, 32)?)))
    } else {
        Ok((
            Some(key.parse().map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?),
            None,
        ))
    }
}

pub fn decode_deposit(row: DepositRow) -> Option<V> {
    let (height, _log_index, data, from, tx, block, timestamp) = row;
    let field = |slot: usize| -> Option<Vec<u8>> {
        let start = slot * 32;
        let offset = usize::try_from(u64::from_be_bytes(
            data.get(start + 24..start + 32)?.try_into().ok()?,
        ))
        .ok()?;
        let len = usize::try_from(u64::from_be_bytes(
            data.get(offset + 24..offset + 32)?.try_into().ok()?,
        ))
        .ok()?;
        data.get(offset + 32..offset + 32 + len).map(|b| b.to_vec())
    };
    let pubkey = field(0)?;
    let credentials = field(1)?;
    let amount = field(2)?;
    let signature = field(3)?;
    let index = field(4)?;
    let mut raw = [0u8; 8];
    let n = amount.len().min(8);
    raw[..n].copy_from_slice(&amount[..n]);
    let mut index_raw = [0u8; 8];
    let n = index.len().min(8);
    index_raw[..n].copy_from_slice(&index[..n]);
    let withdrawal = withdrawal_address(&credentials);
    Some(json!({
        "index": u64::from_le_bytes(index_raw),
        "transaction_hash": format!("0x{}", hex::encode(&tx)),
        "block_hash": format!("0x{}", hex::encode(&block)),
        "block_number": height,
        "block_timestamp": timestamp,
        "pubkey": format!("0x{}", hex::encode(pubkey)),
        "withdrawal_credentials": format!("0x{}", hex::encode(&credentials)),
        "withdrawal_address": withdrawal.map(|addr| json!({"hash": format!("0x{}", hex::encode(addr)), "is_contract": false})),
        "amount": u64::from_le_bytes(raw).to_string(),
        "signature": format!("0x{}", hex::encode(signature)),
        "status": "pending",
        "from_address": {"hash": format!("0x{}", hex::encode(&from))}
    }))
}

async fn fill_deposit_status(p: &PgPool, items: &mut [V]) -> Result<(), StatusCode> {
    for item in items {
        let pubkey = item["pubkey"].as_str().unwrap_or("");
        let credentials = item["withdrawal_credentials"].as_str().unwrap_or("");
        let signature = item["signature"].as_str().unwrap_or("");
        let amount = item["amount"].as_str().unwrap_or("0");
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM beacon_deposit_status WHERE pubkey=$1 AND withdrawal_credentials=$2 AND signature=$3 AND amount=$4::numeric",
        )
        .bind(hex::decode(pubkey.trim_start_matches("0x")).unwrap_or_default())
        .bind(hex::decode(credentials.trim_start_matches("0x")).unwrap_or_default())
        .bind(hex::decode(signature.trim_start_matches("0x")).unwrap_or_default())
        .bind(amount)
        .fetch_optional(p)
        .await
        .map_err(v2::db)?;
        if let Some(status) = status {
            item["status"] = json!(status);
        }
    }
    Ok(())
}

fn withdrawal_address(credentials: &[u8]) -> Option<[u8; 20]> {
    if credentials.len() == 32 && matches!(credentials[0], 0x01 | 0x02) {
        let mut addr = [0u8; 20];
        addr.copy_from_slice(&credentials[12..]);
        Some(addr)
    } else {
        None
    }
}

async fn blob(p: &PgPool, hash: &str) -> Result<V, StatusCode> {
    let blob = v2::bytes(hash, 32)?;
    let found: Option<(Vec<u8>, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT tx_hash, height, block_hash FROM explorer_txs WHERE EXISTS (SELECT FROM jsonb_array_elements_text(coalesce((SELECT extra->'blobVersionedHashes' FROM transactions WHERE transactions.tx_hash=explorer_txs.tx_hash),'[]'::jsonb)) AS blobs(blob) WHERE lower(blob)=lower($1)) LIMIT 1",
    )
    .bind(hash)
    .fetch_optional(p)
    .await
    .map_err(v2::db)?;
    let Some((tx, height, block)) = found else {
        return Err(StatusCode::NOT_FOUND);
    };
    if let Some(cached) = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>)>(
        "SELECT blob_data,kzg_commitment,kzg_proof FROM blob_bodies WHERE hash=$1",
    )
    .bind(&blob)
    .fetch_optional(p)
    .await
    .map_err(v2::db)?
        && cached.0.is_some()
    {
        return Ok(blob_json(hash, &tx, height, cached.0, cached.1, cached.2));
    }
    let fetched = fetch_blob(&block, hash).await;
    if let Some((data, commitment, proof)) = fetched {
        let _ = sqlx::query(
            "INSERT INTO blob_bodies(hash,blob_data,kzg_commitment,kzg_proof) VALUES($1,$2,$3,$4) ON CONFLICT(hash) DO UPDATE SET blob_data=excluded.blob_data,kzg_commitment=excluded.kzg_commitment,kzg_proof=excluded.kzg_proof,fetched_at=now()",
        )
        .bind(&blob)
        .bind(&data)
        .bind(&commitment)
        .bind(&proof)
        .execute(p)
        .await;
        return Ok(blob_json(hash, &tx, height, data, commitment, proof));
    }
    Ok(blob_json(hash, &tx, height, None, None, None))
}

fn blob_json(
    hash: &str,
    tx: &[u8],
    height: i64,
    data: Option<String>,
    commitment: Option<String>,
    proof: Option<String>,
) -> V {
    json!({
        "hash": hash,
        "blob_data": data,
        "kzg_commitment": commitment,
        "kzg_proof": proof,
        "transaction_hashes": [format!("0x{}", hex::encode(tx))],
        "transaction_hash": format!("0x{}", hex::encode(tx)),
        "block_number": height,
        "data": data
    })
}

async fn fetch_blob(
    block: &[u8],
    hash: &str,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let url = std::env::var("READ_RPC_URL")
        .ok()
        .filter(|v| !v.is_empty())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let block_hash = format!("0x{}", hex::encode(block));
    let response: V = client
        .post(url)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"eth_getBlobSidecars","params":[block_hash]}))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let sidecars = response.get("result")?.as_array()?;
    for sidecar in sidecars {
        let commitment = sidecar
            .get("kzgCommitment")
            .or_else(|| sidecar.get("kzg_commitment"))
            .and_then(V::as_str)
            .map(str::to_owned);
        let versioned = commitment.as_deref().and_then(versioned_hash);
        let sidecar_hash = sidecar
            .get("blobHash")
            .or_else(|| sidecar.get("hash"))
            .and_then(V::as_str);
        if versioned.as_deref() == Some(&hash.to_ascii_lowercase())
            || sidecar_hash.is_some_and(|v| v.eq_ignore_ascii_case(hash))
        {
            let data = sidecar
                .get("blob")
                .or_else(|| sidecar.get("blob_data"))
                .and_then(V::as_str)
                .map(str::to_owned);
            let proof = sidecar
                .get("kzgProof")
                .or_else(|| sidecar.get("kzg_proof"))
                .and_then(V::as_str)
                .map(str::to_owned);
            return Some((data, commitment, proof));
        }
    }
    None
}

fn versioned_hash(commitment: &str) -> Option<String> {
    let bytes = hex::decode(commitment.trim_start_matches("0x")).ok()?;
    let digest = Sha256::digest(bytes);
    let mut hash = digest.to_vec();
    hash[0] = 0x01;
    Some(format!("0x{}", hex::encode(hash)))
}

async fn multipliers(
    p: &PgPool,
    token: &[u8],
    params: &Params,
    limit: i64,
) -> Result<V, StatusCode> {
    let cursor_block = params
        .get("block_number")
        .map(|v| {
            v.parse::<i64>()
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)
        })
        .transpose()?;
    let cursor_log = params
        .get("log_index")
        .map(|v| {
            v.parse::<i32>()
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)
        })
        .transpose()?;
    type MultiplierRow = (i64, i32, Vec<u8>, Vec<u8>, Vec<u8>, String);
    let rows: Vec<MultiplierRow> = sqlx::query_as(
        "SELECT l.height, l.log_index, l.block_hash, l.tx_hash, l.data, b.timestamp::text FROM explorer_logs l JOIN blocks b ON b.hash=l.block_hash WHERE l.emitter=$1 AND l.topic0=$2 AND ($3::bigint IS NULL OR l.height<$3 OR (l.height=$3 AND l.log_index<$4)) ORDER BY l.height DESC, l.log_index DESC LIMIT $5",
    )
    .bind(token)
    .bind(hex::decode(MULTIPLIER_TOPIC).unwrap())
    .bind(cursor_block)
    .bind(cursor_log.unwrap_or(i32::MAX))
    .bind(limit + 1)
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    let more = rows.len() as i64 > limit;
    let mut items = Vec::new();
    for (height, log_index, block, tx, data, timestamp) in rows.into_iter().take(limit as usize) {
        if let Some(item) = decode_multiplier(height, log_index, &block, &tx, &data, timestamp) {
            items.push(item);
        }
    }
    let next = items.last().filter(|_| more).map(|item| {
        json!({"block_number": item["block_number"], "log_index": item["log_index"], "items_count": limit})
    });
    Ok(json!({"items": items, "next_page_params": next}))
}

pub fn decode_multiplier(
    height: i64,
    log_index: i32,
    block: &[u8],
    tx: &[u8],
    data: &[u8],
    timestamp: String,
) -> Option<V> {
    if data.len() < 96 {
        return None;
    }
    let word = |i: usize| -> String {
        let start = i * 32;
        let slice = &data[start..start + 32];
        let trimmed = slice.iter().position(|b| *b != 0).unwrap_or(31);
        let n = &slice[trimmed..];
        if n.is_empty() || (n.len() == 1 && n[0] == 0 && slice.iter().all(|b| *b == 0)) {
            "0".into()
        } else {
            u256_decimal(slice)
        }
    };
    let effective = u64::from_be_bytes(data[88..96].try_into().ok()?);
    Some(json!({
        "block_hash": format!("0x{}", hex::encode(block)),
        "block_number": height,
        "effective_at": iso_utc(effective),
        "log_index": log_index,
        "new_multiplier": word(1),
        "old_multiplier": word(0),
        "timestamp": timestamp,
        "transaction_hash": format!("0x{}", hex::encode(tx))
    }))
}

fn iso_utc(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let tod = secs % 86400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000000Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}
fn u256_decimal(word: &[u8]) -> String {
    let mut digits = vec![0u8];
    for byte in word {
        let mut carry = *byte as u32;
        for digit in digits.iter_mut() {
            let value = (*digit as u32) * 256 + carry;
            *digit = (value % 10) as u8;
            carry = value / 10;
        }
        while carry > 0 {
            digits.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    digits.iter().rev().map(|d| char::from(b'0' + d)).collect()
}

async fn fhe_operations(p: &PgPool, tx: &[u8]) -> Result<V, StatusCode> {
    let exists: bool =
        sqlx::query_scalar("SELECT exists(SELECT FROM explorer_txs WHERE tx_hash=$1)")
            .bind(tx)
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
    if !exists {
        return Err(StatusCode::NOT_FOUND);
    }
    type LogRow = (i32, Vec<u8>, Option<Vec<u8>>, Vec<u8>, i64);
    let rows: Vec<LogRow> = sqlx::query_as(
        "SELECT log_index, topic0, topic1, data, height FROM explorer_logs WHERE tx_hash=$1 ORDER BY log_index",
    )
    .bind(tx)
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    let mut items = Vec::new();
    let mut depths = std::collections::HashMap::<String, i64>::new();
    for (log_index, topic, caller, data, height) in rows {
        let Some(op) = decode_fhe(log_index, &topic, caller.as_deref(), &data, height) else {
            continue;
        };
        let cost = op["hcu_cost"].as_i64().unwrap_or(0);
        let inputs = op["inputs"].as_object().cloned().unwrap_or_default();
        let parent = inputs
            .values()
            .filter_map(V::as_str)
            .filter_map(|handle| depths.get(handle).copied())
            .max()
            .unwrap_or(0);
        let depth = parent + cost;
        if let Some(result) = op["result"].as_str() {
            depths.insert(result.trim_start_matches("0x").to_string(), depth);
        }
        let mut op = op;
        op["hcu_depth"] = json!(depth);
        items.push(op);
    }
    let total: i64 = items
        .iter()
        .filter_map(|item| item["hcu_cost"].as_i64())
        .sum();
    let max_depth = items
        .iter()
        .filter_map(|item| item["hcu_depth"].as_i64())
        .max()
        .unwrap_or(0);
    Ok(json!({
        "items": items,
        "total_hcu": total,
        "max_depth_hcu": max_depth,
        "operation_count": items.len()
    }))
}

pub fn decode_fhe(
    log_index: i32,
    topic: &[u8],
    caller: Option<&[u8]>,
    data: &[u8],
    height: i64,
) -> Option<V> {
    let name = fhe_name(topic)?;
    let kind = fhe_kind(name);
    let (inputs, result, scalar, type_source) = match name {
        "FheNeg" | "FheNot" => {
            let ct = word(data, 0)?;
            let result = word(data, 1)?;
            (json!({"ct": hex_word(&ct)}), result, false, ct)
        }
        "TrivialEncrypt" => {
            let result = word(data, 2)?;
            (
                json!({"plaintext": u256_decimal(word(data, 0)?.as_slice())}),
                result,
                false,
                result,
            )
        }
        "Cast" => {
            let ct = word(data, 0)?;
            let result = word(data, 2)?;
            (json!({"ct": hex_word(&ct)}), result, false, ct)
        }
        "FheIfThenElse" => {
            let result = word(data, 3)?;
            (
                json!({
                    "control": hex_word(&word(data, 0)?),
                    "if_true": hex_word(&word(data, 1)?),
                    "if_false": hex_word(&word(data, 2)?)
                }),
                result,
                false,
                result,
            )
        }
        "FheRand" | "FheRandBounded" => {
            let result = word(data, 2)?;
            (json!({}), result, false, result)
        }
        _ => {
            let lhs = word(data, 0)?;
            let rhs = word(data, 1)?;
            let scalar = data.get(64).copied() == Some(1);
            let result = word(data, 3)?;
            let source = if matches!(
                name,
                "FheEq" | "FheNe" | "FheGe" | "FheGt" | "FheLe" | "FheLt"
            ) {
                lhs
            } else {
                result
            };
            (
                json!({"lhs": hex_word(&lhs), "rhs": hex_word(&rhs)}),
                result,
                scalar,
                source,
            )
        }
    };
    let caller_hash = caller
        .filter(|v| v.len() >= 20)
        .map(|v| format!("0x{}", hex::encode(&v[v.len() - 20..])));
    let cost = if scalar { 40 } else { 80 };
    Some(json!({
        "log_index": log_index,
        "operation": name,
        "type": kind,
        "fhe_type": fhe_type(&type_source),
        "is_scalar": scalar,
        "hcu_cost": cost,
        "hcu_depth": cost,
        "caller": caller_hash.map(|hash| json!({"hash": hash})),
        "inputs": inputs,
        "result": format!("0x{}", hex::encode(result)),
        "block_number": height
    }))
}

fn word(data: &[u8], index: usize) -> Option<[u8; 32]> {
    data.get(index * 32..index * 32 + 32)?.try_into().ok()
}
fn hex_word(word: &[u8; 32]) -> String {
    hex::encode(word)
}
fn fhe_type(handle: &[u8; 32]) -> &'static str {
    match handle[30] {
        0 => "Bool",
        2 => "Uint8",
        3 => "Uint16",
        4 => "Uint32",
        5 => "Uint64",
        6 => "Uint128",
        7 => "Uint160",
        8 => "Uint256",
        _ => "Unknown",
    }
}
fn fhe_kind(name: &str) -> &'static str {
    match name {
        "FheAdd" | "FheSub" | "FheMul" | "FheDiv" | "FheRem" => "arithmetic",
        "FheBitAnd" | "FheBitOr" | "FheBitXor" | "FheShl" | "FheShr" | "FheRotl" | "FheRotr" => {
            "bitwise"
        }
        "FheEq" | "FheNe" | "FheGe" | "FheGt" | "FheLe" | "FheLt" | "FheMin" | "FheMax" => {
            "comparison"
        }
        "FheNeg" | "FheNot" => "unary",
        "FheIfThenElse" => "control",
        "TrivialEncrypt" | "Cast" => "encryption",
        "FheRand" | "FheRandBounded" => "random",
        _ => "other",
    }
}
fn fhe_name(topic: &[u8]) -> Option<&'static str> {
    Some(match hex::encode(topic).as_str() {
        "db9050d65240431621d61d6f94b970e63f53a67a5766614ee6e5c5bbd41c8e2e" => "FheAdd",
        "eb6d37bd271abe1395b21d6d78f3487d6584862872c29ffd3f90736ee99b7393" => "FheSub",
        "215346a4f9f975e6d5484e290bd4e53ca14453a9d282ebd3ccedb2a0f171753d" => "FheMul",
        "3bab2ee0e2f90f4690c6a87bf63cf1a6b626086e95f231860b152966e8dabbf7" => "FheDiv",
        "0e691cd0bf8c4e9308e4ced1bb9c964117dc5c5bb9b9ab5bdfebf2c9b13a897c" => "FheRem",
        "e42486b0ccdbef81a2075c48c8e515c079aea73c8b82429997c72a2fe1bf4fef" => "FheBitAnd",
        "56df279bbfb03d9ed097bbe2f28d520ca0c1161206327926e98664d70d2c24c4" => "FheBitOr",
        "4d32284bd3193ecaa44e1ceca32f41c5d6c32803a92e07967dd3ee4229721582" => "FheBitXor",
        "e84282aaebcca698443e39a2a948a345d0d2ebc654af5cb657a2d7e8053bf6cb" => "FheShl",
        "324220bfc9cb158b492991c03c309cd86e5345cac45aacae2092ddabe31fa3d8" => "FheShr",
        "eb0e4f8dc74058194d0602425fe602f955c222200f7f10c6fe67992f7b24c7e9" => "FheRotl",
        "c148675905d07ad5496f8ef4d8195c907503f3ec12fd10ed5f21240abc693634" => "FheRotr",
        "b3d5c664ec86575818e8d75ff25c5f867250df8954088549c41c848cd10e76cb" => "FheEq",
        "6960c1e88f61c352dba34d1bbf6753e302795264d5d8ae82f7983c7004651e5d" => "FheNe",
        "38c3a63c4230de5b741f494ffb54e3087104030279bc7bccee8ad9ad31712b21" => "FheGe",
        "c9ff8f0d18a3f766ce5de3de216076050140e4fc2652f5e0e745f6fc836cda8b" => "FheGt",
        "def2e704a077284a07f3d0b436db88f5d981b69f58ab7c1ae623252718a6de01" => "FheLe",
        "0d483b100d8c73b208984ec697caa3091521ee5525ce69edcf97d7e395d3d059" => "FheLt",
        "c11d62b13c360a83082487064be1ec0878b2f0be4f012bf59f89e128063d47ff" => "FheMin",
        "fd7c9208f956bf0c6ab76a667f04361245ad3e0a2d0eff92eb827acfcca68ea9" => "FheMax",
        "8c664d3c3ca583fc5803b8a91c49644bbd9550bfa87967c73ad1de83027768c0" => "FheNeg",
        "55aff4cc7a3d160c83f1f15b818011ede841a0b4597fb14dcd3603df3a11e5e0" => "FheNot",
        "063ccd1bba45151d91f6a418065047a3d048d058a922535747bb2b575a01d236" => "TrivialEncrypt",
        "31ccae6a2f8e3ced1692f77c8f668133e4afdaaa35afe844ff4659a6c27e627f" => "Cast",
        "60be9d61aad849facc28c38b048cb5c4be3420b8fa2233e08cfa06be1b6d1c3e" => "FheIfThenElse",
        "0c8aca6017003326051e19913ef02631f24b801125e1fa8a1d812e868319fda6" => "FheRand",
        "5222d96b836727a1d6fe1ee9aef27f9bb507bd41794defa376ff6c648aaf8ff1" => "FheRandBounded",
        _ => return None,
    })
}

async fn audit_reports(p: &PgPool, address: &[u8]) -> Result<V, StatusCode> {
    let rows: Vec<V> = sqlx::query_scalar(
        "SELECT jsonb_build_object('url',url,'publish_date',publish_date,'company',company) FROM audit_reports WHERE address=$1 ORDER BY id",
    )
    .bind(address)
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    Ok(V::Array(rows))
}

async fn search_contract(p: &PgPool, address: &[u8]) -> Result<V, StatusCode> {
    let verified: bool =
        sqlx::query_scalar("SELECT exists(SELECT FROM current_verifications WHERE address=$1)")
            .bind(address)
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
    if verified {
        return Ok(json!({"message":"Success"}));
    }
    let matched: bool = sqlx::query_scalar(
        "SELECT exists(SELECT FROM current_contract_codes c JOIN current_verifications v ON v.code_hash=c.code_hash WHERE c.address=$1)",
    )
    .bind(address)
    .fetch_one(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({"message": if matched { "Success" } else { "Contract was not imported" }}))
}

async fn import_token(p: &PgPool, body: &V) -> Result<(), StatusCode> {
    let hash = body["token_address"]
        .as_str()
        .or(body["tokenAddress"].as_str())
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let name = body["token_name"].as_str().or(body["tokenName"].as_str());
    let symbol = body["token_symbol"]
        .as_str()
        .or(body["tokenSymbol"].as_str());
    let icon = body["icon_url"].as_str().or(body["iconUrl"].as_str());
    let exists: bool =
        sqlx::query_scalar("SELECT exists(SELECT FROM explorer_tokens WHERE contract=$1)")
            .bind(v2::bytes(hash, 20)?)
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
    if !exists {
        return Err(StatusCode::NOT_FOUND);
    }
    sqlx::query(
        "INSERT INTO imported_token_info(contract,name,symbol,icon_url) VALUES($1,$2,$3,$4) ON CONFLICT(contract) DO UPDATE SET name=coalesce(excluded.name,imported_token_info.name), symbol=coalesce(excluded.symbol,imported_token_info.symbol), icon_url=coalesce(excluded.icon_url,imported_token_info.icon_url), updated_at=now()",
    )
    .bind(v2::bytes(hash, 20)?)
    .bind(name)
    .bind(symbol)
    .bind(icon)
    .execute(p)
    .await
    .map_err(v2::db)?;
    Ok(())
}

async fn import_audit(p: &PgPool, address: &[u8], body: &V) -> Result<(), StatusCode> {
    let url = body["audit_report_url"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let company = body["audit_company_name"]
        .as_str()
        .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
    let date = body["audit_publish_date"].as_str();
    sqlx::query(
        "INSERT INTO audit_reports(address,url,publish_date,company) VALUES($1,$2,$3::date,$4) ON CONFLICT(address,url) DO UPDATE SET publish_date=excluded.publish_date, company=excluded.company",
    )
    .bind(address)
    .bind(url)
    .bind(date)
    .bind(company)
    .execute(p)
    .await
    .map_err(v2::db)?;
    Ok(())
}

async fn list_badges(p: &PgPool) -> Result<V, StatusCode> {
    let rows: Vec<V> = sqlx::query_scalar(
        "SELECT jsonb_build_object('address_hash', cl_hex(address)) FROM scam_badges ORDER BY address",
    )
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    Ok(json!({"badge_to_address_list": rows}))
}

async fn change_badges(p: &PgPool, body: &V, add: bool) -> Result<V, StatusCode> {
    let hashes = body["address_hashes"]
        .as_array()
        .ok_or(StatusCode::NOT_FOUND)?;
    let mut changed = Vec::new();
    for hash in hashes {
        let Some(hash) = hash.as_str() else { continue };
        let Ok(addr) = v2::bytes(hash, 20) else {
            continue;
        };
        let result = if add {
            sqlx::query("INSERT INTO scam_badges(address) VALUES($1) ON CONFLICT DO NOTHING")
                .bind(&addr)
                .execute(p)
                .await
        } else {
            sqlx::query("DELETE FROM scam_badges WHERE address=$1")
                .bind(&addr)
                .execute(p)
                .await
        }
        .map_err(v2::db)?;
        if result.rows_affected() > 0 {
            changed.push(json!({"address_hash": hash}));
        }
    }
    Ok(json!({
        "badge_to_address_list": changed,
        "status": if changed.is_empty() { "update skipped" } else if add { "added" } else { "removed" }
    }))
}

pub async fn import_search(
    State(q): State<Option<Queries>>,
    axum::extract::Path(address): axum::extract::Path<String>,
    Query(params): Query<Params>,
    headers: HeaderMap,
) -> Result<Json<V>, StatusCode> {
    if !admin_ok(&headers, &params, None) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(
        search_contract(pool.0.pool(), &v2::bytes(&address, 20)?).await?,
    ))
}

pub async fn badges_get(
    State(q): State<Option<Queries>>,
    Query(params): Query<Params>,
    headers: HeaderMap,
) -> Result<Json<V>, StatusCode> {
    badges(q, "GET", params, headers, json!({})).await
}

pub async fn badges_post(
    State(q): State<Option<Queries>>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    Json(body): Json<V>,
) -> Result<Json<V>, StatusCode> {
    badges(q, "POST", params, headers, body).await
}

pub async fn badges_delete(
    State(q): State<Option<Queries>>,
    Query(params): Query<Params>,
    headers: HeaderMap,
    Json(body): Json<V>,
) -> Result<Json<V>, StatusCode> {
    badges(q, "DELETE", params, headers, body).await
}

async fn badges(
    q: Option<Queries>,
    method: &str,
    params: Params,
    headers: HeaderMap,
    body: V,
) -> Result<Json<V>, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    write(
        pool.0.pool(),
        method,
        &["scam-badge-addresses"],
        &headers,
        &params,
        &body,
    )
    .await?
    .map(Json)
    .ok_or(StatusCode::NOT_FOUND)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn withdrawal_credentials_yield_address() {
        let mut credentials = [0u8; 32];
        credentials[0] = 1;
        credentials[12..].copy_from_slice(&[0x11; 20]);
        assert_eq!(withdrawal_address(&credentials), Some([0x11; 20]));
        credentials[0] = 0;
        assert_eq!(withdrawal_address(&credentials), None);
    }
    #[test]
    fn multiplier_words_decode() {
        let mut data = vec![0u8; 96];
        data[31] = 1;
        data[63] = 2;
        data[95] = 3;
        let item = decode_multiplier(
            9,
            1,
            &[0u8; 32],
            &[1u8; 32],
            &data,
            "1970-01-01 00:00:00+00".into(),
        )
        .unwrap();
        assert_eq!(item["old_multiplier"], "1");
        assert_eq!(item["new_multiplier"], "2");
    }
}
