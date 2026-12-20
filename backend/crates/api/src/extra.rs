//! Remaining Blockscout-compatible routes that are not part of the core list feeds.
use super::v2::{self, Params};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chainloom_query::Queries;
use serde_json::{Value as V, json};
use sqlx::PgPool;

fn list() -> V {
    json!({"items":[],"next_page_params":null,"supported":false})
}
fn count() -> V {
    json!({"count":0,"supported":false})
}

pub async fn lookup(p: &PgPool, route: &[&str], params: &Params) -> Result<Option<V>, StatusCode> {
    let _ = params;
    Ok(Some(match route {
        ["key"] => json!({"message":"OK"}),
        ["config", "public-metrics"] => json!({"update_period_hours":24}),
        ["config", "db-background-migrations"] => json!({"migrations":[]}),
        ["config", "celo"] => json!({"l2_migration_block":null}),
        ["csv-exports", id] => crate::services::export_status(id)?,
        ["proxy", "metadata", "addresses"] => {
            let slug = params.get("slug").map(String::as_str).unwrap_or("");
            let items: Vec<V> = if slug.is_empty() {
                Vec::new()
            } else {
                sqlx::query_scalar(
                    "SELECT jsonb_build_object('hash',cl_hex(address),'name',settings->>'contract','is_contract',true) FROM current_verifications WHERE settings->>'contract' ILIKE $1 ORDER BY verified_at DESC LIMIT 50",
                )
                .bind(format!("%{slug}%"))
                .fetch_all(p)
                .await
                .map_err(v2::db)?
            };
            json!({"items":items,"next_page_params":null})
        }
        ["proxy", "3rdparty", "xname", "addresses", _] => json!({"name":null}),
        ["proxy", "3rdparty", ..] => return Err(StatusCode::NOT_FOUND),
        ["proxy", "account-abstraction", "status"] => {
            let enabled: bool = sqlx::query_scalar("SELECT exists(SELECT FROM entry_points)")
                .fetch_one(p)
                .await
                .map_err(v2::db)?;
            json!({"enabled":enabled})
        }
        ["proxy", "account-abstraction", "accounts"] => {
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT DISTINCT item->'sender' FROM explorer_operations ORDER BY 1 LIMIT 50",
            )
            .fetch_all(p)
            .await
            .map_err(v2::db)?;
            json!({"items":items,"next_page_params":null})
        }
        ["proxy", "account-abstraction", "accounts", hash] => {
            let a = v2::bytes(hash, 20)?;
            let n: i64 =
                sqlx::query_scalar("SELECT count(*) FROM explorer_operations WHERE sender=$1")
                    .bind(&a)
                    .fetch_one(p)
                    .await
                    .map_err(v2::db)?;
            json!({"hash":hash,"operations_count":n})
        }
        [
            "proxy",
            "account-abstraction",
            "operations",
            hash,
            "summary",
        ] => {
            let op: V = sqlx::query_scalar(
                "SELECT item FROM explorer_operations WHERE op_hash=$1 ORDER BY height DESC LIMIT 1",
            )
            .bind(v2::bytes(hash, 32)?)
            .fetch_optional(p)
            .await
            .map_err(v2::db)?
            .ok_or(StatusCode::NOT_FOUND)?;
            json!({"data":{"summaries":[{
                "summary_template":"User operation {status} from {sender}",
                "summary_template_variables":{
                    "status":{"type":"string","value": if op["status"]==true {"succeeded"} else {"failed"}},
                    "sender":{"type":"address","value":op["sender"]}
                }
            }]}})
        }
        ["proxy", "account-abstraction", "bundlers"] => {
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('address',cl_address(t.from_address),'operations_count',count(*)::text) FROM explorer_operations o JOIN transactions t ON t.tx_hash=o.tx_hash GROUP BY t.from_address ORDER BY count(*) DESC LIMIT 50",
            )
            .fetch_all(p)
            .await
            .map_err(v2::db)?;
            json!({"items":items,"next_page_params":null})
        }
        ["proxy", "account-abstraction", "factories"] => {
            let items = factories(p).await?;
            json!({"items":items,"next_page_params":null})
        }
        ["proxy", "account-abstraction", "paymasters"] => {
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('address',item->'paymaster','operations_count',count(*)::text) FROM explorer_operations WHERE item->'paymaster' IS NOT NULL AND item->'paymaster' <> 'null'::jsonb GROUP BY item->'paymaster' ORDER BY count(*) DESC LIMIT 50",
            )
            .fetch_all(p)
            .await
            .map_err(v2::db)?;
            json!({"items":items,"next_page_params":null})
        }
        ["proxy", "account-abstraction", "bundles"] => {
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('transaction_hash',item->'transaction_hash','block_number',item->'block_number','operations_count',count(*)::text) FROM explorer_operations GROUP BY item->'transaction_hash', item->'block_number', height ORDER BY height DESC LIMIT 50",
            )
            .fetch_all(p)
            .await
            .map_err(v2::db)?;
            json!({"items":items,"next_page_params":null})
        }
        ["proxy", "account-abstraction", "bundlers", hash] => {
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM explorer_operations o JOIN transactions t ON t.tx_hash=o.tx_hash WHERE t.from_address=$1",
            )
            .bind(v2::bytes(hash, 20)?)
            .fetch_one(p)
            .await
            .map_err(v2::db)?;
            json!({"hash":hash,"operations_count":n})
        }
        ["proxy", "account-abstraction", "paymasters", hash] => {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM explorer_operations WHERE item->'paymaster'->>'hash'=$1")
                .bind(hash)
                .fetch_one(p)
                .await
                .map_err(v2::db)?;
            json!({"hash":hash,"operations_count":n})
        }
        ["proxy", "account-abstraction", "factories", hash] => {
            let n = factories(p)
                .await?
                .into_iter()
                .find(|item| item["address"]["hash"].as_str() == Some(&hash.to_ascii_lowercase()) || item["address"].as_str() == Some(hash))
                .and_then(|item| item["operations_count"].as_str().and_then(|n| n.parse().ok()))
                .unwrap_or(0);
            json!({"hash":hash,"operations_count":n})
        }
        ["transactions", _, "beacon", "deposits"] | ["transactions", _, "fhe-operations"] => list(),
        ["transactions", "execution-node", hash] => {
            return Ok(Some(
                sqlx::query_scalar::<_, V>("SELECT item FROM explorer_txs WHERE tx_hash=$1")
                    .bind(v2::bytes(hash, 32)?)
                    .fetch_optional(p)
                    .await
                    .map_err(v2::db)?
                    .ok_or(StatusCode::NOT_FOUND)?,
            ));
        }
        ["validators", "blackfort" | "stability" | "zilliqa"] => {
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('address',cl_address(miner),'state',CASE WHEN max(timestamp)>now()-interval '1 day' THEN 'active' ELSE 'inactive' END,'blocks_validated_count',count(*),'bls_public_key',null) FROM blocks WHERE canonical AND miner IS NOT NULL GROUP BY miner ORDER BY count(*) DESC, miner LIMIT 50",
            )
            .fetch_all(p)
            .await
            .map_err(v2::db)?;
            json!({"items":items,"next_page_params":null})
        }
        ["validators", "blackfort" | "stability", "counters"] => {
            sqlx::query_scalar::<_, V>(
                "SELECT jsonb_build_object('validators_count',count(*)::text,'new_validators_count_24h',count(*) FILTER (WHERE first_seen>now()-interval '1 day')::text,'active_validators_count',count(*) FILTER (WHERE last_seen>now()-interval '1 day')::text) FROM (SELECT miner,min(timestamp) first_seen,max(timestamp) last_seen FROM blocks WHERE canonical AND miner IS NOT NULL GROUP BY miner) s",
            )
            .fetch_one(p)
            .await
            .map_err(v2::db)?
        }
        ["validators", "zilliqa", _] => {
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('address',cl_address(miner),'blocks_validated_count',count(*)) FROM blocks WHERE canonical AND miner IS NOT NULL GROUP BY miner ORDER BY count(*) DESC LIMIT 1",
            )
            .fetch_all(p)
            .await
            .map_err(v2::db)?;
            items.into_iter().next().unwrap_or(json!({"address":null,"blocks_validated_count":0}))
        }
        ["celo", "epochs"]
        | [
            "optimism",
            "batches" | "deposits" | "withdrawals" | "games" | "output-roots",
        ]
        | ["arbitrum", "batches"]
        | ["scroll", "batches" | "deposits" | "withdrawals"]
        | ["zksync", "batches"]
        | ["shibarium", "deposits" | "withdrawals"]
        | ["arbitrum", "messages", _] => list(),
        [
            "optimism" | "arbitrum" | "scroll" | "zksync" | "shibarium",
            _,
            "count",
        ]
        | ["arbitrum", "messages", _, "count"] => count(),
        ["celo", "epochs", _]
        | ["celo", "epochs", _, "election-rewards", _]
        | ["optimism" | "arbitrum" | "scroll" | "zksync", "batches", _]
        | ["arbitrum", "messages", "claim" | "withdrawals", _]
        | ["optimism" | "arbitrum", "batches", "da", ..] => return Err(StatusCode::NOT_FOUND),
        ["main-page", "optimism-deposits"]
        | ["main-page", "arbitrum", ..]
        | ["main-page", "zksync", ..] => {
            if route.last() == Some(&"latest-number") {
                json!({"latest_batch_number":null})
            } else {
                V::Array(vec![])
            }
        }
        ["blocks" | "transactions", kind, _] if kind.ends_with("-batch") => list(),
        _ => return Ok(None),
    }))
}

pub async fn v1_search(
    State(q): State<Option<Queries>>,
    Query(params): Query<Params>,
) -> Result<Json<V>, StatusCode> {
    let qtext = params.get("q").map(String::as_str).unwrap_or("").trim();
    if qtext.is_empty() || qtext.len() > 256 {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let found = v2::get(pool.0.pool(), "search/quick", &params, false).await?;
    Ok(Json(json!({"items":found})))
}

pub async fn write(
    State(q): State<Option<Queries>>,
    Path(path): Path<String>,
    method: axum::http::Method,
    body: axum::body::Bytes,
) -> Result<Response, StatusCode> {
    let pool = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let p = pool.0.pool();
    let parts = path.trim_end_matches('/').split('/').collect::<Vec<_>>();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["key"]) => Ok(Json(json!({"message":"OK"})).into_response()),
        ("POST", ["tokens", "batch"]) => {
            let body: V =
                serde_json::from_slice(&body).map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
            let hashes = body["address_hashes"]
                .as_array()
                .ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
            if hashes.len() > 50 {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            let mut items = Vec::new();
            for hash in hashes {
                let Some(hash) = hash.as_str() else { continue };
                let Ok(addr) = v2::bytes(hash, 20) else {
                    continue;
                };
                if let Some(item) =
                    sqlx::query_scalar::<_, V>("SELECT item FROM explorer_tokens WHERE contract=$1")
                        .bind(addr)
                        .fetch_optional(p)
                        .await
                        .map_err(v2::db)?
                {
                    items.push(item);
                }
            }
            Ok(Json(V::Array(items)).into_response())
        }
        ("PATCH", ["tokens", addr, "instances", "refetch-metadata"]) => {
            refetch(p, addr, None).await
        }
        ("PATCH", ["tokens", addr, "instances", id, "refetch-metadata"]) => {
            refetch(p, addr, Some(id)).await
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

async fn factories(p: &PgPool) -> Result<Vec<V>, StatusCode> {
    let rows: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT DISTINCT o.sender, t.input FROM explorer_operations o JOIN transactions t ON t.tx_hash=o.tx_hash",
    )
    .fetch_all(p)
    .await
    .map_err(v2::db)?;
    let mut counts = std::collections::BTreeMap::<String, i64>::new();
    for (sender, input) in rows {
        if let Some(factory) = factory_of(&input, &sender) {
            *counts.entry(factory).or_default() += 1;
        }
    }
    Ok(counts
        .into_iter()
        .map(|(hash, n)| json!({"address":{"hash":hash},"operations_count":n.to_string()}))
        .collect())
}

fn factory_of(input: &[u8], sender: &[u8]) -> Option<String> {
    if input.len() < 4 {
        return None;
    }
    let selector = &input[..4];
    // handleOps((address,uint256,bytes,bytes,uint256,uint256,uint256,uint256,uint256,bytes,bytes)[],address)
    if selector != [0x1f, 0xad, 0x94, 0x8c] && selector != [0x76, 0x5e, 0x82, 0x7f] {
        return None;
    }
    let body = &input[4..];
    let mut i = 0;
    while i + 20 <= body.len() {
        if body[i..i + 20] == *sender && i >= 20 {
            let factory = &body[i - 20..i];
            if factory.iter().any(|b| *b != 0) {
                return Some(format!("0x{}", hex_encode(factory)));
            }
        }
        i += 1;
    }
    None
}
fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn refetch(p: &PgPool, addr: &str, id: Option<&str>) -> Result<Response, StatusCode> {
    let token_id = id
        .map(|v| v.parse::<chainloom_chain::U256>().map(|n| n.to_string()))
        .transpose()
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let ok: bool = sqlx::query_scalar("SELECT cl_refetch_nft($1,$2::text::numeric)")
        .bind(v2::bytes(addr, 20)?)
        .bind(token_id)
        .fetch_one(p)
        .await
        .map_err(v2::db)?;
    if ok {
        Ok(Json(json!({"message":"OK"})).into_response())
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}
