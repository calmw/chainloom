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
    if csv {
        return Ok(export(&data));
    }
    Ok(Json(data).into_response())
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
        ["config", "csv-export"] => return Ok(json!({"limit":10000,"async_enabled":false})),
        ["smart-contracts", "verification", "config"] => {
            return Ok(json!({
                "solidity_evm_versions":["default","cancun","shanghai","paris","london"],
                "solidity_compiler_versions":[std::env::var("SOLC_VERSION").unwrap_or_else(|_| "v0.8.30+commit.73712a01".into())],
                "vyper_compiler_versions":[],
                "verification_options":["flattened-code","standard-input"],
                "vyper_evm_versions":[],
                "is_rust_verifier_microservice_enabled":true,
                "license_types":{"none":1,"unlicense":2,"mit":3,"gnu_gpl_v2":4,"gnu_gpl_v3":5}
            }));
        }
        ["stats", "charts", "secondary-coin-market"] => {
            return Ok(json!({"chart_data":[]}));
        }
        ["beacon", "deposits"] | ["beacon", "deposits", "count"] => {
            return Ok(if route == ["beacon", "deposits", "count"] {
                json!({"count":0})
            } else {
                json!({"items":[],"next_page_params":null})
            });
        }
        ["tokens", "bridged"] => return Ok(json!({"items":[],"next_page_params":null})),
        ["advanced-filters", "methods"] => {
            return Ok(json!({"items":[
                {"id":"0xa9059cbb","name":"transfer"},
                {"id":"0x23b872dd","name":"transferFrom"},
                {"id":"0x095ea7b3","name":"approve"}
            ]}));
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
                 FROM explorer_transfers WHERE tx_hash=$1",
            )
            .bind(hash)
            .fetch_all(p)
            .await
            .map_err(db)?;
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
            let tx = one!("SELECT item FROM explorer_txs WHERE tx_hash=$1", a)?;
            if param("just_request_body") == "true" {
                return Ok(json!({"data":{"hash":tx["hash"],"from":tx["from"],"to":tx["to"],"value":tx["value"],"method":tx["method"]}}));
            }
            return Ok(json!({"data":{"summaries":[{
                "summary_template":"{action_type} {amount} from {sender} to {receiver}",
                "summary_template_variables":{
                    "action_type":{"type":"string","value": if tx["to"].is_null() {"Contract creation"} else if tx["method"].is_null() {"Transfer"} else {"Contract call"}},
                    "amount":{"type":"currency","value":tx["value"]},
                    "sender":{"type":"address","value":tx["from"]},
                    "receiver":{"type":"address","value":tx["to"]}
                }
            }]}}));
        }
        ["transactions", _, "blobs"] => {
            return Ok(json!({"items":[],"next_page_params":null}));
        }
        ["blobs", hash] => {
            let _ = bytes(hash, 32)?;
            return Ok(json!({"hash":hash,"data":null}));
        }
        ["blocks", _, "beacon", "deposits"] => {
            return Ok(json!({"items":[],"next_page_params":null}));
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
            sqlx::query_scalar(include_str!("sql/hot_contracts.sql"))
                .bind(scale)
                .bind(params.get("transactions_count").map(|n| number(n)).transpose()?)
                .bind(
                    params
                        .get("contract_address_hash")
                        .map(|v| bytes(v, 20))
                        .transpose()?,
                )
                .bind(param("sort"))
                .bind(limit + 1)
                .bind(offset)
                .fetch_all(p)
                .await
                .map_err(db)?
        }
        ["advanced-filters"] => {
            sqlx::query_scalar(include_str!("sql/advanced_feed.sql"))
                .bind(params.get("age_from").map(String::as_str))
                .bind(params.get("age_to").map(String::as_str))
                .bind(param("transaction_types").to_ascii_uppercase())
                .bind(
                    params
                        .get("from_address_hashes_to_include")
                        .or(params.get("address"))
                        .map(|v| bytes(v.split(',').next().unwrap_or(""), 20))
                        .transpose()?,
                )
                .bind(
                    params
                        .get("token_contract_address_hashes_to_include")
                        .map(|v| bytes(v.split(',').next().unwrap_or(""), 20))
                        .transpose()?,
                )
                .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
                .bind(params.get("transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
                .bind(params.get("index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
                .bind(i32::MAX)
                .bind(limit + 1)
                .bind(offset)
                .fetch_all(p)
                .await
                .map_err(db)?
        }
        ["internal-transactions"] => {
            a=params.get("transaction_hash").map(|v|bytes(v,32)).transpose()?;
            sqlx::query_scalar(include_str!("sql/internal_feed.sql"))
                .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
                .bind(params.get("transaction_index").or(params.get("index")).map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
                .bind(params.get("internal_transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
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
            .bind(params.get("transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("batch_log_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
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
            .bind(params.get("transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(include_zero)
            .bind(a.as_deref())
            .bind(param("filter"))
            .bind(Option::<Vec<u8>>::None)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "token-transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(params.get("transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("batch_log_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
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
            .bind(params.get("transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(limit+1)
            .bind(offset)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "withdrawals"] => rows!(
            "SELECT item FROM explorer_withdrawals WHERE address=$1 ORDER BY height DESC,withdrawal_index DESC"
        ),
        ["addresses", _, "nft", "collections"] => rows!(
            "SELECT jsonb_build_object('token',t.item,'amount',count(*)::text,'token_instances',coalesce(jsonb_agg(i.item ORDER BY i.token_id) FILTER (WHERE i.token_id IS NOT NULL),'[]')) FROM explorer_instances i JOIN explorer_tokens t USING(contract) WHERE i.owner=$1 AND (cardinality($9)=0 OR t.standard=ANY($9)) GROUP BY t.item,i.contract ORDER BY i.contract"
        ),
        ["addresses", _, "beacon", "deposits"] => {
            return Ok(json!({"items":[],"next_page_params":null}));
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
            .fetch_all(p).await.map_err(db)?,
        ["tokens", _, "transfers"] | ["tokens", _, "instances", _, "transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(params.get("transaction_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
            .bind(params.get("batch_log_index").map(|n| number(n)).transpose()?.unwrap_or(i64::from(i32::MAX)) as i32)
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
            return Ok(json!({"items":[],"next_page_params":null}));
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
                "SELECT jsonb_build_object('address_hash',cl_hex(c.address),'deployed_bytecode',cl_hex(c.runtime_code),'abi',v.abi,'is_verified',v.abi IS NOT NULL,'compiler_version',v.compiler,'language',v.language,'name',v.settings->>'contract','file_path',v.settings->>'file','source_code',v.sources->(v.settings->>'file')->>'content','compiler_settings',v.settings->'settings','verified_at',v.verified_at) FROM current_contract_codes c LEFT JOIN current_verifications v USING(address,code_hash) WHERE c.address=$1",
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
            json!({"value":last["value"],"address_hash":last["address"]["hash"],"items_count":limit})
        } else if matches!(route, ["advanced-filters"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["log_index"],"items_count":limit})
        } else if matches!(route, ["stats", "hot-smart-contracts"]) {
            json!({"transactions_count":last["transactions_count"],"contract_address_hash":last["address"]["hash"],"items_count":limit})
        }
        else{json!({"offset":offset+limit,"items_count":offset+limit})}
    });
    Ok(json!({"items":list,"next_page_params":next}))
}
