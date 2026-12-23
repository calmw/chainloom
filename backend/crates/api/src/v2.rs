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
pub fn invalid() -> StatusCode {
    INVALID
}
pub fn db(e: sqlx::Error) -> StatusCode {
    eprintln!("explorer query: {e}");
    StatusCode::SERVICE_UNAVAILABLE
}
pub fn bytes(s: &str, n: usize) -> Result<Vec<u8>, StatusCode> {
    hex::decode(s).ok().filter(|b| b.len() == n).ok_or(INVALID)
}
/// Blockscout tx interpretation expects ether-decimal strings for `currency` variables, not wei.
fn wei_json_to_eth_decimal(wei: &V) -> String {
    let raw = wei.as_str().unwrap_or("0").trim();
    let Ok(mut amount) = raw.parse::<U256>() else {
        return "0".into();
    };
    let scale = U256::from(10u128.pow(18));
    let whole = amount / scale;
    amount %= scale;
    if amount.is_zero() {
        return whole.to_string();
    }
    let mut frac = format!("{:018}", amount);
    while frac.ends_with('0') {
        frac.pop();
    }
    format!("{whole}.{frac}")
}

fn tx_type_filter(raw: &str) -> bool {
    raw.is_empty()
        || raw.split(',').all(|kind| {
            matches!(
                kind,
                "blob_transaction"
                    | "coin_transfer"
                    | "contract_call"
                    | "contract_creation"
                    | "token_transfer"
                    | "token_creation"
            )
        })
}
static HOME_STATS: std::sync::LazyLock<crate::cache::Managed<(), V>> =
    std::sync::LazyLock::new(|| {
        crate::cache::Managed::new("home", "HOME", 4, 2, |_, v: &V| 64 + v.to_string().len())
    });

pub async fn stats(p: &PgPool) -> Result<V, StatusCode> {
    HOME_STATS.load((), load_stats(p)).await.map_err(|e| *e)
}

async fn load_stats(p: &PgPool) -> Result<V, StatusCode> {
    let mut body: V = sqlx::query_scalar(include_str!("sql/stats.sql"))
        .fetch_one(p)
        .await
        .map_err(db)?;
    body["gas_prices"] = crate::gaps::gas_prices(p).await?;
    Ok(body)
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
    let mut data = if csv {
        crate::csv::load(q.0.pool(), path.trim_end_matches('/'), &params).await?
    } else {
        get(q.0.pool(), path.trim_end_matches('/'), &params, csv).await?
    };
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
    match path
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["addresses", _] => crate::proxy::enrich_address(q.0.pool(), &mut data).await,
        ["smart-contracts", _] => crate::proxy::enrich_contract(q.0.pool(), &mut data).await,
        ["transactions", hash] if *hash != "stats" => {
            crate::proxy::enrich_transaction(q.0.pool(), &mut data).await
        }
        ["proxy", "account-abstraction", "operations"]
        | ["proxy", "account-abstraction", "operations", _] => {
            crate::aa::enrich_list(q.0.pool(), &mut data).await
        }
        _ => {}
    }
    if csv {
        let body = crate::csv::body(&path, &data);
        let wants_json = headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"));
        if wants_json {
            let id = crate::services::store_csv(q.0.pool(), body).await?;
            return Ok((StatusCode::ACCEPTED, Json(json!({"request_id": id}))).into_response());
        }
        return Ok(export_csv(body));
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
fn export_csv(out: String) -> Response {
    (
        [
            ("content-type", "text/csv; charset=utf-8"),
            ("content-disposition", "attachment; filename=chainloom.csv"),
        ],
        out,
    )
        .into_response()
}
pub fn method_filters(raw: &str) -> Result<Vec<Vec<u8>>, StatusCode> {
    Ok(raw
        .split(',')
        .filter_map(|v| bytes(v.trim(), 4).ok())
        .take(20)
        .collect())
}
pub async fn resolved_methods(p: &PgPool, params: &Params) -> Result<Vec<Vec<u8>>, StatusCode> {
    let mut ids = method_filters(params.get("methods").map(String::as_str).unwrap_or(""))?;
    let names_raw = params
        .get("methods_names")
        .map(String::as_str)
        .unwrap_or("");
    if !names_raw.is_empty() {
        let names = method_names(p).await?;
        for name in names_raw
            .split(',')
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
        {
            for (id, method) in &names {
                if method.eq_ignore_ascii_case(&name)
                    && let Ok(selector) = bytes(id, 4)
                    && !ids.iter().any(|existing| existing == &selector)
                {
                    ids.push(selector);
                }
            }
        }
    }
    ids.truncate(20);
    Ok(ids)
}
async fn advanced_search_params(p: &PgPool, params: &Params) -> Result<V, StatusCode> {
    let names = method_names(p).await?;
    let mut methods = serde_json::Map::new();
    for selector in resolved_methods(p, params).await? {
        let id = format!("0x{}", hex::encode(&selector));
        methods.insert(
            id.clone(),
            json!(names.get(&id).cloned().unwrap_or_default()),
        );
    }
    let mut tokens = serde_json::Map::new();
    for key in [
        "token_contract_address_hashes_to_include",
        "token_contract_address_hashes_to_exclude",
    ] {
        let raw = params.get(key).map(String::as_str).unwrap_or("");
        for part in raw
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("native"))
        {
            let Ok(addr) = bytes(part, 20) else {
                continue;
            };
            if let Some(item) =
                sqlx::query_scalar::<_, V>("SELECT item FROM explorer_tokens WHERE contract=$1")
                    .bind(&addr)
                    .fetch_optional(p)
                    .await
                    .map_err(db)?
            {
                tokens.insert(format!("0x{}", hex::encode(&addr)), item);
            }
        }
    }
    Ok(json!({"methods": methods, "tokens": tokens}))
}
pub async fn advanced_items(p: &PgPool, params: &Params, limit: i64) -> Result<Vec<V>, StatusCode> {
    let parse = |key: &str, native: bool| -> Result<Vec<Vec<u8>>, ErrCode> {
        let raw = params.get(key).map(String::as_str).unwrap_or("");
        if raw.is_empty() {
            return Ok(vec![]);
        }
        raw.split(',')
            .map(|v| {
                if native && v.trim().eq_ignore_ascii_case("native") {
                    Ok(Vec::new())
                } else {
                    bytes(v.trim(), 20)
                }
            })
            .collect()
    };
    sqlx::query_scalar(include_str!("sql/advanced_feed.sql"))
        .bind(params.get("age_from").map(String::as_str))
        .bind(params.get("age_to").map(String::as_str))
        .bind(
            params
                .get("transaction_types")
                .map(|v| v.to_ascii_uppercase())
                .unwrap_or_default(),
        )
        .bind(parse("from_address_hashes_to_include", false)?)
        .bind(parse("token_contract_address_hashes_to_include", true)?)
        .bind(i64::MAX)
        .bind(i32::MAX)
        .bind(i32::MAX)
        .bind(i32::MAX)
        .bind(i32::MAX)
        .bind(limit)
        .bind(0_i64)
        .bind(parse("to_address_hashes_to_include", false)?)
        .bind(parse("from_address_hashes_to_exclude", false)?)
        .bind(parse("to_address_hashes_to_exclude", false)?)
        .bind(parse("token_contract_address_hashes_to_exclude", true)?)
        .bind(
            params
                .get("address_relation")
                .is_some_and(|v| v.eq_ignore_ascii_case("and")),
        )
        .bind(params.get("address").map(|v| bytes(v, 20)).transpose()?)
        .bind(resolved_methods(p, params).await?)
        .fetch_all(p)
        .await
        .map_err(db)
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
fn opt_text<'a>(params: &'a Params, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .map(String::as_str)
        .filter(|s| !s.is_empty() && *s != "null")
}
fn json_i64(v: &V) -> i64 {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        .unwrap_or(0)
}
fn transfer_log_cursor(params: &Params) -> Result<i32, StatusCode> {
    if params.contains_key("index_in_batch") && params.contains_key("batch_log_index") {
        index32(params, "batch_log_index")
    } else {
        index32(params, "index")
    }
}
fn transfer_batch_cursor(params: &Params) -> Result<i32, StatusCode> {
    if params.contains_key("index_in_batch") {
        index32(params, "index_in_batch")
    } else if params.contains_key("batch_log_index") {
        index32(params, "batch_log_index")
    } else {
        Ok(-1)
    }
}
fn withdrawal_cursor(params: &Params) -> Result<(i64, i64, bool), StatusCode> {
    let index = params
        .get("index")
        .map(|n| number(n))
        .transpose()?
        .unwrap_or(i64::MAX);
    let height = params
        .get("block_number")
        .map(|n| number(n))
        .transpose()?
        .unwrap_or(i64::MAX);
    Ok((
        height,
        index,
        params.contains_key("index") && !params.contains_key("block_number"),
    ))
}
pub async fn get(p: &PgPool, path: &str, params: &Params, csv: bool) -> Result<V, ErrCode> {
    let parts = path.split('/').collect::<Vec<_>>();
    let route = parts.as_slice();
    let param = |k: &str| params.get(k).map(String::as_str).unwrap_or("");
    let limit = if csv {
        10000
    } else {
        params
            .get("items_count")
            .or_else(|| params.get("limit"))
            .map(|v| number(v))
            .transpose()?
            .unwrap_or(50)
            .clamp(1, 100)
    };
    let block_feed =
        matches!(route, ["blocks"]) && matches!(param("type"), "" | "block" | "reorg" | "uncle");
    let tx_feed = matches!(route, ["transactions"] | ["addresses", _, "transactions"])
        && param("filter") != "pending";
    let cursor = if block_feed || tx_feed {
        params.get("block_number").map(|n| number(n)).transpose()?
    } else {
        None
    };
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
    if let Some(data) = crate::gaps::lookup(p, route, params, limit).await? {
        return Ok(data);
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
    let mut list = match route {
        ["stats", "charts", "market"] => {
            return one!(
                "SELECT jsonb_build_object('chart_data',coalesce(jsonb_agg(jsonb_build_object('date',day,'closing_price',closing_price::text,'market_cap',market_cap::text,'tvl',tvl::text) ORDER BY day DESC),'[]')) FROM native_market_history WHERE day BETWEEN (now() AT TIME ZONE 'UTC')::date-365 AND (now() AT TIME ZONE 'UTC')::date"
            );
        }
        ["transactions", hash, "raw-trace"] => {
            return crate::standard::raw_trace(p, hash).await;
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
            sqlx::query_scalar(
                "SELECT item||jsonb_build_object('index',log_index,'block_number',height) FROM explorer_operations WHERE ($1::bytea IS NULL OR sender=$1) AND ($2::text IS NULL OR tx_hash=decode($2,'hex')) AND (height,log_index)<($3,$4) ORDER BY height DESC,log_index DESC LIMIT $5"
            ).bind(a.as_deref()).bind(id.as_deref())
                .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
                .bind(index32(params, "index")?)
                .bind(limit+1).fetch_all(p).await.map_err(db)?
        }
        ["config","indexer"]=>return one!(
            "SELECT jsonb_build_object('indexer_enabled',exists(select from chain_state),'block_reward_fetcher_enabled',true,'internal_transactions_fetcher_enabled',exists(select from explorer_counts where kind='trace' and total>0),'pending_transactions_fetcher_enabled',exists(select from pending_payload where observed_at>now()-interval '30 seconds'),'token_instance_retry_fetcher_enabled',exists(select from jobs where kind in ('nft_uri','nft_metadata') and state in ('queued','leased')),'token_instance_sanitize_fetcher_enabled',exists(select from jobs where kind='nft_metadata'))"
        ),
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
                "vyper_compiler_versions":["0.3.10","0.4.0"],
                "verification_options":["flattened-code","standard-input","multi-part","sourcify","vyper-code","vyper-multi-part","vyper-standard-input","stylus-github-repository","proxy"],
                "stylus_compiler_versions":["0.6.0"],
                "vyper_evm_versions":["default","prague","cancun","shanghai","paris"],
                "is_rust_verifier_microservice_enabled":true,
                "license_types":{"none":1,"unlicense":2,"mit":3,"gnu_gpl_v2":4,"gnu_gpl_v3":5,"gnu_lgpl_v2_1":6,"gnu_lgpl_v3":7,"bsd_2_clause":8,"bsd_3_clause":9,"mpl_2_0":10,"osl_3_0":11,"apache_2_0":12,"gnu_agpl_v3":13,"bsl_1_1":14}
            }));
        }
        ["stats", "charts", "secondary-coin-market"] => {
            let rows: Vec<V> = sqlx::query_scalar(
                "SELECT jsonb_build_object('date',day::text,'closing_price',closing_price::text,'market_cap',market_cap::text) FROM secondary_market_history ORDER BY day",
            )
            .fetch_all(p)
            .await
            .map_err(db)?;
            return Ok(json!({"chart_data":rows}));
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
        ["config", "smart-contracts", "languages"] => {
            return Ok(json!({"languages":["solidity","vyper","stylus_rust"]}));
        }
        ["stats", "charts", "transactions"] => {
            return one!(
                "SELECT jsonb_build_object('chart_data',coalesce(jsonb_agg(x ORDER BY date DESC),'[]')) FROM (SELECT day AS date,transactions AS transactions_count FROM canonical_days WHERE blocks>0 AND day BETWEEN (now() AT TIME ZONE 'UTC')::date-30 AND (now() AT TIME ZONE 'UTC')::date)x"
            );
        }
        ["transactions", "stats"] => {
            return one!(
                "SELECT jsonb_build_object('transactions_count_24h',tx_n::text,'transaction_fees_sum_24h',CASE WHEN tx_n=0 THEN NULL ELSE fee::text END,'transaction_fees_avg_24h',CASE WHEN fee_n=0 THEN NULL ELSE (fee/fee_n)::text END,'pending_transactions_count',(SELECT count(*)::text FROM explorer_pending)) FROM chain_fees_24h()"
            );
        }
        ["search"] | ["search", "quick"] | ["search", "check-redirect"] => {
            if text.is_empty() || text.len() > 256 {
                return Err(INVALID);
            }
            let mut found = sqlx::query_scalar::<_, V>(include_str!("sql/search.sql"))
                .bind(hex::decode(text).ok())
                .bind(number(text).ok())
                .bind(text)
                .fetch_all(p)
                .await
                .map_err(db)?;
            if let Some(domain) = crate::services::search_ens(text).await {
                found.insert(0, domain);
            }
            return Ok(match route {
                ["search", "quick"] => V::Array(found),
                ["search", "check-redirect"] => {
                    let x = found.first();
                    json!({"redirect":x.is_some(),"type":x.map(|r|&r["type"]),"parameter":x.map(|r|r.get("transaction_hash").or(r.get("block_hash")).or(r.get("address_hash")).or(r.get("name")))})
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
                sqlx::query_scalar(include_str!("sql/feed.sql")).bind(i64::MAX).bind(i32::MAX).bind(6_i64).bind("").bind("").bind(Option::<Vec<u8>>::None)
                .fetch_all(p)
                .await
                .map_err(db)?,
            ));
        }
        ["blocks"] => match param("type") {
            "reorg" => sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE NOT canonical AND (height,hash)<($1,$2) ORDER BY height DESC,hash DESC LIMIT $3")
                .bind(before)
                .bind(params.get("hash").map(|v| bytes(v, 32)).transpose()?.unwrap_or_else(|| vec![0xff; 32]))
                .bind(limit+1).fetch_all(p).await.map_err(db)?,
            "uncle" => sqlx::query_scalar("SELECT item||jsonb_build_object('height',height,'hash',cl_hex(hash)) FROM explorer_uncles WHERE (height,hash)<($1,$2) ORDER BY height DESC,hash DESC LIMIT $3")
                .bind(before)
                .bind(params.get("hash").map(|v| bytes(v, 32)).transpose()?.unwrap_or_else(|| vec![0xff; 32]))
                .bind(limit+1).fetch_all(p).await.map_err(db)?,
            ""|"block"=>sqlx::query_scalar("SELECT item FROM explorer_blocks WHERE canonical AND height<$1 ORDER BY height DESC LIMIT $2").bind(before).bind(limit+1).fetch_all(p).await.map_err(db)?,
            _=>return Err(INVALID),
        },
        ["blocks", _] => {
            return one!(
                "SELECT item FROM explorer_blocks WHERE hash=$1 OR (canonical AND height=$2) UNION ALL SELECT item FROM explorer_uncles WHERE hash=$1 LIMIT 1",
                a,
                h
            );
        }
        ["blocks", _, "transactions"] => sqlx::query_scalar(
            "SELECT item FROM explorer_txs WHERE (block_hash=$1 OR height=$2) AND tx_index>$3 ORDER BY tx_index LIMIT $4"
        ).bind(a.as_deref()).bind(h).bind(if params.contains_key("index") { index32(params, "index")? } else { -1 }).bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["blocks", _, "internal-transactions"] => sqlx::query_scalar(
            "SELECT item FROM explorer_internal WHERE (block_hash=$1 OR height=$2) AND ($3 OR value<>0) AND (tx_index,trace_index)>($4,$5) ORDER BY tx_index,trace_index LIMIT $6"
        ).bind(a.as_deref()).bind(h).bind(include_zero)
            .bind(if params.contains_key("transaction_index") { index32(params, "transaction_index")? } else { -1 })
            .bind(if params.contains_key("index") { index32(params, "index")? } else { -1 })
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["blocks", _, "withdrawals"] => sqlx::query_scalar(
            "SELECT item FROM explorer_withdrawals WHERE (block_hash=$1 OR height=$2) AND withdrawal_index>$3 ORDER BY withdrawal_index LIMIT $4"
        ).bind(a.as_deref()).bind(h)
            .bind(if params.contains_key("index") { number(param("index"))? } else { -1 })
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["transactions"] if param("filter") == "pending" => {
            sqlx::query_scalar("SELECT item FROM explorer_pending WHERE hash>$1 ORDER BY hash LIMIT $2")
                .bind(param("hash")).bind(limit+1).fetch_all(p).await.map_err(db)?
        }
        ["transactions"] => {
            if !tx_type_filter(param("type"))
                || !matches!(param("filter"),""|"validated"|"failed"|"success")
            {
                return Err(INVALID);
            }
            let method = if param("method").is_empty() {
                None
            } else {
                Some(bytes(param("method"), 4)?)
            };
            sqlx::query_scalar(include_str!("sql/feed.sql"))
                .bind(before)
                .bind(position)
                .bind(limit + 1)
                .bind(param("type"))
                .bind(param("filter"))
                .bind(method)
                .fetch_all(p)
                .await
                .map_err(db)?
        }
        ["transactions", _] | ["transactions", _, "preview"] => {
            let mut tx = one!(
                "SELECT item FROM explorer_txs WHERE tx_hash=$1 UNION ALL SELECT item FROM explorer_pending WHERE hash=cl_hex($1) LIMIT 1",
                &a
            )?;
            if tx["status"]=="error" {
                let root:Option<V>=sqlx::query_scalar("SELECT root FROM call_traces WHERE block_hash=$1 AND tx_index=$2")
                    .bind(bytes(tx["block_hash"].as_str().ok_or(INVALID)?,32)?)
                    .bind(tx["position"].as_i64().ok_or(INVALID)? as i32)
                    .fetch_optional(p).await.map_err(db)?;
                tx["revert_reason"]=root.as_ref().map(crate::revert::decode).unwrap_or(V::Null);
            }
            tx["token_transfers"] = V::Array(sqlx::query_scalar(
                "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND (cardinality($2)=0 OR standard=ANY($2)) ORDER BY log_index,batch_index LIMIT 50"
            ).bind(a.as_deref()).bind(&token_types).fetch_all(p).await.map_err(db)?);
            return Ok(tx);
        }
        ["transactions", _, "logs"] => {
            sqlx::query_scalar("SELECT item FROM explorer_logs WHERE tx_hash=$1 AND log_index>$2 ORDER BY log_index LIMIT $3")
                .bind(a.as_deref()).bind(if params.contains_key("index") { index32(params, "index")? } else { -1 }).bind(limit+1)
                .fetch_all(p).await.map_err(db)?
        }
        ["transactions", _, "internal-transactions"] => {
            sqlx::query_scalar("SELECT item FROM explorer_internal WHERE tx_hash=$1 AND ($2 OR value<>0) AND trace_index>$3 ORDER BY trace_index LIMIT $4")
                .bind(a.as_deref()).bind(include_zero)
                .bind(if params.contains_key("index") || params.contains_key("internal_transaction_index") { index32_any(params, &["index", "internal_transaction_index"])? } else { -1 })
                .bind(limit+1).fetch_all(p).await.map_err(db)?
        }
        ["transactions", _, "token-transfers"] => sqlx::query_scalar(
            "SELECT item FROM explorer_transfers WHERE tx_hash=$1 AND (cardinality($2)=0 OR standard=ANY($2)) AND CASE WHEN $4::int<0 THEN log_index>$3 ELSE (log_index,batch_index)>($3,$4) END ORDER BY log_index,batch_index LIMIT $5"
        ).bind(a.as_deref()).bind(&token_types)
            .bind(if params.contains_key("index") || params.contains_key("index_in_batch") { transfer_log_cursor(params)? } else { -1 })
            .bind(transfer_batch_cursor(params)?)
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["transactions", _, "state-changes"] => {
            let hash = a.as_deref().ok_or(INVALID)?;
            let skip=params.get("state_changes_count").map(|n|number(n)).transpose()?.unwrap_or(0);
            if !(0..=100_000).contains(&skip) {return Err(INVALID)}
            let mut result=crate::state_changes::page(p,hash,limit+1,skip).await?;
            let items=result["items"].as_array_mut().ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
            let more = items.len() > limit as usize;
            items.truncate(limit as usize);
            return Ok(json!({"items":items,"next_page_params": more.then_some(json!({"state_changes_count": skip + limit, "items_count": limit}))}));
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
                        "amount":{"type":"currency","value":wei_json_to_eth_decimal(&tx["value"])},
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
                .bind(0_i64)
                .bind(to)
                .bind(parse("from_address_hashes_to_exclude",false)?)
                .bind(parse("to_address_hashes_to_exclude",false)?)
                .bind(parse("token_contract_address_hashes_to_exclude",true)?)
                .bind(param("address_relation").eq_ignore_ascii_case("and"))
                .bind(params.get("address").map(|v|bytes(v,20)).transpose()?)
                .bind(resolved_methods(p, params).await?)
                .fetch_all(p)
                .await
                .map_err(db)?
        }
        ["internal-transactions"] => {
            a=params.get("transaction_hash").map(|v|bytes(v,32)).transpose()?;
            sqlx::query_scalar(include_str!("sql/internal_feed.sql"))
                .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32_any(params, &["internal_transaction_index", "index"])?)
                .bind(include_zero)
                .bind(Option::<Vec<u8>>::None)
                .bind("")
                .bind(a.as_deref())
                .bind(limit+1)
                .fetch_all(p).await.map_err(db)?
        },
        ["token-transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(transfer_log_cursor(params)?)
            .bind(transfer_batch_cursor(params)?)
            .bind(token_filter.as_deref())
            .bind(Option::<Vec<u8>>::None)
            .bind("")
            .bind(Option::<String>::None)
            .bind(&token_types)
            .bind(limit+1)
            .fetch_all(p).await.map_err(db)?,
        ["withdrawals"] => {
            let (height, index, index_only) = withdrawal_cursor(params)?;
            sqlx::query_scalar(
            "SELECT item FROM explorer_withdrawals WHERE CASE WHEN $3 THEN withdrawal_index<$2 ELSE (height,withdrawal_index)<($1,$2) END ORDER BY height DESC,withdrawal_index DESC LIMIT $4"
        ).bind(height).bind(index).bind(index_only).bind(limit+1).fetch_all(p).await.map_err(db)?
        },
        ["withdrawals", "counters"] => {
            return one!(
                "SELECT jsonb_build_object('withdrawals_count',count(*)::text,'withdrawals_sum',coalesce(sum(amount_wei),0)::text) FROM explorer_withdrawals"
            );
        }
        ["addresses"] => sqlx::query_scalar(
            "SELECT cl_address(c.address)||jsonb_build_object('coin_balance',c.value::text,'transactions_count',(SELECT count(*) FROM address_txs x JOIN blocks b ON b.hash=x.block_hash WHERE b.canonical AND x.address=c.address)) FROM address_current_balances c WHERE ($1::numeric IS NULL OR c.value<$1::numeric OR (c.value=$1::numeric AND c.address>$2)) ORDER BY c.value DESC,c.address LIMIT $3"
        ).bind(opt_text(params, "fetched_coin_balance").or(opt_text(params, "coin_balance")))
            .bind(params.get("hash").map(|v| bytes(v, 20)).transpose()?.unwrap_or_default())
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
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
           sqlx::query_scalar(include_str!("sql/address_feed.sql")).bind(&a).bind(before).bind(position).bind(param("filter")).bind(limit+1).fetch_all(p).await.map_err(db)?
        },
        ["addresses", _, "internal-transactions"] => sqlx::query_scalar(include_str!("sql/internal_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32_any(params, &["internal_transaction_index", "index"])?)
            .bind(include_zero)
            .bind(a.as_deref())
            .bind(param("filter"))
            .bind(Option::<Vec<u8>>::None)
            .bind(limit+1)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "token-transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(transfer_log_cursor(params)?)
            .bind(transfer_batch_cursor(params)?)
            .bind(token_filter.as_deref())
            .bind(a.as_deref())
            .bind(param("filter"))
            .bind(Option::<String>::None)
            .bind(&token_types)
            .bind(limit+1)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "blocks-validated"] => sqlx::query_scalar(
            "SELECT item FROM explorer_blocks WHERE miner=$1 AND canonical AND height<$2 ORDER BY height DESC LIMIT $3"
        ).bind(a.as_deref()).bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX)).bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["addresses", _, "logs"] => sqlx::query_scalar(include_str!("sql/logs_feed.sql"))
            .bind(a.as_deref())
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(index32(params, "index")?)
            .bind(limit+1)
            .fetch_all(p).await.map_err(db)?,
        ["addresses", _, "withdrawals"] => {
            let (height, index, index_only) = withdrawal_cursor(params)?;
            sqlx::query_scalar(
            "SELECT item FROM explorer_withdrawals WHERE address=$1 AND CASE WHEN $4 THEN withdrawal_index<$3 ELSE (height,withdrawal_index)<($2,$3) END ORDER BY height DESC,withdrawal_index DESC LIMIT $5"
        ).bind(a.as_deref()).bind(height).bind(index).bind(index_only).bind(limit+1).fetch_all(p).await.map_err(db)?
        },
        ["addresses", _, "nft", "collections"] => sqlx::query_scalar(
            "SELECT jsonb_build_object('token',t.item,'amount',count(*)::text,'token_instances',coalesce((SELECT jsonb_agg(p.item ORDER BY p.token_id) FROM (SELECT i2.item,i2.token_id FROM explorer_instances i2 WHERE i2.owner=$1 AND i2.contract=i.contract ORDER BY i2.token_id LIMIT 8) p),'[]')) FROM explorer_instances i JOIN explorer_tokens t USING(contract) WHERE i.owner=$1 AND (cardinality($2)=0 OR t.standard=ANY($2)) AND ($3::bytea IS NULL OR i.contract>$3) GROUP BY t.item,i.contract ORDER BY i.contract LIMIT $4"
        ).bind(a.as_deref()).bind(&token_types)
            .bind(params.get("token_contract_address_hash").map(|v| bytes(v, 20)).transpose()?)
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["addresses", _, "tokens"] | ["addresses", _, "token-balances"] => sqlx::query_scalar(
            "SELECT jsonb_build_object('token',item,'value',value::text,'token_id',token_id::text,'token_instance',null) FROM current_balances JOIN explorer_tokens USING(contract) WHERE address=$1 AND value>0 AND (cardinality($2)=0 OR standard=ANY($2)) AND ($3::bytea IS NULL OR (contract,coalesce(token_id,-1))>($3,coalesce($4::numeric,-1))) ORDER BY contract,token_id LIMIT $5"
        ).bind(a.as_deref()).bind(&token_types)
            .bind(params.get("token_contract_address_hash").or(params.get("contract_address_hash")).map(|v| bytes(v, 20)).transpose()?)
            .bind(opt_text(params, "token_id"))
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["addresses", _, "coin-balance-history-by-day"] => {
            return one!(
                "SELECT jsonb_build_object('items',coalesce(jsonb_agg(x ORDER BY date),'[]')) FROM (SELECT DISTINCT ON ((b.timestamp AT TIME ZONE 'UTC')::date) (b.timestamp AT TIME ZONE 'UTC')::date AS date,s.value::text FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical WHERE address=$1 AND contract IS NULL ORDER BY 1 DESC,b.height DESC LIMIT 365)x",
                a
            );
        }
        ["addresses", _, "coin-balance-history"] => sqlx::query_scalar(
            "SELECT jsonb_build_object('block_number',s.height,'block_timestamp',timestamp,'value',value::text,'delta',(value-lag(value) OVER(ORDER BY s.height))::text,'transaction_hash',null) FROM balance_snapshots s JOIN blocks b ON b.hash=s.block_hash AND b.canonical WHERE address=$1 AND contract IS NULL AND s.height<$2 ORDER BY s.height DESC LIMIT $3"
        ).bind(a.as_deref()).bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX)).bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["tokens"] => sqlx::query_scalar(
            "SELECT item FROM explorer_tokens WHERE (cardinality($1)=0 OR standard=ANY($1)) AND ($2='' OR strpos(lower(name),lower($2))>0 OR strpos(lower(symbol),lower($2))>0) AND ($3::bytea IS NULL OR coalesce((item->>'holders_count')::bigint,0)<$4 OR (coalesce((item->>'holders_count')::bigint,0)=$4 AND coalesce(name,'')>$5) OR (coalesce((item->>'holders_count')::bigint,0)=$4 AND coalesce(name,'')=$5 AND contract>$3)) ORDER BY coalesce((item->>'holders_count')::bigint,0) DESC, coalesce(name,'') ASC, contract ASC LIMIT $6"
        ).bind(&token_types).bind(text)
            .bind(params.get("contract_address_hash").map(|v| bytes(v, 20)).transpose()?)
            .bind(params.get("holders_count").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(param("name"))
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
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
            .bind(params.get("token_id").filter(|s| !s.is_empty() && *s != "null").map(String::as_str))
            .fetch_all(p).await.map_err(db)?,
        ["tokens", _, "transfers"] | ["tokens", _, "instances", _, "transfers"] => sqlx::query_scalar(include_str!("sql/transfers_feed.sql"))
            .bind(params.get("block_number").map(|n| number(n)).transpose()?.unwrap_or(i64::MAX))
            .bind(index32(params, "transaction_index")?)
            .bind(transfer_log_cursor(params)?)
            .bind(transfer_batch_cursor(params)?)
            .bind(a.as_deref())
            .bind(Option::<Vec<u8>>::None)
            .bind("")
            .bind(id.as_deref())
            .bind(&token_types)
            .bind(limit+1)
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
        ["tokens", _, "instances", _, "transfers-count"] => {
            return one!(
                "SELECT jsonb_build_object('transfers_count',count(*)) FROM explorer_transfers WHERE contract=$1 AND token_id=$2::text::numeric",
                a,
                id
            );
        }
        ["tokens", _, "instances"] | ["tokens", _, "instances", _] => sqlx::query_scalar(
            "SELECT item FROM explorer_instances WHERE contract=$1 AND ($2::text IS NULL OR token_id=$2::numeric) AND ($3::numeric IS NULL OR token_id<$3::numeric) ORDER BY token_id DESC LIMIT $4"
        ).bind(a.as_deref()).bind(id.as_deref()).bind(opt_text(params, "unique_token")).bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["addresses", _, "nft"] => sqlx::query_scalar(
            "SELECT item FROM explorer_instances WHERE owner=$1 AND ($2::bytea IS NULL OR (contract,token_id)>($2,coalesce($3::numeric,-1))) ORDER BY contract,token_id LIMIT $4"
        ).bind(a.as_deref())
            .bind(params.get("token_contract_address_hash").map(|v| bytes(v, 20)).transpose()?)
            .bind(opt_text(params, "token_id"))
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
        ["smart-contracts", "counters"] => {
            return one!(
                "SELECT jsonb_build_object('smart_contracts',count(*)::text,'verified_smart_contracts',(SELECT count(*)::text FROM current_verifications)) FROM current_contract_codes"
            );
        }
        ["smart-contracts", _] => {
            return one!(
                "SELECT jsonb_build_object('address_hash',cl_hex(c.address),'deployed_bytecode',cl_hex(c.runtime_code),'abi',v.abi,'is_verified',v.abi IS NOT NULL,'compiler_version',v.compiler,'language',CASE lower(coalesce(v.language,'')) WHEN 'vyper' THEN 'vyper' WHEN 'stylus' THEN 'stylus_rust' WHEN 'stylus_rust' THEN 'stylus_rust' WHEN '' THEN NULL ELSE 'solidity' END,'is_verified_via_sourcify',v.provider='sourcify','sourcify_repo_url',CASE WHEN v.provider='sourcify' THEN 'https://repo.sourcify.dev/contracts/full_match/'||(SELECT chain_id::text FROM chain_state)||'/'||cl_hex(c.address)||'/' END,'name',v.settings->>'contract','file_path',v.settings->>'file','source_code',v.sources->(v.settings->>'file')->>'content','additional_sources',coalesce((SELECT jsonb_agg(jsonb_build_object('file_path',key,'source_code',value->>'content')) FROM jsonb_each(coalesce(v.sources,'{}'::jsonb)) WHERE key<>coalesce(v.settings->>'file','')),'[]'::jsonb),'can_be_visualized_via_sol2uml',v.sources IS NOT NULL,'compiler_settings',v.settings->'settings','optimization_enabled',(v.settings->'settings'->'optimizer'->>'enabled')::boolean,'optimization_runs',(v.settings->'settings'->'optimizer'->>'runs')::int,'evm_version',v.settings->'settings'->>'evmVersion','constructor_args',CASE WHEN v.abi IS NOT NULL THEN cl_hex(solidity_constructor_args(contract_creation_input(c.address))) END,'creation_bytecode',cl_hex(contract_creation_input(c.address)),'creation_status',CASE WHEN octet_length(c.runtime_code)=0 THEN 'selfdestructed' WHEN EXISTS(SELECT FROM receipts r JOIN canonical_transactions i USING(block_hash,tx_index) WHERE r.contract_address=c.address AND r.status=0) THEN 'failed' ELSE 'success' END,'verified_at',v.verified_at) FROM current_contract_codes c LEFT JOIN current_verifications v USING(address,code_hash) WHERE c.address=$1",
                a
            );
        }
        ["smart-contracts"] => sqlx::query_scalar(
            "SELECT jsonb_build_object('address',cl_address(address)||jsonb_build_object('name',settings->>'contract'),'name',settings->>'contract','compiler_version',compiler,'language',CASE lower(language) WHEN 'vyper' THEN 'vyper' WHEN 'stylus' THEN 'stylus_rust' WHEN 'stylus_rust' THEN 'stylus_rust' ELSE 'solidity' END,'optimization_enabled',coalesce((settings->'settings'->'optimizer'->>'enabled')::boolean,false),'has_constructor_args',solidity_constructor_args(contract_creation_input(address)) IS NOT NULL,'verified_at',verified_at) FROM current_verifications WHERE ($1='' OR strpos(lower(coalesce(settings->>'contract','')),lower($1))>0 OR strpos(cl_hex(address),lower($1))>0) AND ($2='' OR lower(language)=lower($2) OR ($2 IN ('stylus','stylus_rust') AND lower(language) IN ('stylus','stylus_rust')) OR ($2='solidity' AND lower(language)='solidity')) AND ($3::timestamptz IS NULL OR verified_at<$3::timestamptz OR (verified_at=$3::timestamptz AND address>$4)) ORDER BY verified_at DESC,address LIMIT $5"
        ).bind(text).bind(param("filter"))
            .bind(opt_text(params, "smart_contract_verified_at").or(opt_text(params, "verified_at")))
            .bind(params.get("address_hash").map(|v| bytes(v, 20)).transpose()?.unwrap_or_default())
            .bind(limit+1).fetch_all(p).await.map_err(db)?,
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
    let split_batch = more
        && matches!(
            route,
            ["token-transfers"]
                | ["addresses", _, "token-transfers"]
                | ["tokens", _, "transfers"]
                | ["tokens", _, "instances", _, "transfers"]
                | ["transactions", _, "token-transfers"]
        )
        && list[limit as usize - 1]["log_index"] == list[limit as usize]["log_index"]
        && list[limit as usize - 1]["transaction_hash"] == list[limit as usize]["transaction_hash"];
    list.truncate(limit as usize);
    let next=list.last().filter(|_|more).map(|last|{
        if block_feed{
            if matches!(param("type"), "reorg" | "uncle") {
                json!({"block_number":last["height"],"hash":last["hash"],"items_count":limit})
            } else {
                json!({"block_number":last["height"],"items_count":limit})
            }
        }
        else if tx_feed{json!({"block_number":last["block_number"],"index":last["position"],"items_count":limit})}
        else if matches!(route, ["transactions"] if param("filter")=="pending") {
            json!({"hash":last["hash"],"inserted_at":last["timestamp"],"items_count":limit})
        } else if matches!(route, ["token-transfers"] | ["addresses", _, "token-transfers"] | ["tokens", _, "transfers"] | ["tokens", _, "instances", _, "transfers"] | ["transactions", _, "token-transfers"]) {
            if split_batch {
                json!({"block_number":last["block_number"],"index":last["log_index"],"batch_log_index":last["log_index"],"index_in_batch":last["batch_index"],"batch_block_hash":last["block_hash"],"batch_transaction_hash":last["transaction_hash"],"items_count":limit})
            } else {
                json!({"block_number":last["block_number"],"index":last["log_index"],"items_count":limit})
            }
        } else if matches!(route, ["internal-transactions"] | ["addresses", _, "internal-transactions"] | ["blocks", _, "internal-transactions"] | ["transactions", _, "internal-transactions"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["index"],"items_count":limit})
        } else if matches!(route, ["addresses", _, "logs"] | ["transactions", _, "logs"]) {
            json!({"block_number":last["block_number"],"index":last["index"],"items_count":limit})
        } else if matches!(route, ["tokens", _, "holders"] | ["tokens", _, "instances", _, "holders"]) {
            json!({"value":last["value"],"address_hash":last["address"]["hash"],"token_id":last["token_id"],"items_count":limit})
        } else if matches!(route, ["advanced-filters"]) {
            json!({"block_number":last["block_number"],"transaction_index":last["transaction_index"],"index":last["log_index"],"batch_log_index":last["batch_index"],"record_type":last["record_type"],"items_count":limit})
        } else if matches!(route, ["stats", "hot-smart-contracts"]) {
            let hash = &last["contract_address"]["hash"];
            if param("sort") == "total_gas_used" {
                json!({"total_gas_used":last["total_gas_used"],"contract_address_hash":hash,"items_count":limit})
            } else {
                json!({"transactions_count":last["transactions_count"],"contract_address_hash":hash,"items_count":limit})
            }
        } else if matches!(route, ["blocks", _, "transactions"]) {
            json!({"block_number":last["block_number"],"index":last["position"],"items_count":limit})
        } else if matches!(route, ["blocks", _, "withdrawals"] | ["withdrawals"] | ["addresses", _, "withdrawals"]) {
            json!({"index":last["index"],"block_number":last["block_number"],"items_count":limit})
        } else if matches!(route, ["addresses"]) {
            json!({"fetched_coin_balance":last["coin_balance"],"hash":last["hash"],"items_count":limit})
        } else if matches!(route, ["addresses", _, "blocks-validated"] | ["addresses", _, "coin-balance-history"]) {
            json!({"block_number":last.get("height").or(last.get("block_number")).cloned().unwrap_or(V::Null),"items_count":limit})
        } else if matches!(route, ["tokens"]) {
            json!({"holders_count":last["holders_count"],"name":last["name"],"contract_address_hash":last["address_hash"],"fiat_value":last["exchange_rate"],"market_cap":last["circulating_market_cap"],"items_count":limit})
        } else if matches!(route, ["tokens", _, "instances"]) {
            json!({"unique_token":last["id"],"items_count":limit})
        } else if matches!(route, ["addresses", _, "nft"]) {
            json!({"token_contract_address_hash":last["token"]["address_hash"],"token_id":last["id"],"token_type":last["token"]["type"],"items_count":limit})
        } else if matches!(route, ["addresses", _, "nft", "collections"]) {
            json!({"token_contract_address_hash":last["token"]["address_hash"],"token_type":last["token"]["type"],"items_count":limit})
        } else if matches!(route, ["addresses", _, "tokens"]) {
            json!({"value":last["value"],"token_contract_address_hash":last["token"]["address_hash"],"token_id":last["token_id"],"items_count":limit})
        } else if matches!(route, ["smart-contracts"]) {
            json!({"verified_at":last["verified_at"],"address_hash":last["address"]["hash"],"items_count":limit})
        } else if matches!(route, ["proxy", "account-abstraction", "operations"]) {
            json!({"block_number":json_i64(&last["block_number"]),"index":last.get("index").cloned().unwrap_or(json!(0)),"items_count":limit})
        } else {
            json!({"items_count":limit})
        }
    });
    let mut body = json!({"items":list,"next_page_params":next});
    if matches!(route, ["advanced-filters"]) {
        body["search_params"] = advanced_search_params(p, params).await?;
    }
    Ok(body)
}

static VERSIONS: std::sync::LazyLock<crate::cache::Managed<(), Vec<String>>> =
    std::sync::LazyLock::new(|| {
        crate::cache::Managed::new("compiler", "COMPILER", 1, 3600, |_, v: &Vec<String>| {
            128 + v.iter().map(|s| 24 + s.len()).sum::<usize>()
        })
    });

pub async fn report_cache() {
    VERSIONS.report().await;
    HOME_STATS.report().await;
}

async fn compiler_versions() -> Vec<String> {
    VERSIONS
        .load((), async {
            let fetched = fetch_compiler_versions().await.unwrap_or_default();
            Ok::<_, ()>(if fetched.is_empty() {
                vec![
                    std::env::var("SOLC_VERSION")
                        .unwrap_or_else(|_| "v0.8.30+commit.73712a01".into()),
                ]
            } else {
                fetched
            })
        })
        .await
        .unwrap_or_default()
}

async fn fetch_compiler_versions() -> Result<Vec<String>, ()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ())?;
    if let (Ok(url), Ok(token)) = (
        std::env::var("VERIFIER_URL"),
        std::env::var("VERIFIER_TOKEN"),
    ) && let Ok(response) = client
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

async fn methods(p: &PgPool, q: &str) -> Result<V, StatusCode> {
    let names = method_names(p).await?;
    let query = q.trim().to_ascii_lowercase();
    if query.is_empty() {
        return Ok(V::Array(
            [
                ("0xa9059cbb", "transfer"),
                ("0xa0712d68", "mint"),
                ("0x095ea7b3", "approve"),
                ("0x40993b26", "buy"),
                ("0x3593564c", "execute"),
                ("0x3ccfd60b", "withdraw"),
                ("0xd0e30db0", "deposit"),
                ("0x0a19b14a", "trade"),
                ("0x4420e486", "register"),
                ("0x5f575529", "swap"),
                ("0xd9627aa4", "sellToUniswap"),
                ("0xe9e05c42", "depositTransaction"),
                ("0x23b872dd", "transferFrom"),
                ("0xa22cb465", "setApprovalForAll"),
                ("0x2e7ba6ef", "claim"),
                ("0x0502b1c5", "unoswap"),
                ("0xb2267a7b", "sendMessage"),
                ("0x9871efa4", "unxswapByOrderId"),
                ("0xbf6eac2f", "stake"),
                ("0x3ce33bff", "bridge"),
                ("0xeb672419", "requestL2Transaction"),
                ("0xe449022e", "uniswapV3Swap"),
                ("0x0162e2d0", "swapETHForExactTokens"),
            ]
            .into_iter()
            .map(|(method_id, name)| json!({"method_id": method_id, "name": name}))
            .collect(),
        ));
    }
    let mut items = Vec::new();
    for (id, name) in &names {
        if id.contains(query.trim_start_matches("0x")) || name.to_ascii_lowercase() == query {
            items.push(json!({"method_id": id, "name": name}));
        }
    }
    if items.is_empty() && query.starts_with("0x") && query.len() == 10 {
        items.push(json!({"method_id": query, "name": ""}));
    }
    items.truncate(20);
    Ok(V::Array(items))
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
    let abis: Vec<V> =
        sqlx::query_scalar("SELECT abi FROM current_verifications WHERE abi IS NOT NULL")
            .fetch_all(p)
            .await
            .map_err(db)?;
    for abi in abis {
        let Some(items) = abi.as_array() else {
            continue;
        };
        for item in items {
            if item["type"] != "function" {
                continue;
            }
            let Some(name) = item["name"].as_str() else {
                continue;
            };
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

#[cfg(test)]
mod summary_tests {
    use super::{V, wei_json_to_eth_decimal};

    #[test]
    fn wei_json_to_eth_decimal_formats_interpretation_amount() {
        assert_eq!(
            wei_json_to_eth_decimal(&V::String("1000000000000000".into())),
            "0.001"
        );
        assert_eq!(wei_json_to_eth_decimal(&V::String("0".into())), "0");
        assert_eq!(
            wei_json_to_eth_decimal(&V::String("1500000000000000000".into())),
            "1.5"
        );
    }
}
