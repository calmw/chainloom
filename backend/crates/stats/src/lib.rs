//! Read from one canonical snapshot per request. Missing history is not a zero day.
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sqlx::PgPool;

const LINE_CACHE_TTL: Duration = Duration::from_secs(120);
static LINE_CACHE: std::sync::LazyLock<Mutex<HashMap<String, (Instant, Value)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn line_sql(_chart_id: &str) -> &'static str {
    include_str!("line_daily.sql")
}

fn line_cache_key(id: &str, resolution: &str, from: Option<&str>, to: Option<&str>) -> String {
    format!(
        "{}|{}|{}|{}",
        id,
        resolution,
        from.unwrap_or(""),
        to.unwrap_or("")
    )
}

async fn query_line(
    pool: &PgPool,
    id: &str,
    resolution: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Value, StatusCode> {
    let key = line_cache_key(id, resolution, from, to);
    {
        let cache = LINE_CACHE
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if let Some((expires, value)) = cache.get(&key)
            && *expires > Instant::now()
        {
            return Ok(value.clone());
        }
    }
    let points: Value = sqlx::query_scalar(line_sql(id))
        .bind(id)
        .bind(resolution)
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if let Ok(mut cache) = LINE_CACHE.lock() {
        cache.insert(key, (Instant::now() + LINE_CACHE_TTL, points.clone()));
    }
    Ok(points)
}

pub fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/health/live", get(|| async { "ok" }))
        .route("/api/v1/docs/swagger.yaml", get(swagger))
        .route("/api/v1/stats/daily", get(daily))
        .route("/api/v1/counters", get(counters))
        .route("/api/v1/lines", get(lines))
        .route("/api/v1/lines/{id}", get(line))
        .route("/api/v1/pages/main", get(main_page))
        .route("/api/v1/pages/transactions", get(tx_page))
        .route("/api/v1/pages/contracts", get(contract_page))
        .layer(chainloom_http::cors_layer(&[axum::http::Method::GET]))
        .with_state(pool)
}

#[derive(serde::Deserialize)]
struct Window {
    days: Option<i32>,
}
#[derive(serde::Deserialize)]
struct Range {
    resolution: Option<String>,
    from: Option<String>,
    to: Option<String>,
}
async fn swagger() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/yaml; charset=utf-8",
        )],
        include_str!("swagger.yaml"),
    )
}
async fn daily(
    State(pool): State<PgPool>,
    Query(w): Query<Window>,
) -> Result<Json<Value>, StatusCode> {
    let days = w.days.unwrap_or(7);
    if !(1..=90).contains(&days) {
        return Err(StatusCode::BAD_REQUEST);
    }
    sqlx::query_scalar(include_str!("daily.sql"))
        .bind(days)
        .fetch_optional(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map(Json)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

fn counter(id: &str, title: &str, value: String, units: Option<&str>, description: &str) -> Value {
    json!({"id":id,"title":title,"value":value,"units":units,"description":description})
}
async fn snapshot(pool: &PgPool) -> Result<Value, StatusCode> {
    sqlx::query_scalar(include_str!("snapshot.sql"))
        .fetch_optional(pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}
async fn counters(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    let s = snapshot(&pool).await?;
    Ok(Json(json!({"counters":[
        counter("totalBlocks","Total blocks",s["total_blocks"].as_str().unwrap_or("0").into(),None,"Canonical blocks"),
        counter("totalTxns","Total transactions",s["total_transactions"].as_str().unwrap_or("0").into(),None,"Canonical transactions"),
        counter("totalAccounts","Total addresses",s["total_addresses"].as_str().unwrap_or("0").into(),None,"Observed addresses"),
        counter("averageBlockTime","Average block time",s["average_block_time"].as_str().unwrap_or("0").into(),Some("s"),"Latest 100 blocks"),
        counter("txns24h","Transactions 24h",s["transactions_today"].as_str().unwrap_or("0").into(),None,"UTC day")
    ]})))
}
fn chart(id: &str, title: &str, description: &str, units: Option<&str>) -> Value {
    json!({"id":id,"title":title,"description":description,"units":units,"resolutions":["DAY","WEEK","MONTH"]})
}
fn charts() -> Value {
    json!({"sections":[
        {"id":"accounts","title":"Accounts","charts":[
            chart("accountsGrowth","Accounts growth","Cumulative accounts per period",None),
            chart("activeAccounts","Active accounts","Active accounts per period",None),
            chart("newAccounts","New accounts","New accounts per period",None)
        ]},
        {"id":"transactions","title":"Transactions","charts":[
            chart("averageTxnFee","Average transaction fee","Average fee per period",Some("wei")),
            chart("newTxns","New transactions","New transactions per period",None),
            chart("txnsFee","Transaction fees","Fees paid per period",Some("wei")),
            chart("txnsGrowth","Transactions growth","Cumulative transactions",None),
            chart("txnsSuccessRate","Transactions success rate","Successful transactions rate per period",None)
        ]},
        {"id":"blocks","title":"Blocks","charts":[
            chart("averageBlockRewards","Average block rewards","Average miner reward per period",Some("wei")),
            chart("averageBlockSize","Average block size","Average block size in bytes",Some("Bytes")),
            chart("newBlocks","New blocks","New blocks per period",None)
        ]},
        {"id":"tokens","title":"Tokens","charts":[
            chart("newNativeCoinTransfers","New native transfers","Native coin transfers per period",None)
        ]},
        {"id":"gas","title":"Gas","charts":[
            chart("averageGasLimit","Average gas limit","Average gas limit per block",None),
            chart("averageGasPrice","Average gas price","Average gas price per period",Some("Gwei")),
            chart("gasUsedGrowth","Gas used growth","Cumulative gas used",None)
        ]},
        {"id":"contracts","title":"Contracts","charts":[
            chart("newContracts","New contracts","New contracts per period",None),
            chart("contractsGrowth","Contracts growth","Cumulative contracts",None),
            chart("newVerifiedContracts","New verified contracts","New verified contracts per period",None),
            chart("verifiedContractsGrowth","Verified contracts growth","Cumulative verified contracts",None)
        ]}
    ]})
}
async fn lines() -> Json<Value> {
    Json(charts())
}
async fn line(
    State(pool): State<PgPool>,
    Path(id): Path<String>,
    Query(range): Query<Range>,
) -> Result<Json<Value>, StatusCode> {
    let resolution = range.resolution.unwrap_or_else(|| "DAY".into());
    if !matches!(resolution.as_str(), "DAY" | "WEEK" | "MONTH" | "YEAR") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let info = charts()["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["charts"].as_array().cloned().unwrap_or_default())
        .find(|c| c["id"] == id)
        .ok_or(StatusCode::NOT_FOUND)?;
    let points = query_line(
        &pool,
        &id,
        &resolution,
        range.from.as_deref(),
        range.to.as_deref(),
    )
    .await?;
    Ok(Json(json!({"chart":points,"info":info})))
}
async fn main_page(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    let s = snapshot(&pool).await?;
    let daily = query_line(&pool, "newTxns", "DAY", None, None).await?;
    Ok(Json(json!({
        "average_block_time": counter("average_block_time","Average block time",s["average_block_time"].as_str().unwrap_or("0").into(),Some("s"),"Latest 100 blocks"),
        "total_addresses": counter("total_addresses","Total addresses",s["total_addresses"].as_str().unwrap_or("0").into(),None,"Observed addresses"),
        "total_blocks": counter("total_blocks","Total blocks",s["total_blocks"].as_str().unwrap_or("0").into(),None,"Canonical blocks"),
        "total_transactions": counter("total_transactions","Total transactions",s["total_transactions"].as_str().unwrap_or("0").into(),None,"Canonical transactions"),
        "yesterday_transactions": counter("yesterday_transactions","Yesterday transactions",s["yesterday_transactions"].as_str().unwrap_or("0").into(),None,"Previous UTC day"),
        "daily_new_transactions": {"chart": daily, "info": {"id":"newTxns","title":"Daily transactions","description":"Canonical transactions per UTC day","units":null,"resolutions":["DAY"]}}
    })))
}
async fn tx_page(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    let s = snapshot(&pool).await?;
    Ok(Json(json!({
        "pending_transactions_30m": counter("pending_transactions_30m","Pending",s["pending"].as_str().unwrap_or("0").into(),None,"Unexpired pending observations"),
        "transactions_fee_24h": counter("transactions_fee_24h","Fees 24h",s["fees_24h"].as_str().unwrap_or("0").into(),Some("wei"),"Canonical fees"),
        "average_transactions_fee_24h": counter("average_transactions_fee_24h","Average fee 24h",s["avg_fee_24h"].as_str().unwrap_or("0").into(),Some("wei"),"Canonical fees"),
        "transactions_24h": counter("transactions_24h","Transactions 24h",s["transactions_today"].as_str().unwrap_or("0").into(),None,"UTC day")
    })))
}
async fn contract_page(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    let s = snapshot(&pool).await?;
    Ok(Json(json!({
        "total_contracts": counter("total_contracts","Contracts",s["contracts"].as_str().unwrap_or("0").into(),None,"Observed runtime codes"),
        "new_contracts_24h": counter("new_contracts_24h","New contracts 24h",s["new_contracts_24h"].as_str().unwrap_or("0").into(),None,"First seen in 24h"),
        "total_verified_contracts": counter("total_verified_contracts","Verified",s["verified"].as_str().unwrap_or("0").into(),None,"Current verifications"),
        "new_verified_contracts_24h": counter("new_verified_contracts_24h","New verified 24h",s["new_verified_24h"].as_str().unwrap_or("0").into(),None,"Verified in 24h")
    })))
}
