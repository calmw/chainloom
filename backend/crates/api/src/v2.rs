//! Blockscout frontend routes. All SQL fragments below are static; request values are binds.
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chainloom_chain::{U256, hex};
use chainloom_query::Queries;
use serde_json::{Value as V, json};
use sqlx::PgPool;
use std::collections::HashMap;
pub type Params = HashMap<String, String>;
pub type ErrCode = StatusCode;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const MISS: StatusCode = StatusCode::NOT_FOUND;
pub fn db(e: sqlx::Error) -> StatusCode {
    eprintln!("explorer query: {e}");
    StatusCode::SERVICE_UNAVAILABLE
}
pub fn bytes(s: &str, n: usize) -> Result<Vec<u8>, StatusCode> {
    hex::decode(s).ok().filter(|b| b.len() == n).ok_or(INVALID)
}
pub async fn stats(p: &PgPool) -> Result<V, StatusCode> {
    sqlx::query_scalar(include_str!("sql/stats.sql"))
        .fetch_one(p)
        .await
        .map_err(db)
}
pub async fn status(p: &PgPool) -> Result<V, StatusCode> {
    sqlx::query_scalar(include_str!("sql/status.sql"))
        .fetch_optional(p)
        .await
        .map_err(db)?
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}
pub async fn address(p: &PgPool, a: &[u8]) -> Result<V, StatusCode> {
    sqlx::query_scalar(include_str!("sql/address.sql"))
        .bind(a)
        .fetch_one(p)
        .await
        .map_err(db)
}
pub async fn handler(
    State(q): State<Option<Queries>>,
    Path(path): Path<String>,
    Query(params): Query<Params>,
    headers: axum::http::HeaderMap,
) -> Result<Response, StatusCode> {
    let q = q.ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    if let ["tokens", a, "instances", id, "image"] = path.split('/').collect::<Vec<_>>().as_slice()
    {
        let id = id.parse::<U256>().map_err(|_| INVALID)?;
        let (mime,content):(String,Vec<u8>)=sqlx::query_as("SELECT mime,content FROM nft_images i JOIN blocks b ON b.hash=i.block_hash AND canonical WHERE i.contract=$1 AND i.token_id=$2::text::numeric AND i.block_hash=(SELECT block_hash FROM current_nft_documents WHERE contract=$1 AND token_id=$2::text::numeric)").bind(bytes(a,20)?).bind(id.to_string()).fetch_optional(q.0.pool()).await.map_err(db)?.ok_or(MISS)?;
        return Ok((
            [
                ("content-type", mime.as_str()),
                ("x-content-type-options", "nosniff"),
                ("content-security-policy", "default-src 'none'; sandbox"),
            ],
            content,
        )
            .into_response());
    }
    let csv = path.ends_with("/csv");
    if csv
        && !matches!(
            path.split('/').collect::<Vec<_>>().as_slice(),
            [
                "addresses",
                _,
                "transactions" | "internal-transactions" | "token-transfers" | "logs",
                "csv"
            ] | ["tokens", _, "holders" | "transfers", "csv"]
                | ["advanced-filters", "csv"]
        )
    {
        return Err(MISS);
    }
    static EXPORTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _permit = if csv {
        Some(
            EXPORTS
                .try_acquire()
                .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?,
        )
    } else {
        None
    };
    let mut data = get(
        q.0.pool(),
        path.trim_end_matches("/csv").trim_end_matches('/'),
        &params,
        csv,
    )
    .await?;
    if let ["transactions", hash, tail @ ..] = path.split('/').collect::<Vec<_>>().as_slice()
        && *hash != "stats"
        && (tail.is_empty() || tail == ["logs"])
        && let Some(row) = q.0.activity(&bytes(hash, 32)?).await.map_err(db)?
    {
        let activity = chainloom_query::decode::activity(row);
        if tail.is_empty() && data["block_hash"] == activity["block_hash"] {
            if let Some(decoded) = decoded_input(&activity["decoded"], &data["raw_input"]) {
                data["method"] = json!(
                    decoded["method_call"]
                        .as_str()
                        .unwrap_or_default()
                        .split('(')
                        .next()
                );
                data["decoded_input"] = decoded;
            }
        } else if let Some(items) = data["items"].as_array_mut() {
            for item in items {
                if item["block_hash"] == activity["block_hash"]
                    && let Some(log) = activity["logs"]
                        .as_array()
                        .and_then(|logs| logs.iter().find(|l| l["index"] == item["index"]))
                {
                    item["decoded"] =
                        decoded_input(&log["decoded"], &log["topics"][0]).unwrap_or(V::Null);
                }
            }
        }
    }
    match path.trim_end_matches('/').split('/').collect::<Vec<_>>().as_slice() {
        ["addresses", _] => crate::proxy::enrich_address(q.0.pool(), &mut data).await,
        ["smart-contracts", _] => crate::proxy::enrich_contract(q.0.pool(), &mut data).await,
        ["transactions", hash] if *hash != "stats" => {
            crate::proxy::enrich_transaction(q.0.pool(), &mut data).await
        }
        _ => {}
    }
    if csv {
        let data = filter_period(data, &params);
        let wants_json = headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"));
        if wants_json {
            let id = crate::services::store_csv(csv_body(&data));
            return Ok((StatusCode::ACCEPTED, Json(json!({"request_id": id}))).into_response());
        }
        return Ok(export(&data));
    }
    Ok(Json(data).into_response())
}
fn filter_period(mut data: V, params: &Params) -> V {
    let from = params.get("from_period").map(String::as_str).unwrap_or("");
    let to = params.get("to_period").map(String::as_str).unwrap_or("");
    if from.is_empty() && to.is_empty() {
        return data;
    }
    if let Some(items) = data["items"].as_array_mut() {
        items.retain(|item| {
            let stamp = item["timestamp"].as_str().unwrap_or("");
            (from.is_empty() || stamp >= from) && (to.is_empty() || stamp <= to)
        });
    }
    data
}
fn csv_body(data: &V) -> String {
    let rows = data["items"].as_array().cloned().unwrap_or_default();
    let mut out = String::new();
    if let Some(keys) = rows.first().and_then(V::as_object) {
        out.push_str(&keys.keys().cloned().collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
        for row in &rows {
            let fields = keys
                .keys()
                .map(|k| {
                    let v = &row[k];
                    let mut s = v["hash"]
                        .as_str()
                        .or(v.as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string());
                    if s.trim_start().starts_with(['=', '+', '-', '@']) {
                        s.insert(0, '\'');
                    }
                    format!("\"{}\"", s.replace('"', "\"\""))
                })
                .collect::<Vec<_>>();
            out.push_str(&fields.join(","));
            out.push_str("\r\n");
        }
    }
    out
}
fn decoded_input(value: &V, raw: &V) -> Option<V> {
    let [candidate] = value["candidates"].as_array()?.as_slice() else {
        return None;
    };
    Some(
        json!({"method_call":candidate["signature"],"parameters":candidate["arguments"],
    "source":value["source"],"method_id":raw.as_str()?.get(2..10)?}),
    )
}
fn export(data: &V) -> Response {
    let out = csv_body(data);
    (
        [
            ("content-type", "text/csv; charset=utf-8"),
            ("content-disposition", "attachment; filename=chainloom.csv"),
        ],
        out,
    )
        .into_response()
}
fn number(s: &str) -> Result<i64, StatusCode> {
    s.parse::<i64>().ok().filter(|n| *n >= 0).ok_or(INVALID)
}
fn index32(params: &Params, key: &str) -> Result<i32, StatusCode> {
    match params.get(key) {
        Some(v) => i32::try_from(number(v)?).map_err(|_| INVALID),
        None => Ok(i32::MAX),
    }
}
fn index32_any(params: &Params, keys: &[&str]) -> Result<i32, StatusCode> {
    for key in keys {
        if params.contains_key(*key) {
            return index32(params, key);
        }
    }
    Ok(i32::MAX)
}
pub async fn get(p: &PgPool, path: &str, params: &Params, csv: bool) -> Result<V, ErrCode> {
    let parts = path.split('/').collect::<Vec<_>>();
    let route = parts.as_slice();
    let param = |k: &str| params.get(k).map(String::as_str).unwrap_or("");
    let offset = if params.contains_key("offset") {
        number(param("offset"))?
    } else {
        0
    };
    if offset > 100_000 {
        return Err(INVALID);
    }
    let limit = if csv {
        10000
    } else {
        params
            .get("limit")
            .map(|v| number(v))
            .transpose()?
            .unwrap_or(50)
            .clamp(1, 50)
    };
    let block_feed = matches!(route, ["blocks"]) && matches!(param("type"), "" | "block");
    let tx_feed = matches!(route, ["transactions"] | ["addresses", _, "transactions"])
        && param("filter") != "pending";
    let cursor = if block_feed || tx_feed {
        params.get("block_number").map(|n| number(n)).transpose()?
    } else {
        None
    };
    if cursor.is_some() && offset != 0 {
        return Err(INVALID);
    }
    let position = if tx_feed && cursor.is_some() {
        i32::try_from(number(param("index"))?).map_err(|_| INVALID)?
    } else {
        i32::MAX
    };
    let before = cursor.unwrap_or(i64::MAX);
    let include_zero = match param("include_zero_value") {
        "" | "true" => true,
        "false" => false,
        _ => return Err(INVALID),
    };
    let token_types = param("type")
        .split(',')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let token_filter = params
        .get("token")
        .filter(|s| !s.is_empty())
        .map(|v| bytes(v, 20))
        .transpose()?;
    let mut a: Option<Vec<u8>> = None;
    let mut h: Option<i64> = None;
    let mut id: Option<String> = None;
    if let [group, key, ..] = route {
        match *group {
            "blocks" if key.starts_with("0x") => a = Some(bytes(key, 32)?),
            "blocks" => h = Some(number(key)?),
            "transactions" if *key != "stats" => a = Some(bytes(key, 32)?),
            "addresses" | "tokens" if *key != "counters" && *key != "bridged" => {
                a = Some(bytes(key, 20)?)
            }
            "smart-contracts" if *key != "counters" && *key != "verification" => {
                a = Some(bytes(key, 20)?)
            }
            _ => (),
        }
    }
    if let ["tokens", _, "instances", token, ..] = route {
        id = Some(token.parse::<U256>().map_err(|_| INVALID)?.to_string());
    }
    if let Some(data) = crate::extra::lookup(p, route, params).await? {
        return Ok(data);
    }
    let text = param("q").trim();
    macro_rules! one {
        ($sql:expr $(,$arg:expr)*) => {
            sqlx::query_scalar::<_,V>($sql)$(.bind($arg))*
                .fetch_optional(p).await.map_err(db)?.ok_or(MISS)
        }
    }
    // The CTE fixes parameter types even when a route uses only some of the filters.
    macro_rules! rows {
        ($sql:literal) => {
            sqlx::query_scalar::<_,V>(concat!(
                "WITH params AS (SELECT $1::bytea a,$2::bigint h,$3::text id,$4::text direction,$5::text q,$8::boolean zeros,$9::text[] types,$10::bytea token_key) ",
                $sql," LIMIT $6 OFFSET $7"
            )).bind(a.as_deref()).bind(h).bind(id.as_deref()).bind(param("filter"))
                .bind(text).bind(limit+1).bind(offset).bind(include_zero).bind(&token_types).bind(&token_filter).fetch_all(p).await.map_err(db)?
        }
    }
    let mut list = match route {
        ["stats", "charts", "market"] => {
            return one!(
                "SELECT jsonb_build_object('chart_data',coalesce(jsonb_agg(jsonb_build_object('date',day,'closing_price',closing_price::text,'market_cap',market_cap::text) ORDER BY day DESC),'[]')) FROM native_market_history WHERE day BETWEEN current_date-30 AND current_date"
            );
        }
        ["transactions", _, "raw-trace"] => {
            return one!(
                "SELECT jsonb_build_array(root) FROM call_traces JOIN canonical_transactions USING(block_hash,tx_index) WHERE tx_hash=$1",
                a
            );
        }
        ["proxy", "account-abstraction", "operations", hash] => {
            return one!(
                "SELECT item FROM explorer_operations WHERE op_hash=$1 ORDER BY height DESC LIMIT 1",
                bytes(hash, 32)?
            );
        }
        ["proxy", "account-abstraction", "operations"] => {
            if !param("sender").is_empty() {
                a = Some(bytes(param("sender"), 20)?);
            }
            if !param("transaction_hash").is_empty() {
                id = Some(hex::encode(bytes(param("transaction_hash"), 32)?));
            }
            rows!(
                "SELECT item FROM explorer_operations WHERE ($1 IS NULL OR sender=$1) AND ($3 IS NULL OR tx_hash=decode($3,'hex')) ORDER BY height DESC,log_index DESC"
            )
        }
        ["config","indexer"]=>return one!("SELECT jsonb_build_object('indexer_enabled',exists(select from chain_state),'block_reward_fetcher_enabled',false,'internal_transactions_fetcher_enabled',exists(select from explorer_counts where kind='trace' and total>0),'pending_transactions_fetcher_enabled',exists(select from pending_payload where observed_at>now()-interval '30 seconds'))"),
        ["blocks",_,"countdown"]=>return one!("WITH recent AS (SELECT height,timestamp FROM blocks WHERE canonical ORDER BY height DESC LIMIT 101) SELECT jsonb_build_object('countdown_block_number',$1::bigint::text,'current_block_number',max(height)::text,'remaining_blocks_count',greatest(0,$1-max(height))::text,'estimated_time_in_seconds',round(greatest(0,$1-max(height))*extract(epoch FROM max(timestamp)-min(timestamp))/nullif(max(height)-min(height),0))::text) FROM recent HAVING count(*)>0",h),
        ["stats"] => return stats(p).await,
        ["main-page", "indexing-status"] => return status(p).await,
        ["config", "backend"] => {
            return Ok(json!({"chain_type":"default","openapi_spec_folder_name":"default","transaction_broadcast_type":"transaction"}));
        }
        ["config", "csv-export"] => return Ok(json!({"limit":10000,"async_enabled":true})),
        ["smart-contracts", "verification", "config"] => {
            return Ok(json!({
                "solidity_evm_versions":["default","prague","cancun","shanghai","paris","london","berlin","istanbul","petersburg","constantinople","byzantium"],
                "solidity_compiler_versions": compiler_versions().await,
                "vyper_compiler_versions":[],
                "verification_options":["flattened-code","standard-input"],
                "vyper_evm_versions":[],
                "is_rust_verifier_microservice_enabled":true,
                "license_types":{"none":1,"unlicense":2,"mit":3,"gnu_gpl_v2":4,"gnu_gpl_v3":5,"gnu_lgpl_v2_1":6,"gnu_lgpl_v3":7,"bsd_2_clause":8,"bsd_3_clause":9,"mpl_2_0":10,"osl_3_0":11,"apache_2_0":12,"gnu_agpl_v3":13,"bsl_1_1":14}
            }));
        }
        ["stats", "charts", "secondary-coin-market"] => {
            let rows: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('date',day::text,'closing_price',closing_price::text,'market_cap',market_cap::text) FROM native_market_history ORDER BY day",
            )
            .fetch_all(p)
            .await
            .map_err(db)?;
            return Ok(json!({"chart_data":rows}));
        }
        ["beacon", "deposits"] | ["beacon", "deposits", "count"] => {
            return beacon_deposits(p, None, None, route == ["beacon", "deposits", "count"], limit, offset).await;
        }
        ["tokens", "bridged"] => {
            return Ok(json!({"items":[],"next_page_params":null,"supported":false}));
        }
        ["advanced-filters", "methods"] => {
            return methods(p, text).await;
        }
        ["config", "backend-version"] => {
            return Ok(json!({"backend_version":env!("CARGO_PKG_VERSION")}));
        }
        ["config", "smart-contracts", "languages"] => return Ok(json!(["solidity"])),
        ["stats", "charts", "transactions"] => {
            return one!(
                "SELECT jsonb_build_object('chart_data',coalesce(jsonb_agg(x ORDER BY date DESC),'[]')) FROM (SELECT day AS date,transactions AS transactions_count FROM canonical_days WHERE blocks>0 AND day BETWEEN (now() AT TIME ZONE 'UTC')::date-30 AND (now() AT TIME ZONE 'UTC')::date)x"
            );
        }
        ["transactions", "stats"] => {
            return one!(
                "SELECT jsonb_build_object('transactions_count_24h',count(*)::text,'transaction_fees_sum_24h',sum(fee)::text,'transaction_fees_avg_24h',avg(fee)::text,'pending_transactions_count',(SELECT count(*)::text FROM explorer_pending)) FROM (SELECT r.gas_used*coalesce(r.effective_gas_price,t.gas_price) fee FROM blocks b JOIN receipts r ON r.block_hash=b.hash JOIN canonical_transactions c USING(block_hash,tx_index) JOIN transactions t USING(tx_hash) WHERE b.canonical AND b.timestamp>now()-interval '24 hours') fee_rows"
            );
        }
        ["search"] | ["search", "quick"] | ["search", "check-redirect"] => {
            if text.is_empty() || text.len() > 256 {
                return Err(INVALID);
            }
            let found = sqlx::query_scalar::<_, V>(include_str!("sql/search.sql"))
                .bind(hex::decode(text).ok())
                .bind(number(text).ok())
                .bind(text)
                .fetch_all(p)
                .await
                .map_err(db)?;
            return Ok(match route {
                ["search", "quick"] => V::Array(found),
                ["search", "check-redirect"] => {
                    let x = found.first();
                    json!({"redirect":x.is_some(),"type":x.map(|r|&r["type"]),"parameter":x.map(|r|r.get("transaction_hash").or(r.get("block_hash")).unwrap_or(&r["address_hash"]))})
                }
                _ => json!({"items":found,"next_page_params":null}),
            });
        }
        ["main-page", "blocks"] => {
            return Ok(V::Array(
                sqlx::query_scalar(
                    "SELECT item FROM explorer_blocks WHERE canonical ORDER BY height DESC LIMIT 5",
                )
                .fetch_all(p)
                .await
                .map_err(db)?,
            ));
        }
        ["main-page", "transactions"] => {
            return Ok(V::Array(
                sqlx::query_scalar(include_str!("sql/feed.sql")).bind(i64::MAX).bind(i32::MAX).bind(false).bind(6_i64).bind(0_i64)
                .fetch_all(p)
                .await
                .map_err(db)?,
            ));
        }
        ["blocks"] => match param("type") {
            "reorg" => rows!(
                "SELECT item FROM explorer_blocks WHERE NOT canonical ORDER BY height DESC,hash"
            ),
            "uncle" => rows!("SELECT item FROM explorer_uncles ORDER BY height DESC,hash"),
            ""|"block"=>sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE canonical AND height<$1 ORDER BY height DESC LIMIT $2 OFFSET $3").bind(before).bind(limit+1).bind(offset).fetch_all(p).await.map_err(db)?,
            _=>return Err(INVALID),
        },
        ["blocks", _] => {
            return one!(
                "SELECT item FROM explorer_blocks WHERE hash=$1 OR (canonical AND height=$2) UNION ALL SELECT item FROM explorer_uncles WHERE hash=$1 LIMIT 1",
                a,
                h
            );
        }
        ["blocks", _, "transactions"] => rows!(
            "SELECT item FROM explorer_txs WHERE block_hash=$1 OR height=$2 ORDER BY tx_index"
        ),
        ["blocks", _, "internal-transactions"] => rows!(
            "SELECT item FROM explorer_internal WHERE (block_hash=$1 OR height=$2) AND ($8 OR value<>0) ORDER BY tx_index,trace_index"
        ),
        ["blocks", _, "withdrawals"] => rows!(
            "SELECT item FROM explorer_withdrawals WHERE block_hash=$1 OR height=$2 ORDER BY withdrawal_index"
        ),
        ["transactions"] if param("filter") == "pending" => {
            rows!("SELECT item FROM explorer_pending ORDER BY hash")
        }
        ["transactions"] => {
            if !matches!(param("type"),""|"blob_transaction")||!matches!(param("filter"),""|"validated"){return Err(INVALID)}
            sqlx::query_scalar(include_str!("sql/feed.sql")).bind(before).bind(position).bind(param("type")=="blob_transaction").bind(limit+1).bind(offset).fetch_all(p).await.map_err(db)?
        }
        ["transactions", _] | ["transactions", _, "preview"] => {
            let mut tx = one!(
                "SELECT item FROM explorer_txs WHERE tx_hash=$1 UNION ALL SELECT item FROM explorer_pending WHERE hash=cl_hex($1) LIMIT 1",
                &a
            )?;
            tx["token_transfers"] = V::Array(rows!(
                "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND (cardinality($9)=0 OR standard=ANY($9)) ORDER BY log_index,batch_index"
            ));
            return Ok(tx);
        }
        ["transactions", _, "logs"] => {
            rows!("SELECT item FROM explorer_logs WHERE tx_hash=$1 ORDER BY log_index")
        }
        ["transactions", _, "internal-transactions"] => {
            rows!("SELECT item FROM explorer_internal WHERE tx_hash=$1 AND ($8 OR value<>0) ORDER BY trace_index")
        }
        ["transactions", _, "token-transfers"] => rows!(
            "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND (cardinality($9)=0 OR standard=ANY($9)) ORDER BY log_index,batch_index"
        ),
        ["transactions", _, "state-changes"] => {
            let hash = a.as_deref().ok_or(INVALID)?;
            let mut items = sqlx::query_scalar::<_, V>(
                "SELECT jsonb_build_object('address',cl_address(t.from_address),'balance_before',null,'balance_after',null,'change',('-'||t.value::text),'is_miner',false,'token',null,'token_id',null,'type','coin','ui_multiplier',null)
                 FROM explorer_txs x JOIN transactions t USING(tx_hash) WHERE x.tx_hash=$1 AND t.value>0
                 UNION ALL
                 SELECT jsonb_build_object('address',cl_address(t.to_address),'balance_before',null,'balance_after',null,'change',t.value::text,'is_miner',false,'token',null,'token_id',null,'type','coin','ui_multiplier',null)
                 FROM explorer_txs x JOIN transactions t USING(tx_hash) WHERE x.tx_hash=$1 AND t.value>0 AND t.to_address IS NOT NULL
                 UNION ALL
                 SELECT jsonb_build_object('address',item->'from','balance_before',null,'balance_after',null,'change',('-'||coalesce(item->'total'->>'value',item->'total'->>'token_id','0')),'is_miner',false,'token',item->'token','token_id',item->'total'->>'token_id','type','token','ui_multiplier',null)
                 FROM explorer_transfers WHERE tx_hash=$1
                 UNION ALL
                 SELECT jsonb_build_object('address',item->'to','balance_before',null,'balance_after',null,'change',coalesce(item->'total'->>'value',item->'total'->>'token_id','0'),'is_miner',false,'token',item->'token','token_id',item->'total'->>'token_id','type','token','ui_multiplier',null)
                 FROM explorer_transfers WHERE tx_hash=$1
                 UNION ALL
                 SELECT jsonb_build_object('address',cl_address(t.from_address),'balance_before',null,'balance_after',null,'change',('-'||(r.gas_used*coalesce(r.effective_gas_price,0))::text),'is_miner',false,'token',null,'token_id',null,'type','coin','ui_multiplier',null)
                 FROM explorer_txs x JOIN transactions t USING(tx_hash) JOIN receipts r ON r.block_hash=x.block_hash AND r.tx_index=x.tx_index WHERE x.tx_hash=$1 AND r.gas_used*coalesce(r.effective_gas_price,0)>0
                 UNION ALL
                 SELECT jsonb_build_object('address',b.item->'miner','balance_before',null,'balance_after',null,'change',(r.gas_used*coalesce(r.effective_gas_price,0))::text,'is_miner',true,'token',null,'token_id',null,'type','coin','ui_multiplier',null)
                 FROM explorer_txs x JOIN receipts r ON r.block_hash=x.block_hash AND r.tx_index=x.tx_index JOIN explorer_blocks b ON b.hash=x.block_hash WHERE x.tx_hash=$1 AND r.gas_used*coalesce(r.effective_gas_price,0)>0
                 UNION ALL
                 SELECT jsonb_build_object('address',cl_address(from_address),'balance_before',null,'balance_after',null,'change',('-'||value::text),'is_miner',false,'token',null,'token_id',null,'type','coin','ui_multiplier',null)
                 FROM explorer_internal WHERE tx_hash=$1 AND value>0 AND from_address IS NOT NULL
                 UNION ALL
                 SELECT jsonb_build_object('address',cl_address(to_address),'balance_before',null,'balance_after',null,'change',value::text,'is_miner',false,'token',null,'token_id',null,'type','coin','ui_multiplier',null)
                 FROM explorer_internal WHERE tx_hash=$1 AND value>0 AND to_address IS NOT NULL",
            )
            .bind(hash)
            .fetch_all(p)
            .await
            .map_err(db)?;
            let height: i64 = sqlx::query_scalar("SELECT height FROM explorer_txs WHERE tx_hash=$1")
                .bind(hash)
                .fetch_one(p)
                .await
                .map_err(db)?;
            for item in &mut items {
                let change = item["change"].as_str().unwrap_or("0").parse::<i128>().unwrap_or(0);
                let address = item["address"]["hash"].as_str().unwrap_or("");
                let token = item["token"]["address_hash"].as_str();
                let token_id = item["token_id"].as_str();
                let snapshot: Option<String> = if let Ok(addr) = bytes(address, 20) {
                    sqlx::query_scalar(
                        "SELECT value::text FROM balance_snapshots WHERE address=$1 AND contract IS NOT DISTINCT FROM $2 AND token_id IS NOT DISTINCT FROM $3::text::numeric AND height<=$4 ORDER BY height DESC LIMIT 1",
                    )
                    .bind(addr)
                    .bind(token.and_then(|h| bytes(h, 20).ok()))
                    .bind(token_id)
                    .bind(height)
                    .fetch_optional(p)
                    .await
                    .map_err(db)?
                } else {
                    None
                };
                let after = snapshot
                    .and_then(|v| v.parse::<i128>().ok())
                    .unwrap_or_else(|| if change >= 0 { change } else { 0 });
                let before = after - change;
                item["balance_after"] = json!(after.max(0).to_string());
                item["balance_before"] = json!(before.max(0).to_string());
            }
            let skip = params.get("state_changes_count").map(|n| number(n)).transpose()?.unwrap_or(0) as usize;
            if skip > items.len() {
                items.clear();
            } else {
                items.drain(..skip.min(items.len()));
            }
            let more = items.len() > limit as usize;
            items.truncate(limit as usize);
            return Ok(json!({"items":items,"next_page_params": more.then_some(json!({"state_changes_count": skip + limit as usize, "items_count": limit}))}));
        }
        ["transactions", _, "summary"] => {
            let transfers: i64 = sqlx::query_scalar("SELECT count(*) FROM explorer_transfers WHERE tx_hash=$1")
                .bind(a.as_ref().ok_or(INVALID)?)
                .fetch_one(p)
                .await
                .map_err(db)?;
            let tx = one!("SELECT item FROM explorer_txs WHERE tx_hash=$1", a)?;
            if param("just_request_body") == "true" {
                return Ok(json!({"data":{"hash":tx["hash"],"from":tx["from"],"to":tx["to"],"value":tx["value"],"method":tx["method"],"decoded_input":tx["decoded_input"]}}));
            }
            let method = tx["decoded_input"]["method_call"]
                .as_str()
                .or(tx["method"].as_str())
                .unwrap_or("");
            let mut summaries = Vec::new();
            if tx["to"].is_null() {
                summaries.push(json!({
                    "summary_template":"Deployed contract {receiver} from {sender}",
                    "summary_template_variables":{
                        "sender":{"type":"address","value":tx["from"]},
                        "receiver":{"type":"address","value":tx["created_contract"]}
                    }
                }));
            } else if !method.is_empty() {
                summaries.push(json!({
                    "summary_template":"Called {action_type} on {receiver} from {sender}",
                    "summary_template_variables":{
                        "action_type":{"type":"string","value": method},
                        "sender":{"type":"address","value":tx["from"]},
                        "receiver":{"type":"address","value":tx["to"]}
                    }
                }));
            } else {
                summaries.push(json!({
                    "summary_template":"Transfer {amount} from {sender} to {receiver}",
                    "summary_template_variables":{
                        "amount":{"type":"currency","value":tx["value"]},
                        "sender":{"type":"address","value":tx["from"]},
                        "receiver":{"type":"address","value":tx["to"]}
                    }
                }));
            }
            if transfers > 0 {
                let rows: Vec<V> = sqlx::query_scalar(
                    "SELECT item FROM explorer_transfers WHERE tx_hash=$1 ORDER BY log_index,batch_index LIMIT 5",
                )
                .bind(tx["hash"].as_str().and_then(|h| bytes(h, 32).ok()).ok_or(INVALID)?)
                .fetch_all(p)
                .await
                .map_err(db)?;
                for item in rows {
                    summaries.push(json!({
                        "summary_template":"Transfer {amount} {token} from {sender} to {receiver}",
                        "summary_template_variables":{
                            "amount":{"type":"string","value": item["total"]["value"].as_str().or(item["total"]["token_id"].as_str()).unwrap_or("0")},
                            "token":{"type":"token","value": item["token"]},
                            "sender":{"type":"address","value": item["from"]},
                            "receiver":{"type":"address","value": item["to"]}
                        }
                    }));
                }
            }
            return Ok(json!({"data":{"summaries":summaries}}));
        }
        ["transactions", _, "blobs"] => {
            let hash = a.as_deref().ok_or(INVALID)?;
            let items: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('hash',blob,'transaction_hash',cl_hex(tx_hash),'block_number',height,'index',ordinality-1) FROM explorer_txs, jsonb_array_elements_text(coalesce((SELECT extra->'blobVersionedHashes' FROM transactions WHERE transactions.tx_hash=explorer_txs.tx_hash),'[]'::jsonb)) WITH ORDINALITY AS blobs(blob, ordinality) WHERE tx_hash=$1 ORDER BY ordinality",
            )
            .bind(hash)
            .fetch_all(p)
            .await
            .map_err(db)?;
            return Ok(json!({"items":items,"next_page_params":null}));
        }
        ["blobs", hash] => {
            let blob = bytes(hash, 32)?;
            let row: Option<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('hash',$2,'transaction_hash',cl_hex(tx_hash),'block_number',height,'data',null) FROM explorer_txs WHERE EXISTS (SELECT FROM jsonb_array_elements_text(coalesce((SELECT extra->'blobVersionedHashes' FROM transactions WHERE transactions.tx_hash=explorer_txs.tx_hash),'[]'::jsonb)) AS blobs(blob) WHERE lower(blob)=lower($2)) LIMIT 1",
            )
            .bind(&blob)
            .bind(hash)
            .fetch_optional(p)
            .await
            .map_err(db)?;
            return Ok(row.unwrap_or_else(|| json!({"hash":hash,"data":null})));
        }
        ["blocks", _, "beacon", "deposits"] => {
            return beacon_deposits(p, h, a.as_deref(), false, limit, offset).await;
        }
        ["stats", "hot-smart-contracts"] => {
            let scale = match param("scale") {
                "5m" => "5 minutes",
                "1h" => "1 hour",
                "3h" => "3 hours",
                "1d" | "" => "1 day",
                "7d" => "7 days",
                "30d" => "30 days",
                _ => return Err(INVALID),
            };
            let sort = param("sort");
            let cursor = if sort == "total_gas_used" {
                params.get("total_gas_used").map(String::as_str)
            } else {
                params.get("transactions_count").map(String::as_str)
            };
            sqlx::query_scalar(include_str!("sql/hot_contracts.sql"))
                .bind(scale)
                .bind(cursor)
                .bind(
                    params
                        .get("contract_address_hash")
                        .map(|v| bytes(v, 20))
                        .transpose()?,
                )
                .bind(sort)
                .bind(limit + 1)
                .bind(offset)
                .fetch_all(p)
                .await
                .map_err(db)?
        }
        ["advanced-filters"] => {
            let parse = |key: &str, native: bool| -> Result<Vec<Vec<u8>>, ErrCode> {
                let raw=param(key);
                if raw.is_empty() {return Ok(vec![])}
                raw.split(',').map(|v| {
                    if native && v.trim().eq_ignore_ascii_case("native") {Ok(Vec::new())}
                    else {bytes(v.trim(),20)}
                }).collect()
            };
            let from=parse("from_address_hashes_to_include",false)?;
            let to=parse("to_address_hashes_to_include",false)?;
            sqlx::query_scalar(include_str!("sql/advanced_feed.sql"))
                .bind(params.get("age_from").map(String::as_str))
                .bind(params.get("age_to").map(String::as_str))
                .bind(param("transaction_types").to_ascii_uppercase())
                .bind(from)
                .bind(parse("token_contract_address_hashes_to_include",true)?)
                .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
                .bind(index32(params, "transaction_index")?)
                .bind(index32(params, "index")?)
                .bind(index32(params, "batch_log_index")?)
                .bind(match param("record_type") {
                    "coin" => 0,
                    "token" => 1,
                    "" => i32::MAX,
                    _ => return Err(INVALID),
                })
                .bind(limit + 1)
                .bind(offset)
                .bind(to)
                .bind(parse("from_address_hashes_to_exclude",false)?)
                .bind(parse("to_address_hashes_to_exclude",false)?)
                .bind(parse("token_contract_address_hashes_to_exclude",true)?)
                .bind(param("address_relation").eq_ignore_ascii_case("and"))
                .bind(params.get("address").map(|v|bytes(v,20)).transpose()?)
                .fetch_all(p)
                .await
                .map_err(db)?
        }
        ["internal-transactions"] => {
            a=params.get("transaction_hash").map(|v|bytes(v,32)).transpose()?;
            sqlx::query_scalar(include_str!("sql/internal_feed.sql"))
                .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32_any(params, &["transaction_index", "index"])?)
            .bind(index32(params, "internal_transaction_index")?)
                .bind(include_zero)
                .bind(Option::<Vec<u8>>::None)
                .bind("")
                .bind(a.as_deref())
                .bind(limit+1)
                .bind(offset)
                .fetch_all(p).await.map_err(db)?
        },
        ["token-transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32(params, "index")?)
            .bind(index32(params, "batch_log_index")?)
            .bind(token_filter.as_deref())
            .bind(Option::<Vec<u8>>::None)
            .bind("")
            .bind(Option::<String>::None)
            .bind(&token_types)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["withdrawals"] => {
            rows!("SELECT item FROM explorer_withdrawals ORDER BY height DESC,withdrawal_index DESC")
        }
        ["withdrawals", "counters"] => {
            return one!(
                "SELECT jsonb_build_object('withdrawals_count',count(*)::text,'withdrawals_sum',coalesce(sum(amount_wei),0)::text) FROM explorer_withdrawals"
            );
        }
        ["addresses"] => rows!(
            "SELECT cl_address(address)||jsonb_build_object('coin_balance',value::text,'transactions_count',(SELECT count(*) FROM address_txs x JOIN blocks b ON b.hash=x.block_hash WHERE b.canonical AND x.address=c.address)) FROM current_balances c WHERE contract IS NULL ORDER BY value DESC,address"
        ),
        ["addresses", _] => return address(p, a.as_deref().ok_or(INVALID)?).await,
        ["addresses", _, kind @ ("counters" | "tabs-counters")] => {
            let mut counts = one!(include_str!("sql/counters.sql"), a)?;
            if *kind == "counters"
                && let Some(obj) = counts.as_object_mut()
            {
                for val in obj.values_mut() {
                    *val = json!(val.to_string())
                }
            }
            return Ok(counts);
        }
        ["addresses", _, "transactions"] => {
           if !matches!(param("filter"),""|"to"|"from"){return Err(INVALID)}
           sqlx::query_scalar(include_str!("sql/address_feed.sql")).bind(&a).bind(before).bind(position).bind(param("filter")).bind(limit+1).bind(offset).fetch_all(p).await.map_err(db)?
        },
        ["addresses", _, "internal-transactions"] => sqlx::query_scalar(include_str!("sql/internal_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32(params, "index")?)
            .bind(include_zero)
            .bind(a.as_deref())
            .bind(param("filter"))
            .bind(Option::<Vec<u8>>::None)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "token-transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32(params, "index")?)
            .bind(index32(params, "batch_log_index")?)
            .bind(token_filter.as_deref())
            .bind(a.as_deref())
            .bind(param("filter"))
            .bind(Option::<String>::None)
            .bind(&token_types)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "blocks-validated"] => rows!(
            "SELECT item FROM explorer_blocks WHERE miner=$1 AND canonical ORDER BY height DESC"
        ),
        ["addresses", _, "logs"] => sqlx::query_scalar(include_str!("sql/logs_feed.sql"))
            .bind(a.as_deref())
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32(params, "index")?)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "withdrawals"] => rows!(
            "SELECT item FROM explorer_withdrawals WHERE address=$1 ORDER BY height DESC,withdrawal_index DESC"
        ),
        ["addresses", _, "nft", "collections"] => rows!(
            "SELECT jsonb_build_object('token',t.item,'amount',count(*)::text,'token_instances',coalesce((SELECT jsonb_agg(p.item ORDER BY p.token_id) FROM (SELECT i2.item,i2.token_id FROM explorer_instances i2 WHERE i2.owner=$1 AND i2.contract=i.contract ORDER BY i2.token_id LIMIT 8) p),'[]')) FROM explorer_instances i JOIN explorer_tokens t USING(contract) WHERE i.owner=$1 AND (cardinality($9)=0 OR t.standard=ANY($9)) GROUP BY t.item,i.contract ORDER BY i.contract"
        ),
        ["addresses", _, "beacon", "deposits"] => {
            return beacon_deposits_for(p, a.as_deref(), limit, offset).await;
        }
        ["addresses", _, "tokens"] | ["addresses", _, "token-balances"] => rows!(
            "SELECT jsonb_build_object('token',item,'value',value::text,'token_id',token_id::text,'token_instance',null) FROM current_balances JOIN explorer_tokens USING(contract) WHERE address=$1 AND value>0 AND (cardinality($9)=0 OR standard=ANY($9)) ORDER BY contract,token_id"
        ),
        ["addresses", _, "coin-balance-history-by-day"] => {
            return one!(
                "SELECT jsonb_build_object('items',coalesce(jsonb_agg(x ORDER BY date),'[]')) FROM (SELECT DISTINCT ON ((b.timestamp AT TIME ZONE 'UTC')::date) (b.timestamp AT TIME ZONE 'UTC')::date AS date,s.value::text FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical WHERE address=$1 AND contract IS NULL ORDER BY 1 DESC,b.height DESC LIMIT 365)x",
                a
            );
        }
        ["addresses", _, "coin-balance-history"] => rows!(
            "SELECT jsonb_build_object('block_number',s.height,'block_timestamp',timestamp,'value',value::text,'delta',(value-lag(value) OVER(ORDER BY s.height))::text,'transaction_hash',null) FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical WHERE address=$1 AND contract IS NULL ORDER BY s.height DESC"
        ),
        ["tokens"] => rows!(
            "SELECT item FROM explorer_tokens WHERE (cardinality($9)=0 OR standard=ANY($9)) AND ($5='' OR strpos(lower(name),lower($5))>0 OR strpos(lower(symbol),lower($5))>0) ORDER BY contract"
        ),
        ["tokens", _] => return one!("SELECT item FROM explorer_tokens WHERE contract=$1", a),
        ["tokens", _, "counters"] => {
            return one!(
                "SELECT jsonb_build_object('token_holders_count',item->'holders_count','transfers_count',(SELECT count(*)::text FROM explorer_transfers WHERE contract=$1)) FROM explorer_tokens WHERE contract=$1",
                a
            );
        }
        ["tokens", _, "holders"] | ["tokens", _, "instances", _, "holders"] => sqlx::query_scalar(include_str!("sql/holders_feed.sql"))
            .bind(a.as_deref())
            .bind(id.as_deref())
            .bind(params.get("value").map(String::as_str))
            .bind(
                params
                    .get("address_hash")
                    .or(params.get("hash"))
                    .map(|v| bytes(v, 20))
                    .transpose()?,
            )
            .bind(limit+1)
            .bind(offset)
            .bind(params.get("token_id").filter(|s| !s.is_empty() && *s != "null").map(String::as_str))
            .fetch_all(p).await.map_err(db)?,
        ["tokens", _, "transfers"] | ["tokens", _, "instances", _, "transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32(params, "index")?)
            .bind(index32(params, "batch_log_index")?)
            .bind(a.as_deref())
            .bind(Option::<Vec<u8>>::None)
            .bind("")
            .bind(id.as_deref())
            .bind(&token_types)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["tokens", _, "instances", _, "media-type"] => {
            let mime: Option<String> = sqlx::query_scalar(
                "SELECT mime FROM nft_images i JOIN blocks b ON b.hash=i.block_hash AND b.canonical WHERE i.contract=$1 AND i.token_id=$2::text::numeric ORDER BY b.height DESC LIMIT 1",
            )
            .bind(a.as_deref())
            .bind(id.as_deref())
            .fetch_optional(p)
            .await
            .map_err(db)?;
            let image = mime.as_deref().map(|m| if m.starts_with("image/") { "image" } else if m.starts_with("video/") { "video" } else { "html" });
            return Ok(json!({"image_media_type":image,"animation_media_type":null}));
        }
        ["tokens", _, "ui-multiplier-changes"] => {
            return Ok(json!({"items":[],"next_page_params":null,"supported":false}));
        }
        ["tokens", _, "instances", _, "transfers-count"] => {
            return one!(
                "SELECT jsonb_build_object('transfers_count',count(*)) FROM explorer_transfers WHERE contract=$1 AND token_id=$2::text::numeric",
                a,
                id
            );
        }
        ["tokens", _, "instances"] | ["tokens", _, "instances", _] => rows!(
            "SELECT item FROM explorer_instances WHERE contract=$1 AND ($3 IS NULL OR token_id=$3::numeric) ORDER BY token_id"
        ),
        ["addresses", _, "nft"] => {
            rows!("SELECT item FROM explorer_instances WHERE owner=$1 ORDER BY contract,token_id")
        }
        ["smart-contracts", "counters"] => {
            return one!(
                "SELECT jsonb_build_object('smart_contracts',count(*)::text,'verified_smart_contracts',(SELECT count(*)::text FROM current_verifications)) FROM current_contract_codes"
            );
        }
        ["smart-contracts", _, "audit-reports"] => {
            return Ok(json!([]));
        }
        ["smart-contracts", _] => {
            return one!(
                "SELECT jsonb_build_object('address_hash',cl_hex(c.address),'deployed_bytecode',cl_hex(c.runtime_code),'abi',v.abi,'is_verified',v.abi IS NOT NULL,'compiler_version',v.compiler,'language',v.language,'name',v.settings->>'contract','file_path',v.settings->>'file','source_code',v.sources->(v.settings->>'file')->>'content','additional_sources',coalesce((SELECT jsonb_agg(jsonb_build_object('file_path',key,'source_code',value->>'content')) FROM jsonb_each(coalesce(v.sources,'{}'::jsonb)) WHERE key<>coalesce(v.settings->>'file','')),'[]'::jsonb),'can_be_visualized_via_sol2uml',v.sources IS NOT NULL,'compiler_settings',v.settings->'settings','verified_at',v.verified_at) FROM current_contract_codes c LEFT JOIN current_verifications v USING(address,code_hash) WHERE c.address=$1",
                a
            );
        }
        ["smart-contracts"] => rows!(
            "SELECT jsonb_build_object('address',cl_address(address),'name',settings->>'contract','compiler_version',compiler,'language',language,'verified_at',verified_at) FROM current_verifications ORDER BY verified_at DESC,address"
        ),
        _ => return Err(MISS),
    };
    if matches!(route, ["tokens", _, "instances", _]) {
        return list.pop().ok_or(MISS);
    }
    if matches!(route, ["addresses", _, "token-balances"]) {
        list.truncate(limit as usize);
        return Ok(V::Array(list));
    }
    let more = list.len() > limit as usize;
    list.truncate(limit as usize);
    let next=list.last().filter(|_|more).map(|last|{
        if block_feed{json!({"block_number":last["height"],"items_count":limit})}
        else if tx_feed{json!({"block_number":last["block_number"],"index":last["position"],"items_count":limit})}
        else if matches!(route, ["token-transfers"] | ["addresses", _, "token-transfers"] | ["tokens", _, "transfers"] | ["tokens", _, "instances", _, "transfers"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["log_index"],"batch_log_index":last["batch_index"],"items_count":limit})
        } else if matches!(route, ["internal-transactions"] | ["addresses", _, "internal-transactions"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["index"],"internal_transaction_index":last["index"],"items_count":limit})
        } else if matches!(route, ["addresses", _, "logs"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["index"],"items_count":limit})
        } else if matches!(route, ["tokens", _, "holders"] | ["tokens", _, "instances", _, "holders"]) {
            json!({"value":last["value"],"address_hash":last["address"]["hash"],"token_id":last["token_id"],"items_count":limit})
        } else if matches!(route, ["advanced-filters"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["log_index"],"batch_log_index":last["batch_index"],"record_type":last["record_type"],"items_count":limit})
        } else if matches!(route, ["stats", "hot-smart-contracts"]) {
            if param("sort") == "total_gas_used" {
                json!({"total_gas_used":last["total_gas_used"],"contract_address_hash":last["address"]["hash"],"items_count":limit})
            } else {
                json!({"transactions_count":last["transactions_count"],"contract_address_hash":last["address"]["hash"],"items_count":limit})
            }
        }
        else{json!({"offset":offset+limit,"items_count":offset+limit})}
    });
    Ok(json!({"items":list,"next_page_params":next}))
}

async fn compiler_versions() -> Vec<String> {
    static CACHE: std::sync::OnceLock<tokio::sync::Mutex<Option<(std::time::Instant, Vec<String>)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    {
        let guard = cache.lock().await;
        if let Some((at, versions)) = guard.as_ref()
            && at.elapsed() < std::time::Duration::from_secs(3600)
            && !versions.is_empty()
        {
            return versions.clone();
        }
    }
    let fetched = fetch_compiler_versions().await.unwrap_or_default();
    let versions = if fetched.is_empty() {
        vec![std::env::var("SOLC_VERSION").unwrap_or_else(|_| "v0.8.30+commit.73712a01".into())]
    } else {
        fetched
    };
    *cache.lock().await = Some((std::time::Instant::now(), versions.clone()));
    versions
}

async fn fetch_compiler_versions() -> Result<Vec<String>, ()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ())?;
    if let (Ok(url), Ok(token)) = (std::env::var("VERIFIER_URL"), std::env::var("VERIFIER_TOKEN")) {
        if let Ok(response) = client
            .get(format!("{}/api/v1/versions", url.trim_end_matches('/')))
            .bearer_auth(token)
            .send()
            .await
            && response.status().is_success()
            && let Ok(body) = response.json::<V>().await
            && let Some(items) = body["solidity"].as_array()
        {
            let versions = items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>();
            if !versions.is_empty() {
                return Ok(versions);
            }
        }
    }
    let body: V = client
        .get("https://binaries.soliditylang.org/bin/list.json")
        .send()
        .await
        .map_err(|_| ())?
        .json()
        .await
        .map_err(|_| ())?;
    let mut versions = body["builds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|build| build["longVersion"].as_str())
        .map(|version| {
            if version.starts_with('v') {
                version.to_owned()
            } else {
                format!("v{version}")
            }
        })
        .collect::<Vec<_>>();
    versions.reverse();
    if versions.is_empty() {
        Err(())
    } else {
        Ok(versions)
    }
}

async fn beacon_deposits(
    p: &PgPool,
    height: Option<i64>,
    hash: Option<&[u8]>,
    count_only: bool,
    limit: i64,
    offset: i64,
) -> Result<V, StatusCode> {
    if count_only {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM beacon_deposit_logs")
            .fetch_one(p)
            .await
            .map_err(db)?;
        return Ok(json!({"count": count}));
    }
    let rows: Vec<(i64, i32, Vec<u8>, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT height, log_index, data, from_address, tx_hash FROM beacon_deposit_logs WHERE ($1::bigint IS NULL OR height=$1) AND ($2::bytea IS NULL OR block_hash=$2) ORDER BY height DESC, log_index DESC LIMIT $3 OFFSET $4",
    )
    .bind(height)
    .bind(hash)
    .bind(limit)
    .bind(offset)
    .fetch_all(p)
    .await
    .map_err(db)?;
    let items = rows.into_iter().filter_map(decode_deposit).collect::<Vec<_>>();
    Ok(json!({"items": items, "next_page_params": null}))
}

async fn beacon_deposits_for(
    p: &PgPool,
    address: Option<&[u8]>,
    limit: i64,
    offset: i64,
) -> Result<V, StatusCode> {
    let rows: Vec<(i64, i32, Vec<u8>, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT height, log_index, data, from_address, tx_hash FROM beacon_deposit_logs WHERE from_address=$1 ORDER BY height DESC, log_index DESC LIMIT $2 OFFSET $3",
    )
    .bind(address.ok_or(INVALID)?)
    .bind(limit)
    .bind(offset)
    .fetch_all(p)
    .await
    .map_err(db)?;
    let items = rows.into_iter().filter_map(decode_deposit).collect::<Vec<_>>();
    Ok(json!({"items": items, "next_page_params": null}))
}

fn decode_deposit(row: (i64, i32, Vec<u8>, Vec<u8>, Vec<u8>)) -> Option<V> {
    let (height, index, data, from, tx) = row;
    let field = |slot: usize| -> Option<String> {
        let start = slot * 32;
        let offset = usize::try_from(u64::from_be_bytes(data.get(start + 24..start + 32)?.try_into().ok()?)).ok()?;
        let len = usize::try_from(u64::from_be_bytes(data.get(offset + 24..offset + 32)?.try_into().ok()?)).ok()?;
        let bytes = data.get(offset + 32..offset + 32 + len)?;
        Some(format!("0x{}", hex::encode(bytes)))
    };
    Some(json!({
        "amount": field(2).and_then(|value| {
            let bytes = hex::decode(value.trim_start_matches("0x")).ok()?;
            let mut raw = [0u8; 8];
            let n = bytes.len().min(8);
            raw[..n].copy_from_slice(&bytes[..n]);
            Some(u64::from_le_bytes(raw).to_string())
        }),
        "block_number": height,
        "from": {"hash": format!("0x{}", hex::encode(&from))},
        "hash": format!("0x{}", hex::encode(&tx)),
        "index": field(4),
        "pubkey": field(0),
        "signature": field(3),
        "withdrawal_credentials": field(1),
        "log_index": index
    }))
}

async fn methods(p: &PgPool, q: &str) -> Result<V, StatusCode> {
    let rows: Vec<(Vec<u8>, i64)> = sqlx::query_as(
        "SELECT substring(t.input,1,4), count(*) FROM transactions t JOIN canonical_transactions i USING(tx_hash) WHERE length(t.input)>=4 GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT 100",
    )
    .fetch_all(p)
    .await
    .map_err(db)?;
    let names = method_names(p).await?;
    let query = q.trim().to_ascii_lowercase();
    let mut items = Vec::new();
    for (selector, _) in rows {
        let id = format!("0x{}", hex::encode(&selector));
        let name = names.get(&id).cloned().unwrap_or_default();
        if query.is_empty()
            || id.contains(query.trim_start_matches("0x"))
            || name.to_ascii_lowercase().contains(&query)
        {
            items.push(json!({"id": id, "name": name}));
        }
    }
    if items.is_empty() && query.starts_with("0x") && query.len() == 10 {
        items.push(json!({"id": query, "name": names.get(&query).cloned().unwrap_or_default()}));
    }
    items.truncate(20);
    Ok(json!({"items": items}))
}

async fn method_names(p: &PgPool) -> Result<HashMap<String, String>, StatusCode> {
    let mut names = HashMap::from([
        ("0xa9059cbb".into(), "transfer".into()),
        ("0x23b872dd".into(), "transferFrom".into()),
        ("0x095ea7b3".into(), "approve".into()),
        ("0xa0712d68".into(), "mint".into()),
        ("0x40c10f19".into(), "mint".into()),
        ("0x42842e0e".into(), "safeTransferFrom".into()),
        ("0xb88d4fde".into(), "safeTransferFrom".into()),
        ("0xf242432a".into(), "safeTransferFrom".into()),
        ("0xa22cb465".into(), "setApprovalForAll".into()),
        ("0x2e1a7d4d".into(), "withdraw".into()),
        ("0xd0e30db0".into(), "deposit".into()),
        ("0x3593564c".into(), "execute".into()),
        ("0x1fad948c".into(), "handleOps".into()),
        ("0x765e827f".into(), "handleOps".into()),
    ]);
    let abis: Vec<V> = sqlx::query_scalar("SELECT abi FROM current_verifications WHERE abi IS NOT NULL")
        .fetch_all(p)
        .await
        .map_err(db)?;
    for abi in abis {
        let Some(items) = abi.as_array() else { continue };
        for item in items {
            if item["type"] != "function" {
                continue;
            }
            let Some(name) = item["name"].as_str() else { continue };
            let types = item["inputs"]
                .as_array()
                .map(|inputs| {
                    inputs
                        .iter()
                        .filter_map(|input| input["type"].as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            let selector = chainloom_chain::keccak256(format!("{name}({types})").as_bytes());
            names
                .entry(format!("0x{}", hex::encode(&selector.as_slice()[..4])))
                .or_insert_with(|| name.to_owned());
        }
    }
    Ok(names)
}
