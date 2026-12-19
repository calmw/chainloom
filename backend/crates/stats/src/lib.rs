//! Read from one canonical snapshot per request. Missing history is not a zero day.
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::get,
};
use serde_json::{Value, json};
use sqlx::PgPool;

pub fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/health/live", get(|| async { "ok" }))
        .route("/api/v1/stats/daily", get(daily))
        .route("/api/v1/counters", get(counters))
        .route("/api/v1/lines", get(lines))
        .route("/api/v1/lines/{id}", get(line))
        .route("/api/v1/pages/main", get(main_page))
        .route("/api/v1/pages/transactions", get(tx_page))
        .route("/api/v1/pages/contracts", get(contract_page))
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
fn charts() -> Value {
    json!({"sections":[
        {"id":"transactions","title":"Transactions","charts":[
            {"id":"newTxns","title":"Daily transactions","description":"Canonical transactions per UTC day","units":null,"resolutions":["DAY","WEEK","MONTH"]},
            {"id":"txnsFee","title":"Transaction fees","description":"Fees paid per UTC day","units":"wei","resolutions":["DAY"]},
            {"id":"averageTxnFee","title":"Average fee","description":"Average fee per UTC day","units":"wei","resolutions":["DAY"]}
        ]},
        {"id":"blocks","title":"Blocks","charts":[
            {"id":"newBlocks","title":"Daily blocks","description":"Canonical blocks per UTC day","units":null,"resolutions":["DAY","WEEK","MONTH"]},
            {"id":"gasUsedGrowth","title":"Gas used","description":"Gas used per UTC day","units":null,"resolutions":["DAY"]}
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
    let points: Value = sqlx::query_scalar(include_str!("line.sql"))
        .bind(&id)
        .bind(&resolution)
        .bind(range.from.as_deref())
        .bind(range.to.as_deref())
        .fetch_one(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Json(json!({"chart":points,"info":info})))
}
async fn main_page(State(pool): State<PgPool>) -> Result<Json<Value>, StatusCode> {
    let s = snapshot(&pool).await?;
    let daily: Value = sqlx::query_scalar(include_str!("line.sql"))
        .bind("newTxns")
        .bind("DAY")
        .bind(Option::<&str>::None)
        .bind(Option::<&str>::None)
        .fetch_one(&pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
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
